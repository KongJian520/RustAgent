//! HTTP & SSE workbench server bridging `ai-harness` (`Kernel` hot-reconcile, `Orchestrator`,
//! `BoardObserver`, `AgentRunner`, `SessionInbox`, and `EventBus`) to the React
//! (`@base-ui/react` + `@assistant-ui/react`) workbench UI.

use std::collections::{BTreeMap, HashMap};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use axum::extract::{DefaultBodyLimit, Multipart, Path, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use futures_util::Stream;
use harness_kernel::{
    BusRecvError, Kernel, PluginConfigEntry, PluginId, ProfileDocument, ReloadMode, Scope,
};
use harness_orch_blackboard::{
    Board, BoardObserver, CompletionGuard, CompletionVerdict, DispatcherConfig, FactStatus,
    IntentStatus, Orchestrator, RunReport, StopReason, load_board, save_board,
};
use harness_protocol::{
    AgentContext, AgentId, AgentRunner, ConcurrencyClass, ControlMessage, ControlPriority,
    ControlSource, CredentialInfo, CredentialSource, CredentialStore, EventEnvelope, HarnessEvent,
    ImageAttachment, MessageRole, ModelDelta, ModelProvider, ProtocolError, SessionId,
    SessionInbox, StateStore, Tool, ToolExecContext, ToolInvocation, ToolMutability, ToolOutput,
    ToolRegistry, ToolSpec, ToolStatus, TurnId, TurnInput, TurnOutcome, WorkspaceAccess,
    WorkspaceView, now_unix_ms,
};
use harness_tools_local::LocalWorkspace;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use tokio_util::sync::CancellationToken;
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;
use tracing::Instrument;

/// Configuration for [`serve_workbench`].
#[derive(Debug, Clone)]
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
            prompt_addon: "优先枚举端点、协议、版本与隐藏入口，并沉淀带原始证据的 Fact。".to_owned(),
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
            prompt_addon: "基于已确认的 Fact 构造可复现验证脚本与利用链，不重复走已作废假设。".to_owned(),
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
            prompt_addon: "独立复现候选 Flag 与结论证据链，过滤假阳性并检查是否存在多 Flag。".to_owned(),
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

#[derive(Debug)]
struct EvidenceCompletionGuard;

impl CompletionGuard for EvidenceCompletionGuard {
    fn validate_completion(&self, board: &Board) -> CompletionVerdict {
        // Allow 1-shot bootstrap completion when only the initial seed fact (`f1`) exists.
        if board.facts.len() <= 1 {
            return CompletionVerdict::Allow;
        }
        let has_evidenced_fact = board
            .facts
            .iter()
            .any(|f| f.status == FactStatus::Active && !f.evidence.is_empty());
        if !has_evidenced_fact {
            return CompletionVerdict::Reject(
                "Verifier 门禁拒绝提前完结：当前没有附带可复现原始证据（evidence）的有效 Fact，请先执行验证并沉淀证据后再申报完成。".to_owned(),
            );
        }
        CompletionVerdict::Allow
    }
}

struct ReportFlagTool {
    state: AppState,
}

impl Tool for ReportFlagTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "report_flag".to_owned(),
            description: "Explicitly report a discovered CTF flag with its exact value and reproducible evidence to the user for manual verification. Call this immediately whenever you obtain a candidate flag instead of only printing it in text.".to_owned(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "flag": {
                        "type": "string",
                        "description": "Exact discovered flag string, e.g. flag{...}"
                    },
                    "evidence": {
                        "type": "string",
                        "description": "Reproducible command, HTTP request/response, or output excerpt proving how the flag was obtained"
                    },
                    "source": {
                        "type": "string",
                        "description": "Optional short source label (e.g. bootstrap, intent:i2, /flag.php)"
                    },
                    "note": {
                        "type": "string",
                        "description": "Optional brief context or note about whether additional flags may exist"
                    }
                },
                "required": ["flag"]
            }),
            mutability: ToolMutability::ReadOnly,
            concurrency: ConcurrencyClass::Parallel,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> harness_kernel::BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let flag_value = call
                .arguments
                .get("flag")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            if flag_value.is_empty() {
                return Ok(ToolOutput::error(
                    "report_flag requires a non-empty 'flag' string argument.",
                ));
            }
            let evidence = call
                .arguments
                .get("evidence")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let source_label = call
                .arguments
                .get("source")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map_or_else(|| "tool:report_flag".to_owned(), |s| format!("report_flag:{s}"));
            let note_raw = call
                .arguments
                .get("note")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);

            let combined_note = match (note_raw, evidence) {
                (Some(n), Some(ev)) => Some(format!("{n}\n证据: {ev}")),
                (Some(n), None) => Some(n),
                (None, Some(ev)) => Some(format!("证据: {ev}")),
                (None, None) => None,
            };

            let mut already_reported = false;
            if let Some(rt) = resolve_target_session(&self.state, Some(ctx.session_id)) {
                let mut updated_flags: Option<Vec<CandidateFlagItem>> = None;
                rt.update_snapshot(|s| {
                    if let Some(existing) = s.candidate_flags.iter_mut().find(|f| f.value == flag_value) {
                        already_reported = true;
                        if existing.note.is_none() && combined_note.is_some() {
                            existing.note.clone_from(&combined_note);
                            updated_flags = Some(s.candidate_flags.clone());
                        }
                    } else {
                        let next_idx = s.candidate_flags.len() + 1;
                        s.candidate_flags.push(CandidateFlagItem {
                            id: format!("flag-{next_idx}-{}", now_unix_ms()),
                            value: flag_value.clone(),
                            source: source_label.clone(),
                            status: CandidateFlagStatus::Pending,
                            note: combined_note.clone(),
                            detected_at_ms: now_unix_ms(),
                            reviewed_at_ms: None,
                        });
                        updated_flags = Some(s.candidate_flags.clone());
                    }
                });
                if let Some(flags) = updated_flags {
                    rt.emit(ServerSseEvent::FlagsUpdated {
                        session_id: rt.public_id.clone(),
                        flags,
                    });
                }
                push_audit(
                    &rt,
                    "FlagReported",
                    format!("{flag_value} ({source_label})"),
                );
            }

            let msg = if already_reported {
                format!(
                    "Flag `{flag_value}` was already recorded for user verification. Continue checking if additional flags exist, or emit your final JSON conclusion."
                )
            } else {
                format!(
                    "Flag `{flag_value}` has been reported to the user for manual verification (source={source_label}). If all objectives are met, emit your final JSON conclusion; otherwise continue investigating remaining targets."
                )
            };
            Ok(ToolOutput::ok(msg))
        })
    }
}

