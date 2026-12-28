//! Provider-neutral agent execution abstractions, model contracts, and tools.

pub mod agent;
pub mod compaction;
pub mod credential;
pub mod model;
pub mod session;
pub mod tool;
pub mod tools;

pub use agent::{
    Agent, AgentContext, AgentError, AgentEvent, AgentEventSender, AgentExecutor, AgentInput,
    BudgetExceededScope, ContextBudget, DEFAULT_MAX_STEPS, ReActExecutor, SequenceViolation,
    TokenCalibrator, TrimOutcome, TurnOutcome, TurnScope, TurnSummary, prepare_model_request,
    trim_messages_for_budget, validate_sequence,
};
pub use credential::{
    CredentialError, CredentialId, CredentialInfo, CredentialStore, ExposeSecret,
    MemoryCredentialStore, SecretString, mask_secret,
};
pub use model::{
    ChatModel, ContentPart, FinishReason, IdError, Message, ModelError, ModelId, ModelOptions,
    ModelRef, ModelRequest, ModelResponse, ModelStream, ModelStreamEvent, ProviderId, ProviderMeta,
    Role, TokenUsage, ToolCall,
};
pub use session::{
    CompactionRecord, ContextUsage, EventEnvelope, EventPage, PresetId, SessionEvent, SessionId,
    SessionRecord, SessionStatus, SessionStore, SessionStoreError, SessionSummary, SessionUsage,
    StreamDelta, StreamDeltaKind, TurnId, TurnStatus,
};
pub use tool::{Tool, ToolOutput, ToolSpec, ToolStatus};
pub use tools::{CurrentTimeTool, ToolRegistry};
