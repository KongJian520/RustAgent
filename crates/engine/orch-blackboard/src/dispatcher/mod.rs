//! State-driven sequential dispatcher for blackboard projects.
//!
//! The dispatcher is the only writer to the [`Board`]. Workers receive a rendered prompt and
//! return structured JSON; the dispatcher validates and applies it. Scheduling is derived
//! entirely from graph state: bootstrap while the graph is untouched, reason whenever the
//! graph changed since the last reasoning pass, otherwise claim and explore an open intent.

mod budget;
mod tasks;
#[cfg(test)]
mod tests;

use std::time::Duration;

use harness_protocol::{
    now_unix_ms, ControlMessage, ControlPriority, ControlSource, ToolProgressKind,
};
use tokio::sync::watch;

use crate::pool::{ExploreCompletion, ExplorePool};
use crate::status::{announce_dispatch, announce_stop, log_task_finished, DispatchChoice};
use crate::{
    Board, DispatcherConfig, IntentStatus, OrchestrationError, RunReport, StopReason, TaskExecutor,
    TaskRecord,
};

use self::budget::BudgetTracker;

pub(crate) use self::budget::{conclude_timeout, dispatch_timeout};
pub(crate) use self::tasks::call_executor;

const MAX_CONSECUTIVE_TRANSIENT_ERRORS: u32 = 3;

struct LoopState {
    tasks: Vec<TaskRecord>,
    last_reason_revision: Option<u64>,
    bootstrap_attempted: bool,
    iterations: usize,
    futile_rounds: u32,
    consecutive_futile_explores: u32,
    consecutive_transient_errors: u32,
    fact_since_reason: bool,
    hint_attempted: bool,
}

impl LoopState {
    fn new(config: &DispatcherConfig, board: &Board) -> Self {
        let resuming = board.revision > 1;
        let has_claimable = board
            .next_claimable_intent(config.max_in_progress_per_lane)
            .is_some();
        let latest_intent_ms = board
            .intents
            .iter()
            .map(|intent| intent.created_at_ms)
            .max()
            .unwrap_or(i64::MIN);
        let has_unseen_hint = board
            .hints
            .iter()
            .any(|hint| hint.created_at_ms >= latest_intent_ms);
        let last_reason_revision =
            (resuming && has_claimable && !has_unseen_hint).then_some(board.revision);
        let bootstrap_attempted = !config.bootstrap_enabled
            || (resuming
                && (board.facts.len() > 1 || !board.intents.is_empty() || !board.hints.is_empty()));
        Self {
            tasks: Vec::new(),
            last_reason_revision,
            bootstrap_attempted,
            iterations: 0,
            futile_rounds: 0,
            consecutive_futile_explores: 0,
            consecutive_transient_errors: 0,
            fact_since_reason: false,
            hint_attempted: false,
        }
    }
}

enum IdleStep {
    Continue,
    Stop(StopReason),
    ProceedToExplore,
}

struct Dispatcher<'a, E: TaskExecutor + ?Sized> {
    executor: &'a E,
    config: &'a DispatcherConfig,
    board: &'a mut Board,
    budget: BudgetTracker,
    state: LoopState,
    live_clues: Option<watch::Receiver<Vec<String>>>,
    clue_observer: Option<watch::Receiver<Vec<String>>>,
    seen_clues: usize,
}

impl<'a, E: TaskExecutor + ?Sized> Dispatcher<'a, E> {
    fn new(executor: &'a E, config: &'a DispatcherConfig, board: &'a mut Board) -> Self {
        let budget = BudgetTracker::new(config);
        let state = LoopState::new(config, board);
        let live_clues = Self::live_clues_for(config);
        let clue_observer = live_clues.clone();
        let seen_clues = clue_observer
            .as_ref()
            .map_or(0, |receiver| receiver.borrow().len());
        Self {
            executor,
            config,
            board,
            budget,
            state,
            live_clues,
            clue_observer,
            seen_clues,
        }
    }

