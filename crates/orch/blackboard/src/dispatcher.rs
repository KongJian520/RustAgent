//! State-driven sequential dispatcher for blackboard projects.
//!
//! The dispatcher is the only writer to the [`Board`]. Workers receive a rendered prompt and
//! return structured JSON; the dispatcher validates and applies it. Scheduling is derived
//! entirely from graph state: bootstrap while the graph is untouched, reason whenever the
//! graph changed since the last reasoning pass, otherwise claim and explore an open intent.

use std::time::{Duration, Instant};

use harness_goal::{ProgressKind, ProgressUpdate};
use harness_protocol::{
    ControlMessage, ControlPriority, ControlSource, ProtocolError, SessionId, now_unix_ms,
};
use tokio::sync::watch;

use crate::parse::{
    BootstrapOutcome, CompletionDraft, ExploreOutcome, ReasonOutcome, RetractDraft,
    parse_bootstrap, parse_explore, parse_reason,
};
use crate::pool::ExplorePool;
use crate::prompts;
use crate::status::{DispatchChoice, announce_dispatch, announce_stop, log_task_finished};
use crate::{
    Board, CompletionVerdict, DispatcherConfig, IntentPlanSpec, OrchestrationError, RunReport,
    StopReason, TaskExecutor, TaskKind, TaskRecord, TaskRequest,
};

const MAX_CONSECUTIVE_TRANSIENT_ERRORS: u32 = 3;

fn task_timeout_secs(config: &DispatcherConfig, kind: TaskKind) -> Option<u64> {
    let raw = match kind {
        TaskKind::Bootstrap => config.bootstrap_timeout_secs,
        TaskKind::Reason => config.reason_timeout_secs,
        TaskKind::Explore => config.explore_timeout_secs,
    };
    raw.filter(|secs| *secs > 0)
}

pub(crate) fn dispatch_timeout(
    config: &DispatcherConfig,
    budget_deadline: Option<Instant>,
    kind: TaskKind,
) -> Option<Duration> {
    let remaining =
        budget_deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
    match (remaining, task_timeout_secs(config, kind)) {
        (Some(rem), Some(task)) => Some(rem.min(Duration::from_secs(task))),
        (Some(rem), None) => Some(rem),
        (None, Some(task)) => Some(Duration::from_secs(task)),
        (None, None) => None,
    }
}

pub(crate) fn conclude_timeout(config: &DispatcherConfig, kind: TaskKind) -> Option<Duration> {
    let raw = match kind {
        TaskKind::Bootstrap => config.bootstrap_conclude_timeout_secs,
        TaskKind::Reason => None,
        TaskKind::Explore => config.explore_conclude_timeout_secs,
    };
    raw.filter(|secs| *secs > 0).map(Duration::from_secs)
}

pub(crate) fn is_transient_provider_error(err: &ProtocolError) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    [
        "http 503",
        "no_healthy_account",
        "all accounts are temporarily unavailable",
        "http 429",
        "rate limit",
        "overloaded",
        "temporarily unavailable",
        "http 502",
        "http 504",
    ]
    .iter()
    .any(|needle| msg.contains(needle))
}

fn transient_backoff(consecutive: u32) -> Duration {
    let secs = match consecutive {
        0 | 1 => 1,
        2 => 2,
        _ => 4,
    };
    Duration::from_secs(secs.min(5))
}

async fn handle_transient_error(consecutive: &mut u32, transient: bool) -> bool {
    if !transient {
        *consecutive = 0;
        return false;
    }
    *consecutive = consecutive.saturating_add(1);
    if *consecutive >= MAX_CONSECUTIVE_TRANSIENT_ERRORS {
        tracing::warn!(
            consecutive_transient_errors = *consecutive,
            "stopping after repeated transient provider errors; open intents preserved for resume"
        );
        return true;
    }
    tokio::time::sleep(transient_backoff(*consecutive)).await;
    false
}

fn live_clues_for(config: &DispatcherConfig) -> Option<watch::Receiver<Vec<String>>> {
    config
        .completion_guard
        .as_ref()
        .and_then(|guard| guard.live_clue_receiver())
}

fn record_goal_event(config: &DispatcherConfig, kind: ProgressKind, evidence: impl Into<String>) {
    let Some(tracker) = &config.goal_tracker else {
        return;
    };
    let update = ProgressUpdate {
        goal_id: tracker.goal().id,
        criterion_id: None,
        kind,
        evidence: evidence.into(),
    };
    tracker.record_progress(&[update], SessionId::new(), None);
}

fn notify_control(
    config: &DispatcherConfig,
    source: ControlSource,
    priority: ControlPriority,
    content: impl Into<String>,
    dedupe_key: &str,
) {
    if let Some(inbox) = &config.inbox {
        inbox.enqueue(
            ControlMessage::new(source, priority, content, now_unix_ms())
                .with_dedupe_key(dedupe_key.to_owned()),
        );
    }
}

