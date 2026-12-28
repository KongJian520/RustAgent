//! Single-session serial actor owning inbox queuing and at most one [`ActiveRun`].

use std::collections::VecDeque;
use std::sync::Arc;

use harness_core::{
    AgentError, AgentEvent, Message, ModelRef, SessionEvent, SessionId, SessionStore, StreamDelta,
    StreamDeltaKind, TurnId,
};
use harness_provider::ProviderConfigStore;
use tokio::sync::{mpsc, oneshot};

use super::active_run::ActiveRun;
use super::event_hub::EventHub;
use super::runtime::SessionRuntimeError;
use crate::presets::PresetRegistry;
use crate::state::AppState;

const COMMAND_BUFFER: usize = 64;

/// Cloneable handle used by [`SessionRuntime`](super::runtime::SessionRuntime)
/// to talk to one session actor.
#[derive(Clone)]
pub(super) struct SessionHandle {
    tx: mpsc::Sender<ActorCommand>,
}

impl SessionHandle {
    /// Spawns a dedicated actor task for one session.
    pub(super) fn spawn(
        session_id: SessionId,
        presets: Arc<PresetRegistry>,
        store: Arc<dyn SessionStore>,
        hub: EventHub,
        providers: Option<Arc<ProviderConfigStore>>,
    ) -> Self {
        let (tx, rx) = mpsc::channel(COMMAND_BUFFER);
        let actor = ActorState {
            session_id,
            presets,
            store,
            hub,
            providers,
            inbox: VecDeque::new(),
            active: None,
            event_rx: None,
        };
        tokio::spawn(actor.run(rx));
        Self { tx }
    }

    pub(super) fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }

    pub(super) async fn submit(
        &self,
        turn_id: TurnId,
        user_message: Message,
        model: ModelRef,
    ) -> Result<TurnId, SessionRuntimeError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ActorCommand::Submit {
                turn: Box::new(QueuedTurn {
                    turn_id,
                    user_message,
                    model,
                }),
                reply: reply_tx,
            })
            .await
            .map_err(|_| SessionRuntimeError::ActorStopped)?;
        reply_rx
            .await
            .map_err(|_| SessionRuntimeError::ActorStopped)?
    }

    pub(super) async fn stop(&self) -> Result<(), SessionRuntimeError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ActorCommand::Stop { reply: reply_tx })
            .await
            .map_err(|_| SessionRuntimeError::ActorStopped)?;
        reply_rx
            .await
            .map_err(|_| SessionRuntimeError::ActorStopped)?
    }

    pub(super) async fn shutdown(&self) {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .tx
            .send(ActorCommand::Shutdown { reply: reply_tx })
            .await
            .is_ok()
        {
            let _ = reply_rx.await;
        }
    }
}

