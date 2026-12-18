//! Unified event envelope and domain event enum shared across logging, storage, and Web SSE.

use harness_kernel::{PluginId, ScopeId};
use serde::{Deserialize, Serialize};

use crate::agent::{AgentRunState, MessageTarget, TaskStatus, TurnSummary};
use crate::id::{AgentId, ApprovalId, EventId, SessionId, StepId, TaskId, ToolCallId, TurnId};
use crate::model::{ChatMessage, ModelDelta};
use crate::policy::ApprovalDecision;
use crate::tool::{OutputStream, ToolStatus};

/// Returns the current wall-clock time in Unix epoch milliseconds.
#[must_use]
pub fn now_unix_ms() -> i64 {
    let duration = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

/// Persisted and broadcastable wrapper carrying causal tree links and routing metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventEnvelope {
    /// Unique `UUIDv7` identifier for this event record.
    pub event_id: EventId,
    /// Causal parent event forming a Session Tree (enables Fork and Replay).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<EventId>,
    /// Monotonic sequence number within the session.
    pub seq: u64,
    /// Creation timestamp in Unix epoch milliseconds.
    pub timestamp_ms: i64,
    /// Associated session identifier, if session-scoped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Associated agent identifier, if agent-scoped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Kernel scope emitting this event.
    pub scope_id: ScopeId,
    /// Strongly typed event payload.
    pub payload: HarnessEvent,
}

/// Domain events flowing through `EventBus`, JSONL logs, SQLite projections, and Web SSE streams.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HarnessEvent {
    /// A plugin was mounted into the active kernel.
    PluginMounted {
        /// Plugin identifier.
        plugin_id: PluginId,
        /// Assigned scope identifier.
        scope_id: ScopeId,
    },
    /// A plugin and its bound scope were disposed.
    PluginDisposed {
        /// Plugin identifier.
        plugin_id: PluginId,
        /// Disposed scope identifier.
        scope_id: ScopeId,
    },
    /// A profile reconciliation completed.
    ProfileReconciled {
        /// Newly mounted plugins.
        added: Vec<PluginId>,
        /// Removed plugins.
        removed: Vec<PluginId>,
        /// Reloaded plugins.
        reloaded: Vec<PluginId>,
    },

    /// A user or orchestrator turn began.
    TurnStarted {
        /// Turn identifier.
        turn_id: TurnId,
        /// Input prompt text.
        prompt: String,
    },
    /// Incremental model streaming delta.
    ModelDelta {
        /// Active turn identifier.
        turn_id: TurnId,
        /// Active step identifier.
        step_id: StepId,
        /// Streamed delta chunk.
        delta: ModelDelta,
    },
    /// Materialized conversation message persisted into the durable session tree.
    MessageRecorded {
        /// Active turn identifier.
        turn_id: TurnId,
        /// Optional step identifier producing this message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step_id: Option<StepId>,
        /// Complete materialized message (user, assistant, or tool observation).
        message: ChatMessage,
    },
    /// A turn completed.
    TurnFinished {
        /// Turn identifier.
        turn_id: TurnId,
        /// Final turn summary.
        summary: TurnSummary,
    },

    /// A tool execution started after passing policy evaluation.
    ToolCallStarted {
        /// Tool call identifier.
        call_id: ToolCallId,
        /// Tool name.
        tool: String,
        /// Invocation arguments JSON.
        arguments: serde_json::Value,
    },
    /// Live streaming chunk emitted by an in-flight tool (e.g. shell stdout/stderr).
    ToolOutputChunk {
        /// Tool call identifier.
        call_id: ToolCallId,
        /// Stream origin.
        stream: OutputStream,
        /// Chunk text.
        chunk: String,
    },
    /// A tool execution finished.
    ToolCallFinished {
        /// Tool call identifier.
        call_id: ToolCallId,
        /// Terminal status.
        status: ToolStatus,
        /// Optional artifact path when output was spilled to disk.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        artifact_path: Option<String>,
    },

    /// Policy engine suspended a tool call and requested human approval.
    ApprovalRequested {
        /// Approval identifier.
        approval_id: ApprovalId,
        /// Target tool name.
        tool: String,
        /// Tool arguments JSON.
        arguments: serde_json::Value,
        /// Prompt hint for the reviewer.
        hint: String,
    },
    /// A pending approval request was resolved.
    ApprovalResolved {
        /// Approval identifier.
        approval_id: ApprovalId,
        /// Chosen decision.
        decision: ApprovalDecision,
    },

    /// Context engine compacted older conversation history into a summary checkpoint.
    ContextCompacted {
        /// Number of older records folded.
        folded_records: usize,
        /// Optional checkpoint event identifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkpoint_event_id: Option<EventId>,
    },

    /// A new agent was spawned in the session.
    AgentSpawned {
        /// New agent identifier.
        agent_id: AgentId,
        /// Optional parent agent identifier.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_agent: Option<AgentId>,
        /// Runner kind powering the agent.
        runner_kind: String,
        /// Logical role name.
        role: String,
    },
    /// An agent transitioned lifecycle states.
    AgentStateChanged {
        /// Agent identifier.
        agent_id: AgentId,
        /// New lifecycle state.
        state: AgentRunState,
    },
    /// An agent sent a message via the shared mailbox.
    AgentMessageSent {
        /// Sender agent identifier.
        from: AgentId,
        /// Delivery target.
        to: MessageTarget,
        /// Brief preview of the message body.
        preview: String,
    },
    /// A task on the shared task board was created or updated.
    TaskBoardUpdated {
        /// Task identifier.
        task_id: TaskId,
        /// New task status.
        status: TaskStatus,
        /// Current owner, if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner: Option<AgentId>,
    },
}