fn register_workbench_tools(state: &AppState) {
    if let Some(registry) = state.kernel.root_scope().resolve::<dyn ToolRegistry>() {
        let _ = registry.unregister("report_flag");
        if let Err(err) = registry.register(Arc::new(ReportFlagTool {
            state: state.clone(),
        })) {
            tracing::warn!(error = %err, "failed to register report_flag workbench tool");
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
    /// Live tools currently registered in the kernel's ToolRegistry.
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
struct RuntimeConfigPatch {
    dispatcher: Option<DispatcherTunables>,
    default_provider: Option<String>,
    active_model: Option<String>,
    providers: Option<Vec<ProviderEntryPatch>>,
    max_steps_per_turn: Option<u32>,
    skills_dirs: Option<Vec<String>>,
    plugin_toggles: Option<HashMap<String, bool>>,
    execution_backend: Option<ExecutionBackendConfig>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderEntryPatch {
    name: String,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    default_model: Option<String>,
    #[serde(default)]
    models: Option<Vec<String>>,
    #[serde(default)]
    model_modalities: Option<BTreeMap<String, Vec<String>>>,
    #[serde(default)]
    api_key_env: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    max_concurrency: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetCredentialRequest {
    secret: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscoverModelsRequest {
    base_url: String,
    #[serde(default)]
    api_key_env: Option<String>,
    #[serde(default)]
    api_key_override: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscoverModelsResponse {
    models: Vec<String>,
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

struct SessionRuntime {
    session_id: SessionId,
    public_id: String,
    board_path: PathBuf,
    session_path: PathBuf,
    workspace_dir: PathBuf,
    snapshot: RwLock<WorkbenchSession>,
    inbox: Arc<SessionInbox>,
    tx: broadcast::Sender<ServerSseEvent>,
    cancel: RwLock<CancellationToken>,
    task_handle: RwLock<Option<tokio::task::JoinHandle<()>>>,
    active_scope_cancel: RwLock<Option<CancellationToken>>,
}

impl SessionRuntime {
    fn emit(&self, event: ServerSseEvent) {
        let _ = self.tx.send(event);
    }

    fn read_snapshot(&self) -> WorkbenchSession {
        self.snapshot
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn persist_snapshot_locked(path: &PathBuf, snap: &WorkbenchSession) {
        if let Some(parent) = path.parent()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            tracing::warn!(path = %parent.display(), error = %err, "failed to create session directory");
            return;
        }
        match serde_json::to_string_pretty(snap) {
            Ok(json) => {
                if let Err(err) = std::fs::write(path, json) {
                    tracing::warn!(path = %path.display(), error = %err, "failed to persist session.json");
                }
            }
            Err(err) => {
                tracing::warn!(session_id = %snap.id, error = %err, "failed to serialize session snapshot");
            }
        }
    }

    fn update_snapshot(&self, f: impl FnOnce(&mut WorkbenchSession)) {
        let mut guard = self
            .snapshot
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut guard);
        guard.context_pct = estimate_context_pct(&guard);
        guard.updated_at = time_label();
        Self::persist_snapshot_locked(&self.session_path, &guard);
    }

    fn current_cancel(&self) -> CancellationToken {
        self.cancel
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn reset_cancel(&self) -> CancellationToken {
        let next = CancellationToken::new();
        *self
            .cancel
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = next.clone();
        next
    }

    fn set_task_handle(&self, handle: tokio::task::JoinHandle<()>) {
        let mut guard = self
            .task_handle
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(prev) = guard.replace(handle) {
            prev.abort();
        }
    }

    fn clear_task_handle(&self) {
        let _ = self
            .task_handle
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let _ = self
            .active_scope_cancel
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }

    fn set_scope_cancel(&self, token: CancellationToken) {
        *self
            .active_scope_cancel
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(token);
    }

    fn abort_active_task(&self) -> bool {
        self.current_cancel().cancel();
        if let Some(scope_cancel) = self
            .active_scope_cancel
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            scope_cancel.cancel();
        }
        if let Some(handle) = self
            .task_handle
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let was_running = !handle.is_finished();
            handle.abort();
            return was_running;
        }
        false
    }
}

fn clear_active_solve_session(state: &AppState, session_id: &str) {
    let mut active = state
        .active_solve_session
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if active.as_deref() == Some(session_id) {
        *active = None;
    }
}

struct LiveBoardObserver {
    rt: Arc<SessionRuntime>,
}

impl std::fmt::Debug for LiveBoardObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveBoardObserver")
            .field("session_id", &self.rt.public_id)
            .finish()
    }
}

impl BoardObserver for LiveBoardObserver {
    fn on_board(&self, board: &Board) {
        let _ = save_board(&self.rt.board_path, board);
        let projected = project_board(board);
        let plan = project_plan(board);
        let jobs = project_jobs(board);
        let total_intents = board.intents.len();
        let concluded = board
            .intents
            .iter()
            .filter(|i| i.status == IntentStatus::Concluded)
            .count();
        let progress = if board.completion.is_some() {
            100
        } else if total_intents == 0 {
            0
        } else {
            u8::try_from((concluded * 100) / total_intents)
                .unwrap_or(95)
                .min(99)
        };
        let step = u32::try_from(board.revision).unwrap_or(u32::MAX);
        let mut ctx_pct = 0;
        let mut updated_flags: Option<Vec<CandidateFlagItem>> = None;
        self.rt.update_snapshot(|s| {
            s.board = projected.clone();
            s.plan = plan.clone();
            s.jobs = jobs.clone();
            s.step = step;
            s.progress = progress;
            if merge_board_flags(&mut s.candidate_flags, board) {
                updated_flags = Some(s.candidate_flags.clone());
            }
            ctx_pct = estimate_context_pct(s);
        });
        self.rt.emit(ServerSseEvent::BoardSnapshot {
            session_id: self.rt.public_id.clone(),
            board: projected,
            plan,
            jobs,
            step,
            progress,
            context_pct: ctx_pct,
        });
        if let Some(flags) = updated_flags {
            self.rt.emit(ServerSseEvent::FlagsUpdated {
                session_id: self.rt.public_id.clone(),
                flags,
            });
        }
    }
}

#[derive(Clone)]
struct AppState {
    kernel: Arc<Kernel>,
    profile: Arc<tokio::sync::RwLock<ProfileDocument>>,
    dispatcher_defaults: Arc<RwLock<DispatcherTunables>>,
    state_dir: PathBuf,
    sessions: Arc<RwLock<HashMap<String, Arc<SessionRuntime>>>>,
    by_session_id: Arc<RwLock<HashMap<SessionId, String>>>,
    active_solve_session: Arc<RwLock<Option<String>>>,
    shutdown: CancellationToken,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateSessionRequest {
    mode: SessionMode,
    #[serde(default)]
    url: String,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    defer_start: bool,
}

#[derive(Debug, Deserialize)]
struct InboxRequest {
    intent: SteerIntent,
    content: String,
    #[serde(default)]
    attachments: Vec<UploadedFileItem>,
}

#[derive(Debug, Deserialize)]
struct ControlRequest {
    action: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewFlagRequest {
    action: String,
    #[serde(default)]
    continue_solving: Option<bool>,
    #[serde(default)]
    note: Option<String>,
}

fn is_known_flag_prefix(prefix: &str) -> bool {
    let lower = prefix.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "flag" | "f1ag" | "ctf" | "htb" | "thm" | "syc" | "qwb" | "ciscn" | "iscc" | "minil"
    ) {
        return true;
    }
    lower.ends_with("ctf") && lower.len() <= 20
}

fn is_placeholder_flag_body(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("...")
        || matches!(
            lower.as_str(),
            "test" | "example" | "redacted" | "your_flag_here" | "flag_here" | "xxx" | "xxxx" | "placeholder"
        )
}

fn extract_candidate_flags(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let mut start = i;
            while start > 0 {
                let b = bytes[start - 1];
                if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                    start -= 1;
                } else {
                    break;
                }
            }
            let prefix = &text[start..i];
            if !prefix.is_empty() && is_known_flag_prefix(prefix) {
                let mut end = i + 1;
                let mut valid = true;
                while end < bytes.len() && bytes[end] != b'}' {
                    let b = bytes[end];
                    if b.is_ascii_whitespace()
                        || b == b'{'
                        || b == b'"'
                        || b == b'\''
                        || b == b'\\'
                        || b == b'`'
                        || b < 0x20
                        || b == 0x7f
                    {
                        valid = false;
                        break;
                    }
                    if end - (i + 1) > 180 {
                        valid = false;
                        break;
                    }
                    end += 1;
                }
                if valid && end < bytes.len() && bytes[end] == b'}' {
                    let body = &text[i + 1..end];
                    if body.len() >= 4 && !is_placeholder_flag_body(body) {
                        let candidate = text[start..=end].to_owned();
                        if !found.contains(&candidate) {
                            found.push(candidate);
                        }
                    }
                    i = end + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    found
}

fn merge_text_flags(target: &mut Vec<CandidateFlagItem>, text: &str, source: &str) -> bool {
    let mut changed = false;
    for value in extract_candidate_flags(text) {
        if target.iter().any(|f| f.value == value) {
            continue;
        }
        let next_idx = target.len() + 1;
        target.push(CandidateFlagItem {
            id: format!("flag-{next_idx}-{}", now_unix_ms()),
            value,
            source: source.to_owned(),
            status: CandidateFlagStatus::Pending,
            note: None,
            detected_at_ms: now_unix_ms(),
            reviewed_at_ms: None,
        });
        changed = true;
    }
    changed
}

fn merge_board_flags(target: &mut Vec<CandidateFlagItem>, board: &Board) -> bool {
    let mut changed = false;
    for fact in &board.facts {
        if fact.status == FactStatus::Retired {
            continue;
        }
        let src = format!("fact:{}", fact.id);
        if merge_text_flags(target, &fact.description, &src) {
            changed = true;
        }
        for ev in &fact.evidence {
            if merge_text_flags(target, ev, &src) {
                changed = true;
            }
        }
    }
    if let Some(comp) = &board.completion
        && merge_text_flags(target, &comp.description, "completion")
    {
        changed = true;
    }
    changed
}

fn time_label() -> String {
    let secs = (now_unix_ms() / 1000).rem_euclid(86_400);
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

fn project_board(board: &Board) -> BoardSnapshot {
    let facts = board
        .facts
        .iter()
        .map(|f| FactItem {
            key: f.id.clone(),
            val: f.description.clone(),
            source: f.creator.clone(),
            evidence: f.evidence.clone(),
            from_intent: f.from_intent.clone(),
            from_facts: f.from_facts.clone(),
            status: match f.status {
                FactStatus::Active => "active".to_owned(),
                FactStatus::Retired => "retired".to_owned(),
            },
            retired_reason: f.retired_reason.clone(),
            superseded_by: f.superseded_by.clone(),
            tags: f.tags.clone(),
            created_at_ms: f.created_at_ms,
        })
        .collect();

    let mut lanes_map: BTreeMap<String, LaneItem> = BTreeMap::new();
    let mut intents = Vec::new();
    let mut intent_nodes = Vec::with_capacity(board.intents.len());
    for intent in &board.intents {
        if intent.status == IntentStatus::Open || intent.status == IntentStatus::Claimed {
            intents.push(intent.description.clone());
        }
        let intent_status_str = match intent.status {
            IntentStatus::Open => "open",
            IntentStatus::Claimed => "claimed",
            IntentStatus::Concluded => "concluded",
            IntentStatus::Abandoned => "abandoned",
        };
        intent_nodes.push(IntentNodeItem {
            id: intent.id.clone(),
            description: intent.description.clone(),
            from: intent.from.clone(),
            after: intent.after.clone(),
            creator: intent.creator.clone(),
            status: intent_status_str.to_owned(),
            worker: intent.worker.clone(),
            lane: intent.lane.clone(),
            waiting_on: intent.waiting_on.clone(),
            conclusion_fact: intent.conclusion_fact.clone(),
            conclusion_note: intent.conclusion_note.clone(),
            created_at_ms: intent.created_at_ms,
        });

        let lane_name = intent
            .lane
            .clone()
            .unwrap_or_else(|| "default".to_owned());
        let status = if intent.waiting_on.is_some() {
            "waiting"
        } else if intent.status == IntentStatus::Claimed {
            "running"
        } else if intent.status == IntentStatus::Concluded {
            "done"
        } else {
            "ready"
        };
        lanes_map.insert(
            lane_name.clone(),
            LaneItem {
                id: format!("lane-{lane_name}"),
                name: lane_name,
                status: status.to_owned(),
                waiting_on: intent.waiting_on.clone(),
            },
        );
    }

    let hints = board
        .hints
        .iter()
        .map(|h| HintNodeItem {
            id: h.id.clone(),
            content: h.content.clone(),
            creator: h.creator.clone(),
            created_at_ms: h.created_at_ms,
        })
        .collect();

    let completion = board.completion.as_ref().map(|c| CompletionNodeItem {
        from: c.from.clone(),
        description: c.description.clone(),
        by: c.by.clone(),
        created_at_ms: c.completed_at_ms,
    });

    BoardSnapshot {
        facts,
        lanes: lanes_map.into_values().collect(),
        intents,
        origin: board.origin.clone(),
        goal: board.goal.clone(),
        revision: board.revision,
        intent_nodes,
        hints,
        completion,
    }
}

fn project_plan(board: &Board) -> Vec<PlanStep> {
    board
        .intents
        .iter()
        .map(|i| PlanStep {
            title: i.description.clone(),
            status: match i.status {
                IntentStatus::Concluded => "done".to_owned(),
                IntentStatus::Claimed => "in_progress".to_owned(),
                IntentStatus::Open | IntentStatus::Abandoned => "pending".to_owned(),
            },
        })
        .collect()
}

fn project_jobs(board: &Board) -> Vec<JobItem> {
    board
        .intents
        .iter()
        .filter_map(|i| {
            let handle = i.waiting_on.as_ref()?;
            Some(JobItem {
                id: handle.clone(),
                name: i.description.clone(),
                status: match i.status {
                    IntentStatus::Concluded => "done".to_owned(),
                    IntentStatus::Abandoned => "failed".to_owned(),
                    IntentStatus::Open | IntentStatus::Claimed => "running".to_owned(),
                },
                elapsed: i
                    .lane
                    .as_deref()
                    .map_or_else(|| "waiting".to_owned(), |l| format!("lane:{l}")),
            })
        })
        .collect()
}

fn estimate_context_pct(sess: &WorkbenchSession) -> u8 {
    let msg_chars: usize = sess
        .messages
        .iter()
        .map(|m| {
            m.text.len()
                + m.reasoning.as_ref().map_or(0, String::len)
                + m.tools
                    .iter()
                    .map(|t| {
                        t.summary.len()
                            + t.args_json.as_ref().map_or(0, String::len)
                            + t.output.as_ref().map_or(0, String::len)
                    })
                    .sum::<usize>()
        })
        .sum();
    let board_chars: usize = sess
        .board
        .facts
        .iter()
        .map(|f| f.key.len() + f.val.len())
        .sum();
    let total_chars = msg_chars + board_chars;
    if total_chars == 0 {
        return 0;
    }
    let approx_tokens = total_chars / 4;
    let pct = ((approx_tokens * 100) / 128_000).max(1);
    u8::try_from(pct.min(100)).unwrap_or(100)
}

fn preset_defaults(preset: &str) -> (&'static str, &'static str, &'static str) {
    match preset {
        "deepseek" => (
            "https://api.deepseek.com/v1",
            "deepseek-reasoner",
            "DEEPSEEK_API_KEY",
        ),
        "openai" => ("https://api.openai.com/v1", "gpt-4o", "OPENAI_API_KEY"),
        "openrouter" => (
            "https://openrouter.ai/api/v1",
            "anthropic/claude-sonnet-4",
            "OPENROUTER_API_KEY",
        ),
        "ollama" => (
            "http://127.0.0.1:11434/v1",
            "qwen2.5-coder:14b",
            "OLLAMA_API_KEY",
        ),
        _ => ("", "", "OPENAI_API_KEY"),
    }
}

fn inspect_credential(scope: &Scope, key_ref: &str) -> CredentialInfo {
    if let Some(store) = scope.resolve::<dyn CredentialStore>() {
        return store.describe(key_ref);
    }
    match std::env::var(key_ref) {
        Ok(val) if !val.trim().is_empty() => CredentialInfo {
            key_ref: key_ref.to_owned(),
            configured: true,
            source: CredentialSource::Env,
            masked_preview: None,
            writable: false,
        },
        _ => CredentialInfo {
            key_ref: key_ref.to_owned(),
            configured: false,
            source: CredentialSource::None,
            masked_preview: None,
            writable: false,
        },
    }
}

fn persist_profile_patch(
    state_dir: &std::path::Path,
    profile: &ProfileDocument,
) -> Result<(), String> {
    let mut sanitized = profile.clone();
    // Never persist raw api_key values into profile.patch.toml; secrets live exclusively
    // in the write-only CredentialStore (`.credentials.toml`).
    if let Some(entry) = sanitized
        .plugins
        .get_mut(&PluginId::from_static("provider.openai"))
        && let Some(toml::Value::Array(arr)) = entry.settings.get_mut("providers")
    {
        for item in arr {
            if let Some(tbl) = item.as_table_mut() {
                tbl.remove("api_key");
            }
        }
    }
    let serialized = toml::to_string_pretty(&sanitized)
        .map_err(|err| format!("failed to serialize profile.patch.toml: {err}"))?;
    std::fs::create_dir_all(state_dir)
        .map_err(|err| format!("failed to create state dir {}: {err}", state_dir.display()))?;
    let target = state_dir.join("profile.patch.toml");
    let tmp = state_dir.join("profile.patch.toml.tmp");
    std::fs::write(&tmp, serialized)
        .map_err(|err| format!("failed to write {}: {err}", tmp.display()))?;
    std::fs::rename(&tmp, &target)
        .map_err(|err| format!("failed to replace {}: {err}", target.display()))?;
    Ok(())
}

fn normalize_modality_list(raw: &[String]) -> Vec<String> {
    let mut out = vec!["text".to_owned()];
    if raw
        .iter()
        .any(|m| m.trim().eq_ignore_ascii_case("image"))
    {
        out.push("image".to_owned());
    }
    out
}

fn extract_runtime_config(
    kernel: &Kernel,
    profile: &ProfileDocument,
    dispatcher: &DispatcherTunables,
    state_dir: &std::path::Path,
) -> RuntimeConfigView {
    let scope = kernel.root_scope();
    let mut default_provider = String::new();
    let mut providers = Vec::new();

    if let Some(entry) = profile.plugins.get(&PluginId::from_static("provider.openai")) {
        default_provider = entry
            .settings
            .get("default")
            .and_then(toml::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if let Some(arr) = entry
            .settings
            .get("providers")
            .and_then(toml::Value::as_array)
        {
            for item in arr {
                let Some(tbl) = item.as_table() else {
                    continue;
                };
                let name = tbl
                    .get("name")
                    .and_then(toml::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if name.is_empty() {
                    continue;
                }
                let preset = tbl
                    .get("preset")
                    .and_then(toml::Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let (def_url, def_model, _) = preset_defaults(&preset);
                let base_url = tbl
                    .get("base_url")
                    .and_then(toml::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(def_url)
                    .to_owned();
                let mut models: Vec<String> = tbl
                    .get("models")
                    .and_then(toml::Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(toml::Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let default_model = tbl
                    .get("default_model")
                    .or_else(|| tbl.get("model"))
                    .and_then(toml::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(|| models.first().cloned())
                    .unwrap_or_else(|| def_model.to_owned());
                if models.is_empty() && !default_model.is_empty() {
                    models.push(default_model.clone());
                }
                let fallback_ref = format!("harness.cred.{name}");
                let api_key_env = tbl
                    .get("api_key_env")
                    .and_then(toml::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map_or(fallback_ref, ToOwned::to_owned);
                let timeout_secs = tbl
                    .get("timeout_secs")
                    .and_then(toml::Value::as_integer)
                    .and_then(|v| u64::try_from(v).ok())
                    .unwrap_or(120);
                let max_concurrency = tbl
                    .get("max_concurrency")
                    .and_then(toml::Value::as_integer)
                    .and_then(|v| usize::try_from(v).ok());
                let mut model_modalities = BTreeMap::new();
                if let Some(mod_tbl) = tbl
                    .get("model_modalities")
                    .and_then(toml::Value::as_table)
                {
                    for (model_id, val) in mod_tbl {
                        let key = model_id.trim();
                        if key.is_empty() {
                            continue;
                        }
                        if let Some(items) = val.as_array() {
                            let raw: Vec<String> = items
                                .iter()
                                .filter_map(toml::Value::as_str)
                                .map(ToOwned::to_owned)
                                .collect();
                            model_modalities.insert(key.to_owned(), normalize_modality_list(&raw));
                        }
                    }
                }
                let credential = inspect_credential(&scope, &api_key_env);
                providers.push(ProviderEntryView {
                    is_default: !default_provider.is_empty() && name == default_provider,
                    name,
                    preset,
                    base_url,
                    default_model,
                    models,
                    model_modalities,
                    api_key_env,
                    timeout_secs,
                    max_concurrency,
                    credential,
                });
            }
        }
    }
    if default_provider.is_empty()
        && let Some(first) = providers.first_mut()
    {
        first.is_default = true;
        default_provider.clone_from(&first.name);
    }

    let max_steps_per_turn = profile
        .plugins
        .get(&PluginId::from_static("runner.react"))
        .and_then(|e| e.settings.get("max_steps_per_turn"))
        .and_then(toml::Value::as_integer)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(32);

    let skills_dirs = profile
        .plugins
        .get(&PluginId::from_static("skills"))
        .and_then(|e| e.settings.get("dirs"))
        .and_then(toml::Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(toml::Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let plugins = profile
        .plugins
        .iter()
        .map(|(id, entry)| PluginRuntimeView {
            id: id.as_str().to_owned(),
            enabled: entry.enabled,
        })
        .collect();

    let mut loaded_tools: Vec<String> = scope
        .resolve::<dyn ToolRegistry>()
        .map(|reg| reg.specs().into_iter().map(|spec| spec.name).collect())
        .unwrap_or_default();
    loaded_tools.sort();

    let has_model = scope.resolve::<dyn ModelProvider>().is_some();
    let has_runner = scope.resolve::<dyn AgentRunner>().is_some();
    let has_orch = scope.resolve::<dyn Orchestrator>().is_some();
    let has_tools = scope.resolve::<dyn ToolRegistry>().is_some();
    let has_store = scope.resolve::<dyn StateStore>().is_some();
    let cred_store = scope.resolve::<dyn CredentialStore>();
    let has_creds = cred_store.is_some();

    let active_provider_detail = providers
        .iter()
        .find(|p| p.is_default)
        .or_else(|| providers.first())
        .map(|p| {
            let base = if p.default_model.is_empty() {
                p.name.clone()
            } else {
                format!("{} · {}", p.name, p.default_model)
            };
            if providers.len() > 1 {
                format!("{base} (+{})", providers.len() - 1)
            } else {
                base
            }
        })
        .unwrap_or_else(|| "mounted".to_owned());

    let kernel_slots = vec![
        KernelSlotView {
            capability: "ModelProvider".to_owned(),
            plugin_hint: "provider.openai".to_owned(),
            mounted: has_model,
            detail: if has_model {
                active_provider_detail
            } else {
                "unloaded".to_owned()
            },
        },
        KernelSlotView {
            capability: "CredentialStore".to_owned(),
            plugin_hint: "credentials.local".to_owned(),
            mounted: has_creds,
            detail: cred_store.map_or_else(
                || "unloaded".to_owned(),
                |store| format!("{} managed refs", store.list_refs().len()),
            ),
        },
        KernelSlotView {
            capability: "AgentRunner".to_owned(),
            plugin_hint: "runner.react".to_owned(),
            mounted: has_runner,
            detail: if has_runner {
                format!("max_steps={max_steps_per_turn}")
            } else {
                "unloaded".to_owned()
            },
        },
        KernelSlotView {
            capability: "Orchestrator".to_owned(),
            plugin_hint: "orch.blackboard".to_owned(),
            mounted: has_orch,
            detail: if has_orch {
                format!("max_iter={}", dispatcher.max_iterations)
            } else {
                "unloaded".to_owned()
            },
        },
        KernelSlotView {
            capability: "ToolRegistry".to_owned(),
            plugin_hint: "tools.*".to_owned(),
            mounted: has_tools,
            detail: if has_tools {
                format!("{} tools", loaded_tools.len())
            } else {
                "unloaded".to_owned()
            },
        },
        KernelSlotView {
            capability: "StateStore".to_owned(),
            plugin_hint: "storage.jsonl / sqlite".to_owned(),
            mounted: has_store,
            detail: if has_store {
                "mounted".to_owned()
            } else {
                "unloaded".to_owned()
            },
        },
    ];

    let active_model = providers
        .iter()
        .find(|p| p.is_default)
        .or_else(|| providers.first())
        .map(|p| {
            if !p.default_model.is_empty() {
                p.default_model.clone()
            } else {
                p.models.first().cloned().unwrap_or_default()
            }
        })
        .unwrap_or_default();

    let local_settings = profile
        .plugins
        .get(&PluginId::from_static("tools.local"))
        .map(|e| &e.settings);
    let execution_backend = ExecutionBackendConfig {
        mode: local_settings
            .and_then(|t| t.get("execution_backend"))
            .and_then(toml::Value::as_str)
            .unwrap_or("local")
            .to_owned(),
        docker_image: local_settings
            .and_then(|t| t.get("docker_image"))
            .and_then(toml::Value::as_str)
            .unwrap_or("ubuntu:24.04")
            .to_owned(),
        docker_network: local_settings
            .and_then(|t| t.get("docker_network"))
            .and_then(toml::Value::as_str)
            .unwrap_or("bridge")
            .to_owned(),
        docker_read_only_root: local_settings
            .and_then(|t| t.get("docker_read_only_root"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
    };

    RuntimeConfigView {
        dispatcher: dispatcher.clone(),
        default_provider,
        active_model,
        providers,
        max_steps_per_turn,
        skills_dirs,
        plugins,
        loaded_tools,
        kernel_slots,
        execution_backend,
        profile_patch_path: state_dir
            .join("profile.patch.toml")
            .to_string_lossy()
            .into_owned(),
    }
}

fn load_persisted_sessions(state_dir: &PathBuf) -> HashMap<String, Arc<SessionRuntime>> {
    let mut map = HashMap::new();
    let Ok(entries) = std::fs::read_dir(state_dir) else {
        return map;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let session_path = dir.join("session.json");
        let Ok(raw) = std::fs::read_to_string(&session_path) else {
            continue;
        };
        let Ok(mut snap) = serde_json::from_str::<WorkbenchSession>(&raw) else {
            continue;
        };
        if snap.status == SessionStatus::Running {
            snap.status = SessionStatus::Paused;
        }
        let public_id = snap.id.clone();
        let board_path = dir.join("board.json");
        if let Ok(board) = load_board(&board_path) {
            snap.board = project_board(&board);
            snap.plan = project_plan(&board);
            snap.jobs = project_jobs(&board);
            let _ = merge_board_flags(&mut snap.candidate_flags, &board);
        }
        let workspace_dir = dir.join("workspace");
        let (tx, _rx) = broadcast::channel(256);
        let rt = Arc::new(SessionRuntime {
            session_id: SessionId::new(),
            public_id: public_id.clone(),
            board_path,
            session_path,
            workspace_dir,
            snapshot: RwLock::new(snap),
            inbox: Arc::new(SessionInbox::default()),
            tx,
            cancel: RwLock::new(CancellationToken::new()),
            task_handle: RwLock::new(None),
            active_scope_cancel: RwLock::new(None),
        });
        map.insert(public_id, rt);
    }
    if !map.is_empty() {
        tracing::info!(
            state_dir = %state_dir.display(),
            restored_sessions = map.len(),
            "restored persisted workbench sessions"
        );
    }
    map
}

fn load_dispatcher_tunables(state_dir: &PathBuf) -> DispatcherTunables {
    let path = state_dir.join("topology.json");
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<DispatcherTunables>(&raw).ok())
        .unwrap_or_default()
}

fn save_dispatcher_tunables(state_dir: &PathBuf, tunables: &DispatcherTunables) {
    let _ = std::fs::create_dir_all(state_dir);
    if let Ok(raw) = serde_json::to_string_pretty(tunables) {
        let _ = std::fs::write(state_dir.join("topology.json"), raw);
    }
}

/// Builds the Axum [`Router`] for the workbench HTTP + SSE API and optional static UI assets.
pub fn build_router(
    kernel: Arc<Kernel>,
    profile: ProfileDocument,
    state_dir: PathBuf,
    static_dir: Option<PathBuf>,
) -> Router {
    build_router_with_shutdown(
        kernel,
        profile,
        state_dir,
        static_dir,
        CancellationToken::new(),
    )
    .0
}

fn build_router_with_shutdown(
    kernel: Arc<Kernel>,
    profile: ProfileDocument,
    state_dir: PathBuf,
    static_dir: Option<PathBuf>,
    shutdown: CancellationToken,
) -> (Router, AppState) {
    let restored = load_persisted_sessions(&state_dir);
    let state = AppState {
        kernel: Arc::clone(&kernel),
        profile: Arc::new(tokio::sync::RwLock::new(profile)),
        dispatcher_defaults: Arc::new(RwLock::new(load_dispatcher_tunables(&state_dir))),
        state_dir,
        sessions: Arc::new(RwLock::new(restored)),
        by_session_id: Arc::new(RwLock::new(HashMap::new())),
        active_solve_session: Arc::new(RwLock::new(None)),
        shutdown,
    };

    register_workbench_tools(&state);
    spawn_event_bus_bridge(state.clone());

    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods(Any)
        .allow_headers(Any);

    let api = Router::new()
        .route(
            "/runtime/config",
            get(get_runtime_config).patch(patch_runtime_config),
        )
        .route(
            "/credentials/{key_ref}",
            put(put_credential).delete(delete_credential),
        )
        .route("/providers/discover-models", post(discover_provider_models))
        .route("/sessions", get(list_sessions).post(create_session))
        .route("/sessions/{id}", delete(delete_session))
        .route("/sessions/{id}/events", get(stream_session_events))
        .route("/sessions/{id}/inbox", post(post_session_inbox))
        .route(
            "/sessions/{id}/files",
            get(list_session_files)
                .post(upload_session_files)
                .layer(DefaultBodyLimit::max(100 * 1024 * 1024)),
        )
        .route(
            "/sessions/{id}/lanes/{lane_id}/clear-wait",
            post(clear_lane_wait),
        )
        .route("/sessions/{id}/control", post(control_session))
        .route(
            "/sessions/{id}/flags/{flag_id}/review",
            post(review_candidate_flag),
        )
        .with_state(state.clone());

    let mut app = Router::new()
        .nest("/api", api)
        .layer(TraceLayer::new_for_http())
        .layer(cors);

    if let Some(dir) = static_dir {
        let index = dir.join("index.html");
        let service = ServeDir::new(dir).fallback(ServeFile::new(index));
        app = app.fallback_service(service);
    }

    (app, state)
}

/// Starts the Axum HTTP + SSE workbench server until `cancel` is triggered.
///
/// # Errors
///
/// Returns network binding or serving errors.
pub async fn serve_workbench(
    kernel: Arc<Kernel>,
    config: ServerConfig,
    cancel: CancellationToken,
) -> Result<()> {
    let (router, state) = build_router_with_shutdown(
        kernel,
        config.profile,
        config.state_dir,
        config.static_dir,
        cancel.clone(),
    );
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .with_context(|| format!("failed to bind workbench server on {}", config.bind))?;
    tracing::info!(addr = %config.bind, "RustAgent workbench server listening");

    let graceful_cancel = cancel.clone();
    let sessions_for_shutdown = Arc::clone(&state.sessions);
    let server_fut = axum::serve(listener, router).with_graceful_shutdown(async move {
        graceful_cancel.cancelled().await;
        let runtimes: Vec<Arc<SessionRuntime>> = sessions_for_shutdown
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for rt in runtimes {
            let _ = rt.abort_active_task();
        }
    });

    tokio::select! {
        res = server_fut => res.context("workbench HTTP server exited with error"),
        () = async {
            cancel.cancelled().await;
            tokio::time::sleep(Duration::from_secs(3)).await;
        } => {
            tracing::warn!("graceful HTTP shutdown timed out after 3s with open connections; forcing server stop");
            Ok(())
        }
    }
}

async fn get_runtime_config(State(state): State<AppState>) -> Json<RuntimeConfigView> {
    let profile = state.profile.read().await;
    let dispatcher = state
        .dispatcher_defaults
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    Json(extract_runtime_config(
        &state.kernel,
        &profile,
        &dispatcher,
        &state.state_dir,
    ))
}

async fn patch_runtime_config(
    State(state): State<AppState>,
    Json(patch): Json<RuntimeConfigPatch>,
) -> Result<Json<RuntimeConfigUpdateResponse>, (StatusCode, String)> {
    if let Some(next_dispatcher) = patch.dispatcher {
        save_dispatcher_tunables(&state.state_dir, &next_dispatcher);
        *state
            .dispatcher_defaults
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = next_dispatcher;
    }

    let mut next_profile = state.profile.read().await.clone();

    if let Some(toggles) = patch.plugin_toggles {
        for (id_str, enabled) in toggles {
            let Ok(plugin_id) = PluginId::try_new(id_str.clone()) else {
                return Err((StatusCode::BAD_REQUEST, format!("invalid plugin id: {id_str}")));
            };
            let entry = next_profile
                .plugins
                .entry(plugin_id)
                .or_insert_with(PluginConfigEntry::disabled);
            entry.enabled = enabled;
        }
    }

    if let Some(steps) = patch.max_steps_per_turn {
        let entry = next_profile
            .plugins
            .entry(PluginId::from_static("runner.react"))
            .or_insert_with(PluginConfigEntry::disabled);
        entry
            .settings
            .insert("max_steps_per_turn".into(), toml::Value::Integer(i64::from(steps)));
    }

    if let Some(dirs) = patch.skills_dirs {
        let entry = next_profile
            .plugins
            .entry(PluginId::from_static("skills"))
            .or_insert_with(PluginConfigEntry::enabled);
        entry.settings.insert(
            "dirs".into(),
            toml::Value::Array(dirs.into_iter().map(toml::Value::String).collect()),
        );
    }

    if let Some(exec_backend) = patch.execution_backend {
        let entry = next_profile
            .plugins
            .entry(PluginId::from_static("tools.local"))
            .or_insert_with(PluginConfigEntry::enabled);
        let mode = if exec_backend.mode.eq_ignore_ascii_case("docker") {
            "docker"
        } else {
            "local"
        };
        entry
            .settings
            .insert("execution_backend".into(), toml::Value::String(mode.to_owned()));
        entry.settings.insert(
            "docker_image".into(),
            toml::Value::String(exec_backend.docker_image.trim().to_owned()),
        );
        entry.settings.insert(
            "docker_network".into(),
            toml::Value::String(exec_backend.docker_network.trim().to_owned()),
        );
        entry.settings.insert(
            "docker_read_only_root".into(),
            toml::Value::Boolean(exec_backend.docker_read_only_root),
        );
    }

    if patch.providers.is_some() || patch.default_provider.is_some() || patch.active_model.is_some() {
        let entry = next_profile
            .plugins
            .entry(PluginId::from_static("provider.openai"))
            .or_insert_with(PluginConfigEntry::enabled);

        if let Some(providers) = patch.providers {
            let cred_store = state.kernel.root_scope().resolve::<dyn CredentialStore>();
            let mut used_key_refs = std::collections::HashSet::<String>::new();
            let mut seq: usize = 0;
            let mut arr = Vec::with_capacity(providers.len());
            for prov in providers {
                let trimmed_name = prov.name.trim();
                if trimmed_name.is_empty() {
                    return Err((
                        StatusCode::BAD_REQUEST,
                        "provider name must not be empty".to_owned(),
                    ));
                }
                let mut tbl = toml::Table::new();
                tbl.insert("name".into(), toml::Value::String(trimmed_name.to_owned()));
                let is_deepseek = prov.preset.as_deref().map(str::trim) == Some("deepseek");
                if is_deepseek {
                    tbl.insert("preset".into(), toml::Value::String("deepseek".to_owned()));
                }
                if let Some(base_url) = prov.base_url.as_deref().map(str::trim)
                    && !base_url.is_empty()
                {
                    tbl.insert("base_url".into(), toml::Value::String(base_url.to_owned()));
                }
                let cleaned_models: Vec<String> = prov
                    .models
                    .unwrap_or_default()
                    .into_iter()
                    .map(|m| m.trim().to_owned())
                    .filter(|m| !m.is_empty())
                    .collect();
                if !cleaned_models.is_empty() {
                    tbl.insert(
                        "models".into(),
                        toml::Value::Array(
                            cleaned_models
                                .iter()
                                .cloned()
                                .map(toml::Value::String)
                                .collect(),
                        ),
                    );
                }
                if let Some(modalities_map) = prov.model_modalities {
                    let mut mod_tbl = toml::Table::new();
                    for (model_id, raw_mods) in modalities_map {
                        let key = model_id.trim();
                        if key.is_empty() {
                            continue;
                        }
                        let normalized = normalize_modality_list(&raw_mods);
                        mod_tbl.insert(
                            key.to_owned(),
                            toml::Value::Array(
                                normalized.into_iter().map(toml::Value::String).collect(),
                            ),
                        );
                    }
                    if !mod_tbl.is_empty() {
                        tbl.insert("model_modalities".into(), toml::Value::Table(mod_tbl));
                    }
                }
                let effective_default_model = prov
                    .default_model
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(|| cleaned_models.first().cloned());
                if let Some(model) = effective_default_model {
                    tbl.insert("default_model".into(), toml::Value::String(model));
                }
                let resolved_key_ref = match prov
                    .api_key_env
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(explicit) if !used_key_refs.contains(explicit) => explicit.to_owned(),
                    _ => loop {
                        seq += 1;
                        let cand = format!("harness.cred.{}-{seq}", now_unix_ms());
                        if !used_key_refs.contains(&cand) {
                            break cand;
                        }
                    },
                };
                used_key_refs.insert(resolved_key_ref.clone());
                if let Some(secret) = prov
                    .api_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let store = cred_store.as_ref().ok_or_else(|| {
                        (
                            StatusCode::SERVICE_UNAVAILABLE,
                            "CredentialStore capability plugin is not mounted".to_owned(),
                        )
                    })?;
                    store.set(&resolved_key_ref, secret).map_err(|err| {
                        tracing::warn!(
                            provider = %trimmed_name,
                            key_ref = %resolved_key_ref,
                            error = %err,
                            "failed to store provider api key"
                        );
                        (StatusCode::BAD_REQUEST, err.to_string())
                    })?;
                }
                tbl.insert("api_key_env".into(), toml::Value::String(resolved_key_ref));
                if let Some(timeout) = prov.timeout_secs {
                    tbl.insert(
                        "timeout_secs".into(),
                        toml::Value::Integer(i64::try_from(timeout).unwrap_or(120)),
                    );
                }
                if let Some(max_c) = prov.max_concurrency
                    && max_c > 0
                {
                    tbl.insert(
                        "max_concurrency".into(),
                        toml::Value::Integer(i64::try_from(max_c).unwrap_or(1)),
                    );
                }
                arr.push(toml::Value::Table(tbl));
            }
            entry.settings.insert("providers".into(), toml::Value::Array(arr));
        }

        if let Some(def) = patch.default_provider {
            let trimmed = def.trim();
            if trimmed.is_empty() {
                entry.settings.remove("default");
            } else {
                entry
                    .settings
                    .insert("default".into(), toml::Value::String(trimmed.to_owned()));
            }
        }

        if let Some(active_model) = patch.active_model.as_deref().map(str::trim)
            && !active_model.is_empty()
        {
            let active_prov_name = entry
                .settings
                .get("default")
                .and_then(toml::Value::as_str)
                .map(ToOwned::to_owned);
            if let Some(toml::Value::Array(arr)) = entry.settings.get_mut("providers") {
                let target_idx = arr
                    .iter()
                    .position(|v| {
                        active_prov_name.as_deref().is_some_and(|want| {
                            v.get("name").and_then(toml::Value::as_str) == Some(want)
                        })
                    })
                    .or_else(|| (!arr.is_empty()).then_some(0));
                if let Some(idx) = target_idx
                    && let Some(tbl) = arr[idx].as_table_mut()
                {
                    tbl.insert(
                        "default_model".into(),
                        toml::Value::String(active_model.to_owned()),
                    );
                }
            }
        }
    }

    let report = state
        .kernel
        .reconcile(next_profile.clone(), ReloadMode::Drain(Duration::from_secs(5)))
        .await
        .map_err(|err| {
            tracing::warn!(error = %err, "runtime config hot-reconcile failed");
            (StatusCode::BAD_REQUEST, err.to_string())
        })?;

    // Re-register workbench-level tools (such as `report_flag`) in case `tools.local` reloaded.
    register_workbench_tools(&state);

    // Only persist `profile.patch.toml` after `kernel.reconcile` succeeds.
    persist_profile_patch(&state.state_dir, &next_profile).map_err(|err| {
        tracing::warn!(error = %err, "failed to persist profile.patch.toml");
        (StatusCode::INTERNAL_SERVER_ERROR, err)
    })?;

    *state.profile.write().await = next_profile.clone();

    let dispatcher = state
        .dispatcher_defaults
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let config = extract_runtime_config(
        &state.kernel,
        &next_profile,
        &dispatcher,
        &state.state_dir,
    );

    let added: Vec<String> = report.added.into_iter().map(|p| p.as_str().to_owned()).collect();
    let reloaded: Vec<String> = report
        .reloaded
        .into_iter()
        .map(|p| p.as_str().to_owned())
        .collect();
    let removed: Vec<String> = report
        .removed
        .into_iter()
        .map(|p| p.as_str().to_owned())
        .collect();
    tracing::info!(
        added = ?added,
        reloaded = ?reloaded,
        removed = ?removed,
        default_provider = %config.default_provider,
        active_model = %config.active_model,
        "runtime config hot-reconciled and persisted"
    );

    Ok(Json(RuntimeConfigUpdateResponse {
        added,
        reloaded,
        removed,
        config,
    }))
}

async fn put_credential(
    State(state): State<AppState>,
    Path(key_ref): Path<String>,
    Json(req): Json<SetCredentialRequest>,
) -> Result<Json<CredentialInfo>, (StatusCode, String)> {
    let store = state
        .kernel
        .root_scope()
        .resolve::<dyn CredentialStore>()
        .ok_or_else(|| {
            tracing::warn!(key_ref = %key_ref, "put_credential rejected: CredentialStore not mounted");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "CredentialStore capability plugin is not mounted".to_owned(),
            )
        })?;
    store.set(&key_ref, &req.secret).map_err(|err| {
        tracing::warn!(key_ref = %key_ref, error = %err, "failed to store credential");
        (StatusCode::BAD_REQUEST, err.to_string())
    })?;
    let info = store.describe(&key_ref);
    tracing::info!(key_ref = %key_ref, source = ?info.source, "stored managed credential");
    Ok(Json(info))
}

async fn delete_credential(
    State(state): State<AppState>,
    Path(key_ref): Path<String>,
) -> Result<Json<CredentialInfo>, (StatusCode, String)> {
    let store = state
        .kernel
        .root_scope()
        .resolve::<dyn CredentialStore>()
        .ok_or_else(|| {
            tracing::warn!(key_ref = %key_ref, "delete_credential rejected: CredentialStore not mounted");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "CredentialStore capability plugin is not mounted".to_owned(),
            )
        })?;
    store.unset(&key_ref).map_err(|err| {
        tracing::warn!(key_ref = %key_ref, error = %err, "failed to unset credential");
        (StatusCode::BAD_REQUEST, err.to_string())
    })?;
    let info = store.describe(&key_ref);
    tracing::info!(key_ref = %key_ref, fallback_source = ?info.source, "removed managed credential");
    Ok(Json(info))
}

async fn discover_provider_models(
    State(state): State<AppState>,
    Json(req): Json<DiscoverModelsRequest>,
) -> Result<Json<DiscoverModelsResponse>, (StatusCode, String)> {
    let base_url = req.base_url.trim().trim_end_matches('/');
    if base_url.is_empty()
        || (!base_url.starts_with("http://") && !base_url.starts_with("https://"))
    {
        tracing::warn!(base_url = %base_url, "discover_provider_models rejected invalid base_url");
        return Err((
            StatusCode::BAD_REQUEST,
            "base_url must start with http:// or https://".to_owned(),
        ));
    }

    let key_ref = req
        .api_key_env
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let api_key = req
        .api_key_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            let env_name = key_ref?;
            if let Some(store) = state.kernel.root_scope().resolve::<dyn CredentialStore>() {
                store.resolve(env_name)
            } else {
                std::env::var(env_name)
                    .ok()
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
            }
        });
    let has_api_key = api_key.is_some();

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|err| (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()))?;

    let endpoint = format!("{base_url}/models");
    let mut builder = client.get(&endpoint);
    if let Some(key) = api_key {
        builder = builder.bearer_auth(key);
    }

    let resp = builder.send().await.map_err(|err| {
        tracing::warn!(
            endpoint = %endpoint,
            key_ref = key_ref.unwrap_or(""),
            has_api_key,
            error = %err,
            "provider model discovery HTTP request failed"
        );
        (StatusCode::BAD_GATEWAY, format!("请求 {endpoint} 失败: {err}"))
    })?;
    let status = resp.status();
    let body = resp.text().await.map_err(|err| {
        tracing::warn!(endpoint = %endpoint, error = %err, "failed to read model discovery response body");
        (StatusCode::BAD_GATEWAY, err.to_string())
    })?;
    if !status.is_success() {
        let log_body: String = body.chars().take(512).collect();
        tracing::warn!(
            endpoint = %endpoint,
            status = %status,
            key_ref = key_ref.unwrap_or(""),
            has_api_key,
            upstream_body = %log_body,
            "provider model discovery returned non-success status"
        );
        let ui_detail = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_else(|| body.chars().take(180).collect());
        let hint = if status == reqwest::StatusCode::UNAUTHORIZED && !has_api_key {
            "（当前未配置 API Key，请先在下方写入密钥）"
        } else {
            ""
        };
        return Err((
            StatusCode::BAD_GATEWAY,
            format!("上游返回 HTTP {status}: {ui_detail}{hint}"),
        ));
    }

    let parsed: serde_json::Value = serde_json::from_str(&body).map_err(|err| {
        tracing::warn!(endpoint = %endpoint, error = %err, "failed to parse model discovery JSON");
        (
            StatusCode::BAD_GATEWAY,
            format!("模型列表 JSON 解析失败: {err}"),
        )
    })?;
    let mut models: Vec<String> = parsed
        .get("data")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("id").and_then(serde_json::Value::as_str))
        .map(ToOwned::to_owned)
        .collect();
    models.sort();
    models.dedup();
    tracing::info!(endpoint = %endpoint, count = models.len(), "discovered provider models");
    Ok(Json(DiscoverModelsResponse { models }))
}

fn spawn_event_bus_bridge(state: AppState) {
    let mut rx = state.kernel.root_scope().bus().subscribe::<EventEnvelope>();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(envelope) => {
                    let runtime = resolve_target_session(&state, envelope.session_id);
                    let Some(rt) = runtime else {
                        continue;
                    };
                    forward_envelope_to_session(&state.kernel, &rt, &envelope);
                }
                Err(BusRecvError::Lagged { skipped }) => {
                    tracing::warn!(skipped, "event bus bridge lagged behind kernel events");
                }
                Err(_) => break,
            }
        }
    });
}

fn resolve_target_session(
    state: &AppState,
    session_id: Option<SessionId>,
) -> Option<Arc<SessionRuntime>> {
    let sessions = state
        .sessions
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(sid) = session_id {
        let map = state
            .by_session_id
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(public_id) = map.get(&sid)
            && let Some(rt) = sessions.get(public_id)
        {
            return Some(Arc::clone(rt));
        }
    }
    // Child workers spawned inside BlackboardOrchestrator use ephemeral SessionIds;
    // route their live streaming deltas & tool events to the currently active Solve session.
    let active_solve = state
        .active_solve_session
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()?;
    sessions.get(&active_solve).cloned()
}

fn forward_envelope_to_session(kernel: &Kernel, rt: &SessionRuntime, envelope: &EventEnvelope) {
    let public_id = rt.public_id.clone();
    match &envelope.payload {
        HarnessEvent::ModelDelta { turn_id, delta, .. } => {
            let msg_id = format!("msg-{turn_id}");
            match delta {
                ModelDelta::ContentText { text } => {
                    rt.update_snapshot(|s| append_delta(s, &msg_id, text, false));
                    rt.emit(ServerSseEvent::TokenDelta {
                        session_id: public_id,
                        message_id: msg_id,
                        delta: text.clone(),
                        channel: "text",
                    });
                }
                ModelDelta::ReasoningText { text } => {
                    rt.update_snapshot(|s| append_delta(s, &msg_id, text, true));
                    rt.emit(ServerSseEvent::TokenDelta {
                        session_id: public_id,
                        message_id: msg_id,
                        delta: text.clone(),
                        channel: "reasoning",
                    });
                }
                _ => {}
            }
        }
        HarnessEvent::ToolCallStarted {
            call_id,
            tool,
            arguments,
        } => {
            let msg_id = latest_assistant_msg_id(rt);
            let summary = summarize_tool_args(tool, arguments);
            let effect = kernel
                .root_scope()
                .resolve::<dyn ToolRegistry>()
                .and_then(|reg| reg.specs().into_iter().find(|spec| spec.name == *tool))
                .map_or_else(|| "Tool".to_owned(), |spec| format!("{:?}", spec.mutability));
            tracing::debug!(
                session_id = %public_id,
                tool = %tool,
                call_id = %call_id,
                effect = %effect,
                summary = %summary,
                "tool call started"
            );
            let item = ToolCallItem {
                id: call_id.to_string(),
                name: tool.clone(),
                effect,
                summary,
                args_json: Some(arguments.to_string()),
                output: None,
                artifact_path: None,
                status: "running".to_owned(),
                started_at_ms: Some(now_unix_ms()),
                finished_at_ms: None,
                agent_id: envelope.agent_id.map(|id| id.to_string()),
            };
            rt.update_snapshot(|s| {
                if let Some(msg) = s.messages.iter_mut().find(|m| m.id == msg_id)
                    && !msg.text.is_empty()
                    && !msg.text.ends_with('\n')
                {
                    msg.text.push_str("\n\n");
                }
                upsert_tool(s, &msg_id, item.clone());
            });
            rt.emit(ServerSseEvent::ToolLifecycle {
                session_id: public_id.clone(),
                message_id: msg_id,
                tool: item,
            });
            push_audit(rt, "ToolCallStarted", format!("{tool} ({call_id})"));
        }
        HarnessEvent::ToolOutputChunk { call_id, chunk, .. } => {
            let call_id_str = call_id.to_string();
            let msg_id = find_msg_id_for_call(rt, &call_id_str)
                .unwrap_or_else(|| latest_assistant_msg_id(rt));
            let mut updated_tool: Option<ToolCallItem> = None;
            rt.update_snapshot(|s| {
                if let Some(msg) = s.messages.iter_mut().find(|m| m.id == msg_id)
                    && let Some(tool) = msg.tools.iter_mut().find(|t| t.id == call_id_str)
                {
                    let out = tool.output.get_or_insert_with(String::new);
                    out.push_str(chunk);
                    updated_tool = Some(tool.clone());
                }
            });
            if let Some(tool) = updated_tool {
                rt.emit(ServerSseEvent::ToolLifecycle {
                    session_id: public_id,
                    message_id: msg_id,
                    tool,
                });
            }
        }
        HarnessEvent::ToolCallFinished {
            call_id,
            status,
            artifact_path,
        } => {
            let call_id_str = call_id.to_string();
            let msg_id = find_msg_id_for_call(rt, &call_id_str)
                .unwrap_or_else(|| latest_assistant_msg_id(rt));
            let status_str = match status {
                ToolStatus::Success => "done",
                _ => "error",
            };
            let mut updated_tool: Option<ToolCallItem> = None;
            rt.update_snapshot(|s| {
                if let Some(msg) = s.messages.iter_mut().find(|m| m.id == msg_id)
                    && let Some(tool) = msg.tools.iter_mut().find(|t| t.id == call_id_str)
                {
                    tool.status = status_str.to_owned();
                    tool.finished_at_ms = Some(now_unix_ms());
                    if artifact_path.is_some() {
                        tool.artifact_path.clone_from(artifact_path);
                    }
                    updated_tool = Some(tool.clone());
                }
            });
            if let Some(tool) = updated_tool {
                rt.emit(ServerSseEvent::ToolLifecycle {
                    session_id: public_id.clone(),
                    message_id: msg_id,
                    tool,
                });
            }
            push_audit(rt, "ToolCallFinished", format!("{call_id} -> {status_str}"));
        }
        HarnessEvent::MessageRecorded { message, .. } => {
            if message.role == MessageRole::Tool
                && let Some(call_id) = &message.tool_call_id
            {
                let call_id_str = call_id.to_string();
                if let Some(msg_id) = find_msg_id_for_call(rt, &call_id_str) {
                    let mut updated_tool: Option<ToolCallItem> = None;
                    rt.update_snapshot(|s| {
                        if let Some(msg) = s.messages.iter_mut().find(|m| m.id == msg_id)
                            && let Some(tool) = msg.tools.iter_mut().find(|t| t.id == call_id_str)
                        {
                            if !message.content.is_empty() {
                                tool.output = Some(message.content.clone());
                            }
                            if tool.artifact_path.is_none()
                                && let Some(path) = &message.artifact_path
                            {
                                tool.artifact_path = Some(path.display().to_string());
                            }
                            updated_tool = Some(tool.clone());
                        }
                    });
                    if let Some(tool) = updated_tool {
                        rt.emit(ServerSseEvent::ToolLifecycle {
                            session_id: public_id.clone(),
                            message_id: msg_id,
                            tool,
                        });
                    }
                }
                if !message.content.is_empty() {
                    let mut updated_flags: Option<Vec<CandidateFlagItem>> = None;
                    let src_label = format!("tool:{call_id_str}");
                    rt.update_snapshot(|s| {
                        if merge_text_flags(&mut s.candidate_flags, &message.content, &src_label) {
                            updated_flags = Some(s.candidate_flags.clone());
                        }
                    });
                    if let Some(flags) = updated_flags {
                        rt.emit(ServerSseEvent::FlagsUpdated {
                            session_id: public_id,
                            flags,
                        });
                    }
                }
            }
        }
        HarnessEvent::TurnFinished { turn_id, summary } => {
            let msg_id = format!("msg-{turn_id}");
            let mut updated_flags: Option<Vec<CandidateFlagItem>> = None;
            rt.update_snapshot(|s| {
                if !s.messages.iter().any(|m| m.id == msg_id) && !summary.final_text.is_empty() {
                    s.messages.push(ChatMessageRecord {
                        id: msg_id.clone(),
                        role: "assistant".to_owned(),
                        tag: None,
                        text: summary.final_text.clone(),
                        reasoning: None,
                        reasoning_duration: None,
                        tools: Vec::new(),
                        parts: vec![MessagePartRecord::Text {
                            text: summary.final_text.clone(),
                        }],
                        attachments: Vec::new(),
                        created_at_ms: now_unix_ms(),
                    });
                }
                if !summary.final_text.is_empty()
                    && merge_text_flags(&mut s.candidate_flags, &summary.final_text, "assistant")
                {
                    updated_flags = Some(s.candidate_flags.clone());
                }
                s.step = s.step.saturating_add(1);
            });
            if let Some(flags) = updated_flags {
                rt.emit(ServerSseEvent::FlagsUpdated {
                    session_id: public_id,
                    flags,
                });
            }
            push_audit(
                rt,
                "TurnFinished",
                format!(
                    "steps={} tokens={}",
                    summary.steps_executed, summary.usage.completion_tokens
                ),
            );
        }
        _ => {}
    }
}

fn summarize_tool_args(tool: &str, args: &serde_json::Value) -> String {
    let raw = if let Some(obj) = args.as_object() {
        obj.get("flag")
            .or_else(|| obj.get("program"))
            .or_else(|| obj.get("command"))
            .or_else(|| obj.get("cmd"))
            .or_else(|| obj.get("script"))
            .or_else(|| obj.get("url"))
            .or_else(|| obj.get("path"))
            .or_else(|| obj.get("file_path"))
            .or_else(|| obj.get("query"))
            .and_then(serde_json::Value::as_str)
            .map(|s| {
                if let Some(method) = obj.get("method").and_then(serde_json::Value::as_str) {
                    format!("{method} {s}")
                } else {
                    s.to_owned()
                }
            })
            .unwrap_or_else(|| {
                obj.iter()
                    .filter(|(k, _)| k.as_str() != "args")
                    .take(2)
                    .map(|(k, v)| match v {
                        serde_json::Value::String(s) => format!("{k}={s}"),
                        other => format!("{k}={other}"),
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
    } else {
        String::new()
    };
    let single_line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.is_empty() {
        return tool.to_owned();
    }
    let truncated: String = single_line.chars().take(88).collect();
    if single_line.chars().count() > 88 {
        format!("{truncated}…")
    } else {
        truncated
    }
}

fn find_msg_id_for_call(rt: &SessionRuntime, call_id: &str) -> Option<String> {
    let guard = rt
        .snapshot
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .messages
        .iter()
        .rev()
        .find(|m| m.tools.iter().any(|t| t.id == call_id))
        .map(|m| m.id.clone())
}

fn latest_assistant_msg_id(rt: &SessionRuntime) -> String {
    let guard = rt
        .snapshot
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard
        .messages
        .iter()
        .rev()
        .find(|m| m.role == "assistant")
        .map_or_else(|| format!("msg-{}", now_unix_ms()), |m| m.id.clone())
}

fn append_delta(sess: &mut WorkbenchSession, msg_id: &str, delta: &str, is_reasoning: bool) {
    if let Some(msg) = sess.messages.iter_mut().find(|m| m.id == msg_id) {
        if is_reasoning {
            msg.reasoning.get_or_insert_with(String::new).push_str(delta);
            if let Some(MessagePartRecord::Reasoning { text }) = msg.parts.last_mut() {
                text.push_str(delta);
            } else if !delta.is_empty() {
                msg.parts.push(MessagePartRecord::Reasoning {
                    text: delta.to_owned(),
                });
            }
        } else {
            msg.text.push_str(delta);
            if let Some(MessagePartRecord::Text { text }) = msg.parts.last_mut() {
                text.push_str(delta);
            } else if !delta.is_empty() {
                msg.parts.push(MessagePartRecord::Text {
                    text: delta.to_owned(),
                });
            }
        }
    } else {
        let parts = if delta.is_empty() {
            Vec::new()
        } else if is_reasoning {
            vec![MessagePartRecord::Reasoning {
                text: delta.to_owned(),
            }]
        } else {
            vec![MessagePartRecord::Text {
                text: delta.to_owned(),
            }]
        };
        sess.messages.push(ChatMessageRecord {
            id: msg_id.to_owned(),
            role: "assistant".to_owned(),
            tag: None,
            text: if is_reasoning { String::new() } else { delta.to_owned() },
            reasoning: if is_reasoning { Some(delta.to_owned()) } else { None },
            reasoning_duration: None,
            tools: Vec::new(),
            parts,
            attachments: Vec::new(),
            created_at_ms: now_unix_ms(),
        });
    }
}

fn upsert_tool(sess: &mut WorkbenchSession, msg_id: &str, item: ToolCallItem) {
    let call_id = item.id.clone();
    if let Some(msg) = sess.messages.iter_mut().find(|m| m.id == msg_id) {
        if let Some(existing) = msg.tools.iter_mut().find(|t| t.id == call_id) {
            *existing = item;
        } else {
            msg.tools.push(item);
            msg.parts.push(MessagePartRecord::Tool { call_id });
        }
    } else {
        sess.messages.push(ChatMessageRecord {
            id: msg_id.to_owned(),
            role: "assistant".to_owned(),
            tag: None,
            text: String::new(),
            reasoning: None,
            reasoning_duration: None,
            tools: vec![item],
            parts: vec![MessagePartRecord::Tool { call_id }],
            attachments: Vec::new(),
            created_at_ms: now_unix_ms(),
        });
    }
}

fn push_audit(rt: &SessionRuntime, event: &str, detail: String) {
    let entry = AuditItem {
        time: time_label(),
        event: event.to_owned(),
        detail,
    };
    rt.update_snapshot(|s| s.audit.insert(0, entry.clone()));
    rt.emit(ServerSseEvent::AuditEvent {
        session_id: rt.public_id.clone(),
        entry,
    });
}

async fn list_sessions(State(state): State<AppState>) -> Json<Vec<WorkbenchSession>> {
    let sessions = state
        .sessions
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut list: Vec<WorkbenchSession> = sessions.values().map(|rt| rt.read_snapshot()).collect();
    list.sort_by(|a, b| {
        let ta = a.messages.last().map_or(0, |m| m.created_at_ms);
        let tb = b.messages.last().map_or(0, |m| m.created_at_ms);
        tb.cmp(&ta)
    });
    Json(list)
}

async fn create_session(
    State(state): State<AppState>,
    Json(req): Json<CreateSessionRequest>,
) -> Json<WorkbenchSession> {
    let session_id = SessionId::new();
    let public_id = session_id.to_string();
    let prompt = req.prompt.trim().to_owned();
    let url = req.url.trim().to_owned();
    let title = if prompt.chars().count() > 24 {
        let prefix: String = prompt.chars().take(24).collect();
        format!("{prefix}…")
    } else if prompt.is_empty() {
        if url.is_empty() {
            "新会话".to_owned()
        } else {
            url.clone()
        }
    } else {
        prompt.clone()
    };

    let mut initial_facts = Vec::new();
    if !url.is_empty() {
        initial_facts.push(FactItem {
            key: "target.url".to_owned(),
            val: url.clone(),
            source: "seed".to_owned(),
            evidence: Vec::new(),
            from_intent: None,
            from_facts: Vec::new(),
            status: "active".to_owned(),
            retired_reason: None,
            superseded_by: None,
            tags: vec!["seed".to_owned()],
            created_at_ms: now_unix_ms(),
        });
    }

    let initial = WorkbenchSession {
        id: public_id.clone(),
        title,
        mode: req.mode,
        status: SessionStatus::Running,
        url: url.clone(),
        step: 0,
        progress: 0,
        context_pct: 0,
        updated_at: time_label(),
        messages: vec![ChatMessageRecord {
            id: format!("u-{}", now_unix_ms()),
            role: "user".to_owned(),
            tag: Some(match req.mode {
                SessionMode::Solve => "目标任务".to_owned(),
                SessionMode::Chat => "直接对话".to_owned(),
            }),
            text: if prompt.is_empty() { url.clone() } else { prompt.clone() },
            reasoning: None,
            reasoning_duration: None,
            tools: Vec::new(),
            parts: Vec::new(),
            attachments: Vec::new(),
            created_at_ms: now_unix_ms(),
        }],
        board: BoardSnapshot {
            facts: initial_facts,
            lanes: Vec::new(),
            intents: Vec::new(),
            origin: if url.is_empty() {
                prompt.clone()
            } else {
                format!("Target URL: {url}\n\n{prompt}")
            },
            goal: if prompt.is_empty() {
                url.clone()
            } else {
                prompt.clone()
            },
            revision: 0,
            intent_nodes: Vec::new(),
            hints: Vec::new(),
            completion: None,
        },
        plan: Vec::new(),
        jobs: Vec::new(),
        inbox: Vec::new(),
        audit: vec![AuditItem {
            time: time_label(),
            event: "SessionCreated".to_owned(),
            detail: format!("mode={:?}", req.mode),
        }],
        candidate_flags: Vec::new(),
        uploads: Vec::new(),
    };

    let (tx, _rx) = broadcast::channel(256);
    let session_dir = state.state_dir.join(&public_id);
    let board_path = session_dir.join("board.json");
    let session_path = session_dir.join("session.json");
    let workspace_dir = session_dir.join("workspace");
    let _ = std::fs::create_dir_all(&workspace_dir);
    SessionRuntime::persist_snapshot_locked(&session_path, &initial);
    let rt = Arc::new(SessionRuntime {
        session_id,
        public_id: public_id.clone(),
        board_path,
        session_path,
        workspace_dir,
        snapshot: RwLock::new(initial.clone()),
        inbox: Arc::new(SessionInbox::default()),
        tx,
        cancel: RwLock::new(CancellationToken::new()),
        task_handle: RwLock::new(None),
        active_scope_cancel: RwLock::new(None),
    });

    {
        let mut sessions = state
            .sessions
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.insert(public_id.clone(), Arc::clone(&rt));
    }
    {
        let mut idx = state
            .by_session_id
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        idx.insert(session_id, public_id);
    }

    if req.mode == SessionMode::Solve {
        let origin = if url.is_empty() {
            prompt.clone()
        } else {
            format!("Target URL: {url}\n\n{prompt}")
        };
        let goal = if prompt.is_empty() {
            if url.is_empty() {
                "Investigate and analyze the uploaded files in workspace/uploads/".to_owned()
            } else {
                format!("Investigate and resolve the task at {url}")
            }
        } else {
            prompt.clone()
        };
        let board = Board::new(rt.public_id.clone(), origin, goal);
        let _ = save_board(&rt.board_path, &board);
        if !req.defer_start {
            spawn_solve_task(state, Arc::clone(&rt), board);
        }
    } else if !req.defer_start {
        spawn_chat_turn(state, Arc::clone(&rt), prompt, Vec::new());
    }

    Json(initial)
}

fn spawn_solve_task(state: AppState, rt: Arc<SessionRuntime>, mut board: Board) {
    let _ = rt.abort_active_task();
    let cancel = rt.reset_cancel();
    {
        *state
            .active_solve_session
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(rt.public_id.clone());
    }
    let tunables = state
        .dispatcher_defaults
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();

    let span = tracing::info_span!("solve_session", session_id = %rt.public_id);
    let rt_task = Arc::clone(&rt);
    let handle = tokio::spawn(async move {
        tracing::info!("starting blackboard solve session");
        let Some(orchestrator) = state.kernel.root_scope().resolve::<dyn Orchestrator>() else {
            clear_active_solve_session(&state, &rt_task.public_id);
            rt_task.clear_task_handle();
            finish_with_error(&rt_task, "orch.blackboard plugin is not enabled in current profile");
            return;
        };

        let observer: Arc<dyn BoardObserver> = Arc::new(LiveBoardObserver {
            rt: Arc::clone(&rt_task),
        });
        let max_p = tunables.max_parallel_explores.max(1);
        let init_p = tunables.initial_parallel_explores.clamp(1, max_p);
        let completion_guard: Option<Arc<dyn CompletionGuard>> = tunables
            .verifier_enabled
            .then(|| Arc::new(EvidenceCompletionGuard) as Arc<dyn CompletionGuard>);
        let config = DispatcherConfig {
            bootstrap_enabled: tunables.bootstrap_enabled,
            max_iterations: tunables.max_iterations,
            initial_parallel_explores: init_p,
            max_parallel_explores: max_p,
            bootstrap_timeout_secs: Some(tunables.bootstrap_timeout_secs),
            reason_timeout_secs: Some(tunables.reason_timeout_secs),
            explore_timeout_secs: Some(tunables.explore_timeout_secs),
            bootstrap_provider: tunables.bootstrap_provider.clone().filter(|s| !s.trim().is_empty()),
            reason_provider: tunables.reason_provider.clone().filter(|s| !s.trim().is_empty()),
            explore_provider: tunables.explore_provider.clone().filter(|s| !s.trim().is_empty()),
            workspace_root: Some(rt_task.workspace_dir.clone()),
            completion_guard,
            inbox: Some(Arc::clone(&rt_task.inbox)),
            board_observer: Some(observer),
            ..DispatcherConfig::default()
        };

        let result = tokio::select! {
            () = cancel.cancelled() => {
                let _ = save_board(&rt_task.board_path, &board);
                clear_active_solve_session(&state, &rt_task.public_id);
                rt_task.clear_task_handle();
                if rt_task.read_snapshot().status != SessionStatus::Stopped {
                    rt_task.update_snapshot(|s| s.status = SessionStatus::Paused);
                    rt_task.emit(ServerSseEvent::SessionStatus {
                        session_id: rt_task.public_id.clone(),
                        status: SessionStatus::Paused,
                    });
                    push_audit(&rt_task, "SolvePaused", "snapshot saved; ready to resume".to_owned());
                }
                return;
            }
            res = orchestrator.run(&mut board, &config) => res,
        };

        clear_active_solve_session(&state, &rt_task.public_id);
        rt_task.clear_task_handle();

        match result {
            Ok(report) => {
                let _ = save_board(&rt_task.board_path, &report.board);
                let projected = project_board(&report.board);
                let plan = project_plan(&report.board);
                let outcome = summarize_solve_report(&report);
                if outcome.status == SessionStatus::Error {
                    tracing::error!(
                        session_id = %rt_task.public_id,
                        stop_reason = ?report.stop_reason,
                        detail = %outcome.audit_detail,
                        "blackboard solve terminated with upstream or task error"
                    );
                }
                let msg_id = format!(
                    "{}-{}",
                    if outcome.status == SessionStatus::Error {
                        "err"
                    } else {
                        "a"
                    },
                    now_unix_ms()
                );
                let mut updated_flags: Option<Vec<CandidateFlagItem>> = None;
                rt_task.update_snapshot(|s| {
                    s.board = projected.clone();
                    s.plan = plan;
                    s.status = outcome.status;
                    s.progress = outcome.progress;
                    if merge_board_flags(&mut s.candidate_flags, &report.board) {
                        updated_flags = Some(s.candidate_flags.clone());
                    }
                    s.messages.push(ChatMessageRecord {
                        id: msg_id.clone(),
                        role: "assistant".to_owned(),
                        tag: outcome.message_tag.clone(),
                        text: outcome.summary_text.clone(),
                        reasoning: None,
                        reasoning_duration: None,
                        tools: Vec::new(),
                        parts: vec![MessagePartRecord::Text {
                            text: outcome.summary_text.clone(),
                        }],
                        attachments: Vec::new(),
                        created_at_ms: now_unix_ms(),
                    });
                });
                let snap_after = rt_task.read_snapshot();
                rt_task.emit(ServerSseEvent::BoardSnapshot {
                    session_id: rt_task.public_id.clone(),
                    board: projected,
                    plan: snap_after.plan,
                    jobs: snap_after.jobs,
                    step: u32::try_from(report.tasks.len()).unwrap_or(u32::MAX),
                    progress: outcome.progress,
                    context_pct: snap_after.context_pct,
                });
                rt_task.emit(ServerSseEvent::TokenDelta {
                    session_id: rt_task.public_id.clone(),
                    message_id: msg_id,
                    delta: outcome.summary_text,
                    channel: "text",
                });
                if let Some(flags) = updated_flags {
                    rt_task.emit(ServerSseEvent::FlagsUpdated {
                        session_id: rt_task.public_id.clone(),
                        flags,
                    });
                }
                rt_task.emit(ServerSseEvent::SessionStatus {
                    session_id: rt_task.public_id.clone(),
                    status: outcome.status,
                });
                push_audit(&rt_task, outcome.audit_event, outcome.audit_detail);
            }
            Err(err) => finish_with_error(&rt_task, &err.to_string()),
        }
    }.instrument(span));
    rt.set_task_handle(handle);
}

#[derive(Debug, PartialEq, Eq)]
struct SolveOutcomeSummary {
    status: SessionStatus,
    progress: u8,
    message_tag: Option<String>,
    summary_text: String,
    audit_event: &'static str,
    audit_detail: String,
}

fn summarize_solve_report(report: &RunReport) -> SolveOutcomeSummary {
    let completed =
        report.stop_reason == StopReason::Completed || report.board.completion.is_some();
    let total_intents = report.board.intents.len();
    let concluded = report
        .board
        .intents
        .iter()
        .filter(|i| i.status == IntentStatus::Concluded)
        .count();
    let progress = if completed {
        100
    } else if total_intents == 0 {
        0
    } else {
        u8::try_from((concluded * 100) / total_intents)
            .unwrap_or(95)
            .min(99)
    };

    let failed_tasks = report.tasks.iter().filter(|t| !t.ok).count();
    let mut error_counts: Vec<(String, usize)> = Vec::new();
    for task in &report.tasks {
        if task.ok {
            continue;
        }
        let Some(raw_err) = task
            .error
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if let Some((_, count)) = error_counts.iter_mut().find(|(msg, _)| msg == raw_err) {
            *count += 1;
        } else {
            error_counts.push((raw_err.to_owned(), 1));
        }
    }
    let formatted_errors: Vec<String> = error_counts
        .iter()
        .take(3)
        .map(|(msg, count)| {
            if *count > 1 {
                format!("- {msg} (×{count})")
            } else {
                format!("- {msg}")
            }
        })
        .collect();

    if completed {
        let summary_text = report.board.completion.as_ref().map_or_else(
            || {
                format!(
                    "黑板执行完成（共执行 {} 个子任务，沉淀 {} 条事实）。",
                    report.tasks.len(),
                    report.board.facts.len()
                )
            },
            |c| c.description.clone(),
        );
        return SolveOutcomeSummary {
            status: SessionStatus::Done,
            progress: 100,
            message_tag: None,
            summary_text,
            audit_event: "SolveFinished",
            audit_detail: format!("{:?}", report.stop_reason),
        };
    }

    let all_tasks_failed = !report.tasks.is_empty() && failed_tasks == report.tasks.len();
    if all_tasks_failed || (report.stop_reason == StopReason::NoProgress && !error_counts.is_empty())
    {
        let primary_error = error_counts
            .first()
            .map_or("所有子任务均执行失败", |(msg, _)| msg.as_str());
        let truncated_primary: String = primary_error.chars().take(240).collect();
        let summary_text = if formatted_errors.is_empty() {
            format!(
                "执行失败：黑板调度中止（stop_reason={:?}，失败 {}/{} 个子任务）。请检查当前模型 Provider 配置与上游服务可用性。",
                report.stop_reason,
                failed_tasks,
                report.tasks.len()
            )
        } else {
            format!(
                "执行失败：黑板调度因上游模型或子任务异常中止（stop_reason={:?}，失败 {}/{} 个子任务）。\n错误详情：\n{}",
                report.stop_reason,
                failed_tasks,
                report.tasks.len(),
                formatted_errors.join("\n")
            )
        };
        return SolveOutcomeSummary {
            status: SessionStatus::Error,
            progress,
            message_tag: Some("错误".to_owned()),
            summary_text,
            audit_event: "SolveError",
            audit_detail: format!("{:?}: {truncated_primary}", report.stop_reason),
        };
    }

    let mut summary_text = format!(
        "黑板执行已停止但尚未达成目标（stop_reason={:?}，共执行 {} 个子任务，沉淀 {} 条事实）。",
        report.stop_reason,
        report.tasks.len(),
        report.board.facts.len()
    );
    if !formatted_errors.is_empty() {
        summary_text.push_str("\n部分子任务报错：\n");
        summary_text.push_str(&formatted_errors.join("\n"));
    }
    SolveOutcomeSummary {
        status: SessionStatus::Paused,
        progress,
        message_tag: Some("未收敛".to_owned()),
        summary_text,
        audit_event: "SolveStopped",
        audit_detail: format!(
            "{:?} (tasks={}, failed={})",
            report.stop_reason,
            report.tasks.len(),
            failed_tasks
        ),
    }
}

fn spawn_chat_turn(
    state: AppState,
    rt: Arc<SessionRuntime>,
    prompt: String,
    images: Vec<ImageAttachment>,
) {
    let _ = rt.abort_active_task();
    let cancel = rt.reset_cancel();
    let span = tracing::info_span!("chat_turn", session_id = %rt.public_id);
    let rt_task = Arc::clone(&rt);
    let handle = tokio::spawn(async move {
        tracing::info!("starting ReAct chat turn");
        let Some(runner) = state.kernel.root_scope().resolve::<dyn AgentRunner>() else {
            rt_task.clear_task_handle();
            finish_with_error(&rt_task, "runner.react plugin is not enabled in current profile");
            return;
        };
        let Ok(child_scope) = state
            .kernel
            .root_scope()
            .fork(format!("web-chat-{}", rt_task.public_id))
        else {
            rt_task.clear_task_handle();
            finish_with_error(&rt_task, "failed to fork kernel scope for chat turn");
            return;
        };
        let _ = child_scope.provide_local::<SessionInbox>(Arc::clone(&rt_task.inbox));
        match LocalWorkspace::new(&rt_task.workspace_dir, WorkspaceAccess::ReadWrite) {
            Ok(ws) => {
                let _ = child_scope.provide_local::<dyn WorkspaceView>(Arc::new(ws));
            }
            Err(err) => {
                tracing::warn!(
                    session_id = %rt_task.public_id,
                    path = %rt_task.workspace_dir.display(),
                    error = %err,
                    "failed to initialize isolated chat workspace"
                );
            }
        }
        let scope_cancel = child_scope.cancel_token();
        rt_task.set_scope_cancel(scope_cancel.clone());

        let agent = AgentContext {
            session_id: rt_task.session_id,
            agent_id: AgentId::new(),
            role: "workbench-assistant".to_owned(),
            scope: child_scope,
        };
        let input = TurnInput {
            turn_id: TurnId::new(),
            prompt,
            images,
            metadata: BTreeMap::new(),
        };

        rt_task.update_snapshot(|s| s.status = SessionStatus::Running);
        rt_task.emit(ServerSseEvent::SessionStatus {
            session_id: rt_task.public_id.clone(),
            status: SessionStatus::Running,
        });

        let result = tokio::select! {
            () = cancel.cancelled() => {
                scope_cancel.cancel();
                rt_task.clear_task_handle();
                tracing::warn!("chat turn cancelled");
                return;
            }
            res = runner.run_turn(&agent, input) => res,
        };

        rt_task.clear_task_handle();

        match result {
            Ok(outcome) => {
                let final_text = match outcome {
                    TurnOutcome::Completed(s)
                    | TurnOutcome::Cancelled { partial: s }
                    | TurnOutcome::MaxStepsReached { partial: s } => s.final_text,
                    _ => String::new(),
                };
                rt_task.update_snapshot(|s| {
                    s.status = SessionStatus::Done;
                    s.progress = 100;
                    if !final_text.is_empty()
                        && s.messages
                            .last()
                            .is_none_or(|m| m.role != "assistant" || m.text.is_empty())
                    {
                        s.messages.push(ChatMessageRecord {
                            id: format!("a-{}", now_unix_ms()),
                            role: "assistant".to_owned(),
                            tag: None,
                            text: final_text.clone(),
                            reasoning: None,
                            reasoning_duration: None,
                            tools: Vec::new(),
                            parts: vec![MessagePartRecord::Text {
                                text: final_text.clone(),
                            }],
                            attachments: Vec::new(),
                            created_at_ms: now_unix_ms(),
                        });
                    }
                });
                rt_task.emit(ServerSseEvent::SessionStatus {
                    session_id: rt_task.public_id.clone(),
                    status: SessionStatus::Done,
                });
            }
            Err(err) => finish_with_error(&rt_task, &err.to_string()),
        }
    }.instrument(span));
    rt.set_task_handle(handle);
}

fn finish_with_error(rt: &SessionRuntime, message: &str) {
    tracing::error!(session_id = %rt.public_id, error = %message, "session execution failed");
    let msg_id = format!("err-{}", now_unix_ms());
    rt.update_snapshot(|s| {
        s.status = SessionStatus::Error;
        s.messages.push(ChatMessageRecord {
            id: msg_id.clone(),
            role: "assistant".to_owned(),
            tag: Some("错误".to_owned()),
            text: format!("执行失败：{message}"),
            reasoning: None,
            reasoning_duration: None,
            tools: Vec::new(),
            parts: vec![MessagePartRecord::Text {
                text: format!("执行失败：{message}"),
            }],
            attachments: Vec::new(),
            created_at_ms: now_unix_ms(),
        });
    });
    rt.emit(ServerSseEvent::TokenDelta {
        session_id: rt.public_id.clone(),
        message_id: msg_id,
        delta: format!("执行失败：{message}"),
        channel: "text",
    });
    rt.emit(ServerSseEvent::SessionStatus {
        session_id: rt.public_id.clone(),
        status: SessionStatus::Error,
    });
    push_audit(rt, "SessionError", message.to_owned());
}

async fn delete_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, StatusCode> {
    let removed = {
        let mut sessions = state
            .sessions
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.remove(&id)
    };

    let Some(rt) = removed else {
        return Err(StatusCode::NOT_FOUND);
    };

    let _ = rt.abort_active_task();
    {
        let mut map = state
            .by_session_id
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.remove(&rt.session_id);
    }
    {
        let mut active = state
            .active_solve_session
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if active.as_deref() == Some(id.as_str()) {
            *active = None;
        }
    }

    let session_dir = state.state_dir.join(&id);
    if session_dir.exists() {
        let _ = std::fs::remove_dir_all(&session_dir);
    }

    Ok(StatusCode::NO_CONTENT)
}

async fn stream_session_events(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    let rt = {
        let sessions = state
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.get(&id).cloned()
    }
    .ok_or(StatusCode::NOT_FOUND)?;

    let rx = rt.tx.subscribe();
    let shutdown = state.shutdown.clone();
    let stream = futures_util::StreamExt::take_until(
        BroadcastStream::new(rx).filter_map(|item| match item {
            Ok(ev) => serde_json::to_string(&ev)
                .ok()
                .map(|json| Ok(Event::default().data(json))),
            Err(_) => None,
        }),
        shutdown.cancelled_owned(),
    );

    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keep-alive"),
    ))
}

fn sanitize_upload_filename(raw: &str) -> String {
    let base = std::path::Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') || (!c.is_ascii() && !c.is_control()) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.').trim_matches('_');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        format!("upload-{}.bin", now_unix_ms())
    } else {
        trimmed.chars().take(120).collect()
    }
}

fn dedupe_upload_name(dir: &std::path::Path, candidate: &str) -> String {
    if !dir.join(candidate).exists() {
        return candidate.to_owned();
    }
    let path = std::path::Path::new(candidate);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = path.extension().and_then(|s| s.to_str());
    for idx in 1..=9999_u32 {
        let next = match ext {
            Some(e) if !e.is_empty() => format!("{stem}-{idx}.{e}"),
            _ => format!("{stem}-{idx}"),
        };
        if !dir.join(&next).exists() {
            return next;
        }
    }
    format!("{stem}-{}", now_unix_ms())
}

fn format_bytes_human(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", (bytes as f64) / 1024.0)
    } else {
        format!("{:.2} MB", (bytes as f64) / (1024.0 * 1024.0))
    }
}

fn is_image_attachment(item: &UploadedFileItem) -> bool {
    if item.mime.to_ascii_lowercase().starts_with("image/") {
        return true;
    }
    let ext = std::path::Path::new(&item.relative_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    matches!(ext.as_deref(), Some("png" | "jpg" | "jpeg" | "webp" | "gif"))
}

fn resolve_image_mime(item: &UploadedFileItem) -> String {
    let lower = item.mime.trim().to_ascii_lowercase();
    if lower.starts_with("image/") {
        return lower;
    }
    let ext = std::path::Path::new(&item.relative_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("jpg" | "jpeg") => "image/jpeg".to_owned(),
        Some("webp") => "image/webp".to_owned(),
        Some("gif") => "image/gif".to_owned(),
        _ => "image/png".to_owned(),
    }
}

fn extract_image_attachments(
    workspace_dir: &std::path::Path,
    files: &[UploadedFileItem],
) -> Vec<ImageAttachment> {
    files
        .iter()
        .filter(|item| is_image_attachment(item))
        .map(|item| ImageAttachment {
            path: workspace_dir.join(&item.relative_path),
            mime: resolve_image_mime(item),
            label: Some(item.relative_path.clone()),
        })
        .collect()
}

fn format_attachments_notice(files: &[UploadedFileItem]) -> String {
    if files.is_empty() {
        return String::new();
    }
    let has_images = files.iter().any(is_image_attachment);
    let mut out = String::from("[用户上传附件（已保存到当前会话工作区）]");
    for f in files {
        out.push_str(&format!(
            "\n- {} ({}, {})",
            f.relative_path,
            format_bytes_human(f.size),
            f.mime
        ));
    }
    if has_images {
        out.push_str(
            "\n图片附件在当前模型支持视觉输入时已随本轮消息直接附带；所有附件亦保存在上述相对路径下，必要时可用 read_file 或 exec_command 检查。",
        );
    } else {
        out.push_str("\n请直接使用 read_file 或 exec_command 读取/分析上述相对路径。");
    }
    out
}

async fn list_session_files(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<UploadedFileItem>>, StatusCode> {
    let rt = {
        let sessions = state
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.get(&id).cloned()
    }
    .ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(rt.read_snapshot().uploads))
}

async fn upload_session_files(
    State(state): State<AppState>,
    Path(id): Path<String>,
    mut multipart: Multipart,
) -> Result<Json<Vec<UploadedFileItem>>, (StatusCode, String)> {
    let rt = {
        let sessions = state
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.get(&id).cloned()
    }
    .ok_or_else(|| (StatusCode::NOT_FOUND, format!("session {id} not found")))?;

    let uploads_dir = rt.workspace_dir.join("uploads");
    std::fs::create_dir_all(&uploads_dir).map_err(|err| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to create uploads directory: {err}"),
        )
    })?;

    let mut saved = Vec::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|err| (StatusCode::BAD_REQUEST, format!("invalid multipart payload: {err}")))?
    {
        let raw_name = field.file_name().unwrap_or("upload.bin").to_owned();
        let mime = field
            .content_type()
            .unwrap_or("application/octet-stream")
            .to_owned();
        let data = field
            .bytes()
            .await
            .map_err(|err| (StatusCode::BAD_REQUEST, format!("failed to read uploaded file: {err}")))?;
        let safe_name = sanitize_upload_filename(&raw_name);
        let final_name = dedupe_upload_name(&uploads_dir, &safe_name);
        let target = uploads_dir.join(&final_name);
        std::fs::write(&target, &data).map_err(|err| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to save uploaded file `{final_name}`: {err}"),
            )
        })?;
        let item = UploadedFileItem {
            name: final_name.clone(),
            relative_path: format!("uploads/{final_name}"),
            size: u64::try_from(data.len()).unwrap_or(u64::MAX),
            mime,
            uploaded_at_ms: now_unix_ms(),
        };
        saved.push(item);
    }

    if saved.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "no files uploaded".to_owned()));
    }

    rt.update_snapshot(|s| {
        s.uploads.extend(saved.clone());
    });
    let summary = saved
        .iter()
        .map(|f| format!("{} ({})", f.relative_path, format_bytes_human(f.size)))
        .collect::<Vec<_>>()
        .join(", ");
    push_audit(&rt, "FilesUploaded", summary);
    tracing::info!(session_id = %id, count = saved.len(), "saved uploaded workspace files");
    Ok(Json(saved))
}

