//! Shared domain types, events, hooks, and plugin trait contracts for `ai-harness-rs`.
//!
//! All L1–L4 plugin crates depend solely on `harness-kernel` and `harness-protocol`,
//! communicating through capability injection (`Scope`) and typed events/interceptors
//! rather than direct crate-to-crate dependencies.

mod agent;
pub mod audit;
mod board;
mod context;
mod error;
mod event;
mod hooks;
mod id;
mod model;
mod orchestration;
mod policy;
mod storage;
mod tool;
mod ui;

/// Standard capability interface identifiers used in [`harness_kernel::PluginManifest`].
pub mod capability {
    use harness_kernel::{CapabilityKey, SlotName};

    /// Interface key for [`crate::ModelProvider`].
    pub const MODEL_PROVIDER: &str = "harness.model.provider";
    /// Interface key for [`crate::EventLogStore`].
    pub const EVENT_LOG_STORE: &str = "harness.storage.event_log";
    /// Interface key for [`crate::StateStore`].
    pub const STATE_STORE: &str = "harness.storage.state";
    /// Interface key for [`crate::ToolRegistry`].
    pub const TOOL_REGISTRY: &str = "harness.tool.registry";
    /// Interface key for [`crate::WorkspaceView`].
    pub const WORKSPACE_VIEW: &str = "harness.workspace.view";
    /// Interface key for [`crate::PolicyGate`].
    pub const POLICY_GATE: &str = "harness.policy.gate";
    /// Interface key for [`crate::ContextAssembler`].
    pub const CONTEXT_ASSEMBLER: &str = "harness.context.assembler";
    /// Interface key for [`crate::AgentRunner`].
    pub const AGENT_RUNNER: &str = "harness.agent.runner";
    /// Interface key for [`crate::AgentDirectory`].
    pub const AGENT_DIRECTORY: &str = "harness.agent.directory";
    /// Interface key for [`crate::AgentSpawner`].
    pub const AGENT_SPAWNER: &str = "harness.agent.spawner";
    /// Interface key for [`crate::Mailbox`].
    pub const MAILBOX: &str = "harness.agent.mailbox";
    /// Interface key for [`crate::TaskBoard`].
    pub const TASK_BOARD: &str = "harness.agent.task_board";
    /// Interface key for [`crate::UiRegistry`].
    pub const UI_REGISTRY: &str = "harness.web.ui_registry";
    /// Interface key for [`crate::Orchestrator`].
    pub const ORCHESTRATOR: &str = "harness.orch.orchestrator";

    /// Helper building a default-slot [`CapabilityKey`] for a well-known interface constant.
    #[must_use]
    pub fn key(interface: &'static str) -> CapabilityKey {
        CapabilityKey::new(interface)
    }

    /// Helper building a named-slot [`CapabilityKey`] for a well-known interface constant.
    #[must_use]
    pub fn named(interface: &'static str, slot: SlotName) -> CapabilityKey {
        CapabilityKey::with_slot(interface, slot)
    }
}

pub use agent::{
    AgentContext, AgentDirectory, AgentHandle, AgentMessage, AgentRecord, AgentRunState,
    AgentRunner, AgentSpawner, Mailbox, MessageTarget, SpawnAgentRequest, TaskBoard, TaskItem,
    TaskStatus, TurnInput, TurnOutcome, TurnSummary, WorkspaceMode,
};
pub use audit::{
    AuditRecord, AuditSink, audit_sink_installed, install_audit_sink, record_audit,
    record_audit_envelope,
};
pub use board::{Board, Completion, Fact, Hint, Intent, IntentStatus, TaskKind};
pub use context::{
    CompactionOutcome, CompactionRequest, ContextAssembler, ContextBudget, ContextSection,
    ContextSectionKind,
};
pub use error::ProtocolError;
pub use event::{EventEnvelope, HarnessEvent, now_unix_ms};
pub use hooks::{
    AfterModelHook, AfterToolHook, BeforeModelHook, BeforeSpawnHook, BeforeToolHook,
    OnCompactionHook, ToolResultContext,
};
pub use id::{AgentId, ApprovalId, EventId, SessionId, StepId, TaskId, ToolCallId, TurnId};
pub use model::{
    ChatMessage, ChatRequest, FinishReason, MessageRole, ModelDelta, ModelEventStream,
    ModelProvider, ModelResponse, TokenUsage, ToolCallRequest,
};
pub use orchestration::{
    DispatcherConfig, OrchestrationError, Orchestrator, RunReport, StopReason, TaskExecutor,
    TaskRecord, TaskRequest, load_board, save_board,
};
pub use policy::{
    ApprovalDecision, ApprovalMemoryEntry, ApprovalRequest, ApprovalScope, PolicyContext,
    PolicyGate, PolicyHook, PolicyVerdict,
};
pub use storage::{EventLogStore, SessionMeta, StateStore};
pub use tool::{
    ConcurrencyClass, OutputSink, OutputStream, Tool, ToolExecContext, ToolFilter, ToolInvocation,
    ToolMutability, ToolOutput, ToolRegistry, ToolSpec, ToolStatus, WorkspaceAccess, WorkspaceView,
};
pub use ui::{SlotRegion, UiPanel, UiRegistry, UiSlot};

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ProtocolError>();
    assert_send_sync::<EventEnvelope>();
    assert_send_sync::<HarnessEvent>();
    assert_send_sync::<ToolInvocation>();
    assert_send_sync::<AgentContext>();
    assert_send_sync::<ToolExecContext>();
};