enum ActorCommand {
    Submit {
        turn: Box<QueuedTurn>,
        reply: oneshot::Sender<Result<TurnId, SessionRuntimeError>>,
    },
    Stop {
        reply: oneshot::Sender<Result<(), SessionRuntimeError>>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

struct QueuedTurn {
    turn_id: TurnId,
    user_message: Message,
    model: ModelRef,
}

struct ActorState {
    session_id: SessionId,
    presets: Arc<PresetRegistry>,
    store: Arc<dyn SessionStore>,
    hub: EventHub,
    providers: Option<Arc<ProviderConfigStore>>,
    inbox: VecDeque<QueuedTurn>,
    active: Option<ActiveRun>,
    event_rx: Option<mpsc::Receiver<AgentEvent>>,
}

impl ActorState {
    async fn run(mut self, mut commands: mpsc::Receiver<ActorCommand>) {
        loop {
            if self.active.is_none()
                && let Some(next) = self.inbox.pop_front()
            {
                if let Err(error) = self.start_turn(next).await {
                    tracing::error!(session_id = %self.session_id, error = %error, "failed to start turn");
                    return;
                }
                continue;
            }

            if self.active.is_some() {
                let mut event_rx = self.event_rx.take();
                let should_exit = tokio::select! {
                    biased;
                    cmd = commands.recv() => {
                        self.event_rx = event_rx;
                        if let Some(command) = cmd {
                            self.handle_command(command).await
                        } else {
                            self.cancel_active_and_drain().await;
                            true
                        }
                    }
                    event = Self::recv_agent_event(event_rx.as_mut()) => {
                        self.event_rx = event_rx;
                        if let Some(agent_event) = event {
                            if let Err(error) = self.handle_agent_event(agent_event).await {
                                tracing::error!(
                                    session_id = %self.session_id,
                                    error = %error,
                                    "failed to persist agent event; aborting active run"
                                );
                                self.cancel_active_and_drain().await;
                                true
                            } else {
                                false
                            }
                        } else {
                            // Channel closed: finish draining the task and commit terminal event.
                            self.event_rx = None;
                            self.finish_active().await.is_err()
                        }
                    }
                };
                if should_exit {
                    return;
                }
            } else {
                match commands.recv().await {
                    Some(command) => {
                        if self.handle_command(command).await {
                            return;
                        }
                    }
                    None => return,
                }
            }
        }
    }

    /// Returns `true` when the actor loop should exit.
    async fn handle_command(&mut self, command: ActorCommand) -> bool {
        match command {
            ActorCommand::Submit { turn, reply } => {
                let result_id = turn.turn_id.clone();
                self.inbox.push_back(*turn);
                let _ = reply.send(Ok(result_id));
                false
            }
            ActorCommand::Stop { reply } => {
                if let Some(active) = &self.active {
                    active.cancel();
                }
                let _ = reply.send(Ok(()));
                false
            }
            ActorCommand::Shutdown { reply } => {
                self.inbox.clear();
                self.cancel_active_and_drain().await;
                let _ = reply.send(());
                true
            }
        }
    }

    async fn start_turn(&mut self, queued: QueuedTurn) -> Result<(), SessionRuntimeError> {
        let record = self
            .store
            .load_session(&self.session_id)
            .await?
            .ok_or_else(|| SessionRuntimeError::NotFound(self.session_id.clone()))?;
        let preset_id = record.summary.preset_id.clone();

        let started = self
            .store
            .append_event(
                &self.session_id,
                SessionEvent::TurnStarted {
                    turn_id: queued.turn_id.clone(),
                    user_message: queued.user_message.clone(),
                },
            )
            .await?;
        self.hub.publish_durable(started);

        let Some(agent) = self.presets.agent_for(&preset_id) else {
            let envelope = self
                .store
                .append_event(
                    &self.session_id,
                    SessionEvent::TurnFailed {
                        turn_id: queued.turn_id,
                        error: format!("preset `{preset_id}` is not available"),
                    },
                )
                .await?;
            self.hub.publish_durable(envelope);
            return Ok(());
        };

        let mut messages = record.messages;
        messages.push(queued.user_message);
        let context_budget = self
            .providers
            .as_deref()
            .and_then(|providers| AppState::resolve_context_budget(providers, &queued.model));
        let (run, rx) = ActiveRun::spawn(
            agent,
            queued.turn_id,
            queued.model,
            messages,
            context_budget,
            None,
        );
        self.active = Some(run);
        self.event_rx = Some(rx);
        Ok(())
    }

    async fn handle_agent_event(&mut self, event: AgentEvent) -> Result<(), SessionRuntimeError> {
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        let turn_id = active.turn_id.clone();

        match event {
            AgentEvent::TextDelta { step, delta } => {
                let stream_index = active.next_stream_index();
                self.hub.publish_delta(StreamDelta {
                    session_id: self.session_id.clone(),
                    turn_id,
                    stream_index,
                    step,
                    kind: StreamDeltaKind::Text(delta),
                });
            }
            AgentEvent::ReasoningDelta { step, delta } => {
                let stream_index = active.next_stream_index();
                self.hub.publish_delta(StreamDelta {
                    session_id: self.session_id.clone(),
                    turn_id,
                    stream_index,
                    step,
                    kind: StreamDeltaKind::Reasoning(delta),
                });
            }
            AgentEvent::ToolCallStarted { step, call } => {
                let envelope = self
                    .store
                    .append_event(
                        &self.session_id,
                        SessionEvent::ToolCallStarted {
                            turn_id,
                            step,
                            call,
                        },
                    )
                    .await?;
                self.hub.publish_durable(envelope);
            }
            AgentEvent::ToolCallFinished {
                step,
                call_id,
                content,
                is_error,
            } => {
                let envelope = self
                    .store
                    .append_event(
                        &self.session_id,
                        SessionEvent::ToolCallFinished {
                            turn_id,
                            step,
                            call_id,
                            content,
                            is_error,
                        },
                    )
                    .await?;
                self.hub.publish_durable(envelope);
            }
            AgentEvent::MessageProduced { message } => {
                let envelope = self
                    .store
                    .append_event(
                        &self.session_id,
                        SessionEvent::MessageAdded { turn_id, message },
                    )
                    .await?;
                self.hub.publish_durable(envelope);
            }
            AgentEvent::ModelUsageRecorded { model, usage, .. } => {
                let envelope = self
                    .store
                    .append_event(
                        &self.session_id,
                        SessionEvent::ModelUsageRecorded {
                            turn_id,
                            model,
                            usage,
                        },
                    )
                    .await?;
                self.hub.publish_durable(envelope);
            }
        }
        Ok(())
    }

    async fn finish_active(&mut self) -> Result<(), SessionRuntimeError> {
        let Some(mut active) = self.active.take() else {
            return Ok(());
        };
        let turn_id = active.turn_id.clone();
        let outcome = active.join().await;
        let terminal_event = match outcome {
            Ok(outcome) => SessionEvent::TurnCompleted { turn_id, outcome },
            Err(AgentError::Cancelled) => SessionEvent::TurnCancelled { turn_id },
            Err(error) => SessionEvent::TurnFailed {
                turn_id,
                error: error.to_string(),
            },
        };
        let envelope = self
            .store
            .append_event(&self.session_id, terminal_event)
            .await?;
        self.hub.publish_durable(envelope);
        Ok(())
    }

    async fn cancel_active_and_drain(&mut self) {
        if let Some(active) = &self.active {
            active.cancel();
        }
        // Drop the receiver so the agent fails fast via AgentEventSender::send.
        self.event_rx = None;
        if let Some(mut active) = self.active.take() {
            let _ = active.join().await;
        }
    }

    async fn recv_agent_event(rx: Option<&mut mpsc::Receiver<AgentEvent>>) -> Option<AgentEvent> {
        match rx {
            Some(rx) => rx.recv().await,
            None => std::future::pending().await,
        }
    }
}
