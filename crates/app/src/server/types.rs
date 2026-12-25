//! HTTP DTOs, session snapshots, and SSE event payloads for the workbench server.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;

use harness_kernel::ProfileDocument;
use harness_orch_blackboard::DispatcherConfig;
use harness_protocol::CredentialInfo;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
/// Configuration for the embedded HTTP + SSE workbench server.
pub struct ServerConfig {
    /// Socket address to bind (e.g. `127.0.0.1:8787`).
    pub bind: SocketAddr,
    /// Active declarative profile used to boot the kernel (mutated via runtime hot-reconcile).
    pub profile: ProfileDocument,
    /// Directory where per-session board snapshots and state are persisted.
    pub state_dir: PathBuf,
    /// Optional path to built frontend static assets (`web/dist`).
    pub static_dir: Option<PathBuf>,
}

/// Execution mode for a workbench session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    /// Autonomous blackboard orchestration (`Orchestrator::run`).
    Solve,
    /// Direct multi-turn `ReAct` chat (`AgentRunner::run_turn`).
    Chat,
}

impl SessionMode {
    /// Returns the canonical [`super::driver::SessionDriver`] identifier for this mode.
    #[must_use]
    pub const fn as_driver_id(self) -> &'static str {
        match self {
            Self::Solve => "solve",
            Self::Chat => "chat",
        }
    }
}

/// Session lifecycle status mirrored to the frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    /// Actively executing.
    Running,
    /// Paused by user request.
    Paused,
    /// Finished cleanly.
    Done,
    /// Force-terminated by user request.
    Stopped,
    /// Terminated with an error.
    Error,
}

/// Steering action submitted from the frontend composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteerIntent {
    /// Inject a non-disruptive hint into `SessionInbox`.
    Hint,
    /// Dispatch a high-priority direction or next chat turn.
    Dispatch,
    /// Request a structured progress summary.
    Progress,
}

/// Runtime-mutable blackboard dispatcher tunables (editable from the Web UI without restart).
/// Configurable worker role in the multi-agent topology roster.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRoleConfig {
    /// Stable role identifier (e.g. `recon`, `solver`, `verifier`).
    pub id: String,
    /// Human-readable role name.
    pub name: String,
    /// Role category (`recon` | `solver` | `exploit` | `verifier` | `custom`).
    pub role: String,
    /// Optional named provider slot override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Optional model override label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Preferred blackboard lane affinity.
    #[serde(default)]
    pub lane: String,
    /// Max concurrency for this worker role.
    #[serde(default = "default_one_usize")]
    pub concurrency: usize,
    /// Optional prompt addon / mission brief.
    #[serde(default)]
    pub prompt_addon: String,
    /// Whether this worker role is active.
    #[serde(default = "default_true")]
    pub enabled: bool,
}

const fn default_one_usize() -> usize {
    1
}

const fn default_true() -> bool {
    true
}

fn default_worker_roster() -> Vec<WorkerRoleConfig> {
    vec![
        WorkerRoleConfig {
            id: "worker-recon".to_owned(),
            name: "侦察枚举 (Recon)".to_owned(),
            role: "recon".to_owned(),
            provider: None,
            model: None,
            lane: "recon".to_owned(),
            concurrency: 1,
            prompt_addon: "优先枚举端点、协议、版本与隐藏入口，并沉淀带原始证据的 Fact。"
                .to_owned(),
            enabled: true,
        },
        WorkerRoleConfig {
            id: "worker-solver".to_owned(),
            name: "核心攻防 (Solver)".to_owned(),
            role: "solver".to_owned(),
            provider: None,
            model: None,
            lane: "exploit".to_owned(),
            concurrency: 2,
            prompt_addon: "基于已确认的 Fact 构造可复现验证脚本与利用链，不重复走已作废假设。"
                .to_owned(),
            enabled: true,
        },
        WorkerRoleConfig {
            id: "worker-verifier".to_owned(),
            name: "核验防误报 (Verifier)".to_owned(),
            role: "verifier".to_owned(),
            provider: None,
            model: None,
            lane: "verify".to_owned(),
            concurrency: 1,
            prompt_addon: "独立复现候选 Flag 与结论证据链，过滤假阳性并检查是否存在多 Flag。"
                .to_owned(),
            enabled: true,
        },
    ]
}

