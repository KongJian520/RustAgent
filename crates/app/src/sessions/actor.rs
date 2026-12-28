//! Single-session serial actor owning inbox queuing and at most one [`ActiveRun`].

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use harness_core::agent::compute_usable_input_budget;
use harness_core::compaction::{
    build_effective_messages, choose_compaction_cutoff, estimate_messages_tokens,
};
use harness_core::provider::ProviderConfigStore;
use harness_core::{
    AgentError, AgentEvent, ContentPart, Message, ModelOptions, ModelRef, PresetId, Role,
    SessionEvent, SessionId, SessionRecord, SessionStore, StreamDelta, StreamDeltaKind, ToolCall,
    TurnId,
};
use tokio::sync::{mpsc, oneshot};

use super::active_run::ActiveRun;
use super::event_hub::EventHub;
use super::runtime::{CompactionOutcome, SessionRuntimeError};
use crate::config::CompactionConfig;
use crate::presets::PresetRegistry;
use crate::state::AppState;
use harness_core::compaction::ConversationCompactor;

const COMMAND_BUFFER: usize = 64;
const SYNTHETIC_TOOL_RESULT_CONTENT: &str =
    "Tool execution did not complete because the turn was cancelled or failed.";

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
        compactor: Option<Arc<dyn ConversationCompactor>>,
        compaction: CompactionConfig,
    ) -> Self {
        let (tx, rx) = mpsc::channel(COMMAND_BUFFER);
        let actor = ActorState {
            session_id,
            presets,
            store,
            hub,
            providers,
            compactor,
            compaction,
            inbox: VecDeque::new(),
            active: None,
            event_rx: None,
            pending_tool_calls: BTreeMap::new(),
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

    pub(super) async fn compact(&self) -> Result<CompactionOutcome, SessionRuntimeError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ActorCommand::Compact { reply: reply_tx })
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
    Compact {
        reply: oneshot::Sender<Result<CompactionOutcome, SessionRuntimeError>>,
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

    /// Runs automatic compaction before a turn when the effective estimate
    /// exceeds the configured threshold. Failures are logged and swallowed so
    /// they never fail the turn.
    async fn maybe_compact_for_turn(
        &self,
        record: &SessionRecord,
        queued: &QueuedTurn,
        preset_id: &PresetId,
    ) -> Option<CompactionPlan> {
        if !self.compaction.enabled {
            return None;
        }
        let compactor = self.compactor.clone()?;
        let budget = self
            .providers
            .as_deref()
            .and_then(|providers| AppState::resolve_context_budget(providers, &queued.model))?;
        let existing_cutoff = record
            .compaction
            .as_ref()
            .map_or(0, |c| c.compacted_messages);
        choose_compaction_cutoff(
            &record.messages,
            existing_cutoff,
            self.compaction.keep_recent_turns,
        )?;
        let existing_summary = record.compaction.as_ref().map(|c| c.summary.as_str());
        let mut effective =
            build_effective_messages(&record.messages, existing_summary, existing_cutoff);
        effective.push(queued.user_message.clone());
        let fixed_tokens = self.presets.fixed_context_tokens(preset_id).unwrap_or(0);
        let estimated_tokens = estimate_messages_tokens(&effective).saturating_add(fixed_tokens);
        let usable_input_budget = compute_usable_input_budget(&budget, &ModelOptions::default());
        if u128::from(estimated_tokens).saturating_mul(100)
            <= u128::from(usable_input_budget)
                .saturating_mul(u128::from(self.compaction.threshold_percent))
        {
            return None;
        }
        let max_output_tokens = budget
            .max_output_tokens
            .and_then(|tokens| u32::try_from(tokens).ok());
        let plan = match perform_compaction(
            &compactor,
            record,
            &queued.model,
            self.compaction.keep_recent_turns,
            max_output_tokens,
        )
        .await
        {
            Ok(plan) => plan,
            Err(error) => {
                tracing::warn!(
                    session_id = %self.session_id,
                    error = %error,
                    "automatic compaction failed; continuing without compaction"
                );
                return None;
            }
        };
        if let Err(error) = self.publish_compaction(&plan).await {
            tracing::warn!(
                session_id = %self.session_id,
                error = %error,
                "failed to persist automatic compaction; continuing without compaction"
            );
            return None;
        }
        Some(plan)
    }

    async fn compact_manual(&self) -> Result<CompactionOutcome, SessionRuntimeError> {
        let Some(compactor) = self.compactor.clone() else {
            return Err(SessionRuntimeError::CompactionUnavailable);
        };
        let record = self
            .store
            .load_session(&self.session_id)
            .await?
            .ok_or_else(|| SessionRuntimeError::NotFound(self.session_id.clone()))?;
        let model = record.summary.model.clone();
        let max_output_tokens = compaction_max_output_tokens(self.providers.as_deref(), &model);
        let plan = perform_compaction(
            &compactor,
            &record,
            &model,
            self.compaction.keep_recent_turns,
            max_output_tokens,
        )
        .await?;
        self.publish_compaction(&plan).await?;
        Ok(CompactionOutcome {
            session_id: self.session_id.clone(),
            summary: plan.summary,
            compacted_messages: plan.cutoff,
            tokens_before: plan.tokens_before,
            tokens_after: plan.tokens_after,
        })
    }

    async fn publish_compaction(&self, plan: &CompactionPlan) -> Result<(), SessionRuntimeError> {
        let envelope = self
            .store
            .append_event(
                &self.session_id,
                SessionEvent::ContextCompacted {
                    summary: plan.summary.clone(),
                    compacted_messages: plan.cutoff,
                    tokens_before: plan.tokens_before,
                    tokens_after: plan.tokens_after,
                },
            )
            .await?;
        self.hub.publish_durable(envelope);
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
                        SessionEvent::MessageAdded {
                            turn_id,
                            message: message.clone(),
                        },
                    )
                    .await?;
                self.hub.publish_durable(envelope);
                self.track_tool_calls(&message);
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
        let completed = outcome.is_ok();
        let terminal_event = match outcome {
            Ok(outcome) => SessionEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                outcome,
            },
            Err(AgentError::Cancelled) => SessionEvent::TurnCancelled {
                turn_id: turn_id.clone(),
            },
            Err(error) => SessionEvent::TurnFailed {
                turn_id: turn_id.clone(),
                error: error.to_string(),
            },
        };
        if !self.pending_tool_calls.is_empty() {
            if completed {
                tracing::warn!(
                    session_id = %self.session_id,
                    turn_id = %turn_id,
                    pending = self.pending_tool_calls.len(),
                    "turn completed with unresolved tool calls; synthesizing error results"
                );
            }
            self.repair_pending_tool_calls(&turn_id).await;
        }
        let envelope = self
            .store
            .append_event(&self.session_id, terminal_event)
            .await?;
        self.hub.publish_durable(envelope);
        Ok(())
    }

    /// Tracks durable assistant tool calls and removes them as matching tool
    /// results are persisted, so incomplete groups can be repaired before a
    /// non-completed turn ends.
    fn track_tool_calls(&mut self, message: &Message) {
        for part in &message.parts {
            match part {
                ContentPart::ToolCall(call) if message.role == Role::Assistant => {
                    self.pending_tool_calls
                        .insert(call.call_id.clone(), call.clone());
                }
                ContentPart::ToolResult { call_id, .. } => {
                    self.pending_tool_calls.remove(call_id);
                }
                _ => {}
            }
        }
    }

    /// Persists synthetic error tool results for every tool call still pending
    /// in the closing turn. Persistence failures are logged so the terminal
    /// event can still be attempted and the actor never panics here.
    async fn repair_pending_tool_calls(&mut self, turn_id: &TurnId) {
        let pending = std::mem::take(&mut self.pending_tool_calls);
        for (call_id, call) in pending {
            let message = Message::tool_result(&call, SYNTHETIC_TOOL_RESULT_CONTENT, true);
            let result = self
                .store
                .append_event(
                    &self.session_id,
                    SessionEvent::MessageAdded {
                        turn_id: turn_id.clone(),
                        message,
                    },
                )
                .await;
            match result {
                Ok(envelope) => self.hub.publish_durable(envelope),
                Err(error) => {
                    tracing::error!(
                        session_id = %self.session_id,
                        turn_id = %turn_id,
                        call_id = %call_id,
                        error = %error,
                        "failed to persist synthetic tool result for incomplete tool call"
                    );
                }
            }
        }
    }

    async fn cancel_active_and_drain(&mut self) {
        if let Some(active) = &self.active {
            active.cancel();
        }
        // Drop the receiver so the agent fails fast via AgentEventSender::send.
        self.event_rx = None;
        if let Err(error) = self.finish_active().await {
            tracing::error!(
                session_id = %self.session_id,
                error = %error,
                "failed to persist terminal event while cancelling active turn"
            );
        }
    }

    async fn recv_agent_event(rx: Option<&mut mpsc::Receiver<AgentEvent>>) -> Option<AgentEvent> {
        match rx {
            Some(rx) => rx.recv().await,
            None => std::future::pending().await,
        }
    }
}