async fn post_session_inbox(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<InboxRequest>,
) -> Result<StatusCode, StatusCode> {
    let rt = {
        let sessions = state
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.get(&id).cloned()
    }
    .ok_or(StatusCode::NOT_FOUND)?;

    let priority = match req.intent {
        SteerIntent::Dispatch => ControlPriority::High,
        SteerIntent::Hint | SteerIntent::Progress => ControlPriority::Normal,
    };
    let effective_content = if req.attachments.is_empty() {
        req.content.clone()
    } else {
        let notice = format_attachments_notice(&req.attachments);
        if req.content.trim().is_empty() {
            notice
        } else {
            format!("{}\n\n{notice}", req.content)
        }
    };
    let msg = ControlMessage::new(ControlSource::User, priority, effective_content.clone(), now_unix_ms());
    rt.inbox.enqueue(msg);

    tracing::info!(session_id = %id, intent = ?req.intent, attachments = req.attachments.len(), "enqueued session inbox steering");
    let item = InboxItem {
        id: format!("inb-{}", now_unix_ms()),
        text: req.content.clone(),
        intent: req.intent,
        consumed: false,
    };
    let tag = match req.intent {
        SteerIntent::Hint => "线索注入 · SessionInbox",
        SteerIntent::Dispatch => "派发步骤 · Dispatch",
        SteerIntent::Progress => "询问进度",
    };
    rt.update_snapshot(|s| {
        s.inbox.insert(0, item.clone());
        s.messages.push(ChatMessageRecord {
            id: format!("u-{}", now_unix_ms()),
            role: "user".to_owned(),
            tag: Some(tag.to_owned()),
            text: req.content.clone(),
            reasoning: None,
            reasoning_duration: None,
            tools: Vec::new(),
            parts: vec![MessagePartRecord::Text {
                text: req.content.clone(),
            }],
            attachments: req.attachments.clone(),
            created_at_ms: now_unix_ms(),
        });
    });
    rt.emit(ServerSseEvent::InboxAck {
        session_id: rt.public_id.clone(),
        item,
    });
    push_audit(&rt, "InboxEnqueued", format!("{:?}: {}", req.intent, req.content));

    let snap = rt.read_snapshot();
    match snap.mode {
        SessionMode::Chat => {
            let images = extract_image_attachments(&rt.workspace_dir, &req.attachments);
            spawn_chat_turn(state, rt, effective_content, images);
        }
        SessionMode::Solve => {
            if snap.status != SessionStatus::Running {
                let mut board = load_board(&rt.board_path).unwrap_or_else(|_| {
                    let origin = if snap.url.is_empty() {
                        effective_content.clone()
                    } else {
                        snap.url.clone()
                    };
                    Board::new(rt.public_id.clone(), origin, effective_content.clone())
                });
                let was_completed = board.completion.is_some();
                board.completion = None;
                let released_claims = board.release_all_claimed();
                if !released_claims.is_empty() {
                    tracing::info!(
                        session_id = %id,
                        ?released_claims,
                        "released stale claimed intents before re-opening solve session"
                    );
                }
                if board.goal.trim().is_empty() {
                    board.goal = effective_content.clone();
                }
                let hint_text = if req.intent == SteerIntent::Dispatch {
                    format!("[用户派发继续执行] {effective_content}")
                } else {
                    effective_content.clone()
                };
                let _ = board.add_hint(hint_text, "user");
                let _ = save_board(&rt.board_path, &board);

                let projected = project_board(&board);
                let plan = project_plan(&board);
                let jobs = project_jobs(&board);
                rt.update_snapshot(|s| {
                    s.board = projected.clone();
                    s.plan = plan.clone();
                    s.jobs = jobs.clone();
                    s.status = SessionStatus::Running;
                });
                let snap_after = rt.read_snapshot();
                rt.emit(ServerSseEvent::BoardSnapshot {
                    session_id: rt.public_id.clone(),
                    board: projected,
                    plan,
                    jobs,
                    step: snap_after.step,
                    progress: snap_after.progress,
                    context_pct: snap_after.context_pct,
                });
                rt.emit(ServerSseEvent::SessionStatus {
                    session_id: rt.public_id.clone(),
                    status: SessionStatus::Running,
                });
                tracing::info!(
                    session_id = %id,
                    was_completed,
                    intent = ?req.intent,
                    "re-opening solve session for follow-up instruction"
                );
                push_audit(&rt, "SolveContinued", req.content);
                spawn_solve_task(state, rt, board);
            }
        }
    }

    Ok(StatusCode::ACCEPTED)
}