    async fn run(mut self) -> Result<RunReport, OrchestrationError> {
        let mut explores = ExplorePool::new(self.executor, self.config);

        let stop_reason = loop {
            self.bridge_live_clues();
            let (completed, external_added) = self.sync_guard_and_extend()?;
            if completed {
                break StopReason::Completed;
            }
            if external_added > 0 {
                self.state.fact_since_reason = true;
            }
            if self.maybe_fetch_hint_and_sync().await? {
                break StopReason::Completed;
            }
            let budget_exhausted = self.budget.is_exhausted();
            let iterations_exhausted = self.state.iterations >= self.config.max_iterations;
            if explores.is_empty() {
                match self
                    .step_when_idle(budget_exhausted, iterations_exhausted)
                    .await?
                {
                    IdleStep::Continue => continue,
                    IdleStep::Stop(reason) => break reason,
                    IdleStep::ProceedToExplore => {}
                }
            }
            let stale_claims = explores.is_empty() && self.has_claimed_intent();
            if !budget_exhausted
                && !iterations_exhausted
                && (!self.state.fact_since_reason || stale_claims)
            {
                explores.fill(
                    self.board,
                    &mut self.state.iterations,
                    self.state.tasks.len(),
                    self.budget.run_started(),
                    self.budget.deadline(),
                    self.live_clues.as_ref(),
                )?;
            }
            let Some(completion) = explores.next().await else {
                if budget_exhausted {
                    break StopReason::TimeBudget;
                }
                if iterations_exhausted {
                    break StopReason::MaxIterations;
                }
                break StopReason::NoProgress;
            };
            if self
                .handle_explore_completion(&mut explores, completion)
                .await?
            {
                break StopReason::NoProgress;
            }
        };

        announce_stop(
            self.config,
            self.board,
            stop_reason,
            self.state.tasks.len(),
            self.budget.run_started(),
        );

        Ok(RunReport {
            board: self.board.clone(),
            tasks: self.state.tasks,
            stop_reason,
            elapsed_ms: self.budget.elapsed_ms(),
        })
    }

    async fn step_when_idle(
        &mut self,
        budget_exhausted: bool,
        iterations_exhausted: bool,
    ) -> Result<IdleStep, OrchestrationError> {
        if budget_exhausted {
            return Ok(IdleStep::Stop(StopReason::TimeBudget));
        }
        if iterations_exhausted {
            return Ok(IdleStep::Stop(StopReason::MaxIterations));
        }
        let released = self.board.reclaim_expired(now_unix_ms());
        if !released.is_empty() {
            tracing::warn!(?released, "reclaimed expired intent leases");
        }
        let any_claimed = self.has_claimed_intent();
        if !self.state.bootstrap_attempted && self.board.intents.is_empty() {
            self.state.iterations += 1;
            self.state.bootstrap_attempted = true;
            announce_dispatch(
                self.config,
                self.board,
                &DispatchChoice::Bootstrap,
                self.state.tasks.len(),
                self.budget.run_started(),
            );
            let (record, transient) = self.execute_bootstrap().await?;
            let (_, ext_added) = self.sync_guard_and_extend()?;
            if ext_added > 0 {
                self.state.fact_since_reason = true;
            }
            self.record_task_finished(record);
            if self.handle_transient_error(transient).await {
                return Ok(IdleStep::Stop(StopReason::NoProgress));
            }
            return Ok(IdleStep::Continue);
        }
        if (self.state.last_reason_revision != Some(self.board.revision)
            || self.state.fact_since_reason)
            && !any_claimed
        {
            self.state.iterations += 1;
            let skeptic_threshold = self.config.escalate_after_futile_rounds.max(2);
            let skeptic_mode = self.state.consecutive_futile_explores >= skeptic_threshold;
            announce_dispatch(
                self.config,
                self.board,
                &DispatchChoice::Reason,
                self.state.tasks.len(),
                self.budget.run_started(),
            );
            let (record, re_reason, transient) = self.execute_reason(skeptic_mode).await?;
            if skeptic_mode && !transient {
                self.state.consecutive_futile_explores = 0;
            }
            if !re_reason && !transient {
                self.state.last_reason_revision = Some(self.board.revision);
                self.state.fact_since_reason = false;
            }
            self.record_task_finished(record);
            if self.handle_transient_error(transient).await {
                return Ok(IdleStep::Stop(StopReason::NoProgress));
            }
            return Ok(IdleStep::Continue);
        }
        Ok(IdleStep::ProceedToExplore)
    }

