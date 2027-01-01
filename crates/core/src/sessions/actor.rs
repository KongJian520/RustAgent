//! Single-session serial actor owning inbox queuing and at most one [`ActiveRun`].

mod compaction;
mod events;
mod handle;
mod title;

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::{Duration, Instant};

use crate::compaction::{CompactionConfig, ConversationCompactor, build_effective_messages};
use crate::provider::ProviderConfigStore;
use crate::title::TitleGenerator;
use crate::{
    AgentEvent, ApprovalBroker, SessionEvent, SessionId, SessionStatus, SessionStore,
    ToolAuthorizer, ToolCall, ToolContext, TurnId, WorkspacePolicyStore,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use self::handle::{ActorCommand, QueuedTurn};
use super::active_run::ActiveRun;
use super::event_hub::EventHub;
use super::runtime::{SessionRuntimeError, SharedActorRegistry};
use crate::presets::PresetRegistry;

pub(super) use self::handle::{ActorSpawnConfig, EnqueueError, SessionHandle};

struct ActorCleanupGuard {
    session_id: SessionId,
    generation: u64,
    registry: SharedActorRegistry,
}

impl Drop for ActorCleanupGuard {
    fn drop(&mut self) {
        let mut registry = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if registry
            .actors
            .get(&self.session_id)
            .is_some_and(|entry| entry.generation == self.generation)
        {
            registry.actors.remove(&self.session_id);
        }
    }
}

enum IdleCheck {
    Command(ActorCommand),
    Exit,
}

struct ActorState {
    session_id: SessionId,
    generation: u64,
    registry: SharedActorRegistry,
    presets: Arc<PresetRegistry>,
    store: Arc<dyn SessionStore>,
    hub: EventHub,
    providers: Option<Arc<ProviderConfigStore>>,
    workspace_policy: Arc<WorkspacePolicyStore>,
    approval_broker: Option<Arc<ApprovalBroker>>,
    compactor: Option<Arc<dyn ConversationCompactor>>,
    title_generator: Option<Arc<dyn TitleGenerator>>,
    compaction: CompactionConfig,
    turn_timeout: Option<Duration>,
    max_inbox_len: usize,
    compaction_cancel: Arc<StdMutex<Option<CancellationToken>>>,
    inbox: VecDeque<QueuedTurn>,
    active: Option<ActiveRun>,
    event_rx: Option<mpsc::Receiver<AgentEvent>>,
    /// Tool calls produced by the current turn that have no durable tool result yet.
    pending_tool_calls: BTreeMap<String, ToolCall>,
    /// Assistant text streamed for the current step but not yet finalized.
    partial_text: String,
    /// Assistant reasoning streamed for the current step but not yet finalized.
    partial_reasoning: String,
}

impl ActorState {
    /// Runs the actor command/event loop until all active and queued work
    /// drains, shutdown is requested, or the session is deleted.
    ///
    /// Actors are spawned on demand and exit as soon as `active` and `inbox`
    /// are both empty, releasing memory for idle sessions. Exiting synchronizes
    /// under the shared `actors` mutex so no concurrent enqueue can race with
    /// channel closure.
    async fn run(mut self, mut commands: mpsc::Receiver<ActorCommand>) {
        let _cleanup = ActorCleanupGuard {
            session_id: self.session_id.clone(),
            generation: self.generation,
            registry: Arc::clone(&self.registry),
        };
        let mut processed_any = false;

        loop {
            if self.active.is_none()
                && let Some(next) = self.inbox.pop_front()
            {
                let turn_id = next.turn_id.clone();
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
                        "failed to start queued turn; recording failure and keeping actor alive"
                    );
                    self.fail_turn(&turn_id, &format!("failed to start turn: {error}"))
                        .await;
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
                            processed_any = true;
                            self.handle_command(command).await
                        } else {
                            self.cancel_active_and_drain().await;
                            self.fail_queued_turns("runtime shutting down").await;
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
            } else if processed_any {
                match self.try_exit_if_idle(&mut commands) {
                    IdleCheck::Command(command) => {
                        if self.handle_command(command).await {
                            return;
                        }
                    }
                    IdleCheck::Exit => return,
                }
            } else {
                match commands.recv().await {
                    Some(command) => {
                        processed_any = true;
                        if self.handle_command(command).await {
                            return;
                        }
                    }
                    None => return,
                }
            }
        }
    }

    fn try_exit_if_idle(&self, commands: &mut mpsc::Receiver<ActorCommand>) -> IdleCheck {
        let mut registry = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Ok(command) = commands.try_recv() {
            IdleCheck::Command(command)
        } else {
            commands.close();
            if registry
                .actors
                .get(&self.session_id)
                .is_some_and(|entry| entry.generation == self.generation)
            {
                registry.actors.remove(&self.session_id);
            }
            IdleCheck::Exit
        }
    }

    /// Returns `true` when the actor loop should exit.
    async fn handle_command(&mut self, command: ActorCommand) -> bool {
        match command {
            ActorCommand::Submit { turn, reply } => {
                if self.inbox.len() >= self.max_inbox_len {
                    let _ = reply.send(Err(SessionRuntimeError::Busy(self.session_id.clone())));
                    return false;
                }
                let result_id = turn.turn_id.clone();
                self.inbox.push_back(*turn);
                let _ = reply.send(Ok(result_id));
                false
            }
            ActorCommand::Stop { reply } => {
                if let Some(active) = &self.active {
                    active.cancel();
                }
                let withdrawn_turn_ids = self.inbox.drain(..).map(|turn| turn.turn_id).collect();
                let _ = reply.send(Ok(withdrawn_turn_ids));
                false
            }
            ActorCommand::WithdrawQueued { turn_id, reply } => {
                let removed = if let Some(pos) = self
                    .inbox
                    .iter()
                    .position(|queued| queued.turn_id == turn_id)
                {
                    self.inbox.remove(pos);
                    true
                } else {
                    false
                };
                let _ = reply.send(Ok(removed));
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
                self.cancel_active_and_drain().await;
                self.fail_queued_turns("runtime shutting down").await;
                let _ = reply.send(());
                true
            }
        }
    }

    /// Records a durable failure terminal event for a turn that was accepted
    /// but could not start, so callers never lose an accepted turn silently.
    async fn fail_turn(&self, turn_id: &TurnId, reason: &str) {
        match self
            .store
            .append_event(
                &self.session_id,
                SessionEvent::TurnFailed {
                    turn_id: turn_id.clone(),
                    error: reason.to_owned(),
                },
            )
            .await
        {
            Ok(envelope) => self.hub.publish_durable(envelope),
            Err(error) => {
                tracing::error!(
                    session_id = %self.session_id,
                    turn_id = %turn_id,
                    error = %error,
                    "failed to persist TurnFailed for accepted turn"
                );
            }
        }
    }

    /// Records a durable failure terminal event for every queued turn that
    /// will never run because the actor is shutting down.
    async fn fail_queued_turns(&mut self, reason: &str) {
        while let Some(queued) = self.inbox.pop_front() {
            self.fail_turn(&queued.turn_id, reason).await;
        }
    }

    /// Starts one queued turn.
    ///
    /// Errors before `TurnStarted` is durable (loading the session or appending
    /// the start event) mean the turn never entered session history; the caller
    /// treats `NotFound` as terminal for the actor and other errors as
    /// recoverable. After `TurnStarted`, a missing preset closes the turn with a
    /// durable `TurnFailed` terminal event.
    async fn append_and_publish(&self, event: SessionEvent) -> Result<(), SessionRuntimeError> {
        let envelope = self.store.append_event(&self.session_id, event).await?;
        self.hub.publish_durable(envelope);
        Ok(())
    }

    async fn start_turn(&mut self, queued: QueuedTurn) -> Result<(), SessionRuntimeError> {
        self.pending_tool_calls.clear();
        self.partial_text.clear();
        self.partial_reasoning.clear();
        let mut queued = queued;
        // Every durable message for this turn, including its opening user
        // message, is tagged with the owning turn id.
        queued.user_message.turn_id = Some(queued.turn_id.clone());
        let record = self
            .store
            .load_session(&self.session_id)
            .await?
            .ok_or_else(|| SessionRuntimeError::NotFound(self.session_id.clone()))?;
        let preset_id = record.summary.preset_id.clone();
        let agent = self.presets.agent_for_session_turn(
            &preset_id,
            record.summary.system_prompt_override.as_deref(),
            &record.summary.workspace_root,
            Some(&queued.user_message.text()),
        );

        if record.summary.status == SessionStatus::Archived {
            self.append_and_publish(SessionEvent::TurnFailed {
                turn_id: queued.turn_id,
                error: format!("session is archived: {}", self.session_id),
            })
            .await?;
            return Ok(());
        }

        let auto_plan = if agent.is_some() {
            self.maybe_compact_for_turn(&record, &queued, &preset_id)
                .await?
        } else {
            None
        };

        if record.summary.model != queued.model {
            self.append_and_publish(SessionEvent::ModelChanged {
                model: queued.model.clone(),
            })
            .await?;
        }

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

        let messages = Self::build_turn_messages(&record, auto_plan.as_ref(), queued.user_message);
        let context_budget = self
            .providers
            .as_deref()
            .and_then(|providers| providers.resolve_context_budget(&queued.model));
        let tool_context = self.effective_tool_context(&record.summary, &queued.turn_id);
        let tool_authorizer: Option<Arc<dyn ToolAuthorizer>> = self
            .approval_broker
            .as_ref()
            .map(|broker| Arc::clone(broker) as Arc<dyn ToolAuthorizer>);
        let (run, rx) = ActiveRun::spawn(
            agent,
            self.session_id.clone(),
            queued.turn_id,
            queued.model,
            queued.reasoning_effort,
            messages,
            tool_context,
            tool_authorizer,
            context_budget,
            self.turn_timeout.map(|timeout| Instant::now() + timeout),
        );
        self.active = Some(run);
        self.event_rx = Some(rx);
        Ok(())
    }

    fn build_turn_messages(
        record: &crate::SessionRecord,
        auto_plan: Option<&compaction::CompactionPlan>,
        user_message: crate::Message,
    ) -> Vec<crate::Message> {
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
        messages.push(user_message);
        messages
    }

    fn effective_tool_context(
        &self,
        summary: &crate::SessionSummary,
        turn_id: &TurnId,
    ) -> ToolContext {
        let mut allowed_roots = Vec::new();
        if !summary.workspace_root.as_os_str().is_empty() {
            allowed_roots.push(summary.workspace_root.clone());
        }
        for root in &summary.extra_roots {
            if !root.as_os_str().is_empty() && !allowed_roots.contains(root) {
                allowed_roots.push(root.clone());
            }
        }
        match self.workspace_policy.snapshot() {
            Ok(policy) => {
                for root in policy.global_allowed_roots {
                    if !allowed_roots.contains(&root) {
                        allowed_roots.push(root);
                    }
                }
            }
            Err(error) => {
                tracing::warn!(
                    session_id = %self.session_id,
                    %error,
                    "failed to hot-reload workspace policy; skipping global allowlist for this turn"
                );
            }
        }
        let todo_sink: Arc<dyn crate::tools::TodoSink> = Arc::new(SessionTodoSink {
            session_id: self.session_id.clone(),
            turn_id: turn_id.clone(),
            store: Arc::clone(&self.store),
            hub: self.hub.clone(),
            config: crate::agent::todo::TodoConfig::default(),
        });
        ToolContext::with_allowed_roots(summary.workspace_root.clone(), allowed_roots)
            .with_todo_sink(todo_sink)
    }

    async fn recv_agent_event(rx: Option<&mut mpsc::Receiver<AgentEvent>>) -> Option<AgentEvent> {
        match rx {
            Some(rx) => rx.recv().await,
            None => std::future::pending().await,
        }
    }
}