fn bridge_live_clues(
    config: &DispatcherConfig,
    receiver: &mut Option<watch::Receiver<Vec<String>>>,
    seen: &mut usize,
) {
    let Some(receiver) = receiver else {
        return;
    };
    if !receiver.has_changed().unwrap_or(false) {
        return;
    }
    let clues = receiver.borrow_and_update().clone();
    for (index, clue) in clues.iter().enumerate().skip(*seen) {
        record_goal_event(
            config,
            ProgressKind::Advanced,
            format!("Live progress clue: {clue}"),
        );
        notify_control(
            config,
            ControlSource::Background,
            ControlPriority::High,
            clue.clone(),
            &format!("blackboard:clue:{index}"),
        );
    }
    *seen = clues.len();
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal dispatcher helper matching TaskRequest fields"
)]
pub(crate) async fn call_executor<E: TaskExecutor + ?Sized>(
    executor: &E,
    project_id: &str,
    kind: TaskKind,
    prompt: String,
    timeout: Option<Duration>,
    conclude_timeout: Option<Duration>,
    provider: Option<&str>,
    live_clues: Option<watch::Receiver<Vec<String>>>,
) -> (Result<String, ProtocolError>, u64) {
    let started = Instant::now();
    let request = TaskRequest {
        project_id: project_id.to_owned(),
        kind,
        prompt,
        timeout,
        conclude_timeout,
        provider: provider.map(str::to_owned),
        live_clues,
    };
    let result = if let Some(limit) = timeout {
        // Give the executor its task budget plus its declared conclude budget and a small
        // grace for scope cleanup/interceptor disposal. The outer guard must never cut a
        // running conclude phase short.
        let guard = limit
            .saturating_add(conclude_timeout.unwrap_or(Duration::ZERO))
            .saturating_add(Duration::from_secs(15));
        match tokio::time::timeout(guard, executor.execute(request)).await {
            Ok(result) => result,
            Err(_) => Err(ProtocolError::Tool {
                tool: "blackboard-dispatcher".into(),
                call_id: None,
                message: format!(
                    "task exceeded its {:.1}s timeout (executor did not return)",
                    limit.as_secs_f64()
                ),
            }),
        }
    } else {
        executor.execute(request).await
    };
    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    (result, elapsed_ms)
}

fn empty_record(kind: TaskKind, intent_id: Option<String>, elapsed_ms: u64) -> TaskRecord {
    TaskRecord {
        kind,
        intent_id,
        ok: false,
        error: None,
        raw_output: None,
        elapsed_ms,
    }
}

fn apply_retracts(
    board: &mut Board,
    retracts: &[RetractDraft],
    superseded_by: Option<&str>,
) -> (usize, Vec<String>) {
    let mut retired = 0usize;
    let mut rejected = Vec::new();
    for draft in retracts {
        match board.retire_fact(&draft.id, &draft.reason, superseded_by.map(str::to_owned)) {
            Ok(true) => {
                retired += 1;
                tracing::info!(
                    project = %board.project_id,
                    fact_id = %draft.id,
                    superseded_by = superseded_by.unwrap_or("-"),
                    reason = %draft.reason,
                    "retired disproven blackboard fact"
                );
            }
            Ok(false) => {}
            Err(err) => rejected.push(err),
        }
    }
    (retired, rejected)
}

fn sync_completion_guard(
    config: &DispatcherConfig,
    board: &mut Board,
) -> Result<(bool, usize), OrchestrationError> {
    let Some(guard) = &config.completion_guard else {
        return Ok((board.completion.is_some(), 0));
    };
    let mut added_facts = 0usize;
    for ext in guard.drain_external_facts() {
        match board.add_fact(ext.description, ext.evidence, vec!["f1".into()], "system") {
            Ok(created) => {
                if !ext.tags.is_empty() {
                    board.tag_fact(&created.id, ext.tags);
                }
                added_facts += 1;
            }
            Err(err) => {
                tracing::warn!(error = %err, "ignored invalid external fact from completion guard");
            }
        }
    }
    if added_facts > 0 {
        record_goal_event(
            config,
            ProgressKind::Advanced,
            format!("{added_facts} externally verified progress fact(s) accepted"),
        );
        notify_control(
            config,
            ControlSource::Background,
            ControlPriority::High,
            format!(
                "Completion guard recorded {added_facts} new externally verified fact(s). Re-read the graph and goal progress."
            ),
            "blackboard:external-progress",
        );
    }
    if board.completion.is_none()
        && let Some(summary) = guard.short_circuit_completion()
    {
        board
            .complete(vec!["f1".into()], summary, "system")
            .map_err(OrchestrationError::Board)?;
        return Ok((true, added_facts));
    }
    Ok((board.completion.is_some(), added_facts))
}

