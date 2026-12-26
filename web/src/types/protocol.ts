export type SessionMode = string;
export type SessionStatus = "running" | "paused" | "done" | "stopped" | "error";
export type SteerIntent = "hint" | "dispatch" | "progress";

export interface WorkerRoleConfig {
  id: string;
  name: string;
  role: string;
  provider?: string | null;
  model?: string | null;
  lane: string;
  concurrency: number;
  promptAddon: string;
  enabled: boolean;
}

export interface ExecutionBackendConfig {
  mode: "local" | "docker" | string;
  dockerImage: string;
  dockerNetwork: string;
  dockerReadOnlyRoot: boolean;
}

export interface DispatcherTunables {
  bootstrapEnabled: boolean;
  maxIterations: number;
  initialParallelExplores?: number;
  maxParallelExplores: number;
  bootstrapTimeoutSecs: number;
  reasonTimeoutSecs: number;
  exploreTimeoutSecs: number;
  bootstrapProvider?: string | null;
  reasonProvider?: string | null;
  exploreProvider?: string | null;
  verifierEnabled?: boolean;
  workerRoster?: WorkerRoleConfig[];
}

export type CredentialSource = "store" | "env" | "none";

export interface CredentialInfo {
  keyRef: string;
  configured: boolean;
  source: CredentialSource;
  maskedPreview?: string | null;
  writable: boolean;
}

export type ModelModality = "text" | "image";

export interface ModelLimits {
  contextWindow?: number | null;
  maxOutputTokens?: number | null;
}

export interface DiscoveredModelInfo {
  id: string;
  name?: string | null;
  contextWindow?: number | null;
  maxOutputTokens?: number | null;
  inputModalities?: ModelModality[] | null;
}

export interface ProviderEntryView {
  name: string;
  preset: string;
  baseUrl: string;
  defaultModel: string;
  models: string[];
  modelModalities?: Record<string, ModelModality[]>;
  modelLimits?: Record<string, ModelLimits>;
  apiKeyEnv: string;
  timeoutSecs: number;
  maxConcurrency?: number | null;
  isDefault: boolean;
  credential: CredentialInfo;
}

export interface ProviderEntryPatch {
  name: string;
  preset?: string;
  baseUrl?: string;
  defaultModel?: string;
  models?: string[];
  modelModalities?: Record<string, ModelModality[]>;
  modelLimits?: Record<string, ModelLimits>;
  apiKeyEnv?: string;
  apiKey?: string;
  timeoutSecs?: number;
  maxConcurrency?: number | null;
}

export interface PluginRuntimeView {
  id: string;
  enabled: boolean;
}

export interface KernelSlotView {
  capability: string;
  pluginHint: string;
  mounted: boolean;
  detail: string;
}

export type SettingsScope = "host_control_plane" | "workspace";

export type SettingValueKind =
  | "bool"
  | "int"
  | "uint"
  | "float"
  | "string"
  | "path"
  | "string_list"
  | "secret"
  | "object";

export interface SettingFieldSchema {
  name: string;
  kind: SettingValueKind;
  doc: string;
  defaultValue?: unknown;
  secret?: boolean;
  optional?: boolean;
}

export interface SettingsSectionSchema {
  pluginId: string;
  doc: string;
  scope: SettingsScope;
  fields: SettingFieldSchema[];
}

export interface RuntimeConfigView {
  dispatcher: DispatcherTunables;
  defaultProvider: string;
  activeModel: string;
  providers: ProviderEntryView[];
  maxStepsPerTurn: number;
  skillsDirs: string[];
  plugins: PluginRuntimeView[];
  loadedTools: string[];
  kernelSlots: KernelSlotView[];
  modes?: string[];
  executionBackend?: ExecutionBackendConfig;
  settingsSchemas?: SettingsSectionSchema[];
  settingsSections?: Record<string, Record<string, unknown>>;
  profilePatchPath: string;
}

export interface RuntimeConfigPatch {
  dispatcher?: DispatcherTunables;
  defaultProvider?: string;
  activeModel?: string;
  providers?: ProviderEntryPatch[];
  maxStepsPerTurn?: number;
  skillsDirs?: string[];
  pluginToggles?: Record<string, boolean>;
  executionBackend?: ExecutionBackendConfig;
}