struct SessionTodoSink {
    session_id: SessionId,
    turn_id: TurnId,
    store: Arc<dyn SessionStore>,
    hub: EventHub,
    config: crate::agent::todo::TodoConfig,
}

impl std::fmt::Debug for SessionTodoSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionTodoSink")
            .field("session_id", &self.session_id)
            .field("turn_id", &self.turn_id)
            .finish_non_exhaustive()
    }
}

#[async_trait::async_trait]
impl crate::tools::TodoSink for SessionTodoSink {
    fn turn_id(&self) -> &str {
        self.turn_id.as_str()
    }

    fn config(&self) -> &crate::agent::todo::TodoConfig {
        &self.config
    }

    async fn current_todos(&self) -> Option<crate::agent::todo::TodoList> {
        self.store
            .load_session(&self.session_id)
            .await
            .ok()
            .flatten()
            .map(|record| record.todos)
    }

    async fn update_todos(
        &self,
        items: Vec<crate::agent::todo::TodoItem>,
        expected_revision: Option<u64>,
    ) -> Result<crate::agent::todo::TodoApplyOutcome, String> {
        let record = self
            .store
            .load_session(&self.session_id)
            .await
            .map_err(|err| format!("failed to load session todos: {err}"))?
            .ok_or_else(|| format!("session `{}` not found", self.session_id))?;

        let outcome = record
            .todos
            .validate_and_apply(
                items,
                Some(self.turn_id.as_str().to_owned()),
                expected_revision,
                &self.config,
            )
            .map_err(|err| err.to_string())?;

        if outcome.list.revision != record.todos.revision {
            let envelope = self
                .store
                .append_event(
                    &self.session_id,
                    SessionEvent::TodoUpdated {
                        todos: outcome.list.clone(),
                    },
                )
                .await
                .map_err(|err| format!("failed to persist todo update: {err}"))?;
            self.hub.publish_durable(envelope);
        }

        Ok(outcome)
    }
}