fn extend_budget_deadline(budget_deadline: &mut Option<Instant>, secs: u64) {
    if secs == 0 {
        return;
    }
    let Some(current) = budget_deadline.as_mut() else {
        return;
    };
    if let Some(extended) = current.checked_add(Duration::from_secs(secs)) {
        *current = extended;
    }
}

fn apply_budget_extensions(config: &DispatcherConfig, budget_deadline: &mut Option<Instant>) {
    let Some(guard) = &config.completion_guard else {
        return;
    };
    let units = guard.drain_budget_extensions();
    if let Some(extension_secs) = config.time_budget_extension_secs {
        extend_budget_deadline(budget_deadline, extension_secs.saturating_mul(units));
    }
    extend_budget_deadline(budget_deadline, guard.drain_budget_extension_secs());
}

fn sync_guard_and_extend(
    config: &DispatcherConfig,
    board: &mut Board,
    budget_deadline: &mut Option<Instant>,
) -> Result<(bool, usize), OrchestrationError> {
    let synced = sync_completion_guard(config, board)?;
    apply_budget_extensions(config, budget_deadline);
    Ok(synced)
}

fn initial_budget_deadline(config: &DispatcherConfig, run_started: Instant) -> Option<Instant> {
    config
        .time_budget_secs
        .and_then(|budget| run_started.checked_add(Duration::from_secs(budget)))
}

fn remaining_budget_from(budget_deadline: Option<Instant>) -> Option<Duration> {
    budget_deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()))
}

fn should_fetch_hint(config: &DispatcherConfig, state: &LoopState) -> bool {
    if state.hint_attempted || config.hint_provider.is_none() {
        return false;
    }
    let stagnant = state.consecutive_futile_explores >= config.escalate_after_futile_rounds.max(2);
    let low_budget = match (
        config.time_budget_secs,
        remaining_budget_from(state.deadline),
    ) {
        (Some(initial), Some(remaining)) => remaining <= Duration::from_secs(initial / 3),
        _ => false,
    };
    stagnant || low_budget
}

async fn fetch_hint_once(config: &DispatcherConfig, board: &Board, state: &mut LoopState) {
    if !should_fetch_hint(config, state) {
        return;
    }
    let Some(provider) = &config.hint_provider else {
        return;
    };
    state.hint_attempted = true;
    match provider.fetch_hint(&board.project_id).await {
        Ok(hint) => {
            let available = hint.as_deref().is_some_and(|text| !text.trim().is_empty());
            if let Some(guard) = &config.completion_guard {
                guard.accept_hint(hint);
            }
            if available {
                tracing::info!(
                    project = %board.project_id,
                    "harness fetched the official hint for the challenge"
                );
            } else {
                tracing::info!(
                    project = %board.project_id,
                    "official hint requested by harness but not available"
                );
            }
        }
        Err(err) => tracing::warn!(
            project = %board.project_id,
            error = %err,
            "harness failed to fetch the official hint"
        ),
    }
}

async fn maybe_fetch_hint_and_sync(
    config: &DispatcherConfig,
    board: &mut Board,
    state: &mut LoopState,
) -> Result<bool, OrchestrationError> {
    let within_budget = state.deadline.is_none_or(|dl| Instant::now() < dl);
    if !within_budget || !should_fetch_hint(config, state) {
        return Ok(false);
    }
    fetch_hint_once(config, board, state).await;
    let (completed, hint_added) = sync_guard_and_extend(config, board, &mut state.deadline)?;
    if hint_added > 0 {
        state.fact_since_reason = true;
    }
    Ok(completed)
}

fn try_complete(
    config: &DispatcherConfig,
    board: &mut Board,
    completion: CompletionDraft,
    record: &mut TaskRecord,
) -> Result<bool, OrchestrationError> {
    let (completed, _) = sync_completion_guard(config, board)?;
    if completed {
        record.ok = true;
        return Ok(false);
    }
    if let Some(guard) = &config.completion_guard
        && let CompletionVerdict::Reject(reason) = guard.validate_completion(board)
    {
        let _ = board.add_hint(&reason, "system");
        record_goal_event(
            config,
            ProgressKind::Stalled,
            format!("Completion claim rejected: {reason}"),
        );
        notify_control(
            config,
            ControlSource::Orchestrator,
            ControlPriority::High,
            format!("Completion claim rejected: {reason}"),
            "blackboard:completion-rejected",
        );
        record.error = Some(format!("completion rejected: {reason}"));
        record.ok = true;
        return Ok(true);
    }
    board
        .complete(completion.from, completion.description, &config.worker_name)
        .map_err(OrchestrationError::Board)?;
    record.ok = true;
    Ok(false)
}