/// Runtime view/patch for `tools.local` process execution backend (`local` | `docker`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionBackendConfig {
    /// Execution mode (`local` | `docker`).
    pub mode: String,
    /// Docker image when `mode == "docker"`.
    pub docker_image: String,
    /// Docker network mode (`bridge` | `host` | `none`).
    pub docker_network: String,
    /// Mount container rootfs read-only (workspace remains writable).
    pub docker_read_only_root: bool,
}

impl Default for ExecutionBackendConfig {
    fn default() -> Self {
        Self {
            mode: "local".to_owned(),
            docker_image: "ubuntu:24.04".to_owned(),
            docker_network: "bridge".to_owned(),
            docker_read_only_root: false,
        }
    }
}

/// Live blackboard dispatcher tunables and worker roster.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatcherTunables {
    /// Whether to attempt a direct bootstrap pass before reasoning.
    pub bootstrap_enabled: bool,
    /// Hard cap on worker tasks per solve session.
    pub max_iterations: usize,
    /// Starting explore concurrency (enables immediate multi-worker fan-out).
    #[serde(default = "default_one_usize")]
    pub initial_parallel_explores: usize,
    /// Maximum concurrent explore workers.
    pub max_parallel_explores: usize,
    /// Bootstrap timeout in seconds.
    pub bootstrap_timeout_secs: u64,
    /// Reason timeout in seconds.
    pub reason_timeout_secs: u64,
    /// Explore timeout in seconds.
    pub explore_timeout_secs: u64,
    /// Optional named provider override for bootstrap tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap_provider: Option<String>,
    /// Optional named provider override for reason/orchestrator tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_provider: Option<String>,
    /// Optional named provider override for explore worker tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explore_provider: Option<String>,
    /// Enable evidence-chain completion guard before accepting solve completion.
    #[serde(default = "default_true")]
    pub verifier_enabled: bool,
    /// Multi-agent worker role roster configured via `/presets`.
    #[serde(default = "default_worker_roster")]
    pub worker_roster: Vec<WorkerRoleConfig>,
}

impl Default for DispatcherTunables {
    fn default() -> Self {
        let base = DispatcherConfig::default();
        Self {
            bootstrap_enabled: base.bootstrap_enabled,
            max_iterations: base.max_iterations,
            initial_parallel_explores: base.initial_parallel_explores,
            max_parallel_explores: base.max_parallel_explores,
            bootstrap_timeout_secs: base.bootstrap_timeout_secs.unwrap_or(180),
            reason_timeout_secs: base.reason_timeout_secs.unwrap_or(120),
            explore_timeout_secs: base.explore_timeout_secs.unwrap_or(420),
            bootstrap_provider: None,
            reason_provider: None,
            explore_provider: None,
            verifier_enabled: true,
            worker_roster: default_worker_roster(),
        }
    }
}

/// Runtime view of a single configured OpenAI-compatible provider slot.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderEntryView {
    /// Permanent provider slot name (e.g. `deepseek`, `openai`, `local-vllm`).
    pub name: String,
    /// Optional provider preset (e.g. `deepseek`).
    pub preset: String,
    /// Effective OpenAI-compatible base URL.
    pub base_url: String,
    /// Effective default/active model identifier (`default_model` in `ProviderEntryConfig`).
    pub default_model: String,
    /// Enabled model identifiers configured for this provider.
    #[serde(default)]
    pub models: Vec<String>,
    /// Per-model supported input modalities (e.g. `["text", "image"]`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_modalities: BTreeMap<String, Vec<String>>,
    /// Environment variable / managed credential reference name (e.g. `DEEPSEEK_API_KEY`).
    pub api_key_env: String,
    /// Per-request timeout in seconds.
    pub timeout_secs: u64,
    /// Optional per-provider concurrency cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrency: Option<usize>,
    /// Whether this provider backs the default unnamed `dyn ModelProvider` slot.
    pub is_default: bool,
    /// Write-only redacted credential status resolved via `dyn CredentialStore`.
    pub credential: CredentialInfo,
}

/// Single plugin row exposed to the runtime settings UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRuntimeView {
    /// Plugin identifier string (e.g. `orch.blackboard`).
    pub id: String,
    /// Whether the plugin is currently enabled in the active profile.
    pub enabled: bool,
}

