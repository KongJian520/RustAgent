//! State-driven sequential dispatcher for blackboard projects.
//!
//! The dispatcher is the only writer to the [`Board`]. Workers receive a rendered prompt and
//! return structured JSON; the dispatcher validates and applies it. Scheduling is derived
//! entirely from graph state: bootstrap while the graph is untouched, reason whenever the
//! graph changed since the last reasoning pass, otherwise claim and explore an open intent.

use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use futures_util::stream::{FuturesUnordered, StreamExt};
use harness_protocol::{
    Board, DispatcherConfig, OrchestrationError, ProtocolError, RunReport, StopReason,
    TaskExecutor, TaskKind, TaskRecord, TaskRequest, now_unix_ms,
};
use serde::Serialize;

use crate::parse::{
    BootstrapOutcome, ExploreOutcome, ReasonOutcome, parse_bootstrap, parse_explore, parse_reason,
};
use crate::prompts;

enum Choice {
    Bootstrap,
    Reason,
    Explore(String),
}

fn dispatch_timeout(config: &DispatcherConfig, run_started: Instant) -> Option<Duration> {
    let remaining = config
        .time_budget_secs
        .map(|budget| Duration::from_secs(budget).saturating_sub(run_started.elapsed()));
    match (remaining, config.task_time_budget_secs) {
        (Some(rem), Some(task)) => Some(rem.min(Duration::from_secs(task))),
        (Some(rem), None) => Some(rem),
        (None, Some(task)) => Some(Duration::from_secs(task)),
        (None, None) => None,
    }
}

async fn call_executor<E: TaskExecutor + ?Sized>(
    executor: &E,
    project_id: &str,
    kind: TaskKind,
    prompt: String,
    timeout: Option<Duration>,
    provider: Option<&str>,
) -> (Result<String, ProtocolError>, u64) {
    let started = Instant::now();
    let request = TaskRequest {
        project_id: project_id.to_owned(),
        kind,
        prompt,
        timeout,
        provider: provider.map(str::to_owned),
    };
    let result = if let Some(limit) = timeout {
        // Safety net: give the executor ample grace past its own deadline because a
        // RunnerTaskExecutor may run an additional same-session conclude turn (up to 45s)
        // after the task timeout. Cutting that future short would skip scope disposal and
        // leak its temporary interceptors into the shared registry.
        match tokio::time::timeout(
            limit.saturating_add(Duration::from_secs(60)),
            executor.execute(request),
        )
        .await
        {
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

#[derive(Serialize)]
struct StatusSnapshot<'a> {
    project_id: &'a str,
    state: &'a str,
    task_kind: Option<TaskKind>,
    intent_id: Option<&'a str>,
    tasks_done: usize,
    facts: usize,
    intents: usize,
    hints: usize,
    completed: bool,
    elapsed_ms: u64,
    updated_at_ms: i64,
}

fn write_status(
    config: &DispatcherConfig,
    board: &Board,
    state: &str,
    task_kind: Option<TaskKind>,
    intent_id: Option<&str>,
    tasks_done: usize,
    started: Instant,
) {
    let Some(path) = &config.status_file else {
        return;
    };
    let snapshot = StatusSnapshot {
        project_id: &board.project_id,
        state,
        task_kind,
        intent_id,
        tasks_done,
        facts: board.facts.len(),
        intents: board.intents.len(),
        hints: board.hints.len(),
        completed: board.completion.is_some(),
        elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        updated_at_ms: now_unix_ms(),
    };
    let Ok(bytes) = serde_json::to_vec_pretty(&snapshot) else {
        return;
    };
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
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

async fn execute_bootstrap<E: TaskExecutor + ?Sized>(
    executor: &E,
    config: &DispatcherConfig,
    board: &mut Board,
    run_started: Instant,
) -> Result<TaskRecord, OrchestrationError> {
    let kind = TaskKind::Bootstrap;
    let prompt = prompts::bootstrap_prompt(board);
    let (result, elapsed_ms) = call_executor(
        executor,
        &board.project_id,
        kind,
        prompt,
        dispatch_timeout(config, run_started),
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
                    board
                        .complete(completion.from, completion.description, &config.worker_name)
                        .map_err(OrchestrationError::Board)?;
                    record.ok = true;
                }
                Ok(BootstrapOutcome::Fact(fact)) => {
                    board
                        .add_fact(
                            fact.description,
                            fact.evidence,
                            vec!["f1".into()],
                            &config.worker_name,
                        )
                        .map_err(OrchestrationError::Board)?;
                    record.ok = true;
                }
                Ok(BootstrapOutcome::Noop) => record.ok = true,
                Err(err) => record.error = Some(format!("parse error: {err}")),
            }
        }
    }
    Ok(record)
}

