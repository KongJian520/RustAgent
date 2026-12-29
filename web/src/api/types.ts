/**
 * Wire DTOs mirroring `crates/app/src/api/{sessions,events,providers}.rs`
 * and `crates/app/src/api.rs` exactly (preserving snake_case field names).
 */

export interface ApiErrorEnvelope {
  error: {
    code: string;
    message: string;
    details: Record<string, string>;
  };
}

// ---------------------------------------------------------------------------
// Sessions (`crates/app/src/api/sessions.rs`)
// ---------------------------------------------------------------------------

export type SessionStatus = "active" | "archived";
export type TurnStatus = "idle" | "running" | "completed" | "cancelled" | "failed";
export type MessageRole = "system" | "user" | "assistant" | "tool";
export type ControlAction = "stop";

export type ContentPart =
  | { type: "text"; text: string }
  | { type: "reasoning"; text: string }
  | {
      type: "image";
      mime_type: string;
      data_base64: string;
      name?: string;
    }
  | { type: "tool_call"; call_id: string; name: string; arguments: unknown }
  | {
      type: "tool_result";
      call_id: string;
      name: string;
      content: string;
      is_error: boolean;
    };

/** Inline image attachment accepted by `POST /api/sessions/{id}/inbox`. */
export interface ImageInput {
  mime_type: string;
  data_base64: string;
  name?: string;
}

export interface Message {
  role: MessageRole;
  parts: ContentPart[];
  usage?: TokenUsage | null;
  /** Turn that persisted this durable message; absent on legacy records. */
  turn_id?: string | null;
}

export interface SessionSummary {
  id: string;
  title?: string;
  status: SessionStatus;
  turn_status: TurnStatus;
  provider_id: string;
  model: string;
  preset_id: string;
  workspace_root: string;
  workspace_managed?: boolean;
  extra_roots?: string[];
  system_prompt_override?: string;
  created_at: string;
  updated_at: string;
}

export interface TokenUsage {
  prompt_tokens: number;
  completion_tokens: number;
  total_tokens: number;
  /** Prompt tokens served from the provider prompt cache. */
  cached_tokens?: number;
  /** Prompt tokens written into the provider prompt cache. */
  cache_creation_tokens?: number;
  /** Completion tokens spent on hidden reasoning. */
  reasoning_tokens?: number;
}

export interface ContextUsage {
  turn_id: string;
  provider_id: string;
  model_id: string;
  usage: TokenUsage;
}

export interface SessionUsage {
  total: TokenUsage;
  last_context: ContextUsage | null;
}

export interface ContextCompaction {
  summary: string;
  compacted_messages: number;
  tokens_before: number;
  tokens_after: number;
}

export interface SessionRecord {
  summary: SessionSummary;
  messages: Message[];
  usage: SessionUsage;
  last_seq: number;
  compaction?: ContextCompaction | null;
  /** In-flight turn id from the snapshot; absent/null when the session is idle. */
  active_turn_id?: string | null;
}

export interface CreateSessionRequest {
  id: string;
  title?: string;
  provider_id: string;
  model: string;
  preset_id?: string;
  workspace_root?: string;
  extra_roots?: string[];
  system_prompt_override?: string;
}

export interface UpdateSessionRequest {
  title?: string;
  status?: SessionStatus;
  preset_id?: string;
  provider_id?: string;
  model?: string;
  workspace_root?: string;
  extra_roots?: string[];
  /** Empty string clears the override on the server. */
  system_prompt_override?: string;
}

export interface SubmitInboxRequest {
  content: string;
  provider_id?: string;
  model?: string;
  images?: ImageInput[];
}

export interface SubmitInboxResponse {
  session_id: string;
  turn_id: string;
}

/**
 * `POST /api/sessions/{id}/regenerate`. Omitting `turn_id` rewinds the latest
 * legacy (untagged) turn; the fresh turn is delivered asynchronously over SSE.
 */
export interface RegenerateSessionRequest {
  turn_id?: string;
}

export type RegenerateSessionResponse = SubmitInboxResponse;

export interface ControlSessionRequest {
  action: ControlAction;
}

export interface CompactSessionResponse {
  session_id: string;
  compacted_messages: number;
  summary: string;
  tokens_before: number;
  tokens_after: number;
}

// ---------------------------------------------------------------------------
// Presets (`crates/app/src/presets.rs`, `GET /api/presets`)
// ---------------------------------------------------------------------------

export interface PresetInfo {
  id: string;
  name: string;
  description: string;
  tools: string[];
  system_prompt?: string | null;
  builtin: boolean;
}

export interface ToolInfo {
  name: string;
  description: string;
}

export interface PresetListResponse {
  presets: PresetInfo[];
  available_tools: ToolInfo[];
}

export interface CreatePresetRequest {
  id: string;
  name: string;
  description: string;
  system_prompt: string | null;
  tools: string[];
}

export interface UpdatePresetRequest {
  name: string;
  description: string;
  system_prompt: string | null;
  tools: string[];
}