export interface RuntimeConfigUpdateResponse {
  added: string[];
  reloaded: string[];
  removed: string[];
  config: RuntimeConfigView;
}

export interface ToolCallItem {
  id: string;
  name: string;
  effect: string;
  summary: string;
  argsJson?: string;
  output?: string;
  artifactPath?: string;
  status: "running" | "done" | "error";
  startedAtMs?: number;
  finishedAtMs?: number;
  agentId?: string;
}

export type MessagePartRecord =
  | { type: "reasoning"; text: string }
  | { type: "text"; text: string }
  | { type: "tool"; callId: string };

export interface UploadedFileItem {
  name: string;
  relativePath: string;
  size: number;
  mime: string;
  uploadedAtMs: number;
}

export interface ChatMessageRecord {
  id: string;
  role: "user" | "assistant";
  model?: string;
  tag?: string;
  text: string;
  reasoning?: string;
  reasoningDuration?: string;
  tools?: ToolCallItem[];
  parts?: MessagePartRecord[];
  attachments?: UploadedFileItem[];
  createdAtMs: number;
}

export interface FactItem {
  key: string;
  val: string;
  source: string;
  evidence?: string[];
  fromIntent?: string;
  fromFacts?: string[];
  status?: "active" | "retired";
  retiredReason?: string;
  supersededBy?: string;
  tags?: string[];
  createdAtMs?: number;
}

export interface IntentNodeItem {
  id: string;
  description: string;
  from: string[];
  after: string[];
  creator: string;
  status: "open" | "claimed" | "concluded" | "abandoned";
  worker?: string;
  lane?: string;
  waitingOn?: string;
  conclusionFact?: string;
  conclusionNote?: string;
  createdAtMs: number;
}

export interface HintNodeItem {
  id: string;
  content: string;
  creator: string;
  createdAtMs: number;
}

export interface CompletionNodeItem {
  from: string[];
  description: string;
  by: string;
  createdAtMs: number;
}

export interface LaneItem {
  id: string;
  name: string;
  status: "ready" | "running" | "waiting" | "done";
  waitingOn: string | null;
}

export interface PlanStep {
  title: string;
  status: "done" | "in_progress" | "pending";
}

export interface JobItem {
  id: string;
  name: string;
  status: "running" | "done" | "failed";
  elapsed: string;
}

export interface InboxItem {
  id: string;
  text: string;
  intent: SteerIntent;
  consumed: boolean;
}

export interface AuditItem {
  time: string;
  event: string;
  detail: string;
}

export interface BoardSnapshot {
  facts: FactItem[];
  lanes: LaneItem[];
  intents: string[];
  origin?: string;
  goal?: string;
  revision?: number;
  intentNodes?: IntentNodeItem[];
  hints?: HintNodeItem[];
  completion?: CompletionNodeItem;
}

export interface WorkbenchSession {
  id: string;
  title: string;
  mode: SessionMode;
  status: SessionStatus;
  url: string;
  step: number;
  progress: number;
  contextPct: number;
  updatedAt: string;
  messages: ChatMessageRecord[];
  board: BoardSnapshot;
  plan: PlanStep[];
  jobs: JobItem[];
  inbox: InboxItem[];
  audit: AuditItem[];
  uploads?: UploadedFileItem[];
  /** Domain-specific flattened extension fields (e.g. candidateFlags in Cyber). */
  [extra: string]: unknown;
}

export type ServerSseEvent =
  | { type: "token.delta"; session_id: string; message_id: string; delta: string; channel: "text" | "reasoning" }
  | { type: "tool.lifecycle"; session_id: string; message_id: string; tool: ToolCallItem }
  | {
      type: "board.snapshot";
      session_id: string;
      board: BoardSnapshot;
      plan: PlanStep[];
      jobs: JobItem[];
      step: number;
      progress: number;
      context_pct: number;
    }
  | { type: "inbox.ack"; session_id: string; item: InboxItem }
  | { type: "audit.event"; session_id: string; entry: AuditItem }
  | { type: "session.status"; session_id: string; status: SessionStatus }
  | { type: string; session_id: string; [key: string]: unknown };