async fn execute_reason<E: TaskExecutor + ?Sized>(
    executor: &E,
    config: &DispatcherConfig,
    board: &mut Board,
    run_started: Instant,
) -> Result<TaskRecord, OrchestrationError> {
    let kind = TaskKind::Reason;
    let prompt = prompts::reason_prompt(board, config.max_intents_per_reason);
    let (result, elapsed_ms) = call_executor(
        executor,
        &board.project_id,
        kind,
        prompt,
        dispatch_timeout(config, run_started),
        config.reason_provider.as_deref(),
    )
    .await;
    let mut record = empty_record(kind, None, elapsed_ms);
    match result {
        Err(err) => record.error = Some(err.to_string()),
        Ok(raw) => {
            record.raw_output = Some(raw.clone());
            match parse_reason(&raw) {
                Ok(ReasonOutcome::Complete(completion)) => {
                    board
                        .complete(completion.from, completion.description, &config.worker_name)
                        .map_err(OrchestrationError::Board)?;
                    record.ok = true;
                }
                Ok(ReasonOutcome::Intents(drafts)) => {
                    let mut added = 0usize;
                    let mut rejected = Vec::new();
                    for draft in drafts {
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
                        record.error = Some(format!("rejected intents: {}", rejected.join("; ")));
                    }
                    record.ok = true;
                }
                Ok(ReasonOutcome::Noop) => record.ok = true,
                Err(err) => record.error = Some(format!("parse error: {err}")),
            }
        }
    }
    Ok(record)
}

type ExploreCompletion = (String, Result<String, ProtocolError>, u64);
type ExploreFuture<'a> = Pin<Box<dyn Future<Output = ExploreCompletion> + Send + 'a>>;

fn claim_next_explore(
    board: &mut Board,
    config: &DispatcherConfig,
) -> Result<Option<(String, String)>, OrchestrationError> {
    let Some(intent_id) = board.next_open_intent().map(|intent| intent.id.clone()) else {
        return Ok(None);
    };
    let claimed = board
        .claim_intent(
            &intent_id,
            &config.worker_name,
            now_unix_ms(),
            config.intent_lease_ms,
        )
        .map_err(OrchestrationError::Board)?;
    let prompt = prompts::explore_prompt(board, &claimed.id, &claimed.from, &claimed.description);
    Ok(Some((intent_id, prompt)))
}

fn dispatch_explore<'a, E: TaskExecutor + ?Sized>(
    executor: &'a E,
    config: &'a DispatcherConfig,
    project_id: &str,
    intent_id: String,
    prompt: String,
    timeout: Option<Duration>,
) -> ExploreFuture<'a> {
    let project_id = project_id.to_owned();
    let provider = config.explore_provider.clone();
    Box::pin(async move {
        let (result, elapsed_ms) = call_executor(
            executor,
            &project_id,
            TaskKind::Explore,
            prompt,
            timeout,
            provider.as_deref(),
        )
        .await;
        (intent_id, result, elapsed_ms)
    })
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
                Ok(ExploreOutcome::Fact(fact)) => {
                    board
                        .conclude_intent(
                            intent_id,
                            &config.worker_name,
                            fact.description,
                            fact.evidence,
                        )
                        .map_err(OrchestrationError::Board)?;
                    record.ok = true;
                }
                Ok(ExploreOutcome::Abandon { reason }) => {
                    board
                        .abandon_intent(intent_id, &config.worker_name, &reason)
                        .map_err(OrchestrationError::Board)?;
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

struct ExplorePool<'a, E: TaskExecutor + ?Sized> {
    executor: &'a E,
    config: &'a DispatcherConfig,
    in_flight: FuturesUnordered<ExploreFuture<'a>>,
}

