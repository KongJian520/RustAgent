//! Optional post-tool feedback plugin (`WP7`).
//!
//! Runs configured local feedback commands (such as lint, typecheck, or fast targeted tests)
//! via [`AfterToolHook`] when enabled in profile configuration:
//! - Disabled by default (`FeedbackConfig::default().enabled == false`).
//! - Triggers only on [`ToolStatus::Success`].
//! - Passes structured invocation metadata via stdin (direct argv, no shell interpolation).
//! - Guards against recursion so feedback checks cannot trigger nested feedback.
//! - Fails open on timeout or command error, and bounds appended output with optional artifact spill.

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use harness_kernel::{
    define_settings, BoxFuture, InterceptOutcome, InterceptResult, Interceptor, KernelError,
    Plugin, PluginId, PluginManifest, Priority, Scope, SettingValueKind, SettingValueType,
    SettingsScope, SettingsSection, SettingsSectionSchema,
};
use harness_protocol::{
    event_kind, read_stream_capped, record_audit, AfterToolHook, ToolMutability, ToolResultContext,
    ToolStatus,
};
#[cfg(windows)]
use process_wrap::tokio::JobObject;
#[cfg(unix)]
use process_wrap::tokio::ProcessGroup;
use process_wrap::tokio::{KillOnDrop, TokioCommandWrap};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

/// Canonical plugin identifier for the post-tool feedback plugin.
pub const PLUGIN_ID: &str = "feedback.default";

const fn default_timeout_ms() -> u64 {
    5_000
}

const fn default_max_output_bytes() -> usize {
    2_048
}

/// Single post-tool feedback rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackRuleConfig {
    /// Human-readable rule name (e.g. `"cargo_check"`, `"ruff"`).
    pub name: String,
    /// Exact tool names that trigger this rule; empty matches workspace-mutating tools.
    #[serde(default)]
    pub tools: Vec<String>,
    /// Executable program invoked directly (no shell interpolation).
    pub command: String,
    /// Direct argument vector passed to `command`.
    #[serde(default)]
    pub args: Vec<String>,
    /// Timeout in milliseconds before failing open and killing the process group.
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    /// Maximum inline feedback bytes appended to the tool output.
    #[serde(default = "default_max_output_bytes")]
    pub max_output_bytes: usize,
}

impl SettingValueType for FeedbackRuleConfig {
    const KIND: SettingValueKind = SettingValueKind::Object;
}

define_settings! {
    /// Configuration table for [`FeedbackPlugin`].
    pub struct FeedbackConfig {
        plugin = PLUGIN_ID,
        scope = SettingsScope::Workspace,
        fields {
            /// Opt-in gate; disabled by default so profiles without feedback pay zero cost.
            pub enabled: bool = false,
            /// Ordered list of feedback rules evaluated after matching successful tool calls.
            pub rules: Vec<FeedbackRuleConfig> = Vec::new(),
            /// Optional directory where oversized feedback output is spilled as an artifact.
            pub artifact_dir: Option<PathBuf> = None,
        }
    }
}

#[derive(Debug, Serialize)]
struct FeedbackStdinPayload<'a> {
    tool: &'a str,
    call_id: &'a str,
    session_id: String,
    agent_id: String,
    arguments: &'a serde_json::Value,
    status: ToolStatus,
}

/// [`AfterToolHook`] interceptor executing configured post-tool feedback commands.
#[derive(Debug)]
pub struct FeedbackInterceptor {
    config: FeedbackConfig,
    in_flight: Arc<AtomicBool>,
}

impl FeedbackInterceptor {
    /// Creates a new feedback interceptor from `config`.
    #[must_use]
    pub fn new(config: FeedbackConfig) -> Self {
        Self {
            config,
            in_flight: Arc::new(AtomicBool::new(false)),
        }
    }

    fn rule_matches(rule: &FeedbackRuleConfig, ctx: &ToolResultContext) -> bool {
        if rule.tools.is_empty() {
            matches!(
                ctx.invocation.mutability,
                ToolMutability::MutatesWorkspace | ToolMutability::ExecutesProcess
            )
        } else {
            rule.tools.iter().any(|t| t == &ctx.invocation.tool)
        }
    }

