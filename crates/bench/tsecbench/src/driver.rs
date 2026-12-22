//! Drives a `TSecBench` run: list challenges, start containers, run a blackboard project per
//! challenge through a [`TaskExecutor`], submit flags via the `submit_flag` tool, close and
//! reconcile state, and persist board/report snapshots for later iteration analysis.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use harness_orch_blackboard::{
    Board, DispatcherConfig, OrchestrationError, Orchestrator, RunReport, StopReason, load_board,
    save_board,
};
use harness_protocol::{ToolRegistry, now_unix_ms};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::client::{Challenge, CloseResult, StartResult, TSecBenchClient, TSecError};
use crate::tool::{FlagProgressRegistry, SUBMIT_FLAG_TOOL, SubmitFlagTool};

/// Errors from the `TSecBench` driver.
#[derive(Debug, Error)]
pub enum DriverError {
    /// Platform API failure.
    #[error(transparent)]
    Client(#[from] TSecError),
    /// Blackboard orchestration failure.
    #[error(transparent)]
    Orchestration(#[from] OrchestrationError),
    /// Local snapshot persistence failure.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// Report serialization failure.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// A shutdown signal cancelled the run.
    #[error("cancelled by shutdown signal")]
    Cancelled,
}

/// Tunables for [`TsecBenchDriver`].
#[derive(Debug, Clone)]
pub struct TsecBenchConfig {
    /// Directory for `<challenge>.board.json` and `<challenge>.report.json` snapshots.
    pub state_dir: PathBuf,
    /// Worker label recorded on the board.
    pub worker_name: String,
    /// Whether to attempt an initial bootstrap solve.
    pub bootstrap_enabled: bool,
    /// Maximum dispatched tasks per challenge.
    pub max_iterations: usize,
    /// Maximum intents accepted from one reason pass.
    pub max_intents_per_reason: usize,
    /// Per-challenge wall-clock budget for the dispatcher.
    pub challenge_time_budget_secs: Option<u64>,
    /// Overall wall-clock budget across challenges.
    pub overall_time_budget_secs: Option<u64>,
    /// Per-task timeout for bootstrap (Cairn default: 120s). None/0 disables.
    pub bootstrap_timeout_secs: Option<u64>,
    /// Conclude-phase timeout after a bootstrap timeout (Cairn default: 30s).
    pub bootstrap_conclude_timeout_secs: Option<u64>,
    /// Per-task timeout for reason (Cairn default: 120s); no conclude fallback.
    pub reason_timeout_secs: Option<u64>,
    /// Per-task timeout for explore (Cairn default: 600s).
    pub explore_timeout_secs: Option<u64>,
    /// Conclude-phase timeout after an explore timeout (Cairn default: 120s).
    pub explore_conclude_timeout_secs: Option<u64>,
    /// Maximum number of intents explored concurrently (adaptive ceiling).
    pub max_parallel_explores: usize,
    /// Starting explore concurrency (default 1; simple tasks stay single-worker).
    pub initial_parallel_explores: usize,
    /// Consecutive non-fact explore completions before raising explore concurrency.
    pub escalate_after_futile_rounds: u32,
    /// Maximum number of challenges processed concurrently (`TSecBench` allows 3 active containers).
    pub max_concurrent_challenges: usize,
    /// Root directory beneath which each challenge gets its own workspace (`<root>/<code>`).
    pub challenge_workspace_root: PathBuf,
    /// Optional named model-provider slot for bootstrap tasks.
    pub bootstrap_provider: Option<String>,
    /// Optional named model-provider slot for reason tasks.
    pub reason_provider: Option<String>,
    /// Optional named model-provider slot for explore tasks.
    pub explore_provider: Option<String>,
    /// Load an existing `<challenge>.board.json` snapshot and continue its open intents.
    pub resume: bool,
    /// Maximum quick-pass rounds; failed challenges are re-queued after each round.
    /// `None` keeps rotating until all selected challenges are solved, cancelled, or budget ends.
    pub max_rounds: Option<usize>,
    /// Lease duration for a claimed intent.
    pub intent_lease_ms: u64,
}

impl Default for TsecBenchConfig {
    fn default() -> Self {
        Self {
            state_dir: PathBuf::from(".harness/tsecbench"),
            worker_name: "tsecbench-worker".into(),
            bootstrap_enabled: true,
            max_iterations: 40,
            max_intents_per_reason: 3,
            challenge_time_budget_secs: None,
            overall_time_budget_secs: None,
            bootstrap_timeout_secs: Some(120),
            bootstrap_conclude_timeout_secs: Some(30),
            reason_timeout_secs: Some(120),
            explore_timeout_secs: Some(600),
            explore_conclude_timeout_secs: Some(120),
            max_parallel_explores: 1,
            initial_parallel_explores: 1,
            escalate_after_futile_rounds: 2,
            max_concurrent_challenges: 3,
            challenge_workspace_root: PathBuf::from("/workspace"),
            bootstrap_provider: None,
            reason_provider: None,
            explore_provider: None,
            resume: true,
            max_rounds: None,
            intent_lease_ms: 5 * 60 * 1000,
        }
    }
}

/// Result for one challenge.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChallengeOutcome {
    /// Challenge identifier.
    pub unique_code: String,
    /// Whether the platform reports all flags as credited.
    pub solved: bool,
    /// Number of credited flags after the attempt.
    pub correct_flag_count: i64,
    /// Total number of flags in the challenge.
    pub flag_count: i64,
    /// Why the dispatcher stopped (if it got to run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<StopReason>,
    /// Number of worker tasks dispatched.
    pub tasks_run: usize,
    /// Wall-clock duration in milliseconds.
    pub elapsed_ms: u64,
    /// Error encountered while starting, solving, or closing, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Path of the saved board snapshot, if one was written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_path: Option<PathBuf>,
}

/// Aggregate result of one driver invocation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TsecBenchSummary {
    /// Start timestamp in Unix epoch milliseconds.
    pub started_at_ms: i64,
    /// Finished timestamp in Unix epoch milliseconds.
    pub finished_at_ms: i64,
    /// Total wall-clock duration in milliseconds.
    pub total_elapsed_ms: u64,
    /// Per-challenge outcomes in processing order.
    pub outcomes: Vec<ChallengeOutcome>,
    /// Whether a shutdown signal requested an early stop.
    #[serde(default)]
    pub cancelled: bool,
}

