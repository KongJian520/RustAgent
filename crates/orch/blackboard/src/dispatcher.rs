//! State-driven sequential dispatcher for blackboard projects.
//!
//! The dispatcher is the only writer to the [`Board`]. Workers receive a rendered prompt and
//! return structured JSON; the dispatcher validates and applies it. Scheduling is derived
//! entirely from graph state: bootstrap while the graph is untouched, reason whenever the
//! graph changed since the last reasoning pass, otherwise claim and explore an open intent.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use harness_kernel::BoxFuture;
use harness_protocol::{Board, ProtocolError, TaskKind, now_unix_ms};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::parse::{
    BootstrapOutcome, ExploreOutcome, ReasonOutcome, parse_bootstrap, parse_explore, parse_reason,
};
use crate::prompts;

/// Errors that abort a dispatcher run.
#[derive(Debug, Error)]
pub enum OrchestrationError {
    /// The worker output violated a board invariant (e.g. cited a nonexistent fact).
    #[error("board invariant: {0}")]
    Board(String),
    /// A protocol-level failure escaped from a plugin boundary.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
}

/// A request sent to a [`TaskExecutor`].
#[derive(Debug, Clone)]
pub struct TaskRequest {
    /// Project identifier the task belongs to.
    pub project_id: String,
    /// Kind of task to perform.
    pub kind: TaskKind,
    /// Fully rendered task prompt including the board snapshot.
    pub prompt: String,
    /// Optional wall-clock limit for this task; executors should cancel and clean up.
    pub timeout: Option<Duration>,
}

/// Executes one worker task and returns its final textual answer (expected to be JSON).
pub trait TaskExecutor: Send + Sync + 'static {
    /// Runs `request` to completion and returns the worker's final message.
    fn execute(&self, request: TaskRequest) -> BoxFuture<'_, Result<String, ProtocolError>>;
}

/// Tunables for [`run`].
#[derive(Debug, Clone)]
pub struct DispatcherConfig {
    /// Whether to try an initial direct solve before the first reason pass.
    pub bootstrap_enabled: bool,
    /// Hard cap on dispatched tasks per run.
    pub max_iterations: usize,
    /// Maximum number of intents accepted from one reason task.
    pub max_intents_per_reason: usize,
    /// Optional wall-clock budget for the whole run.
    pub time_budget_secs: Option<u64>,
    /// Optional cap for a single dispatched task (also bounded by the remaining run budget).
    pub task_time_budget_secs: Option<u64>,
    /// Maximum number of open intents explored concurrently in one batch (default 1).
    pub max_parallel_explores: usize,
    /// Lease duration for a claimed intent.
    pub intent_lease_ms: u64,
    /// Worker label recorded on claims, facts and completions.
    pub worker_name: String,
    /// Optional path where a live JSON status snapshot is rewritten at task boundaries.
    pub status_file: Option<PathBuf>,
}

impl Default for DispatcherConfig {
    fn default() -> Self {
        Self {
            bootstrap_enabled: true,
            max_iterations: 64,
            max_intents_per_reason: 3,
            time_budget_secs: None,
            task_time_budget_secs: None,
            max_parallel_explores: 1,
            intent_lease_ms: 5 * 60 * 1000,
            worker_name: "blackboard-worker".into(),
            status_file: None,
        }
    }
}

/// Why a dispatcher run stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The board recorded completion.
    Completed,
    /// No open intents remained and reasoning had nothing new to add.
    NoProgress,
    /// `max_iterations` was reached.
    MaxIterations,
    /// The configured time budget elapsed.
    TimeBudget,
}

/// Audit record for one dispatched task.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecord {
    /// Task kind.
    pub kind: TaskKind,
    /// Intent claimed for an explore task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent_id: Option<String>,
    /// Whether the task produced a well-formed, applicable result.
    pub ok: bool,
    /// Error or rejection detail, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Raw final worker message, kept for debugging and later iteration analysis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_output: Option<String>,
    /// Wall-clock duration in milliseconds.
    pub elapsed_ms: u64,
}

