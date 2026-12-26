//! Server, provider, dispatcher, and runtime configuration DTOs.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;

use harness_kernel::ProfileDocument;
use harness_protocol::CredentialInfo;
use serde::{Deserialize, Serialize};

/// Configuration for the embedded HTTP + SSE workbench server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Socket address to bind (e.g. `127.0.0.1:8787`).
    pub bind: SocketAddr,
    /// Active declarative profile used to boot the kernel (mutated via runtime hot-reconcile).
    pub profile: ProfileDocument,
    /// Directory where per-session snapshots and state are persisted.
    pub state_dir: PathBuf,
    /// Optional path to built frontend static assets (`web/dist`).
    pub static_dir: Option<PathBuf>,
    /// Optional API bearer token protecting `/api/*` routes.
    ///
    /// Required whenever `bind` is a non-loopback address (can also be supplied via
    /// the `HARNESS_API_TOKEN` environment variable).
    pub api_token: Option<String>,
}

/// Configurable worker role in a multi-agent orchestration roster.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRoleConfig {
    /// Stable role identifier (e.g. `worker-planner`, `worker-executor`).
    pub id: String,
    /// Human-readable role name.
    pub name: String,
    /// Role category (e.g. `planner` | `executor` | `reviewer` | `custom`).
    pub role: String,
    /// Optional named provider slot override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Optional model override label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Preferred execution lane affinity.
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

fn default_generic_worker_roster() -> Vec<WorkerRoleConfig> {
    vec![
        WorkerRoleConfig {
            id: "worker-planner".to_owned(),
            name: "规划分析 (Planner)".to_owned(),
            role: "planner".to_owned(),
            provider: None,
            model: None,
            lane: "plan".to_owned(),
            concurrency: 1,
            prompt_addon: "拆解目标、盘点上下文并沉淀带有原始证据的结构化 Fact。".to_owned(),
            enabled: true,
        },
        WorkerRoleConfig {
            id: "worker-executor".to_owned(),
            name: "任务执行 (Executor)".to_owned(),
            role: "executor".to_owned(),
            provider: None,
            model: None,
            lane: "execute".to_owned(),
            concurrency: 2,
            prompt_addon: "基于已确认的 Fact 执行验证与推进，避免重复走已作废假设。".to_owned(),
            enabled: true,
        },
        WorkerRoleConfig {
            id: "worker-reviewer".to_owned(),
            name: "复核校验 (Reviewer)".to_owned(),
            role: "reviewer".to_owned(),
            provider: None,
            model: None,
            lane: "review".to_owned(),
            concurrency: 1,
            prompt_addon: "独立复核关键产出与结论证据链，过滤假阳性并确认目标完整性。".to_owned(),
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

/// Live orchestrator dispatcher tunables and worker roster (editable from the Web UI without restart).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatcherTunables {
    /// Whether to attempt a direct bootstrap pass before reasoning.
    pub bootstrap_enabled: bool,
    /// Hard cap on worker tasks per autonomous session.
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
    /// Enable evidence-chain completion guard before accepting completion.
    #[serde(default = "default_true")]
    pub verifier_enabled: bool,
    /// Multi-agent worker role roster configured via `/presets`.
    #[serde(default = "default_generic_worker_roster")]
    pub worker_roster: Vec<WorkerRoleConfig>,
}

impl Default for DispatcherTunables {
    fn default() -> Self {
        Self {
            bootstrap_enabled: true,
            max_iterations: 40,
            initial_parallel_explores: 1,
            max_parallel_explores: 1,
            bootstrap_timeout_secs: 180,
            reason_timeout_secs: 120,
            explore_timeout_secs: 420,
            bootstrap_provider: None,
            reason_provider: None,
            explore_provider: None,
            verifier_enabled: true,
            worker_roster: default_generic_worker_roster(),
        }
    }
}

/// Per-model token capacity limits exposed over the workbench runtime config API.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelLimitsView {
    /// Total context window size in tokens (e.g. `131072`, `1048576`, `4194304`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// Maximum output tokens per generation (e.g. `8192`, `65536`, `131072`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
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
    /// Per-model context window and max output token limits.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_limits: BTreeMap<String, ModelLimitsView>,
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
    /// Registered workbench session driver mode IDs (e.g. `["chat"]` or `["chat", "solve"]`).
    #[serde(default)]
    pub modes: Vec<String>,
    /// Live orchestrator dispatcher tunables.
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
    /// Auto-derived typed settings schemas registered by kernel plugins.
    #[serde(default)]
    pub settings_schemas: Vec<harness_kernel::SettingsSectionSchema>,
    /// Current per-plugin settings values projected as JSON (secrets redacted).
    #[serde(default)]
    pub settings_sections: BTreeMap<String, serde_json::Value>,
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
    pub(crate) model_limits: Option<BTreeMap<String, ModelLimitsView>>,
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

/// Rich metadata for a single model returned by `POST /api/providers/discover-models`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredModelInfo {
    /// Canonical model identifier (`data[].id`).
    pub id: String,
    /// Optional human-readable display name (`data[].name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Context window size in tokens, if advertised by upstream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// Maximum output tokens per generation, if advertised by upstream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    /// Supported input modalities (e.g. `["text", "image"]`), if advertised by upstream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_modalities: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DiscoverModelsResponse {
    pub(crate) models: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) details: Vec<DiscoveredModelInfo>,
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
