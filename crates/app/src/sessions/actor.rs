//! Single-session serial actor owning inbox queuing and at most one [`ActiveRun`].

mod compaction;
mod events;
mod handle;

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use harness_core::compaction::{ConversationCompactor, build_effective_messages};
use harness_core::provider::ProviderConfigStore;
use harness_core::{AgentEvent, SessionEvent, SessionId, SessionStore, ToolCall};
use tokio::sync::mpsc;

use self::handle::{ActorCommand, QueuedTurn};
use super::active_run::ActiveRun;
use super::event_hub::EventHub;
use super::runtime::SessionRuntimeError;
use crate::config::CompactionConfig;
use crate::presets::PresetRegistry;
use crate::state::AppState;

pub(super) use self::handle::SessionHandle;

struct ActorState {
    session_id: SessionId,
    presets: Arc<PresetRegistry>,
    store: Arc<dyn SessionStore>,
    hub: EventHub,
    providers: Option<Arc<ProviderConfigStore>>,
    compactor: Option<Arc<dyn ConversationCompactor>>,
    compaction: CompactionConfig,
    inbox: VecDeque<QueuedTurn>,
    active: Option<ActiveRun>,
    event_rx: Option<mpsc::Receiver<AgentEvent>>,
    /// Tool calls produced by the current turn that have no durable tool result yet.
    pending_tool_calls: BTreeMap<String, ToolCall>,
}

impl ActorState {
    /// Runs the actor command/event loop until shutdown, channel closure, or a
    /// missing-session start failure.
    ///
    /// A recoverable `start_turn` failure (for example a transient store error)
    /// is logged and does not stop the actor, so already-accepted inbox turns
    /// and later commands are still processed. Only a missing session exits the
    /// actor cleanly.
    async fn run(mut self, mut commands: mpsc::Receiver<ActorCommand>) {
        loop {
            if self.active.is_none()
                && let Some(next) = self.inbox.pop_front()
            {
                if let Err(error) = self.start_turn(next).await {
                    if matches!(error, SessionRuntimeError::NotFound(_)) {
                        tracing::debug!(
                            session_id = %self.session_id,
                            "session no longer exists; stopping actor"
                        );
                        return;
                    }
                    tracing::error!(
                        session_id = %self.session_id,
                        error = %error,
                        "failed to start queued turn; keeping actor alive"
                    );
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
                            if let Err(error) = self.finish_active().await {
                                tracing::error!(
                                    session_id = %self.session_id,
                                    error = %error,
                                    "failed to persist terminal event; stopping actor"
                                );
                                true
                            } else {
                                false
                            }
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
            ActorCommand::Compact { reply } => {
                let result = if self.active.is_some() {
                    Err(SessionRuntimeError::Busy(self.session_id.clone()))
                } else {
                    self.compact_manual().await
                };
                let _ = reply.send(result);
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

    /// Starts one queued turn.
    ///
    /// Errors before `TurnStarted` is durable (loading the session or appending
    /// the start event) mean the turn never entered session history; the caller
    /// treats `NotFound` as terminal for the actor and other errors as
    /// recoverable. After `TurnStarted`, a missing preset closes the turn with a
    /// durable `TurnFailed` terminal event.
    async fn start_turn(&mut self, queued: QueuedTurn) -> Result<(), SessionRuntimeError> {
        self.pending_tool_calls.clear();
        let record = self
            .store
            .load_session(&self.session_id)
            .await?
            .ok_or_else(|| SessionRuntimeError::NotFound(self.session_id.clone()))?;
        let preset_id = record.summary.preset_id.clone();
        let agent = self.presets.agent_for(&preset_id);

        let auto_plan = if agent.is_some() {
            self.maybe_compact_for_turn(&record, &queued, &preset_id)
                .await
        } else {
            None
        };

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

        let Some(agent) = agent else {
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

        let existing_summary = record.compaction.as_ref().map(|c| c.summary.as_str());
        let existing_cutoff = record
            .compaction
            .as_ref()
            .map_or(0, |c| c.compacted_messages);
        let mut messages =
            build_effective_messages(&record.messages, existing_summary, existing_cutoff);
        if let Some(plan) = auto_plan {
            messages = build_effective_messages(&record.messages, Some(&plan.summary), plan.cutoff);
        }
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

    async fn recv_agent_event(rx: Option<&mut mpsc::Receiver<AgentEvent>>) -> Option<AgentEvent> {
        match rx {
            Some(rx) => rx.recv().await,
            None => std::future::pending().await,
        }
    }
}