/// Result of a complete dispatcher run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunReport {
    /// Final board state.
    pub board: Board,
    /// Tasks dispatched in order.
    pub tasks: Vec<TaskRecord>,
    /// Why the loop stopped.
    pub stop_reason: StopReason,
    /// Total elapsed wall-clock milliseconds.
    pub elapsed_ms: u64,
}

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
) -> (Result<String, ProtocolError>, u64) {
    let started = Instant::now();
    let request = TaskRequest {
        project_id: project_id.to_owned(),
        kind,
        prompt,
        timeout,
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
    #[expect(
        clippy::cast_possible_truncation,
        reason = "durations in tests and single turns are far below u64::MAX milliseconds"
    )]
    let elapsed_ms = started.elapsed().as_millis() as u64;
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

#[expect(clippy::too_many_arguments, reason = "small internal status writer")]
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

/// Runs the blackboard loop against `executor` until completion, stall, or a limit is hit.
///
/// # Errors
///
/// Returns [`OrchestrationError::Board`] if a worker reports an applicability error such as
/// citing a fact id that does not exist on the board.
#[expect(
    clippy::too_many_lines,
    reason = "the three task branches form one explicit state machine for auditability"
)]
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
    let stop_reason;

    loop {
        if board.completion.is_some() {
            stop_reason = StopReason::Completed;
            break;
        }
        if let Some(budget) = config.time_budget_secs {
            if run_started.elapsed().as_secs() >= budget {
                stop_reason = StopReason::TimeBudget;
                break;
            }
        }
        if iterations >= config.max_iterations {
            stop_reason = StopReason::MaxIterations;
            break;
        }

        let released = board.reclaim_expired(now_unix_ms());
        if !released.is_empty() {
            tracing::warn!(?released, "reclaimed expired intent leases");
        }

        let any_claimed = board
            .intents
            .iter()
            .any(|intent| intent.status == harness_protocol::IntentStatus::Claimed);
        let choice = if !bootstrap_attempted && board.intents.is_empty() {
            Choice::Bootstrap
        } else if last_reason_revision != Some(board.revision) && !any_claimed {
            Choice::Reason
        } else if let Some(intent) = board.next_open_intent() {
            Choice::Explore(intent.id.clone())
        } else {
            stop_reason = StopReason::NoProgress;
            break;
        };
        iterations += 1;
        let dispatch_kind = match &choice {
            Choice::Bootstrap => TaskKind::Bootstrap,
            Choice::Reason => TaskKind::Reason,
            Choice::Explore(_) => TaskKind::Explore,
        };
        let dispatch_intent = match &choice {
            Choice::Explore(id) => Some(id.clone()),
            _ => None,
        };
        tracing::info!(
            project = %board.project_id,
            task = %dispatch_kind,
            intent = dispatch_intent.as_deref().unwrap_or("-"),
            tasks_done = tasks.len(),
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
            tasks.len(),
            run_started,
        );

        match choice {
            Choice::Bootstrap => {
                bootstrap_attempted = true;
                let kind = TaskKind::Bootstrap;
                let prompt = prompts::bootstrap_prompt(board);
                let (result, elapsed_ms) = call_executor(
                    executor,
                    &board.project_id,
                    kind,
                    prompt,
                    dispatch_timeout(config, run_started),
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
                                    .complete(
                                        completion.from,
                                        completion.description,
                                        &config.worker_name,
                                    )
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
                tasks.push(record);
            }
            Choice::Reason => {
                let kind = TaskKind::Reason;
                let prompt = prompts::reason_prompt(board, config.max_intents_per_reason);
                let (result, elapsed_ms) = call_executor(
                    executor,
                    &board.project_id,
                    kind,
                    prompt,
                    dispatch_timeout(config, run_started),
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
                                    .complete(
                                        completion.from,
                                        completion.description,
                                        &config.worker_name,
                                    )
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
                                    match board.add_intent(
                                        draft.from,
                                        draft.description,
                                        &config.worker_name,
                                    ) {
                                        Ok(_) => added += 1,
                                        Err(err) if err.contains("duplicate") => {}
                                        Err(err) => rejected.push(err),
                                    }
                                }
                                if !rejected.is_empty() {
                                    record.error =
                                        Some(format!("rejected intents: {}", rejected.join("; ")));
                                }
                                record.ok = true;
                            }
                            Ok(ReasonOutcome::Noop) => record.ok = true,
                            Err(err) => record.error = Some(format!("parse error: {err}")),
                        }
                    }
                }
                tasks.push(record);
                // Mark the post-mutation revision as reasoned so newly added intents are
                // explored before reasoning runs again.
                last_reason_revision = Some(board.revision);
            }
            Choice::Explore(_) => {
                let kind = TaskKind::Explore;
                let parallelism = config.max_parallel_explores.max(1);
                let intent_ids: Vec<String> = board
                    .open_intents()
                    .into_iter()
                    .take(parallelism)
                    .map(|intent| intent.id.clone())
                    .collect();
                let mut batch: Vec<(String, String)> = Vec::with_capacity(intent_ids.len());
                for intent_id in &intent_ids {
                    let claimed = board
                        .claim_intent(
                            intent_id,
                            &config.worker_name,
                            now_unix_ms(),
                            config.intent_lease_ms,
                        )
                        .map_err(OrchestrationError::Board)?;
                    let prompt = prompts::explore_prompt(
                        board,
                        &claimed.id,
                        &claimed.from,
                        &claimed.description,
                    );
                    batch.push((intent_id.clone(), prompt));
                }
                let timeout = dispatch_timeout(config, run_started);
                let futures = batch.iter().map(|(_, prompt)| {
                    call_executor(executor, &board.project_id, kind, prompt.clone(), timeout)
                });
                let results = futures_util::future::join_all(futures).await;
                for ((intent_id, _), (result, elapsed_ms)) in batch.into_iter().zip(results) {
                    let mut record = empty_record(kind, Some(intent_id.clone()), elapsed_ms);
                    match result {
                        Err(err) => {
                            record.error = Some(err.to_string());
                            board
                                .abandon_intent(
                                    &intent_id,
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
                                            &intent_id,
                                            &config.worker_name,
                                            fact.description,
                                            fact.evidence,
                                        )
                                        .map_err(OrchestrationError::Board)?;
                                    record.ok = true;
                                }
                                Ok(ExploreOutcome::Abandon { reason }) => {
                                    board
                                        .abandon_intent(&intent_id, &config.worker_name, &reason)
                                        .map_err(OrchestrationError::Board)?;
                                    record.ok = true;
                                }
                                Err(err) => {
                                    record.error = Some(format!("parse error: {err}"));
                                    board
                                        .abandon_intent(
                                            &intent_id,
                                            &config.worker_name,
                                            &format!("unparseable worker output: {err}"),
                                        )
                                        .map_err(OrchestrationError::Board)?;
                                }
                            }
                        }
                    }
                    tasks.push(record);
                }
            }
        }

        if let Some(record) = tasks.last() {
            tracing::info!(
                project = %board.project_id,
                task = %record.kind,
                ok = record.ok,
                elapsed_ms = record.elapsed_ms,
                error = record.error.as_deref().unwrap_or("-"),
                "worker task finished"
            );
        }
        write_status(
            config,
            board,
            "between_tasks",
            None,
            None,
            tasks.len(),
            run_started,
        );
    }

    let final_state = match stop_reason {
        StopReason::Completed => "completed",
        StopReason::NoProgress => "no_progress",
        StopReason::MaxIterations => "max_iterations",
        StopReason::TimeBudget => "time_budget",
    };
    tracing::info!(
        project = %board.project_id,
        stop = final_state,
        tasks = tasks.len(),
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
        tasks.len(),
        run_started,
    );

    Ok(RunReport {
        board: board.clone(),
        tasks,
        stop_reason,
        elapsed_ms: u64::try_from(run_started.elapsed().as_millis()).unwrap_or(u64::MAX),
    })
}