async fn clear_lane_wait(
    State(state): State<AppState>,
    Path((id, lane_id)): Path<(String, String)>,
) -> Result<StatusCode, StatusCode> {
    let rt = {
        let sessions = state
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.get(&id).cloned()
    }
    .ok_or(StatusCode::NOT_FOUND)?;

    let target_lane = lane_id.strip_prefix("lane-").unwrap_or(&lane_id);
    if let Ok(mut persisted) = load_board(&rt.board_path) {
        for intent in &mut persisted.intents {
            let matches_lane = intent.lane.as_deref().unwrap_or("default") == target_lane;
            if matches_lane && intent.waiting_on.is_some() {
                intent.waiting_on = None;
            }
        }
        let _ = save_board(&rt.board_path, &persisted);
    }

    let (board, step, progress) = {
        let mut guard = rt
            .snapshot
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for lane in &mut guard.board.lanes {
            if lane.id == lane_id {
                lane.waiting_on = None;
                lane.status = "ready".to_owned();
            }
        }
        (guard.board.clone(), guard.step, guard.progress)
    };

    let snap_after = rt.read_snapshot();
    rt.emit(ServerSseEvent::BoardSnapshot {
        session_id: rt.public_id.clone(),
        board,
        plan: snap_after.plan,
        jobs: snap_after.jobs,
        step,
        progress,
        context_pct: snap_after.context_pct,
    });
    push_audit(&rt, "WaitCleared", format!("lane={lane_id}"));
    Ok(StatusCode::OK)
}