struct CompactionPlan {
    cutoff: usize,
    summary: String,
    tokens_before: u64,
    tokens_after: u64,
}

async fn perform_compaction(
    compactor: &Arc<dyn ConversationCompactor>,
    record: &SessionRecord,
    model: &ModelRef,
    keep_recent_turns: usize,
    max_output_tokens: Option<u32>,
) -> Result<CompactionPlan, SessionRuntimeError> {
    let existing_summary = record.compaction.as_ref().map(|c| c.summary.as_str());
    let existing_cutoff = record
        .compaction
        .as_ref()
        .map_or(0, |c| c.compacted_messages);
    let cutoff = choose_compaction_cutoff(&record.messages, existing_cutoff, keep_recent_turns)
        .ok_or_else(|| SessionRuntimeError::NothingToCompact(record.summary.id.clone()))?;
    let effective_before =
        build_effective_messages(&record.messages, existing_summary, existing_cutoff);
    let tokens_before = estimate_messages_tokens(&effective_before);
    let summary = compactor
        .compact(
            model.clone(),
            existing_summary,
            &record.messages[existing_cutoff..cutoff],
            max_output_tokens,
        )
        .await?;
    let summary = summary.trim().to_owned();
    if summary.is_empty() {
        return Err(SessionRuntimeError::Compaction(AgentError::InvalidStream(
            "compaction produced an empty summary".to_owned(),
        )));
    }
    let effective_after = build_effective_messages(&record.messages, Some(&summary), cutoff);
    let tokens_after = estimate_messages_tokens(&effective_after);
    Ok(CompactionPlan {
        cutoff,
        summary,
        tokens_before,
        tokens_after,
    })
}

fn compaction_max_output_tokens(
    providers: Option<&ProviderConfigStore>,
    model: &ModelRef,
) -> Option<u32> {
    let budget = AppState::resolve_context_budget(providers?, model)?;
    budget
        .max_output_tokens
        .and_then(|tokens| u32::try_from(tokens).ok())
}