async fn execute_bootstrap<E: TaskExecutor + ?Sized>(
    executor: &E,
    config: &DispatcherConfig,
    board: &mut Board,
    budget_deadline: Option<Instant>,
) -> Result<(TaskRecord, bool), OrchestrationError> {
    let kind = TaskKind::Bootstrap;
    let prompt = prompts::bootstrap_prompt(board);
    let (result, elapsed_ms) = call_executor(
        executor,
        &board.project_id,
        kind,
        prompt,
        dispatch_timeout(config, budget_deadline, kind),
        conclude_timeout(config, kind),
        config.bootstrap_provider.as_deref(),
        live_clues_for(config),
    )
    .await;
    let mut record = empty_record(kind, None, elapsed_ms);
    let mut transient = false;
    match result {
        Err(err) => {
            transient = is_transient_provider_error(&err);
            record.error = Some(err.to_string());
        }
        Ok(raw) => {
            record.raw_output = Some(raw.clone());
            match parse_bootstrap(&raw) {
                Ok(BootstrapOutcome::Complete(completion)) => {
                    let _ = try_complete(config, board, completion, &mut record)?;
                }
                Ok(BootstrapOutcome::Fact(fact)) => {
                    let created = board
                        .add_fact(
                            fact.description,
                            fact.evidence,
                            vec!["f1".into()],
                            &config.worker_name,
                        )
                        .map_err(OrchestrationError::Board)?;
                    if !fact.tags.is_empty() {
                        board.tag_fact(&created.id, fact.tags);
                    }
                    record.ok = true;
                }
                Ok(BootstrapOutcome::Noop) => record.ok = true,
                Err(err) => record.error = Some(format!("parse error: {err}")),
            }
        }
    }
    Ok((record, transient))
}

fn is_task_timeout(err: &ProtocolError) -> bool {
    err.to_string().contains("timed out after")
}

#[expect(
    clippy::too_many_lines,
    reason = "reason execution includes timeout retry, parse repair and plan metadata validation"
)]
async fn execute_reason<E: TaskExecutor + ?Sized>(
    executor: &E,
    config: &DispatcherConfig,
    board: &mut Board,
    budget_deadline: Option<Instant>,
    skeptic_mode: bool,
) -> Result<(TaskRecord, bool, bool), OrchestrationError> {
    let kind = TaskKind::Reason;
    let prompt =
        prompts::reason_prompt_with_skeptic(board, config.max_intents_per_reason, skeptic_mode);
    let (mut result, mut elapsed_ms) = call_executor(
        executor,
        &board.project_id,
        kind,
        prompt.clone(),
        dispatch_timeout(config, budget_deadline, kind),
        conclude_timeout(config, kind),
        config.reason_provider.as_deref(),
        None,
    )
    .await;
    if result.as_ref().is_err_and(is_task_timeout) {
        let retry_timeout = dispatch_timeout(config, budget_deadline, kind);
        if retry_timeout.is_some_and(|timeout| timeout >= Duration::from_secs(5)) {
            tracing::warn!("reason timed out; retrying once in a fresh session");
            let (retry_result, retry_elapsed_ms) = call_executor(
                executor,
                &board.project_id,
                kind,
                prompt,
                retry_timeout,
                conclude_timeout(config, kind),
                config.reason_provider.as_deref(),
                None,
            )
            .await;
            result = retry_result;
            elapsed_ms = elapsed_ms.saturating_add(retry_elapsed_ms);
        }
    }
    let mut record = empty_record(kind, None, elapsed_ms);
    let mut re_reason = false;
    let mut transient = false;
    match result {
        Err(err) => {
            transient = is_transient_provider_error(&err);
            record.error = Some(err.to_string());
        }
        Ok(raw) => {
            record.raw_output = Some(raw.clone());
            match parse_reason(&raw) {
                Ok(ReasonOutcome::Complete(completion)) => {
                    let rejected = try_complete(config, board, completion, &mut record)?;
                    re_reason = rejected && board.next_open_intent().is_none();
                }
                Ok(ReasonOutcome::Intents { retract, intents }) => {
                    let (_, mut rejected) = apply_retracts(board, &retract, None);
                    let mut added = 0usize;
                    for draft in intents {
                        if added >= config.max_intents_per_reason {
                            break;
                        }
                        match board.add_intent_with_plan(
                            draft.from,
                            draft.description,
                            &config.worker_name,
                            IntentPlanSpec {
                                lane: draft.lane,
                                after: draft.after,
                                waiting_on: draft.waiting_on,
                                plan_item_id: draft.plan_item_id,
                            },
                        ) {
                            Ok(_) => added += 1,
                            Err(err) if err.contains("duplicate") => {}
                            Err(err) => rejected.push(err),
                        }
                    }
                    if !rejected.is_empty() {
                        record.error = Some(format!("rejected updates: {}", rejected.join("; ")));
                    }
                    record.ok = true;
                }
                Ok(ReasonOutcome::Retract(retract)) => {
                    let (retired, rejected) = apply_retracts(board, &retract, None);
                    if !rejected.is_empty() {
                        record.error = Some(format!("rejected retracts: {}", rejected.join("; ")));
                    }
                    re_reason = retired > 0 && board.next_open_intent().is_none();
                    record.ok = true;
                }
                Ok(ReasonOutcome::ClearWaiting(intent_ids)) => {
                    let mut rejected = Vec::new();
                    for intent_id in intent_ids {
                        if let Err(err) = board.clear_intent_waiting(&intent_id) {
                            rejected.push(err);
                        }
                    }
                    if !rejected.is_empty() {
                        record.error =
                            Some(format!("rejected wait clears: {}", rejected.join("; ")));
                    }
                    record.ok = true;
                }
                Ok(ReasonOutcome::Noop) => record.ok = true,
                Err(err) => record.error = Some(format!("parse error: {err}")),
            }
        }
    }
    Ok((record, re_reason, transient))
}