/// Full runtime configuration payload returned by `GET /api/runtime/config`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeConfigView {
    /// Live blackboard dispatcher tunables.
    pub dispatcher: DispatcherTunables,
    /// Active default provider slot name.
    pub default_provider: String,
    /// Active model identifier on the default provider.
    #[serde(default)]
    pub active_model: String,
    /// All configured OpenAI-compatible provider slots with write-only credential status.
    pub providers: Vec<ProviderEntryView>,
    /// Active `runner.react` max steps per turn.
    pub max_steps_per_turn: u32,
    /// Configured skill directories.
    pub skills_dirs: Vec<String>,
    /// All plugins declared in the active profile with enabled state.
    pub plugins: Vec<PluginRuntimeView>,
    /// Live tools currently registered in the kernel's `ToolRegistry`.
    #[serde(default)]
    pub loaded_tools: Vec<String>,
    /// Live microkernel capability trait slots resolved directly from the root scope.
    #[serde(default)]
    pub kernel_slots: Vec<KernelSlotView>,
    /// Process execution backend configuration (`local` | `docker`).
    #[serde(default)]
    pub execution_backend: ExecutionBackendConfig,
    /// Filesystem path of the persisted runtime profile overlay (`profile.patch.toml`).
    #[serde(default)]
    pub profile_patch_path: String,
}

/// Live status of a single microkernel capability slot.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KernelSlotView {
    /// Capability trait name (e.g. `Orchestrator`, `AgentRunner`).
    pub capability: String,
    /// Typical plugin ID supplying this slot.
    pub plugin_hint: String,
    /// Whether an implementation is currently resolved in the kernel root scope.
    pub mounted: bool,
    /// Short human-readable runtime detail.
    pub detail: String,
}

/// Patch payload accepted by `PATCH /api/runtime/config` to hot-reconcile the live kernel.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeConfigPatch {
    pub(crate) dispatcher: Option<DispatcherTunables>,
    pub(crate) default_provider: Option<String>,
    pub(crate) active_model: Option<String>,
    pub(crate) providers: Option<Vec<ProviderEntryPatch>>,
    pub(crate) max_steps_per_turn: Option<u32>,
    pub(crate) skills_dirs: Option<Vec<String>>,
    pub(crate) plugin_toggles: Option<HashMap<String, bool>>,
    pub(crate) execution_backend: Option<ExecutionBackendConfig>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProviderEntryPatch {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) preset: Option<String>,
    #[serde(default)]
    pub(crate) base_url: Option<String>,
    #[serde(default)]
    pub(crate) default_model: Option<String>,
    #[serde(default)]
    pub(crate) models: Option<Vec<String>>,
    #[serde(default)]
    pub(crate) model_modalities: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default)]
    pub(crate) api_key_env: Option<String>,
    #[serde(default)]
    pub(crate) api_key: Option<String>,
    #[serde(default)]
    pub(crate) timeout_secs: Option<u64>,
    #[serde(default)]
    pub(crate) max_concurrency: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetCredentialRequest {
    pub(crate) secret: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiscoverModelsRequest {
    pub(crate) base_url: String,
    #[serde(default)]
    pub(crate) api_key_env: Option<String>,
    #[serde(default)]
    pub(crate) api_key_override: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiscoverModelsResponse {
    pub(crate) models: Vec<String>,
}

/// Reconcile summary returned by `PATCH /api/runtime/config`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeConfigUpdateResponse {
    /// Plugins newly mounted during hot-reconcile.
    pub added: Vec<String>,
    /// Plugins reloaded due to settings changes.
    pub reloaded: Vec<String>,
    /// Plugins removed/disabled during hot-reconcile.
    pub removed: Vec<String>,
    /// Updated effective runtime configuration.
    pub config: RuntimeConfigView,
}

/// Tool call display card synchronized over SSE.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallItem {
    /// Unique tool call identifier.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Effect classification badge.
    pub effect: String,
    /// Short one-line summary.
    pub summary: String,
    /// Raw JSON arguments if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_json: Option<String>,
    /// Collected output text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Optional artifact path when large tool output was spilled to disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<String>,
    /// Execution status (`running` | `done` | `error`).
    pub status: String,
    /// Tool start timestamp in Unix epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    /// Tool completion timestamp in Unix epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<i64>,
    /// Optional owning agent identifier from the event envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

/// Ordered content segment preserving exact interleaving of assistant prose and tool calls.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MessagePartRecord {
    /// Assistant chain-of-thought / reasoning chunk.
    Reasoning {
        /// Reasoning text content.
        text: String,
    },
    /// Assistant narrative text chunk.
    Text {
        /// Text content.
        text: String,
    },
    /// Reference to a tool call in `ChatMessageRecord::tools` by `id`.
    Tool {
        /// Matching [`ToolCallItem::id`].
        #[serde(rename = "callId")]
        call_id: String,
    },
}

