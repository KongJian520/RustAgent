//! Orchestration service contracts shared by the blackboard orchestrator plugin and drivers.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use harness_kernel::BoxFuture;
use harness_protocol::{GoalMonitor, ProtocolError, SessionId, SessionInbox};
use tokio::sync::watch;

use crate::board::{Board, TaskKind};

/// Errors that abort an orchestration run.
#[derive(Debug, thiserror::Error)]
pub enum OrchestrationError {
    /// Worker output violated a board invariant (e.g. cited a nonexistent fact).
    #[error("board invariant: {0}")]
    Board(String),
    /// A protocol-level failure escaped from a plugin boundary.
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
}

/// External verified fact fed into the board by a [`CompletionGuard`] (for example,
/// an accepted flag milestone or a retrieved official hint).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalFact {
    /// Confirmed finding text.
    pub description: String,
    /// Supporting evidence strings.
    pub evidence: Vec<String>,
    /// Optional semantic tags (e.g. `flag`, `hint`).
    pub tags: Vec<String>,
}

impl ExternalFact {
    /// Creates an external fact with optional semantic tags.
    #[must_use]
    pub fn new(description: impl Into<String>, evidence: Vec<String>, tags: Vec<String>) -> Self {
        Self {
            description: description.into(),
            evidence,
            tags,
        }
    }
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
    /// Optional same-session conclude-phase timeout after `timeout` elapses.
    /// `None` means timeout fails directly without a conclude fallback (Cairn: reason).
    pub conclude_timeout: Option<Duration>,
    /// Optional named model-provider slot to use for this task (e.g. `flash` or `pro`).
    pub provider: Option<String>,
    /// Optional live clue broadcast channel so in-flight workers receive new blackboard
    /// clues (such as newly acquired hints or flag milestones) on their next tool call.
    pub live_clues: Option<watch::Receiver<Vec<String>>>,
}

/// Decision returned by a [`CompletionGuard`] when validating a worker's completion claim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletionVerdict {
    /// Accept the worker's completion claim.
    Allow,
    /// Reject the claim and inject the reason onto the board as a system hint.
    Reject(String),
}

/// External progress and completion policy hook injected into the blackboard dispatcher.
///
/// Keeps domain-specific success rules (such as benchmark flag quotas) outside the generic
/// blackboard orchestrator.
pub trait CompletionGuard: Send + Sync + std::fmt::Debug + 'static {
    /// Drains newly verified external facts to append to the board.
    fn drain_external_facts(&self) -> Vec<ExternalFact> {
        Vec::new()
    }

    /// Returns an optional live clue broadcast receiver so running workers can observe
    /// newly added hints or milestones before their current task ends.
    fn live_clue_receiver(&self) -> Option<watch::Receiver<Vec<String>>> {
        None
    }

    /// Returns `Some(summary)` when external state already proves the goal is satisfied and
    /// the dispatcher should short-circuit to [`StopReason::Completed`].
    fn short_circuit_completion(&self) -> Option<String> {
        None
    }

    /// Validates a worker-declared completion claim before accepting it.
    fn validate_completion(&self, _board: &Board) -> CompletionVerdict {
        CompletionVerdict::Allow
    }

    /// Drains the number of newly verified progress units since the last call.
    ///
    /// Each unit extends the dispatcher deadline by
    /// [`DispatcherConfig::time_budget_extension_secs`] when that field is set.
    fn drain_budget_extensions(&self) -> u64 {
        0
    }

    /// Drains fixed extra seconds to add to the dispatcher deadline since the last call.
    ///
    /// Unlike [`Self::drain_budget_extensions`], this does not depend on
    /// [`DispatcherConfig::time_budget_extension_secs`]; it is used for
    /// domain-specific bonuses such as time granted for retrieving an official hint.
    fn drain_budget_extension_secs(&self) -> u64 {
        0
    }

    /// Records an official hint fetched by the harness on behalf of this project.
    ///
    /// Implementations may cache the hint, publish it to the board as an external fact,
    /// broadcast it to in-flight workers, and grant a budget extension.
    fn accept_hint(&self, _hint: Option<String>) {}
}

/// Fetches an optional official hint for a project on behalf of the dispatcher.
///
/// Hints are acquired by the harness (single owner) rather than by worker tool calls so
/// concurrent workers cannot issue duplicate requests.
pub trait HintProvider: Send + Sync + std::fmt::Debug + 'static {
    /// Returns the official hint text, or `None` when no hint is available.
    fn fetch_hint(&self, project_id: &str) -> BoxFuture<'_, Result<Option<String>, ProtocolError>>;
}

/// Observer notified with the live [`Board`] whenever the dispatcher updates status.
pub trait BoardObserver: Send + Sync + std::fmt::Debug + 'static {
    /// Invoked synchronously at task dispatch and completion boundaries.
    fn on_board(&self, board: &Board);
}

/// Executes one worker task and returns its final textual answer (expected to be JSON).
pub trait TaskExecutor: Send + Sync + 'static {
    /// Runs `request` to completion and returns the worker's final message.
    fn execute(&self, request: TaskRequest) -> BoxFuture<'_, Result<String, ProtocolError>>;
}