impl<'a, E: TaskExecutor + ?Sized> ExplorePool<'a, E> {
    fn new(executor: &'a E, config: &'a DispatcherConfig) -> Self {
        Self {
            executor,
            config,
            in_flight: FuturesUnordered::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.in_flight.is_empty()
    }

    /// Claims open intents and launches explore workers up to the configured cap without
    /// waiting for already in-flight workers.
    fn fill(
        &mut self,
        board: &mut Board,
        iterations: &mut usize,
        tasks_done: usize,
        run_started: Instant,
    ) -> Result<(), OrchestrationError> {
        let concurrency = self.config.max_parallel_explores.max(1);
        while self.in_flight.len() < concurrency && *iterations < self.config.max_iterations {
            let Some((intent_id, prompt)) = claim_next_explore(board, self.config)? else {
                break;
            };
            *iterations += 1;
            announce_dispatch(
                self.config,
                board,
                &Choice::Explore(intent_id.clone()),
                tasks_done,
                run_started,
            );
            let timeout = dispatch_timeout(self.config, run_started);
            let future = dispatch_explore(
                self.executor,
                self.config,
                &board.project_id,
                intent_id,
                prompt,
                timeout,
            );
            self.in_flight.push(future);
        }
        Ok(())
    }

    async fn next(&mut self) -> Option<ExploreCompletion> {
        self.in_flight.next().await
    }
}

fn announce_dispatch(
    config: &DispatcherConfig,
    board: &Board,
    choice: &Choice,
    tasks_done: usize,
    run_started: Instant,
) {
    let dispatch_kind = match choice {
        Choice::Bootstrap => TaskKind::Bootstrap,
        Choice::Reason => TaskKind::Reason,
        Choice::Explore(_) => TaskKind::Explore,
    };
    let dispatch_intent = match choice {
        Choice::Explore(id) => Some(id.clone()),
        _ => None,
    };
    tracing::info!(
        project = %board.project_id,
        task = %dispatch_kind,
        intent = dispatch_intent.as_deref().unwrap_or("-"),
        tasks_done,
        facts = board.facts.len(),
        intents = board.intents.len(),
        "dispatching worker task"
    );
    write_status(
        config,
        board,
        "running_task",
        Some(dispatch_kind),
        dispatch_intent.as_deref(),
        tasks_done,
        run_started,
    );
}

fn announce_stop(
    config: &DispatcherConfig,
    board: &Board,
    stop_reason: StopReason,
    tasks_done: usize,
    run_started: Instant,
) {
    let final_state = match stop_reason {
        StopReason::Completed => "completed",
        StopReason::NoProgress => "no_progress",
        StopReason::MaxIterations => "max_iterations",
        StopReason::TimeBudget => "time_budget",
    };
    tracing::info!(
        project = %board.project_id,
        stop = final_state,
        tasks = tasks_done,
        facts = board.facts.len(),
        intents = board.intents.len(),
        "dispatcher stopped"
    );
    write_status(
        config,
        board,
        final_state,
        None,
        None,
        tasks_done,
        run_started,
    );
}

fn log_task_finished(
    config: &DispatcherConfig,
    board: &Board,
    record: &TaskRecord,
    tasks_done: usize,
    run_started: Instant,
) {
    tracing::info!(
        project = %board.project_id,
        task = %record.kind,
        ok = record.ok,
        elapsed_ms = record.elapsed_ms,
        error = record.error.as_deref().unwrap_or("-"),
        "worker task finished"
    );
    write_status(
        config,
        board,
        "between_tasks",
        None,
        None,
        tasks_done,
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
    let mut tasks: Vec<TaskRecord> = Vec::new();
    // A resumed board (revision > 1) with an open intent should continue exploring it
    // instead of spending a fresh reason turn; if no open intent exists, reason re-evaluates.
    let resuming = board.revision > 1;
    let mut last_reason_revision: Option<u64> = if resuming && board.next_open_intent().is_some() {
        Some(board.revision)
    } else {
        None
    };
    let mut bootstrap_attempted = !config.bootstrap_enabled
        || (resuming
            && (board.facts.len() > 1 || !board.intents.is_empty() || !board.hints.is_empty()));
    let mut iterations = 0usize;
    let mut explores = ExplorePool::new(executor, config);

    let stop_reason = loop {
        if board.completion.is_some() {
            break StopReason::Completed;
        }
        let budget_exhausted = config
            .time_budget_secs
            .is_some_and(|budget| run_started.elapsed().as_secs() >= budget);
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
            let any_claimed = board
                .intents
                .iter()
                .any(|intent| intent.status == harness_protocol::IntentStatus::Claimed);
            if !bootstrap_attempted && board.intents.is_empty() {
                iterations += 1;
                bootstrap_attempted = true;
                announce_dispatch(config, board, &Choice::Bootstrap, tasks.len(), run_started);
                let record = execute_bootstrap(executor, config, board, run_started).await?;
                log_task_finished(config, board, &record, tasks.len() + 1, run_started);
                tasks.push(record);
                continue;
            }
            if last_reason_revision != Some(board.revision) && !any_claimed {
                iterations += 1;
                announce_dispatch(config, board, &Choice::Reason, tasks.len(), run_started);
                let record = execute_reason(executor, config, board, run_started).await?;
                // Mark the post-mutation revision as reasoned so newly added intents are
                // explored before reasoning runs again.
                last_reason_revision = Some(board.revision);
                log_task_finished(config, board, &record, tasks.len() + 1, run_started);
                tasks.push(record);
                continue;
            }
        }
        if !budget_exhausted && !iterations_exhausted {
            explores.fill(board, &mut iterations, tasks.len(), run_started)?;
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
        let record = apply_explore_outcome(board, config, &intent_id, result, elapsed_ms)?;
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