    async fn handle_explore_completion(
        &mut self,
        explores: &mut ExplorePool<'_, E>,
        completion: ExploreCompletion,
    ) -> Result<bool, OrchestrationError> {
        let (intent_id, result, elapsed_ms) = completion;
        let facts_before = self.board.facts.len();
        let (record, transient) = self.apply_explore_outcome(&intent_id, result, elapsed_ms)?;
        let (_, ext_added) = self.sync_guard_and_extend()?;
        let produced_fact = self.board.facts.len() > facts_before;
        if produced_fact
            && ext_added == 0
            && let Some(fact) = self.board.facts.last()
        {
            let fact_id = fact.id.clone();
            let description = fact.description.clone();
            self.record_goal_event(
                ToolProgressKind::Advanced,
                format!("New confirmed board fact {fact_id}: {description}"),
            );
            self.notify_control(
                ControlSource::Background,
                ControlPriority::Normal,
                format!("New confirmed board fact {fact_id}: {description}"),
                &format!("blackboard:fact:{fact_id}"),
            );
        }
        if produced_fact || ext_added > 0 {
            self.state.fact_since_reason = true;
        }
        if !transient {
            if produced_fact {
                self.state.consecutive_futile_explores = 0;
            } else {
                self.record_goal_event(
                    ToolProgressKind::Stalled,
                    "An exploration attempt produced no new confirmed fact",
                );
                self.state.consecutive_futile_explores =
                    self.state.consecutive_futile_explores.saturating_add(1);
            }
            let remaining = self.budget.remaining();
            explores.adapt(produced_fact, &mut self.state.futile_rounds, remaining);
        }
        self.record_task_finished(record);
        Ok(self.handle_transient_error(transient).await)
    }

    fn record_task_finished(&mut self, record: TaskRecord) {
        log_task_finished(
            self.config,
            self.board,
            &record,
            self.state.tasks.len() + 1,
            self.budget.run_started(),
        );
        self.state.tasks.push(record);
    }

    fn sync_completion_guard(&mut self) -> Result<(bool, usize), OrchestrationError> {
        let Some(guard) = &self.config.completion_guard else {
            return Ok((self.board.completion.is_some(), 0));
        };
        let mut added_facts = 0usize;
        for ext in guard.drain_external_facts() {
            match self
                .board
                .add_fact(ext.description, ext.evidence, vec!["f1".into()], "system")
            {
                Ok(created) => {
                    if !ext.tags.is_empty() {
                        self.board.tag_fact(&created.id, ext.tags);
                    }
                    added_facts += 1;
                }
                Err(err) => {
                    tracing::warn!(error = %err, "ignored invalid external fact from completion guard");
                }
            }
        }
        if added_facts > 0 {
            self.record_goal_event(
                ToolProgressKind::Advanced,
                format!("{added_facts} externally verified progress fact(s) accepted"),
            );
            self.notify_control(
                ControlSource::Background,
                ControlPriority::High,
                format!(
                    "Completion guard recorded {added_facts} new externally verified fact(s). Re-read the graph and goal progress."
                ),
                "blackboard:external-progress",
            );
        }
        if self.board.completion.is_none()
            && let Some(summary) = guard.short_circuit_completion()
        {
            self.board
                .complete(vec!["f1".into()], summary, "system")
                .map_err(OrchestrationError::Board)?;
            return Ok((true, added_facts));
        }
        Ok((self.board.completion.is_some(), added_facts))
    }

    fn sync_guard_and_extend(&mut self) -> Result<(bool, usize), OrchestrationError> {
        let synced = self.sync_completion_guard()?;
        self.budget.apply_extensions(self.config);
        Ok(synced)
    }

    async fn maybe_fetch_hint_and_sync(&mut self) -> Result<bool, OrchestrationError> {
        if !self.budget.within_budget() || !self.should_fetch_hint() {
            return Ok(false);
        }
        self.fetch_hint_once().await;
        let (completed, hint_added) = self.sync_guard_and_extend()?;
        if hint_added > 0 {
            self.state.fact_since_reason = true;
        }
        Ok(completed)
    }