/// Chat message persisted in the workbench session view.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessageRecord {
    /// Message identifier.
    pub id: String,
    /// Author role (`user` | `assistant`).
    pub role: String,
    /// Optional subtle pill tag (e.g. `目标任务`, `线索注入`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// Visible message prose.
    pub text: String,
    /// Optional reasoning/thinking text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// Optional formatted reasoning duration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_duration: Option<String>,
    /// Tool calls invoked during this assistant message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolCallItem>,
    /// Chronologically interleaved text and tool call segments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<MessagePartRecord>,
    /// Optional workspace files uploaded alongside this message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<UploadedFileItem>,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_ms: i64,
}

impl ChatMessageRecord {
    pub(crate) fn user(
        id: String,
        tag: Option<String>,
        text: String,
        attachments: Vec<UploadedFileItem>,
    ) -> Self {
        let parts = if text.is_empty() {
            Vec::new()
        } else {
            vec![MessagePartRecord::Text { text: text.clone() }]
        };
        Self {
            id,
            role: "user".to_owned(),
            tag,
            text,
            reasoning: None,
            reasoning_duration: None,
            tools: Vec::new(),
            parts,
            attachments,
            created_at_ms: harness_protocol::now_unix_ms(),
        }
    }

    pub(crate) fn assistant_text(id: String, tag: Option<String>, text: String) -> Self {
        let parts = if text.is_empty() {
            Vec::new()
        } else {
            vec![MessagePartRecord::Text { text: text.clone() }]
        };
        Self {
            id,
            role: "assistant".to_owned(),
            tag,
            text,
            reasoning: None,
            reasoning_duration: None,
            tools: Vec::new(),
            parts,
            attachments: Vec::new(),
            created_at_ms: harness_protocol::now_unix_ms(),
        }
    }
}

/// Metadata for a file uploaded into a session's isolated `workspace/uploads/` directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedFileItem {
    /// Sanitized file name saved under `uploads/`.
    pub name: String,
    /// Relative path inside the session workspace (e.g. `uploads/challenge.zip`).
    pub relative_path: String,
    /// File size in bytes.
    pub size: u64,
    /// Reported or inferred MIME content type.
    pub mime: String,
    /// Upload timestamp in Unix epoch milliseconds.
    pub uploaded_at_ms: i64,
}

/// Fact row rendered in the inspector drawer and blackboard DAG.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactItem {
    /// Fact identifier or key.
    pub key: String,
    /// Confirmed description.
    pub val: String,
    /// Creator or source label.
    pub source: String,
    /// Supporting raw evidence snippets.
    #[serde(default)]
    pub evidence: Vec<String>,
    /// Intent that produced this fact, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_intent: Option<String>,
    /// Upstream facts referenced by this fact.
    #[serde(default)]
    pub from_facts: Vec<String>,
    /// Fact status (`active` | `retired`).
    #[serde(default = "default_active_status")]
    pub status: String,
    /// Optional reason why this fact was retired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_reason: Option<String>,
    /// Optional superseding fact ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    /// Domain/classification tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Creation timestamp in Unix epoch milliseconds.
    #[serde(default)]
    pub created_at_ms: i64,
}

fn default_active_status() -> String {
    "active".to_owned()
}

/// Structured intent node for the live Blackboard DAG canvas.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntentNodeItem {
    /// Intent identifier (e.g. `i1`).
    pub id: String,
    /// Intent description.
    pub description: String,
    /// Upstream fact IDs triggering this intent.
    #[serde(default)]
    pub from: Vec<String>,
    /// Upstream intent IDs this intent depends on.
    #[serde(default)]
    pub after: Vec<String>,
    /// Creator agent or user.
    pub creator: String,
    /// Intent status (`open` | `claimed` | `concluded` | `abandoned`).
    pub status: String,
    /// Worker currently claiming or executing this intent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    /// Execution lane label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    /// Blocking wait handle, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    /// Fact ID produced when this intent concluded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion_fact: Option<String>,
    /// Optional conclusion/abandonment note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion_note: Option<String>,
    /// Creation timestamp in Unix epoch milliseconds.
    #[serde(default)]
    pub created_at_ms: i64,
}