fn apply_explore_outcome(
    board: &mut Board,
    config: &DispatcherConfig,
    intent_id: &str,
    result: Result<String, ProtocolError>,
    elapsed_ms: u64,
) -> Result<(TaskRecord, bool), OrchestrationError> {
    let mut record = empty_record(TaskKind::Explore, Some(intent_id.to_owned()), elapsed_ms);
    let mut transient = false;
    match result {
        Err(err) if is_transient_provider_error(&err) => {
            transient = true;
            record.error = Some(err.to_string());
            let _ = board
                .release_intent(intent_id, &config.worker_name)
                .map_err(OrchestrationError::Board)?;
            tracing::warn!(
                intent_id,
                error = %err,
                "released intent back to open after transient provider error"
            );
        }
        Err(err) => {
            record.error = Some(err.to_string());
            board
                .abandon_intent(
                    intent_id,
                    &config.worker_name,
                    &format!("worker error: {err}"),
                )
                .map_err(OrchestrationError::Board)?;
        }
        Ok(raw) => {
            record.raw_output = Some(raw.clone());
            match parse_explore(&raw) {
                Ok(ExploreOutcome::Fact { fact, retract }) => {
                    let created = board
                        .conclude_intent(
                            intent_id,
                            &config.worker_name,
                            fact.description,
                            fact.evidence,
                        )
                        .map_err(OrchestrationError::Board)?;
                    if !fact.tags.is_empty() {
                        board.tag_fact(&created.id, fact.tags);
                    }
                    let (_, rejected) = apply_retracts(board, &retract, Some(&created.id));
                    if !rejected.is_empty() {
                        record.error = Some(format!("rejected retracts: {}", rejected.join("; ")));
                    }
                    record.ok = true;
                }
                Ok(ExploreOutcome::Abandon { reason, retract }) => {
                    board
                        .abandon_intent(intent_id, &config.worker_name, &reason)
                        .map_err(OrchestrationError::Board)?;
                    let (_, rejected) = apply_retracts(board, &retract, None);
                    if !rejected.is_empty() {
                        record.error = Some(format!("rejected retracts: {}", rejected.join("; ")));
                    }
                    record.ok = true;
                }
                Err(err) => {
                    record.error = Some(format!("parse error: {err}"));
                    board
                        .abandon_intent(
                            intent_id,
                            &config.worker_name,
                            &format!("unparseable worker output: {err}"),
                        )
                        .map_err(OrchestrationError::Board)?;
                }
            }
        }
    }
    Ok((record, transient))
}

fn has_claimed_intent(board: &Board) -> bool {
    board
        .intents
        .iter()
        .any(|intent| intent.status == crate::IntentStatus::Claimed)
}

fn announce_bootstrap(
    config: &DispatcherConfig,
    board: &Board,
    task_count: usize,
    run_started: Instant,
) {
    announce_dispatch(
        config,
        board,
        &DispatchChoice::Bootstrap,
        task_count,
        run_started,
    );
}

fn announce_reason(
    config: &DispatcherConfig,
    board: &Board,
    task_count: usize,
    run_started: Instant,
) {
    announce_dispatch(
        config,
        board,
        &DispatchChoice::Reason,
        task_count,
        run_started,
    );
}