    async fn fetch_hint_once(&mut self) {
        if !self.should_fetch_hint() {
            return;
        }
        let Some(provider) = &self.config.hint_provider else {
            return;
        };
        self.state.hint_attempted = true;
        match provider.fetch_hint(&self.board.project_id).await {
            Ok(hint) => {
                let available = hint.as_deref().is_some_and(|text| !text.trim().is_empty());
                if let Some(guard) = &self.config.completion_guard {
                    guard.accept_hint(hint);
                }
                if available {
                    tracing::info!(
                        project = %self.board.project_id,
                        "harness fetched the official hint for the challenge"
                    );
                } else {
                    tracing::info!(
                        project = %self.board.project_id,
                        "official hint requested by harness but not available"
                    );
                }
            }
            Err(err) => tracing::warn!(
                project = %self.board.project_id,
                error = %err,
                "harness failed to fetch the official hint"
            ),
        }
    }

    fn should_fetch_hint(&self) -> bool {
        if self.state.hint_attempted || self.config.hint_provider.is_none() {
            return false;
        }
        let stagnant = self.state.consecutive_futile_explores
            >= self.config.escalate_after_futile_rounds.max(2);
        let low_budget = match (self.config.time_budget_secs, self.budget.remaining()) {
            (Some(initial), Some(remaining)) => remaining <= Duration::from_secs(initial / 3),
            _ => false,
        };
        stagnant || low_budget
    }

    fn bridge_live_clues(&mut self) {
        let Some(receiver) = self.clue_observer.as_mut() else {
            return;
        };
        if !receiver.has_changed().unwrap_or(false) {
            return;
        }
        let clues = receiver.borrow_and_update().clone();
        let start = self.seen_clues;
        self.seen_clues = clues.len();
        for (index, clue) in clues.iter().enumerate().skip(start) {
            self.record_goal_event(
                ToolProgressKind::Advanced,
                format!("Live progress clue: {clue}"),
            );
            self.notify_control(
                ControlSource::Background,
                ControlPriority::High,
                clue.clone(),
                &format!("blackboard:clue:{index}"),
            );
        }
    }

    fn record_goal_event(&self, kind: ToolProgressKind, evidence: impl Into<String>) {
        if let Some(tracker) = &self.config.goal_tracker {
            tracker.record_progress_event(kind, evidence.into());
        }
    }

    fn notify_control(
        &self,
        source: ControlSource,
        priority: ControlPriority,
        content: impl Into<String>,
        dedupe_key: &str,
    ) {
        if let Some(inbox) = &self.config.inbox {
            inbox.enqueue(
                ControlMessage::new(source, priority, content, now_unix_ms())
                    .with_dedupe_key(dedupe_key.to_owned()),
            );
        }
    }

    async fn handle_transient_error(&mut self, transient: bool) -> bool {
        if !transient {
            self.state.consecutive_transient_errors = 0;
            return false;
        }
        self.state.consecutive_transient_errors =
            self.state.consecutive_transient_errors.saturating_add(1);
        if self.state.consecutive_transient_errors >= MAX_CONSECUTIVE_TRANSIENT_ERRORS {
            tracing::warn!(
                consecutive_transient_errors = self.state.consecutive_transient_errors,
                "stopping after repeated transient provider errors; open intents preserved for resume"
            );
            return true;
        }
        tokio::time::sleep(Self::transient_backoff(
            self.state.consecutive_transient_errors,
        ))
        .await;
        false
    }

    fn transient_backoff(consecutive: u32) -> Duration {
        let secs = match consecutive {
            0 | 1 => 1,
            2 => 2,
            _ => 4,
        };
        Duration::from_secs(secs.min(5))
    }

    fn has_claimed_intent(&self) -> bool {
        self.board
            .intents
            .iter()
            .any(|intent| intent.status == IntentStatus::Claimed)
    }

    fn live_clues_for(config: &DispatcherConfig) -> Option<watch::Receiver<Vec<String>>> {
        config
            .completion_guard
            .as_ref()
            .and_then(|guard| guard.live_clue_receiver())
    }
}

/// Runs the blackboard loop against `executor` until completion, stall, or a limit is hit.
///
/// # Errors
///
/// Returns [`OrchestrationError::Board`] if a worker reports an applicability error such as
/// citing a fact id that does not exist on the board.
pub async fn run<E: TaskExecutor + ?Sized>(
    executor: &E,
    config: &DispatcherConfig,
    board: &mut Board,
) -> Result<RunReport, OrchestrationError> {
    Dispatcher::new(executor, config, board).run().await
}