/// Operator or system hint node on the blackboard.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HintNodeItem {
    /// Hint identifier (e.g. `h1`).
    pub id: String,
    /// Hint content.
    pub content: String,
    /// Creator label.
    pub creator: String,
    /// Creation timestamp in Unix epoch milliseconds.
    #[serde(default)]
    pub created_at_ms: i64,
}

/// Completion node on the blackboard.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionNodeItem {
    /// Supporting fact IDs.
    #[serde(default)]
    pub from: Vec<String>,
    /// Completion summary.
    pub description: String,
    /// Agent that declared completion.
    pub by: String,
    /// Creation timestamp in Unix epoch milliseconds.
    #[serde(default)]
    pub created_at_ms: i64,
}

/// Manual verification status for an extracted candidate flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CandidateFlagStatus {
    /// Awaiting user verification.
    Pending,
    /// Confirmed correct by the user.
    Verified,
    /// Rejected by the user and sent back to the AI.
    Rejected,
}

/// Candidate flag extracted from blackboard facts, completion, or tool output.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateFlagItem {
    /// Stable flag identifier within the session.
    pub id: String,
    /// Extracted flag string (e.g. `flag{...}`).
    pub value: String,
    /// Provenance label (e.g. `fact:f3`, `completion`, `tool:call_1`).
    pub source: String,
    /// Current manual verification status.
    pub status: CandidateFlagStatus,
    /// Optional operator feedback note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Detection timestamp in Unix epoch milliseconds.
    pub detected_at_ms: i64,
    /// Optional review timestamp in Unix epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at_ms: Option<i64>,
}

/// Execution lane row rendered in the inspector drawer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaneItem {
    /// Lane identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Lane state (`ready` | `running` | `waiting` | `done`).
    pub status: String,
    /// Optional blocking wait label.
    pub waiting_on: Option<String>,
}

/// Goal/plan checklist step.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanStep {
    /// Step title.
    pub title: String,
    /// Step status (`done` | `in_progress` | `pending`).
    pub status: String,
}

/// Background job entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobItem {
    /// Job identifier.
    pub id: String,
    /// Job display name.
    pub name: String,
    /// Job status (`running` | `done` | `failed`).
    pub status: String,
    /// Formatted elapsed duration.
    pub elapsed: String,
}

/// Operator steering message recorded in `SessionInbox`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxItem {
    /// Unique inbox item identifier.
    pub id: String,
    /// Message text.
    pub text: String,
    /// Steering intent.
    pub intent: SteerIntent,
    /// Whether the runner/dispatcher has consumed it.
    pub consumed: bool,
}

/// Compact audit stream entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditItem {
    /// Timestamp label.
    pub time: String,
    /// Event name.
    pub event: String,
    /// Short detail text.
    pub detail: String,
}

/// Serialized blackboard projection sent to the frontend.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardSnapshot {
    /// Confirmed facts.
    pub facts: Vec<FactItem>,
    /// Execution lanes.
    pub lanes: Vec<LaneItem>,
    /// Open exploration intents (summary list).
    pub intents: Vec<String>,
    /// Initial challenge/task origin text.
    #[serde(default)]
    pub origin: String,
    /// Active board goal.
    #[serde(default)]
    pub goal: String,
    /// Current blackboard revision number.
    #[serde(default)]
    pub revision: u64,
    /// Full structured intent nodes for DAG rendering.
    #[serde(default)]
    pub intent_nodes: Vec<IntentNodeItem>,
    /// Operator hints injected onto the board.
    #[serde(default)]
    pub hints: Vec<HintNodeItem>,
    /// Optional board completion node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<CompletionNodeItem>,
}

