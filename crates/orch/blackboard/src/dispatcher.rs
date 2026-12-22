//! State-driven sequential dispatcher for blackboard projects.
//!
//! The dispatcher is the only writer to the [`Board`]. Workers receive a rendered prompt and
//! return structured JSON; the dispatcher validates and applies it. Scheduling is derived
//! entirely from graph state: bootstrap while the graph is untouched, reason whenever the
//! graph changed since the last reasoning pass, otherwise claim and explore an open intent.

use std::time::{Duration, Instant};

use harness_protocol::{ProtocolError, now_unix_ms};

use crate::parse::{
    BootstrapOutcome, CompletionDraft, ExploreOutcome, ReasonOutcome, RetractDraft,
    parse_bootstrap, parse_explore, parse_reason,
};
use crate::pool::ExplorePool;
use crate::prompts;
use crate::status::{DispatchChoice, announce_dispatch, announce_stop, log_task_finished};
use crate::{
    Board, CompletionVerdict, DispatcherConfig, OrchestrationError, RunReport, StopReason,
    TaskExecutor, TaskKind, TaskRecord, TaskRequest,
};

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

pub(crate) async fn call_executor<E: TaskExecutor + ?Sized>(
    executor: &E,
    project_id: &str,
    kind: TaskKind,
    prompt: String,
    timeout: Option<Duration>,
    conclude_timeout: Option<Duration>,
    provider: Option<&str>,
) -> (Result<String, ProtocolError>, u64) {
    let started = Instant::now();
    let request = TaskRequest {
        project_id: project_id.to_owned(),
        kind,
        prompt,
        timeout,
        conclude_timeout,
        provider: provider.map(str::to_owned),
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
) -> Result<bool, OrchestrationError> {
    let Some(guard) = &config.completion_guard else {
        return Ok(board.completion.is_some());
    };
    for (description, evidence) in guard.drain_external_facts() {
        if let Err(err) = board.add_fact(description, evidence, vec!["f1".into()], "system") {
            tracing::warn!(error = %err, "ignored invalid external fact from completion guard");
        }
    }
    if board.completion.is_none()
        && let Some(summary) = guard.short_circuit_completion()
    {
        board
            .complete(vec!["f1".into()], summary, "system")
            .map_err(OrchestrationError::Board)?;
        return Ok(true);
    }
    Ok(board.completion.is_some())
}

fn apply_budget_extensions(config: &DispatcherConfig, budget_deadline: &mut Option<Instant>) {
    let Some(guard) = &config.completion_guard else {
        return;
    };
    let units = guard.drain_budget_extensions();
    if units == 0 {
        return;
    }
    let Some(extension_secs) = config.time_budget_extension_secs else {
        return;
    };
    let Some(current) = budget_deadline.as_mut() else {
        return;
    };
    let extension = Duration::from_secs(extension_secs.saturating_mul(units));
    if let Some(next) = current.checked_add(extension) {
        *current = next;
    }
}

fn sync_guard_and_extend(
    config: &DispatcherConfig,
    board: &mut Board,
    budget_deadline: &mut Option<Instant>,
) -> Result<bool, OrchestrationError> {
    let completed = sync_completion_guard(config, board)?;
    apply_budget_extensions(config, budget_deadline);
    Ok(completed)
}

fn initial_budget_deadline(config: &DispatcherConfig, run_started: Instant) -> Option<Instant> {
    config
        .time_budget_secs
        .and_then(|budget| run_started.checked_add(Duration::from_secs(budget)))
}

fn remaining_budget_from(budget_deadline: Option<Instant>) -> Option<Duration> {
    budget_deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()))
}

fn try_complete(
    config: &DispatcherConfig,
    board: &mut Board,
    completion: CompletionDraft,
    record: &mut TaskRecord,
) -> Result<bool, OrchestrationError> {
    if sync_completion_guard(config, board)? {
        record.ok = true;
        return Ok(false);
    }
    if let Some(guard) = &config.completion_guard
        && let CompletionVerdict::Reject(reason) = guard.validate_completion(board)
    {
        let _ = board.add_hint(&reason, "system");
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
) -> Result<TaskRecord, OrchestrationError> {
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
    )
    .await;
    let mut record = empty_record(kind, None, elapsed_ms);
    match result {
        Err(err) => record.error = Some(err.to_string()),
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
    Ok(record)
}

fn is_task_timeout(err: &ProtocolError) -> bool {
    err.to_string().contains("timed out after")
}

async fn execute_reason<E: TaskExecutor + ?Sized>(
    executor: &E,
    config: &DispatcherConfig,
    board: &mut Board,
    budget_deadline: Option<Instant>,
    skeptic_mode: bool,
) -> Result<(TaskRecord, bool), OrchestrationError> {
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
            )
            .await;
            result = retry_result;
            elapsed_ms = elapsed_ms.saturating_add(retry_elapsed_ms);
        }
    }
    let mut record = empty_record(kind, None, elapsed_ms);
    let mut re_reason = false;
    match result {
        Err(err) => record.error = Some(err.to_string()),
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
                        match board.add_intent(draft.from, draft.description, &config.worker_name) {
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
                Ok(ReasonOutcome::Noop) => record.ok = true,
                Err(err) => record.error = Some(format!("parse error: {err}")),
            }
        }
    }
    Ok((record, re_reason))
}