async fn control_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<ControlRequest>,
) -> Result<StatusCode, StatusCode> {
    let rt = {
        let sessions = state
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.get(&id).cloned()
    }
    .ok_or(StatusCode::NOT_FOUND)?;

    tracing::info!(session_id = %id, action = %req.action, "received session control action");
    match req.action.as_str() {
        "pause" => {
            rt.current_cancel().cancel();
            clear_active_solve_session(&state, &rt.public_id);
            rt.update_snapshot(|s| s.status = SessionStatus::Paused);
            rt.emit(ServerSseEvent::SessionStatus {
                session_id: rt.public_id.clone(),
                status: SessionStatus::Paused,
            });
            push_audit(&rt, "Control", req.action);
            Ok(StatusCode::OK)
        }
        "stop" | "abort" => {
            let aborted = rt.abort_active_task();
            clear_active_solve_session(&state, &rt.public_id);
            let mut stopped_tools: Vec<(String, ToolCallItem)> = Vec::new();
            let stop_msg_id = format!("stop-{}", now_unix_ms());
            let stop_notice = "任务已被用户强制终止。".to_owned();
            rt.update_snapshot(|s| {
                s.status = SessionStatus::Stopped;
                for msg in &mut s.messages {
                    for tool in &mut msg.tools {
                        if tool.status == "running" {
                            tool.status = "error".to_owned();
                            tool.finished_at_ms = Some(now_unix_ms());
                            if tool.output.as_deref().unwrap_or("").is_empty() {
                                tool.output = Some("任务已被用户强制终止。".to_owned());
                            }
                            stopped_tools.push((msg.id.clone(), tool.clone()));
                        }
                    }
                }
                for job in &mut s.jobs {
                    if job.status == "running" {
                        job.status = "failed".to_owned();
                    }
                }
                s.messages.push(ChatMessageRecord {
                    id: stop_msg_id.clone(),
                    role: "assistant".to_owned(),
                    tag: Some("已终止".to_owned()),
                    text: stop_notice.clone(),
                    reasoning: None,
                    reasoning_duration: None,
                    tools: Vec::new(),
                    parts: vec![MessagePartRecord::Text {
                        text: stop_notice.clone(),
                    }],
                    attachments: Vec::new(),
                    created_at_ms: now_unix_ms(),
                });
            });
            for (message_id, tool) in stopped_tools {
                rt.emit(ServerSseEvent::ToolLifecycle {
                    session_id: rt.public_id.clone(),
                    message_id,
                    tool,
                });
            }
            rt.emit(ServerSseEvent::TokenDelta {
                session_id: rt.public_id.clone(),
                message_id: stop_msg_id,
                delta: stop_notice,
                channel: "text",
            });
            rt.emit(ServerSseEvent::SessionStatus {
                session_id: rt.public_id.clone(),
                status: SessionStatus::Stopped,
            });
            tracing::warn!(
                session_id = %id,
                aborted_task = aborted,
                "session force-stopped by user"
            );
            push_audit(&rt, "ForceStopped", format!("aborted_task={aborted}"));
            Ok(StatusCode::OK)
        }
        "start" => {
            let snap = rt.read_snapshot();
            let notice = format_attachments_notice(&snap.uploads);
            if !snap.uploads.is_empty() {
                rt.update_snapshot(|s| {
                    if let Some(first) = s.messages.first_mut() {
                        first.attachments = s.uploads.clone();
                    }
                });
            }
            match snap.mode {
                SessionMode::Solve => {
                    let mut board = load_board(&rt.board_path).unwrap_or_else(|_| {
                        Board::new(rt.public_id.clone(), snap.board.origin.clone(), snap.board.goal.clone())
                    });
                    if !notice.is_empty() && !board.origin.contains("[用户上传附件") {
                        if board.origin.trim().is_empty() {
                            board.origin = notice.clone();
                        } else {
                            board.origin = format!("{}\n\n{notice}", board.origin);
                        }
                        let _ = board.add_hint(notice, "user");
                        let _ = save_board(&rt.board_path, &board);
                    }
                    spawn_solve_task(state, Arc::clone(&rt), board);
                }
                SessionMode::Chat => {
                    let base_prompt = snap
                        .messages
                        .first()
                        .map(|m| m.text.clone())
                        .unwrap_or_default();
                    let full_prompt = if notice.is_empty() {
                        base_prompt
                    } else if base_prompt.trim().is_empty() {
                        notice
                    } else {
                        format!("{base_prompt}\n\n{notice}")
                    };
                    let images = extract_image_attachments(&rt.workspace_dir, &snap.uploads);
                    spawn_chat_turn(state, Arc::clone(&rt), full_prompt, images);
                }
            }
            push_audit(&rt, "Control", "start".to_owned());
            Ok(StatusCode::OK)
        }
        "resume" => {
            let _ = rt.reset_cancel();
            rt.update_snapshot(|s| s.status = SessionStatus::Running);
            rt.emit(ServerSseEvent::SessionStatus {
                session_id: rt.public_id.clone(),
                status: SessionStatus::Running,
            });
            if rt.read_snapshot().mode == SessionMode::Solve
                && let Ok(mut board) = load_board(&rt.board_path)
            {
                let released = board.release_all_claimed();
                if !released.is_empty() {
                    let _ = save_board(&rt.board_path, &board);
                }
                spawn_solve_task(state, Arc::clone(&rt), board);
            }
            push_audit(&rt, "Control", req.action);
            Ok(StatusCode::OK)
        }
        _ => Err(StatusCode::BAD_REQUEST),
    }
}


