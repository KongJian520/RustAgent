//! HTTP DTOs, session snapshots, and SSE event payloads for the generic workbench server.

mod config;
mod events;
mod session;

pub(crate) use config::{
    DiscoverModelsRequest, DiscoverModelsResponse, ProviderEntryPatch, RuntimeConfigPatch,
    SetCredentialRequest,
};
pub use config::{
    DiscoveredModelInfo, DispatcherTunables, ExecutionBackendConfig, KernelSlotView,
    ModelLimitsView, PluginRuntimeView, ProviderEntryView, RuntimeConfigUpdateResponse,
    RuntimeConfigView, ServerConfig, WorkerRoleConfig,
};
pub(crate) use events::{ControlRequest, CreateSessionRequest, InboxRequest};
pub use events::{CoreSseEvent, ServerSseEvent};
pub use session::{
    AuditItem, BoardSnapshot, ChatMessageRecord, ChatRole, CompletionNodeItem, FactItem,
    FactStatusView, HintNodeItem, InboxItem, IntentNodeItem, IntentStatusView, JobItem,
    JobItemStatus, LaneItem, LaneStatus, MessagePartRecord, PlanStep, PlanStepStatus, SessionMode,
    SessionStatus, SteerIntent, ToolCallItem, ToolCallStatus, UploadedFileItem, WorkbenchSession,
};