    async fn run_rule(rule: &FeedbackRuleConfig, stdin_json: &[u8]) -> RuleOutcome {
        let mut process = tokio::process::Command::new(&rule.command);
        process
            .args(&rule.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut cmd: TokioCommandWrap = process.into();
        #[cfg(unix)]
        cmd.wrap(ProcessGroup::leader());
        #[cfg(windows)]
        cmd.wrap(JobObject);
        cmd.wrap(KillOnDrop);

        let Ok(mut child) = cmd.spawn() else {
            tracing::warn!(rule = %rule.name, command = %rule.command, "feedback command failed to spawn; failing open");
            return RuleOutcome {
                exit_code: None,
                timed_out: false,
                spawn_failed: true,
                output: String::new(),
            };
        };

        if let Some(mut stdin) = child.stdin().take() {
            let _ = stdin.write_all(stdin_json).await;
        }

        let cap = rule.max_output_bytes.max(128) * 4;
        let out_task = tokio::spawn(read_stream_capped(child.stdout().take(), cap));
        let err_task = tokio::spawn(read_stream_capped(child.stderr().take(), cap));

        let timeout = Duration::from_millis(rule.timeout_ms.clamp(50, 60_000));
        let (exit_code, timed_out) = tokio::select! {
            res = Box::into_pin(child.wait()) => {
                match res {
                    Ok(st) => (st.code(), false),
                    Err(_) => (None, false),
                }
            }
            () = tokio::time::sleep(timeout) => {
                tracing::warn!(rule = %rule.name, timeout_ms = rule.timeout_ms, "feedback command timed out; failing open");
                let _ = Box::into_pin(child.kill()).await;
                let _ = Box::into_pin(child.wait()).await;
                (None, true)
            }
        };

        let out_bytes = out_task.await.unwrap_or_default();
        let err_bytes = err_task.await.unwrap_or_default();
        let mut combined = String::from_utf8_lossy(&out_bytes).into_owned();
        let err_str = String::from_utf8_lossy(&err_bytes);
        if !err_str.is_empty() {
            if !combined.is_empty() && !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(&err_str);
        }

        RuleOutcome {
            exit_code,
            timed_out,
            spawn_failed: false,
            output: combined,
        }
    }

    async fn bound_feedback(
        rule: &str,
        call_id: &str,
        output: &str,
        max_bytes: usize,
        artifact_dir: Option<&std::path::Path>,
    ) -> (String, Option<PathBuf>) {
        if output.len() <= max_bytes {
            return (output.to_owned(), None);
        }
        let mut spilled = None;
        if let Some(dir) = artifact_dir {
            let path = dir.join(format!("feedback-{rule}-{call_id}.log"));
            if tokio::fs::create_dir_all(dir).await.is_ok()
                && tokio::fs::write(&path, output).await.is_ok()
            {
                spilled = Some(path);
            }
        }
        let mut end = max_bytes.min(output.len());
        while end > 0 && !output.is_char_boundary(end) {
            end -= 1;
        }
        let mut s = output[..end].to_owned();
        s.push_str("\n...[feedback truncated]");
        (s, spilled)
    }
}

struct RecursionGuard(Arc<AtomicBool>);

impl Drop for RecursionGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Interceptor<AfterToolHook> for FeedbackInterceptor {
    fn intercept(
        &self,
        mut payload: ToolResultContext,
    ) -> BoxFuture<'_, InterceptResult<AfterToolHook>> {
        Box::pin(async move {
            if !self.config.enabled || payload.output.status != ToolStatus::Success {
                return Ok(InterceptOutcome::Continue(payload));
            }
            if self
                .in_flight
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
            {
                return Ok(InterceptOutcome::Continue(payload));
            }
            let _guard = RecursionGuard(Arc::clone(&self.in_flight));

            let stdin_json = serde_json::to_vec(&FeedbackStdinPayload {
                tool: &payload.invocation.tool,
                call_id: payload.invocation.call_id.as_str(),
                session_id: payload.invocation.session_id.to_string(),
                agent_id: payload.invocation.agent_id.to_string(),
                arguments: &payload.invocation.arguments,
                status: payload.output.status,
            })
            .unwrap_or_default();

            for rule in &self.config.rules {
                if !Self::rule_matches(rule, &payload) {
                    continue;
                }
                let outcome = Self::run_rule(rule, &stdin_json).await;
                record_audit(
                    event_kind::FEEDBACK_EXECUTED,
                    Some(payload.invocation.session_id),
                    Some(payload.invocation.agent_id),
                    None,
                    serde_json::json!({
                        "rule": rule.name,
                        "tool": payload.invocation.tool,
                        "exit_code": outcome.exit_code,
                        "timed_out": outcome.timed_out,
                        "spawn_failed": outcome.spawn_failed,
                    }),
                );
                if outcome.timed_out || outcome.spawn_failed || outcome.output.trim().is_empty() {
                    continue;
                }
                let (bounded, spilled) = Self::bound_feedback(
                    &rule.name,
                    payload.invocation.call_id.as_str(),
                    &outcome.output,
                    rule.max_output_bytes.max(128),
                    self.config.artifact_dir.as_deref(),
                )
                .await;
                if !payload.output.content.is_empty() && !payload.output.content.ends_with('\n') {
                    payload.output.content.push('\n');
                }
                payload.output.content.push_str("[post_tool_feedback:");
                payload.output.content.push_str(&rule.name);
                payload.output.content.push_str("]\n");
                payload.output.content.push_str(&bounded);
                if let Some(path) = spilled {
                    payload
                        .output
                        .content
                        .push_str("\n[feedback artifact saved to ");
                    payload.output.content.push_str(&path.display().to_string());
                    payload.output.content.push(']');
                }
            }

            Ok(InterceptOutcome::Continue(payload))
        })
    }
}