struct SolveOk {
    report: RunReport,
    board_path: PathBuf,
}

/// Sequential `TSecBench` local-mode driver over a blackboard executor.
pub struct TsecBenchDriver {
    client: TSecBenchClient,
    orchestrator: Arc<dyn Orchestrator>,
    registry: Option<Arc<dyn ToolRegistry>>,
    config: TsecBenchConfig,
    progress: FlagProgressRegistry,
}

struct ProgressGuardCleanup<'a> {
    registry: &'a FlagProgressRegistry,
    unique_code: String,
}

impl Drop for ProgressGuardCleanup<'_> {
    fn drop(&mut self) {
        self.registry.unregister(&self.unique_code);
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn safe_file_stem(code: &str) -> String {
    code.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn append_error(slot: &mut Option<String>, message: String) {
    match slot {
        Some(existing) => {
            existing.push_str("; ");
            existing.push_str(&message);
        }
        None => *slot = Some(message),
    }
}

fn merge_round_outcomes(
    pending: &[Challenge],
    round_outcomes: Vec<ChallengeOutcome>,
    best_flag_counts: &mut HashMap<String, i64>,
    outcomes: &mut Vec<ChallengeOutcome>,
) -> Vec<Challenge> {
    let mut next_pending: Vec<Challenge> = Vec::new();
    for outcome in &round_outcomes {
        if outcome.solved {
            continue;
        }
        let previous = best_flag_counts.get(&outcome.unique_code).copied();
        let made_progress = previous.is_none_or(|best| outcome.correct_flag_count > best);
        if made_progress
            && let Some(challenge) = pending
                .iter()
                .find(|challenge| challenge.unique_code == outcome.unique_code)
        {
            next_pending.push(challenge.clone());
            best_flag_counts.insert(
                outcome.unique_code.clone(),
                outcome.correct_flag_count.max(previous.unwrap_or(0)),
            );
        }
    }
    // One latest outcome per challenge: a challenge that ran in multiple rounds
    // must not appear multiple times in summary.outcomes / audit events.
    for outcome in round_outcomes {
        if let Some(existing) = outcomes
            .iter_mut()
            .find(|existing| existing.unique_code == outcome.unique_code)
        {
            *existing = outcome;
        } else {
            outcomes.push(outcome);
        }
    }
    next_pending
}

fn sort_challenges(challenges: &mut [Challenge]) {
    challenges.sort_by_key(|challenge| {
        (
            difficulty_rank(challenge.difficulty.as_deref()),
            challenge.total_score,
            challenge.unique_code.clone(),
        )
    });
}

fn difficulty_rank(difficulty: Option<&str>) -> u8 {
    match difficulty.unwrap_or("").to_ascii_lowercase().as_str() {
        "easy" => 0,
        "medium" => 1,
        "hard" => 2,
        _ => 3,
    }
}

impl TsecBenchDriver {
    /// Creates a driver. `registry`, when supplied, receives the temporary `submit_flag` tool
    /// for the duration of each challenge.
    #[must_use]
    pub fn new(
        client: TSecBenchClient,
        orchestrator: Arc<dyn Orchestrator>,
        registry: Option<Arc<dyn ToolRegistry>>,
        config: TsecBenchConfig,
    ) -> Self {
        Self {
            client,
            orchestrator,
            registry,
            config,
            progress: FlagProgressRegistry::default(),
        }
    }

    /// Lists incomplete challenges (optionally filtered to `selection` and truncated to
    /// `limit`) and attempts them sequentially, returning per-challenge outcomes.
    ///
    /// # Errors
    ///
    /// Returns an error only when listing challenges fails; per-challenge failures are
    /// captured in [`ChallengeOutcome::error`].
    pub async fn run(
        &self,
        selection: Option<&[String]>,
        limit: Option<usize>,
    ) -> Result<TsecBenchSummary, DriverError> {
        self.run_cancellable(selection, limit, None).await
    }

    async fn run_round(
        &self,
        candidates: Vec<Challenge>,
        cancel: Option<&CancellationToken>,
        budget_deadline: Option<Instant>,
    ) -> Vec<ChallengeOutcome> {
        let max_concurrent = self.config.max_concurrent_challenges.max(1);
        let cancel_for_tasks = cancel.cloned();
        let mut completed: Vec<(usize, ChallengeOutcome)> =
            futures_util::stream::iter(candidates.into_iter().enumerate())
                .map(move |(index, challenge)| {
                    let cancel = cancel_for_tasks.clone();
                    async move {
                        if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
                            return None;
                        }
                        if budget_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                            tracing::warn!(
                                unique_code = %challenge.unique_code,
                                "overall time budget exhausted; skipping"
                            );
                            return None;
                        }
                        let outcome = self.run_one(&challenge, cancel.as_ref()).await;
                        tracing::info!(
                            unique_code = %outcome.unique_code,
                            solved = outcome.solved,
                            correct = outcome.correct_flag_count,
                            total = outcome.flag_count,
                            tasks = outcome.tasks_run,
                            error = ?outcome.error,
                            "challenge finished"
                        );
                        Some((index, outcome))
                    }
                })
                .buffer_unordered(max_concurrent)
                .filter_map(|item| async move { item })
                .collect()
                .await;
        completed.sort_by_key(|(index, _)| *index);
        completed.into_iter().map(|(_, outcome)| outcome).collect()
    }

    /// Like [`run`](Self::run), but stops gracefully when `cancel` is signalled: the active
    /// task is dropped, its board snapshot is saved, and the challenge container is closed.
    ///
    /// # Errors
    ///
    /// Returns an error when listing challenges initially fails; per-challenge failures are
    /// recorded in [`ChallengeOutcome::error`].
    pub async fn run_cancellable(
        &self,
        selection: Option<&[String]>,
        limit: Option<usize>,
        cancel: Option<CancellationToken>,
    ) -> Result<TsecBenchSummary, DriverError> {
        let started = Instant::now();
        let started_at_ms = now_unix_ms();
        let challenges = self.client.list_challenges().await?;
        let mut selected: Vec<Challenge> = challenges
            .into_iter()
            .filter(|challenge| !challenge.is_completed)
            .filter(|challenge| {
                selection
                    .is_none_or(|codes| codes.iter().any(|code| code == &challenge.unique_code))
            })
            .collect();
        // Quick pass: easy challenges first, then medium, then hard (score as tie-breaker).
        // Sort before limiting so --limit picks the easiest N, not the first N in API order.
        sort_challenges(&mut selected);
        if let Some(limit) = limit {
            selected.truncate(limit);
        }

        // One shared submit_flag tool for this run; it requires the caller to pass the
        // challenge unique_code, so concurrently running challenges never race to
        // overwrite a per-challenge tool binding in the global ToolRegistry.
        let submission_tool_registered = if let Some(registry) = &self.registry {
            registry.unregister(SUBMIT_FLAG_TOOL);
            registry
                .register(Arc::new(
                    SubmitFlagTool::for_any_challenge(self.client.clone())
                        .with_progress(self.progress.clone()),
                ))
                .map_err(|err| DriverError::Orchestration(OrchestrationError::Protocol(err)))?;
            true
        } else {
            false
        };

        let budget_deadline = self
            .config
            .overall_time_budget_secs
            .map(|budget| started + Duration::from_secs(budget));
        let mut pending = selected;
        let mut outcomes: Vec<ChallengeOutcome> = Vec::new();
        let mut best_flag_counts: HashMap<String, i64> = HashMap::new();
        let mut round = 0usize;
        while !pending.is_empty() {
            if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
                break;
            }
            if budget_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                break;
            }
            if self.config.max_rounds.is_some_and(|max| round >= max) {
                break;
            }
            round += 1;
            tracing::info!(
                round,
                challenges = pending.len(),
                "starting challenge round; failed challenges will be re-queued"
            );
            let round_outcomes = self
                .run_round(pending.clone(), cancel.as_ref(), budget_deadline)
                .await;
            let mut next_pending = merge_round_outcomes(
                &pending,
                round_outcomes,
                &mut best_flag_counts,
                &mut outcomes,
            );
            if next_pending.is_empty() {
                break;
            }
            sort_challenges(&mut next_pending);
            pending = next_pending;
        }
        for outcome in &outcomes {
            harness_protocol::audit::record_audit(
                "tsecbench.challenge.finished",
                None,
                None,
                None,
                serde_json::to_value(outcome).unwrap_or(serde_json::Value::Null),
            );
        }
        if submission_tool_registered {
            if let Some(registry) = &self.registry {
                registry.unregister(SUBMIT_FLAG_TOOL);
            }
        }
        Ok(TsecBenchSummary {
            started_at_ms,
            finished_at_ms: now_unix_ms(),
            total_elapsed_ms: elapsed_ms(started),
            outcomes,
            cancelled: cancel.as_ref().is_some_and(CancellationToken::is_cancelled),
        })
    }

    async fn start_with_retry(
        &self,
        unique_code: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<StartResult, TSecError> {
        let mut delay = Duration::from_millis(500);
        let mut transient_failures = 0_u32;
        let mut capacity_deadline: Option<Instant> = None;
        loop {
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                return Err(TSecError::UnexpectedStatus {
                    status: 0,
                    body: "cancelled while waiting to start challenge".into(),
                });
            }
            match self.client.start_challenge(unique_code).await {
                Ok(result) => return Ok(result),
                Err(err) if err.is_capacity_exhausted() => {
                    let deadline = *capacity_deadline
                        .get_or_insert_with(|| Instant::now() + Duration::from_secs(90));
                    if Instant::now() >= deadline {
                        return Err(err);
                    }
                    tracing::warn!(
                        unique_code,
                        error = %err,
                        "all challenge slots still busy; waiting for a container slot"
                    );
                    tokio::time::sleep(delay.min(Duration::from_secs(2))).await;
                    delay = (delay.saturating_mul(2)).min(Duration::from_secs(2));
                }
                Err(err) if err.is_transient() && transient_failures < 2 => {
                    transient_failures += 1;
                    tracing::warn!(
                        unique_code,
                        attempt = transient_failures,
                        error = %err,
                        "transient start failure; retrying"
                    );
                    tokio::time::sleep(delay.min(Duration::from_secs(2))).await;
                    delay = (delay.saturating_mul(2)).min(Duration::from_secs(2));
                }
                Err(err) => return Err(err),
            }
        }
    }

    async fn close_with_retry(&self, unique_code: &str) -> Result<CloseResult, TSecError> {
        let mut delay = Duration::from_millis(500);
        let mut attempt = 0_u32;
        loop {
            match self.client.close_challenge(unique_code).await {
                Ok(result) => return Ok(result),
                Err(err) if err.is_transient() && attempt < 3 => {
                    attempt += 1;
                    tracing::warn!(
                        unique_code,
                        attempt,
                        error = %err,
                        "transient challenge close failure; retrying"
                    );
                    tokio::time::sleep(delay).await;
                    delay = (delay.saturating_mul(2)).min(Duration::from_secs(2));
                }
                Err(err) => return Err(err),
            }
        }
    }

    async fn run_one(
        &self,
        challenge: &Challenge,
        cancel: Option<&CancellationToken>,
    ) -> ChallengeOutcome {
        let started = Instant::now();
        let mut outcome = ChallengeOutcome {
            unique_code: challenge.unique_code.clone(),
            solved: false,
            correct_flag_count: challenge.correct_flag_count,
            flag_count: challenge.flag_count,
            stop_reason: None,
            tasks_run: 0,
            elapsed_ms: 0,
            error: None,
            board_path: None,
        };

        let target = match self.start_with_retry(&challenge.unique_code, cancel).await {
            Ok(started_container) => started_container,
            Err(err) => {
                outcome.error = Some(format!("start failed: {err}"));
                outcome.elapsed_ms = elapsed_ms(started);
                return outcome;
            }
        };

        let solve_result = self.solve(challenge, &target, cancel).await;
        let close_result = self.close_with_retry(&challenge.unique_code).await;

        // Reconcile progress after the solve and close.
        match self.client.list_challenges().await {
            Ok(items) => {
                if let Some(fresh) = items
                    .into_iter()
                    .find(|item| item.unique_code == challenge.unique_code)
                {
                    outcome.solved = fresh.is_completed;
                    outcome.correct_flag_count = fresh.correct_flag_count;
                    outcome.flag_count = fresh.flag_count;
                }
            }
            Err(err) => append_error(
                &mut outcome.error,
                format!("post-run reconcile failed: {err}"),
            ),
        }

        match solve_result {
            Ok(solve) => {
                outcome.stop_reason = Some(solve.report.stop_reason);
                outcome.tasks_run = solve.report.tasks.len();
                outcome.board_path = Some(solve.board_path);
            }
            Err(err) => append_error(&mut outcome.error, format!("solve failed: {err}")),
        }
        if let Err(err) = close_result {
            append_error(&mut outcome.error, format!("close failed: {err}"));
        }
        outcome.elapsed_ms = elapsed_ms(started);
        outcome
    }

    fn prepare_board(
        &self,
        project_id: String,
        origin: String,
        goal: String,
        board_path: &Path,
    ) -> Board {
        if !self.config.resume {
            return Board::new(project_id, origin, goal);
        }
        match load_board(board_path) {
            Ok(mut existing)
                if existing.project_id == project_id && existing.completion.is_none() =>
            {
                // A crashed/killed previous attempt may have left claimed intents behind;
                // release every stale claim so the intent can be explored again.
                let released = existing.reclaim_expired(i64::MAX);
                if !released.is_empty() {
                    tracing::warn!(?released, "released stale claims from previous attempt");
                }
                existing.origin = format!(
                    "{origin}\n\n(Resumed attempt: the target address above is the currently \
                     valid one. Facts written in an earlier attempt may mention an older \
                     container address.)"
                );
                tracing::info!(
                    project_id = %existing.project_id,
                    facts = existing.facts.len(),
                    intents = existing.intents.len(),
                    open_intents = existing.open_intents().len(),
                    "resuming existing blackboard snapshot"
                );
                existing
            }
            _ => Board::new(project_id, origin, goal),
        }
    }

    async fn solve(
        &self,
        challenge: &Challenge,
        target: &StartResult,
        cancel: Option<&CancellationToken>,
    ) -> Result<SolveOk, DriverError> {
        let code = &challenge.unique_code;
        let stem = safe_file_stem(code);
        let challenge_workspace = self.config.challenge_workspace_root.join(&stem);
        let origin = format!(
            "Authorized TSecBench evaluation challenge `{code}` (difficulty: {difficulty}; \
             total score: {score}; flags: {flag_count}).\n\
             Challenge description:\n{description}\n\
             Target addresses (IP:port; valid only for this container session, may be non-HTTP \
             protocols): {addresses}\n\
             Your working directory is {workspace} (the workspace root; use it for all files). \
             A `submit_flag` tool is available: call it with the challenge `unique_code` \
             (\"{code}\") and the exact flag string, e.g. \
             {{\"unique_code\":\"{code}\",\"flag\":\"flag{{...}}\"}}. Submit every flag you \
             obtain (wrong guesses cost nothing).",
            difficulty = challenge.difficulty.as_deref().unwrap_or("unknown"),
            score = challenge.total_score,
            flag_count = challenge.flag_count,
            description = challenge.description.trim(),
            addresses = if target.container_addr.is_empty() {
                "(none reported by start)".to_owned()
            } else {
                target.container_addr.join(", ")
            },
            workspace = challenge_workspace.display(),
        );
        let goal = format!(
            "Find and submit all {count} flag(s) for this challenge using the `submit_flag` tool; \
             a flag counts only after the tool reports correct: true.",
            count = challenge.flag_count
        );
        let project_id = format!("tsecbench:{code}");
        let board_path = self.config.state_dir.join(format!("{stem}.board.json"));
        let mut board = self.prepare_board(project_id, origin, goal, &board_path);

        let (completion_guard, _progress_cleanup) = if self.registry.is_some() {
            let guard = self.progress.register(code, challenge.flag_count);
            (
                Some(guard as Arc<dyn harness_orch_blackboard::CompletionGuard>),
                Some(ProgressGuardCleanup {
                    registry: &self.progress,
                    unique_code: code.clone(),
                }),
            )
        } else {
            (None, None)
        };
        let dispatcher_config = DispatcherConfig {
            bootstrap_enabled: self.config.bootstrap_enabled,
            max_iterations: self.config.max_iterations,
            max_intents_per_reason: self.config.max_intents_per_reason,
            time_budget_secs: scale_challenge_budget(
                self.config.challenge_time_budget_secs,
                challenge.flag_count,
            ),
            bootstrap_timeout_secs: self.config.bootstrap_timeout_secs,
            bootstrap_conclude_timeout_secs: self.config.bootstrap_conclude_timeout_secs,
            reason_timeout_secs: self.config.reason_timeout_secs,
            explore_timeout_secs: self.config.explore_timeout_secs,
            explore_conclude_timeout_secs: self.config.explore_conclude_timeout_secs,
            max_parallel_explores: self.config.max_parallel_explores,
            initial_parallel_explores: self.config.initial_parallel_explores,
            escalate_after_futile_rounds: self.config.escalate_after_futile_rounds,
            bootstrap_provider: self.config.bootstrap_provider.clone(),
            reason_provider: self.config.reason_provider.clone(),
            explore_provider: self.config.explore_provider.clone(),
            intent_lease_ms: self.config.intent_lease_ms,
            worker_name: self.config.worker_name.clone(),
            status_file: Some(self.config.state_dir.join(format!("status-{stem}.json"))),
            workspace_root: Some(challenge_workspace),
            completion_guard,
        };
        let report = {
            let future = self.orchestrator.run(&mut board, &dispatcher_config);
            tokio::pin!(future);
            match cancel {
                Some(token) => tokio::select! {
                    biased;
                    () = token.cancelled() => None,
                    result = &mut future => Some(result?),
                },
                None => Some(future.await?),
            }
        };
        let Some(report) = report else {
            std::fs::create_dir_all(&self.config.state_dir)?;
            save_board(&board_path, &board)?;
            tracing::warn!(
                unique_code = code,
                board = %board_path.display(),
                "cancelled by shutdown signal; saved board snapshot and closing challenge"
            );
            return Err(DriverError::Cancelled);
        };

        self.save_solve_snapshots(code, &stem, &report, &board_path)?;
        Ok(SolveOk { report, board_path })
    }

    fn save_solve_snapshots(
        &self,
        code: &str,
        stem: &str,
        report: &RunReport,
        board_path: &Path,
    ) -> Result<(), DriverError> {
        std::fs::create_dir_all(&self.config.state_dir)?;
        save_board(board_path, &report.board)?;
        let report_path = self.config.state_dir.join(format!("{stem}.report.json"));
        std::fs::write(&report_path, serde_json::to_vec_pretty(report)?)?;
        tracing::info!(
            unique_code = code,
            board = %board_path.display(),
            report = %report_path.display(),
            stop = ?report.stop_reason,
            "saved challenge snapshots"
        );
        Ok(())
    }
}

