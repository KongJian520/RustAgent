/**
 * Wire DTOs generated from Rust (`crates/app/src/api/*.rs` and
 * `crates/core/src/{model,presets,session}.rs`) via `ts-rs`.
 *
 * Regenerate with:
 *   UPDATE_TS_BINDINGS=1 cargo test -p harness-app export_ts_bindings
 */

export type {
  ApiErrorDetail,
  ApiErrorEnvelope,
  ApprovalDecision,
  ApprovalResolvedPayload,
  AuthStatusResponse,
  BranchPoint,
  CompactSessionResponse,
  ContentPart,
  ContextCompaction,
  ContextUsage,
  ControlSessionRequest,
  ConversationTreeNodeSummary,
  CreatePresetRequest,
  CreateProviderRequest,
  CreateSessionRequest,
  CredentialInfo,
  DiscoveredModelInfo,
  DiscoverModelsRequest,
  DiscoverModelsResponse,
  DurableEventEnvelope,
  ImageInput,
  LoginRequest,
  McpConfig,
  McpServerConfig,
  McpServerListResponse,
  McpServerStatus,
  McpTestResult,
  McpToolInfo,
  McpToolLoading,
  McpTransportConfig,
  Message,
  MessageRole,
  ModelDescriptor,
  PendingApproval,
  PendingApprovalListResponse,
  PresetInfo,
  PresetListResponse,
  ProviderDiagnostic,
  ProviderListResponse,
  ProviderResponse,
  ReasoningEffort,
  RegenerateSessionRequest,
  ResyncPayload,
  SelectBranchRequest,
  SessionEvent,
  SessionRecord,
  SessionStatus,
  SessionSummary,
  SessionUsage,
  SetCredentialRequest,
  SkillInfo,
  SkillListResponse,
  SkillSource,
  SkillsConfig,
  StreamDeltaPayload,
  StreamToolCall,
  SubmitInboxRequest,
  SubmitInboxResponse,
  TokenUsage,
  ToolAuditDecision,
  ToolAuditEntry,
  ToolAuditOutcome,
  ToolAuditPage,
  ToolInfo,
  ToolPermissionAction,
  ToolPermissionPolicy,
  ToolPermissionRule,
  TurnStatus,
  UpdatePresetRequest,
  UpdateProviderRequest,
  UpdateSessionRequest,
  UpdateWorkspacePolicyRequest,
  UploadedFileResponse,
  UploadSessionFilesResponse,
  WebFetchBackend,
  WebSearchBackend,
  WebToolsConfig,
  WorkspacePolicyResponse,
} from "./generated";

import type {
  ControlSessionRequest,
  SessionEvent,
  StreamDeltaPayload,
  SubmitInboxResponse,
} from "./generated";

export type ControlAction = ControlSessionRequest["action"];
export type StreamDeltaKind = StreamDeltaPayload["kind"];
export type RegenerateSessionResponse = SubmitInboxResponse;
export type ModelUsageRecordedEvent = Extract<
  SessionEvent,
  { type: "model_usage_recorded" }
>;
