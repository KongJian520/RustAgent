//! Removable agent runner seam and unified multi-agent orchestration primitives.

use std::collections::BTreeMap;
use std::path::PathBuf;

use harness_kernel::{BoxFuture, Scope, SlotName};
use serde::{Deserialize, Serialize};

use crate::error::ProtocolError;
use crate::id::{AgentId, SessionId, TaskId, TurnId};
use crate::model::TokenUsage;
use crate::tool::ToolFilter;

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

/// Request specification for spawning a new agent via [`AgentSpawner`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnAgentRequest {
    /// Session under which the agent operates.
    pub session_id: SessionId,
    /// Optional parent agent identifier (for Tree topology tracking).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent: Option<AgentId>,
    /// Human-readable role title (e.g. `"code-reviewer"`).
    pub role: String,
    /// Optional system prompt override or role instructions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// Optional runner capability slot name (defaults to default `AgentRunner` slot).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_slot: Option<SlotName>,
    /// Optional model provider slot name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_slot: Option<SlotName>,
    /// Tool attenuation filter applied to the child's scoped `ToolRegistry`.
    #[serde(default)]
    pub tool_filter: ToolFilter,
    /// Workspace isolation strategy.
    pub workspace_mode: WorkspaceMode,
}

/// Serializable status record stored in [`AgentDirectory`] and [`crate::StateStore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRecord {
    /// Agent identifier.
    pub agent_id: AgentId,
    /// Owning session identifier.
    pub session_id: SessionId,
    /// Optional parent agent identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent: Option<AgentId>,
    /// Bound kernel scope identifier.
    pub scope_id: harness_kernel::ScopeId,
    /// Role name.
    pub role: String,
    /// Runner kind powering this agent.
    pub runner_kind: String,
    /// Current lifecycle state.
    pub state: AgentRunState,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_ms: i64,
}

/// Handle returned after spawning an agent via [`AgentSpawner`].
#[derive(Debug, Clone)]
pub struct AgentHandle {
    /// Execution context including the forked [`Scope`].
    pub context: AgentContext,
    /// Runner kind assigned to this agent.
    pub runner_kind: String,
}

/// Shared multi-agent directory tracking active and historical agents.
pub trait AgentDirectory: Send + Sync + 'static {
    /// Looks up an agent record by identifier.
    fn get(&self, agent_id: AgentId) -> Option<AgentRecord>;

    /// Lists all agents belonging to `session_id` in deterministic creation order.
    fn list_by_session(&self, session_id: SessionId) -> Vec<AgentRecord>;

    /// Updates an agent's lifecycle state.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::AgentNotFound`] if `agent_id` is unknown.
    fn set_state(&self, agent_id: AgentId, state: AgentRunState) -> Result<(), ProtocolError>;

    /// Requests cancellation of an agent and its descendant scopes.
    fn cancel(&self, agent_id: AgentId) -> BoxFuture<'_, Result<(), ProtocolError>>;
}

/// Unified primitive for spawning scoped agents across Tree, Swarm, Graph, and ACP topologies.
pub trait AgentSpawner: Send + Sync + 'static {
    /// Forks a child scope from `parent_scope`, applies tool/workspace attenuation, and registers
    /// the new agent in [`AgentDirectory`].
    fn spawn<'a>(
        &'a self,
        parent_scope: &'a Scope,
        request: SpawnAgentRequest,
    ) -> BoxFuture<'a, Result<AgentHandle, ProtocolError>>;
}

/// Destination address for an inter-agent [`AgentMessage`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "target", rename_all = "snake_case")]
pub enum MessageTarget {
    /// Direct message to a specific agent.
    Direct {
        /// Recipient agent identifier.
        agent_id: AgentId,
    },
    /// Publish to a named topic (e.g. a swarm channel or DAG stage).
    Topic {
        /// Topic name.
        topic: String,
    },
    /// Broadcast to all active agents in the same session.
    Broadcast {
        /// Session identifier.
        session_id: SessionId,
    },
}

/// Message exchanged between agents over [`Mailbox`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMessage {
    /// Owning session identifier.
    pub session_id: SessionId,
    /// Sender agent identifier.
    pub from: AgentId,
    /// Delivery target.
    pub to: MessageTarget,
    /// Text body of the message.
    pub body: String,
    /// Optional structured payload (e.g. DAG edge data or artifact pointer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
    /// Creation timestamp in Unix epoch milliseconds.
    pub timestamp_ms: i64,
}

/// Unified messaging primitive supporting Tree request/reply, Swarm peer chat, and DAG edges.
pub trait Mailbox: Send + Sync + 'static {
    /// Delivers a message and persists it if backed by state storage.
    fn send(&self, message: AgentMessage) -> BoxFuture<'_, Result<(), ProtocolError>>;

    /// Drains pending messages addressed to `agent_id`.
    fn drain_inbox(
        &self,
        agent_id: AgentId,
    ) -> BoxFuture<'_, Result<Vec<AgentMessage>, ProtocolError>>;
}

/// Lifecycle state of a task on the shared [`TaskBoard`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// Waiting for dependencies or an available agent.
    Pending,
    /// Claimed and actively being worked on.
    InProgress,
    /// Finished with output/artifacts.
    Done,
    /// Failed and requires intervention or retry.
    Failed,
    /// Explicitly skipped or cancelled.
    Cancelled,
}

/// A unit of shared work tracked on [`TaskBoard`] (used by Swarm and Graph orchestrators).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskItem {
    /// Unique task identifier.
    pub task_id: TaskId,
    /// Owning session identifier.
    pub session_id: SessionId,
    /// Short imperative title.
    pub title: String,
    /// Detailed assignment instructions.
    pub description: String,
    /// Current status.
    pub status: TaskStatus,
    /// Agent that currently owns this task, if claimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<AgentId>,
    /// Upstream tasks that must reach `Done` before this task becomes claimable.
    #[serde(default)]
    pub depends_on: Vec<TaskId>,
    /// Optional completion result summary or artifact reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// Optimistic-concurrency version counter.
    pub version: u64,
}

/// Shared coordination blackboard for Swarm task claiming and Graph/DAG tracking.
pub trait TaskBoard: Send + Sync + 'static {
    /// Creates a new task on the board.
    fn create(&self, task: TaskItem) -> BoxFuture<'_, Result<TaskItem, ProtocolError>>;

    /// Lists all tasks for `session_id` in deterministic order.
    fn list(&self, session_id: SessionId) -> BoxFuture<'_, Result<Vec<TaskItem>, ProtocolError>>;

    /// Atomically claims a `Pending` task whose dependencies are all `Done`.
    fn claim(
        &self,
        task_id: TaskId,
        owner: AgentId,
        expected_version: u64,
    ) -> BoxFuture<'_, Result<TaskItem, ProtocolError>>;

    /// Updates a task's status and optional result summary.
    fn update_status(
        &self,
        task_id: TaskId,
        status: TaskStatus,
        result: Option<String>,
        expected_version: u64,
    ) -> BoxFuture<'_, Result<TaskItem, ProtocolError>>;
}