/// Tunables for a blackboard dispatcher run.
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
    /// Seconds added to the deadline for each unit returned by
    /// [`CompletionGuard::drain_budget_extensions`].
    ///
    /// The initial deadline is `time_budget_secs`; this field lets a verified
    /// milestone (for example a newly accepted flag) earn additional time.
    pub time_budget_extension_secs: Option<u64>,
    /// Optional harness-owned hint provider.
    ///
    /// When set, the dispatcher may fetch one official hint per run when progress stalls or
    /// the remaining budget is low, hand it to the completion guard via
    /// [`CompletionGuard::accept_hint`], and re-sync facts and budget extensions.
    pub hint_provider: Option<Arc<dyn HintProvider>>,
    /// Per-task timeout for bootstrap (default: 180s). None/0 disables.
    pub bootstrap_timeout_secs: Option<u64>,
    /// Conclude-phase timeout after a bootstrap timeout (Cairn default: 30s).
    pub bootstrap_conclude_timeout_secs: Option<u64>,
    /// Per-task timeout for reason (Cairn default: 120s); reason has no conclude fallback.
    pub reason_timeout_secs: Option<u64>,
    /// Per-task timeout for explore (default: 420s).
    pub explore_timeout_secs: Option<u64>,
    /// Conclude-phase timeout after an explore timeout (Cairn default: 120s).
    pub explore_conclude_timeout_secs: Option<u64>,
    /// Maximum number of open intents explored concurrently (adaptive ceiling, default 1).
    pub max_parallel_explores: usize,
    /// Starting explore concurrency (default 1; simple tasks stay single-worker).
    pub initial_parallel_explores: usize,
    /// Consecutive non-fact explore completions before raising concurrency by one.
    /// Zero disables futile-round escalation.
    pub escalate_after_futile_rounds: u32,
    /// Optional named model-provider slot for bootstrap tasks (default provider if unset).
    pub bootstrap_provider: Option<String>,
    /// Optional named model-provider slot for reason tasks.
    pub reason_provider: Option<String>,
    /// Optional named model-provider slot for explore tasks.
    pub explore_provider: Option<String>,
    /// Lease duration for a claimed intent.
    pub intent_lease_ms: u64,
    /// Maximum concurrently claimed intents within one explicitly labeled lane.
    ///
    /// Legacy intents without a lane are unrestricted. Zero disables the lane limit.
    pub max_in_progress_per_lane: usize,
    /// Worker label recorded on claims, facts and completions.
    pub worker_name: String,
    /// Optional path where a live JSON status snapshot is rewritten at task boundaries.
    pub status_file: Option<PathBuf>,
    /// Optional per-challenge workspace root. When set, the orchestrator forks a child
    /// scope providing this [`WorkspaceView`](crate::WorkspaceView) locally so concurrent
    /// challenge projects do not share one working directory.
    pub workspace_root: Option<PathBuf>,
    /// Optional owning parent session ID propagated onto child worker scopes via
    /// [`harness_protocol::ParentSessionId`] for deterministic live event routing.
    pub parent_session_id: Option<SessionId>,
    /// Optional domain-specific completion guard and external progress feed.
    pub completion_guard: Option<Arc<dyn CompletionGuard>>,
    /// Optional generic goal tracker bridged from board facts, guard progress, and clues.
    pub goal_tracker: Option<Arc<dyn GoalMonitor>>,
    /// Optional generic inbox that receives control notices for guard progress, clues,
    /// and completion rejections.
    pub inbox: Option<Arc<SessionInbox>>,
    /// Optional live observer invoked at dispatch and completion boundaries with the latest board.
    pub board_observer: Option<Arc<dyn BoardObserver>>,
    /// Optional domain-specific prompt advisor appended to bootstrap and explore prompts.
    pub prompt_advisor: Option<Arc<dyn crate::prompts::PromptAdvisor>>,
}

impl Default for DispatcherConfig {
    fn default() -> Self {
        Self {
            bootstrap_enabled: true,
            max_iterations: 64,
            max_intents_per_reason: 3,
            time_budget_secs: None,
            time_budget_extension_secs: None,
            hint_provider: None,
            bootstrap_timeout_secs: Some(180),
            bootstrap_conclude_timeout_secs: Some(30),
            reason_timeout_secs: Some(120),
            explore_timeout_secs: Some(420),
            explore_conclude_timeout_secs: Some(120),
            max_parallel_explores: 1,
            initial_parallel_explores: 1,
            escalate_after_futile_rounds: 2,
            bootstrap_provider: None,
            reason_provider: None,
            explore_provider: None,
            intent_lease_ms: 5 * 60 * 1000,
            max_in_progress_per_lane: 1,
            worker_name: "blackboard-worker".into(),
            status_file: None,
            workspace_root: None,
            parent_session_id: None,
            completion_guard: None,
            goal_tracker: None,
            inbox: None,
            board_observer: None,
            prompt_advisor: None,
        }
    }
}

/// Why a dispatcher run stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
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
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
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

/// Capability interface for a blackboard orchestrator service (provider: orchestrator plugin).
pub trait Orchestrator: Send + Sync + 'static {
    /// Runs the dispatcher state machine against `board` and returns its final report.
    fn run<'a>(
        &'a self,
        board: &'a mut Board,
        config: &'a DispatcherConfig,
    ) -> BoxFuture<'a, Result<RunReport, OrchestrationError>>;
}

/// Writes `board` to `path` atomically (temp file + rename), creating parent directories.
///
/// # Errors
///
/// Returns filesystem or serialization errors.
pub fn save_board(path: &Path, board: &Board) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(board).map_err(std::io::Error::other)?;
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Reads a board snapshot previously written by [`save_board`].
///
/// # Errors
///
/// Returns filesystem or deserialization errors.
pub fn load_board(path: &Path) -> std::io::Result<Board> {
    let data = std::fs::read(path)?;
    serde_json::from_slice(&data).map_err(std::io::Error::other)
}