struct RuleOutcome {
    exit_code: Option<i32>,
    timed_out: bool,
    spawn_failed: bool,
    output: String,
}

/// Kernel plugin mounting [`FeedbackInterceptor`] on [`AfterToolHook`] when enabled.
#[derive(Debug, Default)]
pub struct FeedbackPlugin;

impl FeedbackPlugin {
    /// Returns the canonical [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

impl Plugin for FeedbackPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: FeedbackConfig =
            toml::Value::Table(config.clone())
                .try_into()
                .map_err(|source| KernelError::InvalidPluginConfig {
                    plugin_id: id.clone(),
                    source,
                })?;
        Ok(PluginManifest::new(id))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let mut cfg: FeedbackConfig =
                toml::Value::Table(config.clone())
                    .try_into()
                    .map_err(|source| KernelError::InvalidPluginConfig {
                        plugin_id: id,
                        source,
                    })?;
            // The profile entry's own `enabled` flag controls whether this plugin mounts;
            // the inner flag is kept for direct interceptor use and cannot be set through
            // the flattened plugin settings table.
            cfg.enabled = true;
            let interceptor = Arc::new(FeedbackInterceptor::new(cfg));
            scope
                .intercept_global::<AfterToolHook>(Priority::NORMAL, interceptor)
                .map_err(|err| KernelError::mount_failed(Self::plugin_id(), err))?;
            Ok(())
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(FeedbackConfig::schema())
    }
}

#[cfg(test)]
mod tests {
    use harness_protocol::{AgentId, SessionId, ToolCallId, ToolInvocation, ToolOutput};

    use super::*;

    fn sample_ctx(status: ToolStatus) -> ToolResultContext {
        ToolResultContext {
            invocation: ToolInvocation {
                call_id: ToolCallId::new("c1"),
                tool: "fs_write".into(),
                arguments: serde_json::json!({ "path": "src/lib.rs" }),
                session_id: SessionId::new(),
                agent_id: AgentId::new(),
                mutability: ToolMutability::MutatesWorkspace,
            },
            output: ToolOutput {
                status,
                content: "wrote file".into(),
                artifact_path: None,
                progress_updates: Vec::new(),
            },
        }
    }

    fn echo_rule() -> FeedbackRuleConfig {
        #[cfg(windows)]
        let (command, args) = (
            "cmd".into(),
            vec!["/C".into(), "echo lint-warning-found".into()],
        );
        #[cfg(not(windows))]
        let (command, args) = ("echo".into(), vec!["lint-warning-found".into()]);

        FeedbackRuleConfig {
            name: "lint".into(),
            tools: vec!["fs_write".into()],
            command,
            args,
            timeout_ms: 5_000,
            max_output_bytes: 1_024,
        }
    }

    #[tokio::test]
    async fn disabled_by_default_is_noop() {
        let cfg = FeedbackConfig::default();
        assert!(!cfg.enabled);
        let interceptor = FeedbackInterceptor::new(cfg);
        let out = interceptor
            .intercept(sample_ctx(ToolStatus::Success))
            .await
            .expect("ok");
        let InterceptOutcome::Continue(ctx) = out else {
            panic!("expected continue");
        };
        assert_eq!(ctx.output.content, "wrote file");
    }

    #[tokio::test]
    async fn skips_non_success_tool_outputs() {
        let interceptor = FeedbackInterceptor::new(FeedbackConfig {
            enabled: true,
            rules: vec![echo_rule()],
            artifact_dir: None,
        });
        let out = interceptor
            .intercept(sample_ctx(ToolStatus::Error))
            .await
            .expect("ok");
        let InterceptOutcome::Continue(ctx) = out else {
            panic!("expected continue");
        };
        assert_eq!(ctx.output.content, "wrote file");
    }

    #[tokio::test]
    async fn appends_bounded_feedback_on_success_and_fails_open_on_missing_binary() {
        let interceptor = FeedbackInterceptor::new(FeedbackConfig {
            enabled: true,
            rules: vec![
                echo_rule(),
                FeedbackRuleConfig {
                    name: "missing".into(),
                    tools: vec!["fs_write".into()],
                    command: "definitely_nonexistent_feedback_binary_xyz".into(),
                    args: Vec::new(),
                    timeout_ms: 500,
                    max_output_bytes: 256,
                },
            ],
            artifact_dir: None,
        });
        let out = interceptor
            .intercept(sample_ctx(ToolStatus::Success))
            .await
            .expect("fail-open");
        let InterceptOutcome::Continue(ctx) = out else {
            panic!("expected continue");
        };
        assert!(ctx.output.content.contains("[post_tool_feedback:lint]"));
        assert!(ctx.output.content.contains("lint-warning-found"));
    }
}