struct LoopState {
    run_started: Instant,
    deadline: Option<Instant>,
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
        let run_started = Instant::now();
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
            run_started,
            deadline: initial_budget_deadline(config, run_started),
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

async fn step_when_idle<E: TaskExecutor + ?Sized>(
    executor: &E,
    config: &DispatcherConfig,
    board: &mut Board,
    state: &mut LoopState,
    budget_exhausted: bool,
    iterations_exhausted: bool,
) -> Result<IdleStep, OrchestrationError> {
    if budget_exhausted {
        return Ok(IdleStep::Stop(StopReason::TimeBudget));
    }
    if iterations_exhausted {
        return Ok(IdleStep::Stop(StopReason::MaxIterations));
    }
    let released = board.reclaim_expired(now_unix_ms());
    if !released.is_empty() {
        tracing::warn!(?released, "reclaimed expired intent leases");
    }
    let any_claimed = has_claimed_intent(board);
    if !state.bootstrap_attempted && board.intents.is_empty() {
        state.iterations += 1;
        state.bootstrap_attempted = true;
        announce_bootstrap(config, board, state.tasks.len(), state.run_started);
        let (record, transient) =
            execute_bootstrap(executor, config, board, state.deadline).await?;
        let (_, ext_added) = sync_guard_and_extend(config, board, &mut state.deadline)?;
        if ext_added > 0 {
            state.fact_since_reason = true;
        }
        log_task_finished(
            config,
            board,
            &record,
            state.tasks.len() + 1,
            state.run_started,
        );
        state.tasks.push(record);
        if handle_transient_error(&mut state.consecutive_transient_errors, transient).await {
            return Ok(IdleStep::Stop(StopReason::NoProgress));
        }
        return Ok(IdleStep::Continue);
    }
    if (state.last_reason_revision != Some(board.revision) || state.fact_since_reason)
        && !any_claimed
    {
        state.iterations += 1;
        let skeptic_threshold = config.escalate_after_futile_rounds.max(2);
        let skeptic_mode = state.consecutive_futile_explores >= skeptic_threshold;
        announce_reason(config, board, state.tasks.len(), state.run_started);
        let (record, re_reason, transient) =
            execute_reason(executor, config, board, state.deadline, skeptic_mode).await?;
        if skeptic_mode && !transient {
            state.consecutive_futile_explores = 0;
        }
        if !re_reason && !transient {
            state.last_reason_revision = Some(board.revision);
            state.fact_since_reason = false;
        }
        log_task_finished(
            config,
            board,
            &record,
            state.tasks.len() + 1,
            state.run_started,
        );
        state.tasks.push(record);
        if handle_transient_error(&mut state.consecutive_transient_errors, transient).await {
            return Ok(IdleStep::Stop(StopReason::NoProgress));
        }
        return Ok(IdleStep::Continue);
    }
    Ok(IdleStep::ProceedToExplore)
}

/// Runs the blackboard loop against `executor` until completion, stall, or a limit is hit.
///
/// # Errors
///
/// Returns [`OrchestrationError::Board`] if a worker reports an applicability error such as
/// citing a fact id that does not exist on the board.
#[expect(
    clippy::too_many_lines,
    reason = "dispatcher main loop keeps state, budget, guard and progress bridging transitions in order"
)]
pub async fn run<E: TaskExecutor + ?Sized>(
    executor: &E,
    config: &DispatcherConfig,
    board: &mut Board,
) -> Result<RunReport, OrchestrationError> {
    let mut state = LoopState::new(config, board);
    let live_clues = live_clues_for(config);
    let mut clue_observer = live_clues.clone();
    let mut seen_clues = clue_observer
        .as_ref()
        .map_or(0, |receiver| receiver.borrow().len());
    let mut explores = ExplorePool::new(executor, config);

    let stop_reason = loop {
        bridge_live_clues(config, &mut clue_observer, &mut seen_clues);
        let (completed, external_added) =
            sync_guard_and_extend(config, board, &mut state.deadline)?;
        if completed {
            break StopReason::Completed;
        }
        if external_added > 0 {
            state.fact_since_reason = true;
        }
        if maybe_fetch_hint_and_sync(config, board, &mut state).await? {
            break StopReason::Completed;
        }
        let budget_exhausted = state.deadline.is_some_and(|dl| Instant::now() >= dl);
        let iterations_exhausted = state.iterations >= config.max_iterations;
        if explores.is_empty() {
            match step_when_idle(
                executor,
                config,
                board,
                &mut state,
                budget_exhausted,
                iterations_exhausted,
            )
            .await?
            {
                IdleStep::Continue => continue,
                IdleStep::Stop(reason) => break reason,
                IdleStep::ProceedToExplore => {}
            }
        }
        let stale_claims = explores.is_empty() && has_claimed_intent(board);
        if !budget_exhausted && !iterations_exhausted && (!state.fact_since_reason || stale_claims)
        {
            explores.fill(
                board,
                &mut state.iterations,
                state.tasks.len(),
                state.run_started,
                state.deadline,
                live_clues.as_ref(),
            )?;
        }
        let Some((intent_id, result, elapsed_ms)) = explores.next().await else {
            if budget_exhausted {
                break StopReason::TimeBudget;
            }
            if iterations_exhausted {
                break StopReason::MaxIterations;
            }
            break StopReason::NoProgress;
        };
        let facts_before = board.facts.len();
        let (record, transient) =
            apply_explore_outcome(board, config, &intent_id, result, elapsed_ms)?;
        let (_, ext_added) = sync_guard_and_extend(config, board, &mut state.deadline)?;
        let produced_fact = board.facts.len() > facts_before;
        if produced_fact
            && ext_added == 0
            && let Some(fact) = board.facts.last()
        {
            record_goal_event(
                config,
                ProgressKind::Advanced,
                format!("New confirmed board fact {}: {}", fact.id, fact.description),
            );
            notify_control(
                config,
                ControlSource::Background,
                ControlPriority::Normal,
                format!("New confirmed board fact {}: {}", fact.id, fact.description),
                &format!("blackboard:fact:{}", fact.id),
            );
        }
        if produced_fact || ext_added > 0 {
            state.fact_since_reason = true;
        }
        if !transient {
            if produced_fact {
                state.consecutive_futile_explores = 0;
            } else {
                record_goal_event(
                    config,
                    ProgressKind::Stalled,
                    "An exploration attempt produced no new confirmed fact",
                );
                state.consecutive_futile_explores =
                    state.consecutive_futile_explores.saturating_add(1);
            }
            let remaining = remaining_budget_from(state.deadline);
            explores.adapt(produced_fact, &mut state.futile_rounds, remaining);
        }
        log_task_finished(
            config,
            board,
            &record,
            state.tasks.len() + 1,
            state.run_started,
        );
        state.tasks.push(record);
        if handle_transient_error(&mut state.consecutive_transient_errors, transient).await {
            break StopReason::NoProgress;
        }
    };

    announce_stop(
        config,
        board,
        stop_reason,
        state.tasks.len(),
        state.run_started,
    );

    Ok(RunReport {
        board: board.clone(),
        tasks: state.tasks,
        stop_reason,
        elapsed_ms: u64::try_from(state.run_started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn task_timeout_defaults_are_per_kind_and_reason_has_no_conclude() {
        let cfg = DispatcherConfig::default();
        assert_eq!(task_timeout_secs(&cfg, TaskKind::Bootstrap), Some(180));
        assert_eq!(task_timeout_secs(&cfg, TaskKind::Reason), Some(120));
        assert_eq!(task_timeout_secs(&cfg, TaskKind::Explore), Some(420));
        assert_eq!(
            conclude_timeout(&cfg, TaskKind::Bootstrap),
            Some(Duration::from_secs(30))
        );
        assert_eq!(conclude_timeout(&cfg, TaskKind::Reason), None);
        assert_eq!(
            conclude_timeout(&cfg, TaskKind::Explore),
            Some(Duration::from_secs(120))
        );
    }

    #[test]
    fn detects_transient_provider_errors() {
        let err = ProtocolError::Tool {
            tool: "model".into(),
            call_id: None,
            message: "HTTP 503 Service Unavailable: no_healthy_account".into(),
        };
        assert!(is_transient_provider_error(&err));

        let err_429 = ProtocolError::Tool {
            tool: "model".into(),
            call_id: None,
            message: "HTTP 429 rate limit exceeded".into(),
        };
        assert!(is_transient_provider_error(&err_429));

        let permanent = ProtocolError::Tool {
            tool: "model".into(),
            call_id: None,
            message: "invalid schema in tool call".into(),
        };
        assert!(!is_transient_provider_error(&permanent));
    }

    #[derive(Debug)]
    struct ExtensionGuard(std::sync::atomic::AtomicU64);

    impl crate::CompletionGuard for ExtensionGuard {
        fn drain_budget_extensions(&self) -> u64 {
            self.0.swap(0, std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[test]
    fn verified_progress_extends_the_deadline_by_the_configured_amount() {
        let guard = Arc::new(ExtensionGuard(std::sync::atomic::AtomicU64::new(2)));
        let cfg = DispatcherConfig {
            time_budget_secs: Some(900),
            time_budget_extension_secs: Some(900),
            completion_guard: Some(Arc::clone(&guard) as Arc<dyn crate::CompletionGuard>),
            ..DispatcherConfig::default()
        };
        let before = Instant::now() + Duration::from_secs(100);
        let mut deadline = Some(before);
        apply_budget_extensions(&cfg, &mut deadline);
        assert_eq!(
            deadline.expect("deadline").duration_since(before),
            Duration::from_secs(1800)
        );
        let extended = deadline;
        apply_budget_extensions(&cfg, &mut deadline);
        assert_eq!(deadline, extended, "extension units must be drained once");
    }

    #[derive(Debug)]
    struct FixedExtensionGuard(std::sync::atomic::AtomicU64);

    impl crate::CompletionGuard for FixedExtensionGuard {
        fn drain_budget_extension_secs(&self) -> u64 {
            self.0.swap(0, std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[test]
    fn fixed_budget_extension_secs_add_directly_to_the_deadline() {
        let guard = Arc::new(FixedExtensionGuard(std::sync::atomic::AtomicU64::new(300)));
        let cfg = DispatcherConfig {
            time_budget_secs: Some(900),
            time_budget_extension_secs: Some(900),
            completion_guard: Some(Arc::clone(&guard) as Arc<dyn crate::CompletionGuard>),
            ..DispatcherConfig::default()
        };
        let before = Instant::now() + Duration::from_secs(100);
        let mut deadline = Some(before);
        apply_budget_extensions(&cfg, &mut deadline);
        assert_eq!(
            deadline.expect("deadline").duration_since(before),
            Duration::from_secs(300)
        );
        let extended = deadline;
        apply_budget_extensions(&cfg, &mut deadline);
        assert_eq!(
            deadline, extended,
            "fixed extension seconds must be drained once"
        );
    }

    #[derive(Debug, Default)]
    struct HintRecordingGuard {
        hint: std::sync::Mutex<Option<String>>,
        pending_secs: std::sync::atomic::AtomicU64,
    }

    impl crate::CompletionGuard for HintRecordingGuard {
        fn accept_hint(&self, hint: Option<String>) {
            if let Some(text) = hint.filter(|text| !text.trim().is_empty()) {
                *self.hint.lock().expect("hint lock") = Some(text);
                self.pending_secs
                    .store(300, std::sync::atomic::Ordering::SeqCst);
            }
        }

        fn drain_budget_extension_secs(&self) -> u64 {
            self.pending_secs
                .swap(0, std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[derive(Debug, Default)]
    struct CountingHintProvider {
        calls: std::sync::atomic::AtomicUsize,
    }

    impl crate::HintProvider for CountingHintProvider {
        fn fetch_hint(
            &self,
            _project_id: &str,
        ) -> harness_kernel::BoxFuture<'_, Result<Option<String>, ProtocolError>> {
            Box::pin(async move {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(Some("check the configuration endpoint".into()))
            })
        }
    }

    #[tokio::test]
    async fn harness_fetches_hint_once_when_stalled_or_low_on_budget() {
        let guard = Arc::new(HintRecordingGuard::default());
        let provider = Arc::new(CountingHintProvider::default());
        let cfg = DispatcherConfig {
            time_budget_secs: Some(900),
            time_budget_extension_secs: Some(900),
            hint_provider: Some(provider.clone()),
            completion_guard: Some(guard.clone()),
            ..DispatcherConfig::default()
        };
        let mut board = Board::new("tsecbench:demo", "origin", "goal");
        let mut state = LoopState::new(&cfg, &board);

        fetch_hint_once(&cfg, &board, &mut state).await;
        assert_eq!(
            provider.calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a fresh challenge with plenty of budget must not fetch a hint"
        );

        let before = Instant::now() + Duration::from_secs(200);
        state.deadline = Some(before);
        fetch_hint_once(&cfg, &board, &mut state).await;
        assert_eq!(provider.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            guard.hint.lock().expect("hint lock").as_deref(),
            Some("check the configuration endpoint")
        );
        let (completed, _) =
            sync_guard_and_extend(&cfg, &mut board, &mut state.deadline).expect("sync");
        assert!(!completed);
        assert_eq!(
            state.deadline.expect("deadline").duration_since(before),
            Duration::from_secs(300),
            "a successful harness hint extends the deadline by the guard's fixed seconds"
        );

        fetch_hint_once(&cfg, &board, &mut state).await;
        assert_eq!(
            provider.calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the harness must request at most one hint per dispatcher run"
        );
    }

    #[test]
    fn resuming_with_blocked_intent_or_new_hint_triggers_reason() {
        let cfg = DispatcherConfig::default();

        // Case 1: Only blocked open intent exists (waiting_on set) -> must NOT skip Reason.
        let mut blocked_board = Board::new("sess-blocked", "origin", "goal");
        blocked_board
            .add_intent_with_plan(
                vec!["f1".into()],
                "waiting on external job",
                "worker",
                IntentPlanSpec {
                    waiting_on: Some("job:1".into()),
                    ..IntentPlanSpec::default()
                },
            )
            .expect("add blocked intent");
        let blocked_state = LoopState::new(&cfg, &blocked_board);
        assert_eq!(
            blocked_state.last_reason_revision,
            None,
            "blocked open intents are not claimable and must trigger Reason instead of 0-task NoProgress"
        );

        // Case 2: Claimable open intent exists, then user injects a fresh hint -> must wake Reason.
        let mut hinted_board = Board::new("sess-hint", "origin", "goal");
        hinted_board
            .add_intent(vec!["f1".into()], "old direction", "worker")
            .expect("add open intent");
        let before_hint_state = LoopState::new(&cfg, &hinted_board);
        assert_eq!(
            before_hint_state.last_reason_revision,
            Some(hinted_board.revision)
        );
        hinted_board
            .add_hint("没有得到最终flag，继续执行", "user")
            .expect("add user hint");
        let after_hint_state = LoopState::new(&cfg, &hinted_board);
        assert_eq!(
            after_hint_state.last_reason_revision,
            None,
            "a newly injected user hint must wake Reason to replan"
        );
    }
}
