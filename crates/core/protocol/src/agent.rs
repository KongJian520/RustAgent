//! Removable agent runner seam and unified multi-agent orchestration primitives.

use std::collections::BTreeMap;
use std::path::PathBuf;

use harness_kernel::{BoxFuture, Scope};
use serde::{Deserialize, Serialize};

use crate::error::ProtocolError;
use crate::id::{AgentId, SessionId, TurnId};
use crate::model::{ImageAttachment, TokenUsage};

/// Lifecycle state of an agent instance tracked by [`AgentDirectory`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRunState {
    /// Registered and awaiting input or a task.
    Idle,
    /// Actively executing a turn.
    Running,
    /// Suspended awaiting policy approval.
    WaitingApproval,
    /// Finished its assigned work cleanly.
    Completed,
    /// Terminated due to cancellation or disposal.
    Cancelled,
    /// Terminated with an error.
    Failed,
}

/// Workspace isolation mode requested when spawning an agent.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum WorkspaceMode {
    /// Share the parent's workspace directory directly.
    Shared,
    /// Share the parent's workspace in read-only mode.
    ReadOnly,
    /// Create an isolated git worktree bound to the spawned agent's scope.
    GitWorktree {
        /// Optional branch name prefix for the worktree.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch_prefix: Option<String>,
    },
    /// Bind the agent to a specific explicit directory path.
    Directory {
        /// Root directory path.
        path: PathBuf,
    },
}

/// User or coordinator input initiating a single agent turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnInput {
    /// Unique identifier for this turn.
    pub turn_id: TurnId,
    /// Primary prompt or instruction text.
    pub prompt: String,
    /// Optional image attachments passed into this turn's user message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageAttachment>,
    /// Optional structured metadata attached by an orchestrator (e.g. DAG node id).
    #[serde(default)]
    pub metadata: BTreeMap<String, serde_json::Value>,
}

/// Summary metrics emitted upon turn completion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnSummary {
    /// Final visible text response from the agent.
    pub final_text: String,
    /// Number of model/tool steps executed in this turn.
    pub steps_executed: u32,
    /// Aggregated token usage across all steps in this turn.
    pub usage: TokenUsage,
}

/// Outcome returned by [`AgentRunner::run_turn`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TurnOutcome {
    /// Turn finished normally.
    Completed(TurnSummary),
    /// Turn stopped because the agent's scope was cancelled.
    Cancelled {
        /// Partial summary accumulated before cancellation.
        partial: TurnSummary,
    },
    /// Turn reached its configured maximum step budget without finishing.
    MaxStepsReached {
        /// Partial summary accumulated up to the step limit.
        partial: TurnSummary,
    },
}

/// Execution context passed into a pluggable [`AgentRunner`].
#[derive(Debug, Clone)]
pub struct AgentContext {
    /// Session this agent belongs to.
    pub session_id: SessionId,
    /// Unique identifier of this agent instance.
    pub agent_id: AgentId,
    /// Logical role name (e.g. `"coordinator"`, `"researcher"`, `"reviewer"`).
    pub role: String,
    /// Kernel [`Scope`] owning this agent's cancellation, local overrides, and effects.
    pub scope: Scope,
}

/// Removable core execution loop contract (implemented by `runner/react`, `runner/acp`, etc.).
pub trait AgentRunner: Send + Sync + 'static {
    /// Stable identifier of the runner kind (e.g. `"react"`, `"acp"`).
    fn runner_kind(&self) -> &str;

    /// Executes a single turn for `agent` within its scoped environment.
    fn run_turn<'a>(
        &'a self,
        agent: &'a AgentContext,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<TurnOutcome, ProtocolError>>;
}