fn apply_explore_outcome(
    board: &mut Board,
    config: &DispatcherConfig,
    intent_id: &str,
    result: Result<String, ProtocolError>,
    elapsed_ms: u64,
) -> Result<TaskRecord, OrchestrationError> {
    let mut record = empty_record(TaskKind::Explore, Some(intent_id.to_owned()), elapsed_ms);
    match result {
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
    Ok(record)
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
    let run_started = Instant::now();
    let mut deadline = initial_budget_deadline(config, run_started);
    let mut tasks: Vec<TaskRecord> = Vec::new();
    let resuming = board.revision > 1;
    let mut last_reason_revision: Option<u64> =
        (resuming && board.next_open_intent().is_some()).then_some(board.revision);
    let mut bootstrap_attempted = !config.bootstrap_enabled
        || (resuming
            && (board.facts.len() > 1 || !board.intents.is_empty() || !board.hints.is_empty()));
    let mut iterations = 0usize;
    let mut futile_rounds = 0u32;
    let mut consecutive_futile_explores = 0u32;
    let mut fact_since_reason = false;
    let mut explores = ExplorePool::new(executor, config);

    let stop_reason = loop {
        if sync_guard_and_extend(config, board, &mut deadline)? {
            break StopReason::Completed;
        }
        let budget_exhausted = deadline.is_some_and(|deadline| Instant::now() >= deadline);
        let iterations_exhausted = iterations >= config.max_iterations;
        if explores.is_empty() {
            if budget_exhausted {
                break StopReason::TimeBudget;
            }
            if iterations_exhausted {
                break StopReason::MaxIterations;
            }
            let released = board.reclaim_expired(now_unix_ms());
            if !released.is_empty() {
                tracing::warn!(?released, "reclaimed expired intent leases");
            }
            let any_claimed = has_claimed_intent(board);
            if !bootstrap_attempted && board.intents.is_empty() {
                iterations += 1;
                bootstrap_attempted = true;
                announce_bootstrap(config, board, tasks.len(), run_started);
                let record = execute_bootstrap(executor, config, board, deadline).await?;
                let _ = sync_guard_and_extend(config, board, &mut deadline)?;
                log_task_finished(config, board, &record, tasks.len() + 1, run_started);
                tasks.push(record);
                continue;
            }
            if last_reason_revision != Some(board.revision) && !any_claimed {
                iterations += 1;
                let skeptic_threshold = config.escalate_after_futile_rounds.max(2);
                let skeptic_mode = consecutive_futile_explores >= skeptic_threshold;
                announce_reason(config, board, tasks.len(), run_started);
                let (record, re_reason) =
                    execute_reason(executor, config, board, deadline, skeptic_mode).await?;
                if skeptic_mode {
                    consecutive_futile_explores = 0;
                }
                if !re_reason {
                    last_reason_revision = Some(board.revision);
                }
                fact_since_reason = false;
                log_task_finished(config, board, &record, tasks.len() + 1, run_started);
                tasks.push(record);
                continue;
            }
        }
        let stale_claims = explores.is_empty() && has_claimed_intent(board);
        if !budget_exhausted && !iterations_exhausted && (!fact_since_reason || stale_claims) {
            explores.fill(board, &mut iterations, tasks.len(), run_started, deadline)?;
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
        let record = apply_explore_outcome(board, config, &intent_id, result, elapsed_ms)?;
        let _ = sync_guard_and_extend(config, board, &mut deadline)?;
        let produced_fact = board.facts.len() > facts_before;
        if produced_fact {
            fact_since_reason = true;
            consecutive_futile_explores = 0;
        } else {
            consecutive_futile_explores = consecutive_futile_explores.saturating_add(1);
        }
        let remaining_budget = remaining_budget_from(deadline);
        explores.adapt(produced_fact, &mut futile_rounds, remaining_budget);
        log_task_finished(config, board, &record, tasks.len() + 1, run_started);
        tasks.push(record);
    };

    announce_stop(config, board, stop_reason, tasks.len(), run_started);

    Ok(RunReport {
        board: board.clone(),
        tasks,
        stop_reason,
        elapsed_ms: u64::try_from(run_started.elapsed().as_millis()).unwrap_or(u64::MAX),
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
}