/// Complete session payload returned by `GET /api/sessions` and `POST /api/sessions`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchSession {
    /// Public string session identifier.
    pub id: String,
    /// Session display title.
    pub title: String,
    /// Execution mode.
    pub mode: SessionMode,
    /// Lifecycle status.
    pub status: SessionStatus,
    /// Optional target URL for `solve` mode.
    pub url: String,
    /// Completed step count.
    pub step: u32,
    /// Progress percentage (`0..=100`).
    pub progress: u8,
    /// Estimated context usage percentage (`0..=100`).
    pub context_pct: u8,
    /// Human-readable recency label.
    pub updated_at: String,
    /// Conversation message list.
    pub messages: Vec<ChatMessageRecord>,
    /// Blackboard projection.
    pub board: BoardSnapshot,
    /// Plan checklist.
    pub plan: Vec<PlanStep>,
    /// Active/completed background jobs.
    pub jobs: Vec<JobItem>,
    /// Steering inbox records.
    pub inbox: Vec<InboxItem>,
    /// Audit event log.
    pub audit: Vec<AuditItem>,
    /// Extracted candidate flags awaiting or completing manual verification.
    #[serde(default)]
    pub candidate_flags: Vec<CandidateFlagItem>,
    /// Files uploaded into the session's isolated `workspace/uploads/` directory.
    #[serde(default)]
    pub uploads: Vec<UploadedFileItem>,
    /// Extensible per-mode structured state for pluggable `SessionDriver` implementations.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub mode_state: serde_json::Value,
}

/// Wire-format SSE event matching `web/src/types/protocol.ts`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum ServerSseEvent {
    /// Incremental assistant text or reasoning chunk.
    #[serde(rename = "token.delta")]
    TokenDelta {
        /// Owning session identifier.
        session_id: String,
        /// Target assistant message identifier.
        message_id: String,
        /// Appended text delta.
        delta: String,
        /// Target channel (`text` | `reasoning`).
        channel: &'static str,
    },
    /// Tool execution started, updated, or completed.
    #[serde(rename = "tool.lifecycle")]
    ToolLifecycle {
        /// Owning session identifier.
        session_id: String,
        /// Target assistant message identifier.
        message_id: String,
        /// Updated tool card.
        tool: ToolCallItem,
    },
    /// Updated blackboard projection.
    #[serde(rename = "board.snapshot")]
    BoardSnapshot {
        /// Owning session identifier.
        session_id: String,
        /// Latest blackboard state.
        board: BoardSnapshot,
        /// Projected plan steps from real blackboard intents.
        plan: Vec<PlanStep>,
        /// Active wait/job handles from real blackboard lanes.
        jobs: Vec<JobItem>,
        /// Current step index.
        step: u32,
        /// Progress percentage.
        progress: u8,
        /// Estimated context window utilization percentage.
        context_pct: u8,
    },
    /// Confirmation that an inbox message was enqueued/consumed.
    #[serde(rename = "inbox.ack")]
    InboxAck {
        /// Owning session identifier.
        session_id: String,
        /// Inbox entry.
        item: InboxItem,
    },
    /// Audit event appended to the inspector timeline.
    #[serde(rename = "audit.event")]
    AuditEvent {
        /// Owning session identifier.
        session_id: String,
        /// Audit row.
        entry: AuditItem,
    },
    /// Session status transition.
    #[serde(rename = "session.status")]
    SessionStatus {
        /// Owning session identifier.
        session_id: String,
        /// New lifecycle status.
        status: SessionStatus,
    },
    /// Candidate flag list updated (extracted or reviewed).
    #[serde(rename = "flags.updated")]
    FlagsUpdated {
        /// Owning session identifier.
        session_id: String,
        /// Complete candidate flag list for the session.
        flags: Vec<CandidateFlagItem>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreateSessionRequest {
    pub(crate) mode: SessionMode,
    #[serde(default)]
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) prompt: String,
    #[serde(default)]
    pub(crate) defer_start: bool,
}

#[derive(Debug, Deserialize)]
pub(crate) struct InboxRequest {
    pub(crate) intent: SteerIntent,
    pub(crate) content: String,
    #[serde(default)]
    pub(crate) attachments: Vec<UploadedFileItem>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ControlRequest {
    pub(crate) action: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReviewFlagRequest {
    pub(crate) action: String,
    #[serde(default)]
    pub(crate) continue_solving: Option<bool>,
    #[serde(default)]
    pub(crate) note: Option<String>,
}