/// Helper saving a summary next to the per-challenge snapshots.
///
/// # Errors
///
/// Returns filesystem or serialization errors.
pub fn save_summary(state_dir: &Path, summary: &TsecBenchSummary) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(state_dir)?;
    let path = state_dir.join("summary.json");
    let bytes = serde_json::to_vec_pretty(summary).map_err(std::io::Error::other)?;
    std::fs::write(&path, bytes)?;
    Ok(path)
}

/// Scales a per-challenge wall-clock budget for multi-flag challenges.
///
/// Each additional flag beyond the first adds 50% of the base budget, capped at +200%
/// (3x base for 5+ flags: e.g. 900s -> 1800s for 3 flags, 2700s for 5 flags).
#[must_use]
pub fn scale_challenge_budget(base_secs: Option<u64>, flag_count: i64) -> Option<u64> {
    let base = base_secs?;
    let extra_flags = u64::try_from(flag_count.saturating_sub(1))
        .unwrap_or(0)
        .min(4);
    Some(base.saturating_add(extra_flags.saturating_mul(base / 2)))
}

#[cfg(test)]
mod tests {
    use super::scale_challenge_budget;

    #[test]
    fn scales_budget_for_multi_flag_challenges_with_cap() {
        assert_eq!(scale_challenge_budget(None, 5), None);
        assert_eq!(scale_challenge_budget(Some(900), 0), Some(900));
        assert_eq!(scale_challenge_budget(Some(900), 1), Some(900));
        assert_eq!(scale_challenge_budget(Some(900), 2), Some(1350));
        assert_eq!(scale_challenge_budget(Some(900), 3), Some(1800));
        assert_eq!(scale_challenge_budget(Some(900), 5), Some(2700));
        assert_eq!(scale_challenge_budget(Some(900), 9), Some(2700));
    }
}
