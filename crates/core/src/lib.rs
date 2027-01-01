//! Backend agent engine: execution loop, provider adapters, sessions, compaction, and tools.

pub mod agent;
pub mod compaction;
pub mod credential;
pub mod mcp;
pub mod model;
pub mod presets;
pub mod provider;
pub mod session;
pub mod sessions;
pub mod skills;
pub mod title;
pub mod tool_policy;
pub mod tools;
pub mod web_tools;
pub mod workspace;
pub mod workspace_policy;

pub use agent::{
    Agent, AgentContext, AgentError, AgentEvent, AgentEventSender, AgentExecutor, AgentInput,
    BudgetExceededScope, ContextBudget, DEFAULT_MAX_STEPS, DEFAULT_SUBAGENT_CONCURRENCY,
    DEFAULT_SUBAGENT_MAX_STEPS, DEFAULT_SUBAGENT_TIMEOUT_SECS, InternalPrompt, ReActExecutor,
    RunExitReason, SUBAGENT_SYSTEM_PROMPT_GUIDANCE, SequenceViolation, SubagentMode,
    SubagentRequest, SubagentResult, SubagentStatus, TODO_SYSTEM_PROMPT_GUIDANCE, TodoApplyOutcome,
    TodoConfig, TodoCounts, TodoExecutionPolicy, TodoItem, TodoList, TodoRuntimeState, TodoStatus,
    TodoValidationError, TokenCalibrator, TrimOutcome, TurnOutcome, TurnScope, TurnSummary,
    classify_exit, format_bounded_window, format_subagent_envelope, is_subagent_read_only_tool,
    prepare_model_request, trim_messages_for_budget, validate_sequence,
};
pub use credential::{
    CredentialError, CredentialId, CredentialInfo, CredentialStore, ExposeSecret,
    FileCredentialStore, MemoryCredentialStore, SecretString, mask_secret,
};
pub use mcp::{
    MCP_CALL_TOOL_NAME, MCP_LIST_TOOLS_NAME, McpCallOutput, McpCallTool, McpConfig, McpConfigStore,
    McpError, McpListToolsTool, McpManager, McpServerConfig, McpServerStatus, McpTestResult,
    McpToolInfo, McpToolLoading, McpTransportConfig,
};
pub use model::{
    CacheControl, ChatModel, ContentPart, FinishReason, IdError, ImagePart, JsonSpec, Message,
    ModelError, ModelId, ModelOptions, ModelRef, ModelRequest, ModelResponse, ModelStream,
    ModelStreamEvent, ProviderId, ProviderMeta, ReasoningEffort, ResponseFormat, Role, ServiceTier,
    TokenUsage, ToolCall, ToolChoice, Verbosity, validate_image_count, validate_image_part,
};
pub use session::{
    CompactionRecord, ContextUsage, EventEnvelope, EventPage, PresetId, SessionEvent, SessionId,
    SessionRecord, SessionStatus, SessionStore, SessionStoreError, SessionSummary, SessionUsage,
    StreamDelta, StreamDeltaKind, TurnId, TurnStatus,
};
pub use sessions::{BranchPoint, ConversationNode, ConversationTree, ConversationTreeNodeSummary};
pub use skills::{
    LOAD_SKILL_TOOL_NAME, LoadSkillTool, SkillError, SkillInfo, SkillRegistry, SkillSource,
    SkillsConfig,
};
pub use title::{ModelTitleGenerator, TitleError, TitleGenerator};
pub use tool_policy::{
    ApprovalBroker, ApprovalDecision, ApprovalRequest, AuthorizationOutcome, NewToolAuditEntry,
    PendingApproval, ToolAuditDecision, ToolAuditEntry, ToolAuditFilter, ToolAuditOutcome,
    ToolAuditPage, ToolAuditStore, ToolAuthorizer, ToolPermissionAction, ToolPermissionPolicy,
    ToolPermissionRule, ToolPermissionStore, ToolPolicyError,
};
pub use tools::{
    CurrentTimeTool, EditFileTool, ExecTool, GlobTool, GrepTool, ReadFileTool, ReadImageTool,
    SUBAGENT_TOOL_NAME, SubagentRunner, SubagentTool, TODO_WRITE_TOOL_NAME, TodoSink,
    TodoWriteTool, Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec, ToolStatus,
    WriteFileTool,
};
pub use web_tools::{
    DEFAULT_DEEPSEEK_BASE_URL, WEB_FETCH_TOOL_NAME, WEB_SEARCH_TOOL_NAME, WebFetchBackend,
    WebFetchTool, WebSearchBackend, WebSearchTool, WebToolsConfig, WebToolsError, WebToolsStore,
};
pub use workspace::{WorkspaceError, WorkspaceRoot};
pub use workspace_policy::{
    WorkspacePolicy, WorkspacePolicyError, WorkspacePolicyStore, canonicalize_roots,
};