async fn review_candidate_flag(
    State(state): State<AppState>,
    Path((id, flag_id)): Path<(String, String)>,
    Json(req): Json<ReviewFlagRequest>,
) -> Result<Json<Vec<CandidateFlagItem>>, StatusCode> {
    let rt = {
        let sessions = state
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.get(&id).cloned()
    }
    .ok_or(StatusCode::NOT_FOUND)?;

    let action = req.action.trim().to_ascii_lowercase();
    if action != "verify" && action != "reject" {
        return Err(StatusCode::BAD_REQUEST);
    }

    let note = req
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let now = now_unix_ms();

    let mut target_flag: Option<CandidateFlagItem> = None;
    let mut all_flags: Vec<CandidateFlagItem> = Vec::new();
    let mut session_mode = SessionMode::Solve;
    let mut session_status = SessionStatus::Running;

    rt.update_snapshot(|s| {
        session_mode = s.mode;
        session_status = s.status;
        if let Some(flag) = s.candidate_flags.iter_mut().find(|f| f.id == flag_id) {
            flag.status = if action == "verify" {
                CandidateFlagStatus::Verified
            } else {
                CandidateFlagStatus::Rejected
            };
            flag.note.clone_from(&note);
            flag.reviewed_at_ms = Some(now);
            target_flag = Some(flag.clone());
        }
        all_flags = s.candidate_flags.clone();
    });

    let Some(flag) = target_flag else {
        return Err(StatusCode::NOT_FOUND);
    };

    rt.emit(ServerSseEvent::FlagsUpdated {
        session_id: rt.public_id.clone(),
        flags: all_flags.clone(),
    });

    if action == "verify" {
        let continue_solving = req.continue_solving.unwrap_or(true);
        let msg_text = if continue_solving {
            format!("已确认 Flag 正确：`{}`。继续推进以检查是否存在更多 Flag 或剩余目标。", flag.value)
        } else {
            format!("已确认 Flag 正确：`{}`，任务已由人工完结。", flag.value)
        };
        let msg_id = format!("u-{}", now_unix_ms());
        rt.update_snapshot(|s| {
            s.messages.push(ChatMessageRecord {
                id: msg_id.clone(),
                role: "user".to_owned(),
                tag: Some(if continue_solving {
                    "Flag 已确认 · 继续作战".to_owned()
                } else {
                    "Flag 已确认 · 完结".to_owned()
                }),
                text: msg_text.clone(),
                reasoning: None,
                reasoning_duration: None,
                tools: Vec::new(),
                parts: Vec::new(),
                attachments: Vec::new(),
                created_at_ms: now_unix_ms(),
            });
        });

        if !continue_solving {
            let _ = rt.abort_active_task();
            clear_active_solve_session(&state, &rt.public_id);
            rt.update_snapshot(|s| {
                s.status = SessionStatus::Done;
                s.progress = 100;
            });
            rt.emit(ServerSseEvent::SessionStatus {
                session_id: rt.public_id.clone(),
                status: SessionStatus::Done,
            });
            push_audit(&rt, "FlagVerifiedComplete", flag.value);
        } else {
            let hint_text = match &note {
                Some(n) => format!(
                    "用户已人工确认候选 flag `{}` 正确（备注：{}）。请继续探索是否还有其他 flag 或未完成的目标。",
                    flag.value, n
                ),
                None => format!(
                    "用户已人工确认候选 flag `{}` 正确。请继续探索是否还有其他 flag 或未完成的目标。",
                    flag.value
                ),
            };
            rt.inbox.enqueue(ControlMessage::new(
                ControlSource::User,
                ControlPriority::Normal,
                hint_text.clone(),
                now_unix_ms(),
            ));
            if session_mode == SessionMode::Solve
                && let Ok(mut board) = load_board(&rt.board_path)
            {
                let _ = board.add_hint(hint_text, "user");
                let should_restart = !matches!(session_status, SessionStatus::Running);
                if should_restart {
                    board.completion = None;
                }
                let _ = save_board(&rt.board_path, &board);
                let projected = project_board(&board);
                let plan = project_plan(&board);
                let jobs = project_jobs(&board);
                rt.update_snapshot(|s| {
                    s.board = projected.clone();
                    s.plan = plan.clone();
                    s.jobs = jobs.clone();
                    if should_restart {
                        s.status = SessionStatus::Running;
                    }
                });
                let snap = rt.read_snapshot();
                rt.emit(ServerSseEvent::BoardSnapshot {
                    session_id: rt.public_id.clone(),
                    board: projected,
                    plan,
                    jobs,
                    step: snap.step,
                    progress: snap.progress,
                    context_pct: snap.context_pct,
                });
                if should_restart {
                    rt.emit(ServerSseEvent::SessionStatus {
                        session_id: rt.public_id.clone(),
                        status: SessionStatus::Running,
                    });
                    spawn_solve_task(state, Arc::clone(&rt), board);
                }
            }
            push_audit(&rt, "FlagVerifiedContinue", flag.value);
        }
    } else {
        let feedback = match &note {
            Some(n) => format!(
                "用户人工校验打回：候选 flag `{}` 不正确（原因：{}）。请作废错误假设，重新核验并继续寻找真正的 flag。",
                flag.value, n
            ),
            None => format!(
                "用户人工校验打回：候选 flag `{}` 不正确。请不要重复提交该值，重新核验路径并继续寻找真正的 flag。",
                flag.value
            ),
        };
        rt.inbox.enqueue(ControlMessage::new(
            ControlSource::User,
            ControlPriority::High,
            feedback.clone(),
            now_unix_ms(),
        ));
        let msg_id = format!("u-{}", now_unix_ms());
        rt.update_snapshot(|s| {
            s.messages.push(ChatMessageRecord {
                id: msg_id.clone(),
                role: "user".to_owned(),
                tag: Some("Flag 打回 · 自动重试".to_owned()),
                text: feedback.clone(),
                reasoning: None,
                reasoning_duration: None,
                tools: Vec::new(),
                parts: Vec::new(),
                attachments: Vec::new(),
                created_at_ms: now_unix_ms(),
            });
        });

        if session_mode == SessionMode::Solve
            && let Ok(mut board) = load_board(&rt.board_path)
        {
            if let Some(fact_id) = flag.source.strip_prefix("fact:") {
                let _ = board.retire_fact(
                    fact_id,
                    format!("用户打回错误 flag: {}", flag.value),
                    None,
                );
            }
            board.completion = None;
            let _ = board.add_hint(feedback, "user");
            let _ = save_board(&rt.board_path, &board);

            let projected = project_board(&board);
            let plan = project_plan(&board);
            let jobs = project_jobs(&board);
            let should_restart = !matches!(session_status, SessionStatus::Running);
            rt.update_snapshot(|s| {
                s.board = projected.clone();
                s.plan = plan.clone();
                s.jobs = jobs.clone();
                if should_restart {
                    s.status = SessionStatus::Running;
                }
            });
            let snap = rt.read_snapshot();
            rt.emit(ServerSseEvent::BoardSnapshot {
                session_id: rt.public_id.clone(),
                board: projected,
                plan,
                jobs,
                step: snap.step,
                progress: snap.progress,
                context_pct: snap.context_pct,
            });
            if should_restart {
                rt.emit(ServerSseEvent::SessionStatus {
                    session_id: rt.public_id.clone(),
                    status: SessionStatus::Running,
                });
                spawn_solve_task(state, Arc::clone(&rt), board);
            }
        }
        push_audit(&rt, "FlagRejected", flag.value);
    }

    Ok(Json(all_flags))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot_kernel;
    use harness_kernel::ProfileDocument;

    #[tokio::test]
    async fn workbench_http_and_runtime_hot_reconcile_smoke_test() {
        let tmp_state = std::env::temp_dir().join(format!("rustagent-wb-test-{}", now_unix_ms()));
        let mut profile = ProfileDocument::new();
        let mut cred_settings = toml::Table::new();
        cred_settings.insert(
            "path".into(),
            toml::Value::String(
                tmp_state
                    .join(".credentials.toml")
                    .to_string_lossy()
                    .into_owned(),
            ),
        );
        profile.insert(
            PluginId::from_static(crate::CREDENTIAL_PLUGIN_ID),
            PluginConfigEntry::with_settings(cred_settings),
        );
        let kernel = boot_kernel(profile.clone())
            .await
            .expect("boot kernel with local credential store");
        let app = build_router(kernel, profile, tmp_state.clone(), None);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        let cancel = CancellationToken::new();
        let shutdown = cancel.clone();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move { shutdown.cancelled().await })
                .await;
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");

        // 1. Inspect runtime config and hot-reconcile plugin + dispatcher tunables
        let cfg: RuntimeConfigView = client
            .get(format!("{base}/api/runtime/config"))
            .send()
            .await
            .expect("get runtime config")
            .json()
            .await
            .expect("decode runtime config");
        assert!(cfg.dispatcher.max_iterations > 0);
        assert_eq!(cfg.kernel_slots.len(), 6);
        assert!(cfg.kernel_slots.iter().any(|s| s.capability == "Orchestrator"));
        assert!(cfg.kernel_slots.iter().any(|s| s.capability == "CredentialStore" && s.mounted));

        // Write-only credential store PUT / DELETE
        let cred_info: CredentialInfo = client
            .put(format!("{base}/api/credentials/CUSTOM_TEST_API_KEY"))
            .json(&serde_json::json!({ "secret": "sk-proj-1234567890abcdef9876" }))
            .send()
            .await
            .expect("put credential")
            .json()
            .await
            .expect("decode credential info");
        assert!(cred_info.configured);
        assert_eq!(cred_info.source, CredentialSource::Store);
        assert!(
            cred_info
                .masked_preview
                .as_deref()
                .is_some_and(|p| p.contains("••••••") && !p.contains("1234567890abcdef"))
        );

        let patch_resp = client
            .patch(format!("{base}/api/runtime/config"))
            .json(&serde_json::json!({
                "dispatcher": {
                    "bootstrapEnabled": false,
                    "maxIterations": 16,
                    "maxParallelExplores": 2,
                    "bootstrapTimeoutSecs": 120,
                    "reasonTimeoutSecs": 90,
                    "exploreTimeoutSecs": 300
                },
                "defaultProvider": "custom-test",
                "providers": [
                    {
                        "name": "custom-test",
                        "baseUrl": "https://api.example.com/v1",
                        "defaultModel": "test-model-1",
                        "models": ["test-model-1"],
                        "modelModalities": {
                            "test-model-1": ["text", "image"]
                        },
                        "apiKeyEnv": "CUSTOM_TEST_API_KEY",
                        "timeoutSecs": 90
                    }
                ],
                "maxStepsPerTurn": 24,
                "pluginToggles": {
                    "context.default": true
                }
            }))
            .send()
            .await
            .expect("patch runtime config");
        let patch_status = patch_resp.status();
        let patch_body = patch_resp.text().await.expect("read patch body");
        assert!(
            patch_status.is_success(),
            "patch runtime config failed ({patch_status}): {patch_body}"
        );
        let patched: RuntimeConfigUpdateResponse =
            serde_json::from_str(&patch_body).expect("decode patch response");
        assert_eq!(patched.config.dispatcher.max_iterations, 16);
        assert_eq!(patched.config.max_steps_per_turn, 24);
        assert_eq!(patched.config.default_provider, "custom-test");
        assert_eq!(patched.config.providers.len(), 1);
        assert_eq!(patched.config.providers[0].default_model, "test-model-1");
        assert_eq!(
            patched.config.providers[0]
                .model_modalities
                .get("test-model-1"),
            Some(&vec!["text".to_owned(), "image".to_owned()])
        );
        assert!(patched.config.providers[0].credential.configured);
        assert!(patched.added.iter().any(|p| p == "context.default"));

        // Verify profile.patch.toml was persisted without any plaintext secret
        let patch_toml = std::fs::read_to_string(tmp_state.join("profile.patch.toml"))
            .expect("profile.patch.toml should exist");
        assert!(patch_toml.contains(r#"default_model = "test-model-1""#));
        assert!(patch_toml.contains("model_modalities"));
        assert!(patch_toml.contains("image"));
        assert!(!patch_toml.contains("sk-proj-1234567890abcdef9876"));

        let del_cred: CredentialInfo = client
            .delete(format!("{base}/api/credentials/CUSTOM_TEST_API_KEY"))
            .send()
            .await
            .expect("delete credential")
            .json()
            .await
            .expect("decode deleted credential info");
        assert!(!del_cred.configured);

        // 2. Session lifecycle (create -> inbox -> clear-wait -> pause -> resume)
        let created: WorkbenchSession = client
            .post(format!("{base}/api/sessions"))
            .json(&serde_json::json!({
                "mode": "solve",
                "url": "https://api.staging.acme.dev/v2/checkout",
                "prompt": "diagnose 502"
            }))
            .send()
            .await
            .expect("create session")
            .json()
            .await
            .expect("decode created");
        assert_eq!(created.mode, SessionMode::Solve);
        assert!(tmp_state.join(&created.id).join("board.json").exists());

        let inbox_status = client
            .post(format!("{base}/api/sessions/{}/inbox", created.id))
            .json(&serde_json::json!({
                "intent": "hint",
                "content": "read-only check"
            }))
            .send()
            .await
            .expect("post inbox")
            .status();
        assert_eq!(inbox_status, reqwest::StatusCode::ACCEPTED);

        let pause_status = client
            .post(format!("{base}/api/sessions/{}/control", created.id))
            .json(&serde_json::json!({ "action": "pause" }))
            .send()
            .await
            .expect("pause session")
            .status();
        assert_eq!(pause_status, reqwest::StatusCode::OK);

        let resume_status = client
            .post(format!("{base}/api/sessions/{}/control", created.id))
            .json(&serde_json::json!({ "action": "resume" }))
            .send()
            .await
            .expect("resume session")
            .status();
        assert_eq!(resume_status, reqwest::StatusCode::OK);

        let stop_status = client
            .post(format!("{base}/api/sessions/{}/control", created.id))
            .json(&serde_json::json!({ "action": "stop" }))
            .send()
            .await
            .expect("stop session")
            .status();
        assert_eq!(stop_status, reqwest::StatusCode::OK);

        let sessions_after_stop: Vec<WorkbenchSession> = client
            .get(format!("{base}/api/sessions"))
            .send()
            .await
            .expect("list sessions after stop")
            .json()
            .await
            .expect("decode sessions after stop");
        let stopped_sess = sessions_after_stop
            .iter()
            .find(|s| s.id == created.id)
            .expect("stopped session should exist");
        assert_eq!(stopped_sess.status, SessionStatus::Stopped);

        assert!(tmp_state.join(&created.id).join("session.json").exists());

        let del_status = client
            .delete(format!("{base}/api/sessions/{}", created.id))
            .send()
            .await
            .expect("delete session")
            .status();
        assert_eq!(del_status, reqwest::StatusCode::NO_CONTENT);
        assert!(!tmp_state.join(&created.id).exists());

        cancel.cancel();
        let _ = server_task.await;

        let _ = std::fs::remove_dir_all(tmp_state);
    }

    #[test]
    fn extract_candidate_flags_filters_placeholders_and_detects_ctf_formats() {
        let sample = "ignore flag{test} and json {foo:bar} but catch flag{real_ch1mera_1234} and DASCTF{s3cond_fl4g!} and picoCTF{alpha_beta}";
        let found = extract_candidate_flags(sample);
        assert_eq!(
            found,
            vec![
                "flag{real_ch1mera_1234}".to_owned(),
                "DASCTF{s3cond_fl4g!}".to_owned(),
                "picoCTF{alpha_beta}".to_owned(),
            ]
        );
    }

    #[test]
    fn summarize_solve_report_surfaces_model_errors_instead_of_false_done() {
        use harness_orch_blackboard::{TaskKind, TaskRecord};

        let board = Board::new("sess-err", "origin", "goal");
        let err_msg = "provider request failed: HTTP 503 Service Unavailable: no_healthy_account";
        let report = RunReport {
            board,
            tasks: vec![
                TaskRecord {
                    kind: TaskKind::Bootstrap,
                    intent_id: None,
                    ok: false,
                    error: Some(err_msg.to_owned()),
                    raw_output: None,
                    elapsed_ms: 120,
                },
                TaskRecord {
                    kind: TaskKind::Reason,
                    intent_id: None,
                    ok: false,
                    error: Some(err_msg.to_owned()),
                    raw_output: None,
                    elapsed_ms: 140,
                },
                TaskRecord {
                    kind: TaskKind::Reason,
                    intent_id: None,
                    ok: false,
                    error: Some(err_msg.to_owned()),
                    raw_output: None,
                    elapsed_ms: 160,
                },
            ],
            stop_reason: StopReason::NoProgress,
            elapsed_ms: 3420,
        };

        let outcome = summarize_solve_report(&report);
        assert_eq!(outcome.status, SessionStatus::Error);
        assert_eq!(outcome.progress, 0);
        assert_eq!(outcome.message_tag.as_deref(), Some("错误"));
        assert_eq!(outcome.audit_event, "SolveError");
        assert!(outcome.summary_text.contains("HTTP 503 Service Unavailable"));
        assert!(outcome.summary_text.contains("(×3)"));
        assert!(outcome.audit_detail.contains("HTTP 503 Service Unavailable"));
    }

    #[test]
    fn summarize_solve_report_distinguishes_completed_and_paused_stops() {
        use harness_orch_blackboard::{TaskKind, TaskRecord};

        let mut done_board = Board::new("sess-ok", "origin", "goal");
        done_board
            .complete(vec!["f1".into()], "Found flag{ok_1234}", "worker")
            .expect("complete board");
        let done_report = RunReport {
            board: done_board,
            tasks: vec![TaskRecord {
                kind: TaskKind::Bootstrap,
                intent_id: None,
                ok: true,
                error: None,
                raw_output: None,
                elapsed_ms: 200,
            }],
            stop_reason: StopReason::Completed,
            elapsed_ms: 200,
        };
        let done_outcome = summarize_solve_report(&done_report);
        assert_eq!(done_outcome.status, SessionStatus::Done);
        assert_eq!(done_outcome.progress, 100);
        assert_eq!(done_outcome.audit_event, "SolveFinished");
        assert_eq!(done_outcome.summary_text, "Found flag{ok_1234}");

        let paused_board = Board::new("sess-paused", "origin", "goal");
        let paused_report = RunReport {
            board: paused_board,
            tasks: vec![TaskRecord {
                kind: TaskKind::Reason,
                intent_id: None,
                ok: true,
                error: None,
                raw_output: None,
                elapsed_ms: 150,
            }],
            stop_reason: StopReason::MaxIterations,
            elapsed_ms: 150,
        };
        let paused_outcome = summarize_solve_report(&paused_report);
        assert_eq!(paused_outcome.status, SessionStatus::Paused);
        assert_eq!(paused_outcome.progress, 0);
        assert_eq!(paused_outcome.message_tag.as_deref(), Some("未收敛"));
        assert_eq!(paused_outcome.audit_event, "SolveStopped");
    }

    #[tokio::test]
    async fn patch_runtime_config_isolates_provider_api_keys_even_on_colliding_refs() {
        let tmp_state =
            std::env::temp_dir().join(format!("rustagent-wb-cred-iso-{}", now_unix_ms()));
        let mut profile = ProfileDocument::new();
        let mut cred_settings = toml::Table::new();
        cred_settings.insert(
            "path".into(),
            toml::Value::String(
                tmp_state
                    .join(".credentials.toml")
                    .to_string_lossy()
                    .into_owned(),
            ),
        );
        profile.insert(
            PluginId::from_static(crate::CREDENTIAL_PLUGIN_ID),
            PluginConfigEntry::with_settings(cred_settings),
        );
        let kernel = boot_kernel(profile.clone())
            .await
            .expect("boot kernel with local credential store");
        let app = build_router(Arc::clone(&kernel), profile, tmp_state.clone(), None);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        let cancel = CancellationToken::new();
        let shutdown = cancel.clone();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move { shutdown.cancelled().await })
                .await;
        });

        let client = reqwest::Client::new();
        let base = format!("http://{addr}");

        let patch_resp = client
            .patch(format!("{base}/api/runtime/config"))
            .json(&serde_json::json!({
                "defaultProvider": "wb2api",
                "providers": [
                    {
                        "name": "wb2api",
                        "baseUrl": "https://api-a.example.com/v1",
                        "defaultModel": "model-a",
                        "apiKeyEnv": "provider.custom-llm.api_key",
                        "apiKey": "sk-alpha-1111111111111111AAAA",
                        "timeoutSecs": 120
                    },
                    {
                        "name": "zdh",
                        "baseUrl": "https://api-b.example.com/v1",
                        "defaultModel": "model-b",
                        "apiKeyEnv": "provider.custom-llm.api_key",
                        "apiKey": "sk-beta-2222222222222222BBBB",
                        "timeoutSecs": 120
                    }
                ]
            }))
            .send()
            .await
            .expect("patch runtime config");
        let status = patch_resp.status();
        let body = patch_resp.text().await.expect("read body");
        assert!(status.is_success(), "patch failed ({status}): {body}");

        let patched: RuntimeConfigUpdateResponse =
            serde_json::from_str(&body).expect("decode response");
        assert_eq!(patched.config.providers.len(), 2);
        let p_a = &patched.config.providers[0];
        let p_b = &patched.config.providers[1];
        assert_ne!(
            p_a.api_key_env, p_b.api_key_env,
            "colliding apiKeyEnv must be split into distinct harness credential slots"
        );
        assert!(p_b.api_key_env.starts_with("harness.cred."));
        assert!(p_a.credential.configured);
        assert!(p_b.credential.configured);

        let store = kernel
            .root_scope()
            .resolve::<dyn CredentialStore>()
            .expect("credential store mounted");
        assert_eq!(
            store.resolve(&p_a.api_key_env).as_deref(),
            Some("sk-alpha-1111111111111111AAAA")
        );
        assert_eq!(
            store.resolve(&p_b.api_key_env).as_deref(),
            Some("sk-beta-2222222222222222BBBB")
        );

        let patch_toml = std::fs::read_to_string(tmp_state.join("profile.patch.toml"))
            .expect("profile.patch.toml exists");
        assert!(!patch_toml.contains("sk-alpha-1111111111111111AAAA"));
        assert!(!patch_toml.contains("sk-beta-2222222222222222BBBB"));

        cancel.cancel();
        let _ = server_task.await;
        let _ = std::fs::remove_dir_all(tmp_state);
    }
}
