//! Shared domain types, events, hooks, and plugin trait contracts for `ai-harness-rs`.
//!
//! All L1–L4 plugin crates depend solely on `harness-kernel` and `harness-protocol`,
//! communicating through capability injection (`Scope`) and typed events/interceptors
//! rather than direct crate-to-crate dependencies.

mod agent;
pub mod audit;
mod clock;
mod context;
mod control;
mod credentials;
mod error;
mod event;
mod goal;
mod hooks;
mod id;
mod io;
mod model;
mod paths;
mod policy;
pub mod sha256;
mod storage;
mod tool;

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
    /// Interface key for the skills registry capability.
    pub const SKILL_REGISTRY: &str = "harness.skills.registry";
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
    /// Interface key for [`crate::Orchestrator`].
    pub const ORCHESTRATOR: &str = "harness.orch.orchestrator";
    /// Interface key for [`crate::SessionInbox`].
    pub const SESSION_INBOX: &str = "harness.control.inbox";
    /// Interface key for the post-tool feedback plugin.
    pub const POST_TOOL_FEEDBACK: &str = "harness.feedback.post_tool";
    /// Interface key for [`crate::CredentialStore`].
    pub const CREDENTIAL_STORE: &str = "harness.credential.store";
    /// Interface key for [`crate::GoalMonitor`].
    pub const GOAL_MONITOR: &str = "harness.goal.monitor";
    /// Interface key for [`crate::GuardedToolExecutor`].
    pub const EFFECT_GUARD: &str = "harness.effect.guard";
    /// Interface key for plan management tools.
    pub const PLAN_TOOLS: &str = "harness.tools.plan";
    /// Interface key for background job management tools.
    pub const JOB_TOOLS: &str = "harness.tools.jobs";
    /// Interface key for workbench script execution tools.
    pub const WORKBENCH_TOOLS: &str = "harness.tools.workbench";
    /// Interface key for [`crate::HarnessPaths`].
    pub const HARNESS_PATHS: &str = "harness.paths";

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
    AgentContext, AgentRunState, AgentRunner, TurnInput, TurnOutcome, TurnSummary, WorkspaceMode,
};
pub use audit::{
    audit_sink_installed, event_kind, flush_audit_sink, install_audit_sink, record_audit,
    record_audit_envelope, AuditError, AuditRecord, AuditSink, CorrelationIds,
};
pub use clock::{Clock, SystemClock};
pub use context::{
    CompactionOutcome, CompactionRequest, ContextAssembleRequest, ContextAssembler, ContextBudget,
    ContextSection, ContextSectionKind, TokenCountSource,
};
pub use control::{ControlMessage, ControlPriority, ControlSource, SessionInbox};
pub use credentials::{mask_secret_preview, CredentialInfo, CredentialSource, CredentialStore};
pub use error::{ProtocolError, ProviderErrorKind};
pub use event::{now_unix_ms, EventEnvelope, HarnessEvent, ParentSessionId};
pub use goal::{GoalContinuationDecision, GoalMonitor};
pub use hooks::{
    AfterModelHook, AfterToolHook, BeforeAssembleHook, BeforeModelHook, BeforeToolHook,
    OnCompactionHook, ToolResultContext,
};
pub use id::{
    AgentId, ApprovalId, ControlMessageId, EffectId, EventId, GoalId, JobId, PlanItemId, SessionId,
    StepId, TaskId, ToolCallId, TurnId, WaitSignalId,
};
pub use io::read_stream_capped;
pub use model::{
    ChatMessage, ChatRequest, FinishReason, ImageAttachment, InputModality, MessageOrigin,
    MessageRole, ModelDelta, ModelEventStream, ModelProvider, ModelResponse, TokenUsage,
    ToolCallRequest,
};
pub use paths::HarnessPaths;
pub use policy::PolicyVerdict;
pub use storage::{EventLogStore, SessionMeta, StateStore};
pub use tool::{
    default_side_effect_idempotency_key, normalize_lexically, resolve_canonical_in_root,
    resolve_lexical_in_root, ConcurrencyClass, EffectClass, GuardedToolExecutor, OutputSink,
    OutputStream, Tool, ToolCapability, ToolExecContext, ToolFilter, ToolInvocation,
    ToolMutability, ToolOutput, ToolProgressKind, ToolProgressSignal, ToolRegistry, ToolSpec,
    ToolStatus, WorkspaceAccess, WorkspaceView,
};

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ProtocolError>();
    assert_send_sync::<EventEnvelope>();
    assert_send_sync::<HarnessEvent>();
    assert_send_sync::<ToolInvocation>();
    assert_send_sync::<AgentContext>();
    assert_send_sync::<ToolExecContext>();
    assert_send_sync::<ContextAssembleRequest>();
    assert_send_sync::<CorrelationIds>();
    assert_send_sync::<MessageOrigin>();
    assert_send_sync::<InputModality>();
    assert_send_sync::<ImageAttachment>();
    assert_send_sync::<SystemClock>();
    assert_send_sync::<ToolCapability>();
    assert_send_sync::<SessionInbox>();
    assert_send_sync::<EffectClass>();
    assert_send_sync::<HarnessPaths>();
};