// ---------------------------------------------------------------------------
// SSE Events (`crates/app/src/api/events.rs`, `GET /api/sessions/{id}/events`)
// `seq`, SSE `Last-Event-ID`, and resync `high_water_seq` are session-local.
// ---------------------------------------------------------------------------

export type SessionEvent =
  | {
      type: "session_created";
      provider_id: string;
      model: string;
      preset_id: string;
      workspace_root: string;
      extra_roots?: string[];
      system_prompt_override?: string;
      title?: string;
    }
  | { type: "session_deleted" }
  | {
      type: "turn_started";
      turn_id: string;
      user_message: Message;
    }
  | {
      type: "tool_call_started";
      turn_id: string;
      step: number;
      call_id: string;
      name: string;
      arguments: unknown;
    }
  | {
      type: "tool_call_finished";
      turn_id: string;
      step: number;
      call_id: string;
      content: string;
      is_error: boolean;
    }
  | {
      type: "message_added";
      turn_id: string;
      message: Message;
    }
  | {
      type: "model_usage_recorded";
      turn_id: string;
      provider_id: string;
      model_id: string;
      prompt_tokens: number;
      completion_tokens: number;
      total_tokens: number;
      cached_tokens?: number;
      cache_creation_tokens?: number;
      reasoning_tokens?: number;
    }
  | {
      type: "turn_completed";
      turn_id: string;
      outcome: "completed" | "max_steps_reached";
      final_text: string;
      steps_executed: number;
      prompt_tokens: number;
      completion_tokens: number;
      total_tokens: number;
    }
  | { type: "turn_cancelled"; turn_id: string }
  | { type: "turn_failed"; turn_id: string; error: string }
  | { type: "conversation_rewound"; keep_messages: number }
  | {
      type: "context_compacted";
      summary: string;
      compacted_messages: number;
      tokens_before: number;
      tokens_after: number;
    }
  | { type: "model_changed"; provider_id: string; model: string }
  | {
      type: "session_updated";
      title: string | null;
      status: SessionStatus;
      provider_id: string;
      model: string;
      preset_id: string;
      workspace_root: string;
      extra_roots?: string[];
      system_prompt_override?: string;
    };

export type ModelUsageRecordedEvent = Extract<
  SessionEvent,
  { type: "model_usage_recorded" }
>;

export interface DurableEventEnvelope {
  seq: number;
  session_id: string;
  timestamp: string;
  event: SessionEvent;
}

export interface StreamToolCall {
  call_id: string;
  name: string;
  arguments: unknown;
}

export type StreamDeltaKind = "text" | "reasoning" | "tool_call";

export interface StreamDeltaPayload {
  session_id: string;
  turn_id: string;
  stream_index: number;
  step: number;
  kind: StreamDeltaKind;
  /** Text/reasoning chunk; empty string for `tool_call` deltas. */
  delta: string;
  /** Present for `tool_call` deltas; absent for text/reasoning deltas. */
  tool_call?: StreamToolCall;
}

export interface ResyncPayload {
  reason: string;
  high_water_seq: number;
}

// ---------------------------------------------------------------------------
// Providers (`crates/app/src/api/providers.rs`)
// ---------------------------------------------------------------------------

export interface ModelDescriptor {
  id: string;
  name: string;
  enabled: boolean;
  context_window: number | null;
  max_output_tokens: number | null;
  input_modalities: string[] | null;
}

export interface ProviderResponse {
  id: string;
  name: string;
  protocol: string;
  base_url: string;
  credential_id: string | null;
  default_model: string | null;
  models: ModelDescriptor[];
}

export interface ProviderDiagnostic {
  provider_id: string | null;
  kind: string;
  using_last_good: boolean;
}

export interface ProviderListResponse {
  providers: ProviderResponse[];
  diagnostics: ProviderDiagnostic[];
}

export interface CreateProviderRequest {
  id: string;
  name: string;
  protocol: string;
  base_url: string;
  credential_id: string | null;
  default_model: string | null;
  models: ModelDescriptor[];
}

export interface UpdateProviderRequest {
  name: string;
  protocol: string;
  base_url: string;
  credential_id: string | null;
  default_model: string | null;
  models: ModelDescriptor[];
}

export interface DiscoverModelsRequest {
  protocol: string;
  base_url: string;
  api_key?: string | null;
}

export interface DiscoveredModelInfo {
  id: string;
  name?: string | null;
  context_window?: number | null;
  max_output_tokens?: number | null;
  input_modalities?: string[] | null;
}

export interface DiscoverModelsResponse {
  models: string[];
  details?: DiscoveredModelInfo[];
}

// ---------------------------------------------------------------------------
// Credentials (`crates/app/src/api.rs`)
// ---------------------------------------------------------------------------

export interface CredentialInfo {
  configured: boolean;
  writable: boolean;
  source: string | null;
  masked: string | null;
}

export interface SetCredentialRequest {
  value: string;
}

// ---------------------------------------------------------------------------
// Workspace Policy (`crates/app/src/api/workspace_policy.rs`)
// ---------------------------------------------------------------------------

export interface WorkspacePolicyResponse {
  global_allowed_roots: string[];
}

export interface UpdateWorkspacePolicyRequest {
  global_allowed_roots: string[];
}
