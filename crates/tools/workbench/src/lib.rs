//! Programmatic script workbench (`WP4a`).
//!
//! **Explicit non-sandbox notice**: This crate is **NOT** a security sandbox. It provides
//! structured local script execution with:
//! - an explicit interpreter allowlist and direct argv execution (no shell interpolation);
//! - named script revision storage with SHA-256 content digests;
//! - cross-platform process-group / job-object timeout & cancellation cleanup;
//! - bounded inline output with optional artifact spill; and
//! - an optional ephemeral loopback tool bridge (`depth == 1`) routed through the active
//!   [`ToolRegistry`] capability ceiling.

pub mod bridge;
mod plugin;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use harness_kernel::BoxFuture;
use harness_protocol::sha256::sha256_hex;
use harness_protocol::{
    Clock, ConcurrencyClass, EffectClass, ProtocolError, SystemClock, Tool, ToolExecContext,
    ToolInvocation, ToolMutability, ToolOutput, ToolRegistry, ToolSpec,
    default_side_effect_idempotency_key, event_kind, read_stream_capped, record_audit,
};
#[cfg(windows)]
use process_wrap::tokio::JobObject;
#[cfg(unix)]
use process_wrap::tokio::ProcessGroup;
use process_wrap::tokio::{KillOnDrop, TokioCommandWrap};
use serde::{Deserialize, Serialize};

use crate::bridge::{
    BridgeHandle, BridgeLimits, BridgeStartConfig, HARNESS_HOST_PY, start_bridge_with_context,
};
pub use plugin::{CAP_WORKBENCH_PLUGIN_ID, WorkbenchCapConfig, WorkbenchCapabilityPlugin};

/// Configuration governing [`WorkbenchRunTool`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkbenchConfig {
    /// Allowed interpreter executable names (must not contain path separators).
    pub allowed_interpreters: Vec<String>,
    /// Default script timeout in milliseconds.
    pub default_timeout_ms: u64,
    /// Hard maximum script timeout in milliseconds.
    pub max_timeout_ms: u64,
    /// Maximum inline output bytes returned in the structured summary.
    pub max_inline_output_bytes: usize,
    /// Whether to start the ephemeral loopback tool bridge when a registry is attached.
    pub enable_tool_bridge: bool,
    /// Maximum tool subcalls per script run when the bridge is enabled.
    pub max_subcalls: usize,
    /// Maximum output bytes returned per bridged subcall.
    pub max_subcall_output_bytes: usize,
}

impl Default for WorkbenchConfig {
    fn default() -> Self {
        Self {
            allowed_interpreters: vec![
                "python3".into(),
                "python".into(),
                "node".into(),
                "bash".into(),
            ],
            default_timeout_ms: 30_000,
            max_timeout_ms: 120_000,
            max_inline_output_bytes: 4_096,
            enable_tool_bridge: false,
            max_subcalls: 16,
            max_subcall_output_bytes: 16_384,
        }
    }
}

/// Recorded revision of a named workbench script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptRevision {
    /// Logical script name.
    pub name: String,
    /// Monotonic revision number starting at 1.
    pub version: u32,
    /// SHA-256 hex digest of the script source.
    pub sha256: String,
    /// Interpreter executable name.
    pub interpreter: String,
    /// Materialized file path on disk.
    pub path: PathBuf,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_ms: i64,
}

struct RunRequest {
    interpreter: String,
    revision: ScriptRevision,
    extra_args: Vec<String>,
    timeout_ms: u64,
}

enum RequestFailure {
    Tool(ToolOutput),
    Protocol(ProtocolError),
}

/// In-memory revision index backed by files under a dedicated scripts directory.
#[derive(Debug)]
pub struct ScriptStore {
    root: PathBuf,
    revisions: Mutex<BTreeMap<String, Vec<ScriptRevision>>>,
}

impl ScriptStore {
    /// Creates a script store rooted at `root`.
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            revisions: Mutex::new(BTreeMap::new()),
        }
    }

    /// Saves a new script revision (or reuses the latest revision if content hash matches).
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Storage`] if creating the directory or writing the script fails.
    pub async fn save_or_reuse(
        &self,
        name: &str,
        interpreter: &str,
        code: &str,
        now_ms: i64,
    ) -> Result<ScriptRevision, ProtocolError> {
        let safe_name = Self::sanitize_script_name(name);
        let digest = sha256_hex(code.as_bytes());
        let (candidate, version) = {
            let guard = self
                .revisions
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let history = guard.get(&safe_name);
            let candidate = history
                .and_then(|h| h.last())
                .filter(|latest| latest.sha256 == digest && latest.interpreter == interpreter)
                .cloned();
            let version = u32::try_from(history.map_or(0, Vec::len) + 1).unwrap_or(u32::MAX);
            (candidate, version)
        };

        if let Some(latest) = candidate
            && tokio::fs::try_exists(&latest.path).await.unwrap_or(false)
        {
            return Ok(latest);
        }

        tokio::fs::create_dir_all(&self.root)
            .await
            .map_err(|err| ProtocolError::Storage {
                message: format!("failed to create workbench directory: {err}"),
            })?;
        let ext = Self::script_extension(interpreter);
        let path = self.root.join(format!("{safe_name}_v{version}.{ext}"));
        tokio::fs::write(&path, code)
            .await
            .map_err(|err| ProtocolError::Storage {
                message: format!("failed to write workbench script: {err}"),
            })?;
        let rev = ScriptRevision {
            name: safe_name.clone(),
            version,
            sha256: digest,
            interpreter: interpreter.to_owned(),
            path,
            created_at_ms: now_ms,
        };
        let mut guard = self
            .revisions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.entry(safe_name).or_default().push(rev.clone());
        Ok(rev)
    }

    /// Returns the latest saved revision of `name`, if any.
    #[must_use]
    pub fn latest(&self, name: &str) -> Option<ScriptRevision> {
        let safe_name = Self::sanitize_script_name(name);
        let guard = self
            .revisions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.get(&safe_name).and_then(|v| v.last().cloned())
    }

    fn sanitize_script_name(raw: &str) -> String {
        let cleaned: String = raw
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if cleaned.is_empty() {
            "script".into()
        } else {
            cleaned
        }
    }

    fn script_extension(interpreter: &str) -> &'static str {
        if interpreter.starts_with("python") {
            "py"
        } else if interpreter.starts_with("node") {
            "js"
        } else {
            "sh"
        }
    }
}

/// Structured result returned by [`WorkbenchRunTool`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkbenchRunSummary {
    /// Logical script name.
    pub script_name: String,
    /// Revision number executed.
    pub version: u32,
    /// SHA-256 hex digest of the script.
    pub sha256: String,
    /// Exit code if the process exited normally.
    pub exit_code: Option<i32>,
    /// Whether execution timed out.
    pub timed_out: bool,
    /// Bounded inline output.
    pub output: String,
    /// Optional artifact path when output exceeded inline budget.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<PathBuf>,
}

/// Programmatic script execution tool (`workbench_run`).
pub struct WorkbenchRunTool {
    config: WorkbenchConfig,
    store: Arc<ScriptStore>,
    clock: Arc<dyn Clock>,
    bridge_registry: Option<Arc<dyn ToolRegistry>>,
}

impl std::fmt::Debug for WorkbenchRunTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkbenchRunTool")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl WorkbenchRunTool {
    /// Creates a new `workbench_run` tool backed by `store`.
    #[must_use]
    pub fn new(config: WorkbenchConfig, store: Arc<ScriptStore>, clock: Arc<dyn Clock>) -> Self {
        Self {
            config,
            store,
            clock,
            bridge_registry: None,
        }
    }

    /// Creates a `workbench_run` tool with default config and [`SystemClock`].
    #[must_use]
    pub fn with_defaults(scripts_root: PathBuf) -> Self {
        Self::new(
            WorkbenchConfig::default(),
            Arc::new(ScriptStore::new(scripts_root)),
            Arc::new(SystemClock),
        )
    }

    /// Attaches a [`ToolRegistry`] to expose via the ephemeral loopback bridge when enabled.
    #[must_use]
    pub fn with_bridge_registry(mut self, registry: Arc<dyn ToolRegistry>) -> Self {
        self.bridge_registry = Some(registry);
        self
    }

    fn validate_interpreter(&self, interpreter: &str) -> Result<(), ToolOutput> {
        if interpreter.contains('/') || interpreter.contains('\\') {
            return Err(ToolOutput::error(
                "interpreter must be a bare executable name, not a path",
            ));
        }
        if !self
            .config
            .allowed_interpreters
            .iter()
            .any(|a| a == interpreter)
        {
            return Err(ToolOutput::error(format!(
                "interpreter `{interpreter}` is not in allowlist {:?}",
                self.config.allowed_interpreters
            )));
        }
        Ok(())
    }

    async fn parse_request(
        &self,
        arguments: &serde_json::Value,
    ) -> Result<RunRequest, RequestFailure> {
        let Some(interpreter) = arguments
            .get("interpreter")
            .and_then(serde_json::Value::as_str)
        else {
            return Err(RequestFailure::Tool(ToolOutput::error(
                "missing required string field `interpreter`",
            )));
        };
        if let Err(output) = self.validate_interpreter(interpreter) {
            return Err(RequestFailure::Tool(output));
        }

        let name = arguments
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("adhoc");
        let revision = match arguments.get("code").and_then(serde_json::Value::as_str) {
            Some(code) => self
                .store
                .save_or_reuse(name, interpreter, code, self.clock.now_unix_ms())
                .await
                .map_err(RequestFailure::Protocol)?,
            None => match self.store.latest(name) {
                Some(existing) => existing,
                None => {
                    return Err(RequestFailure::Tool(ToolOutput::error(format!(
                        "no saved revision found for script `{name}` and no `code` was provided"
                    ))));
                }
            },
        };

        let extra_args: Vec<String> = arguments
            .get("args")
            .and_then(serde_json::Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|value| value.as_str().map(ToOwned::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let timeout_ms = arguments
            .get("timeout_ms")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(self.config.default_timeout_ms)
            .clamp(100, self.config.max_timeout_ms.max(100));

        Ok(RunRequest {
            interpreter: interpreter.to_owned(),
            revision,
            extra_args,
            timeout_ms,
        })
    }

    async fn maybe_start_bridge(
        &self,
        call: &ToolInvocation,
        ctx: &ToolExecContext,
    ) -> Result<Option<BridgeHandle>, ProtocolError> {
        if !self.config.enable_tool_bridge {
            return Ok(None);
        }
        let Some(registry) = ctx.tool_registry.as_ref().or(self.bridge_registry.as_ref()) else {
            return Ok(None);
        };
        let shim_path = self.store.root.join("harness_host.py");
        let _ = tokio::fs::write(&shim_path, HARNESS_HOST_PY).await;
        let handle = start_bridge_with_context(BridgeStartConfig {
            registry: Arc::clone(registry),
            workspace: Arc::clone(&ctx.workspace),
            session_id: call.session_id,
            agent_id: call.agent_id,
            cancel: ctx.cancel.clone(),
            limits: BridgeLimits {
                max_subcalls: self.config.max_subcalls,
                max_subcall_output_bytes: self.config.max_subcall_output_bytes,
            },
            interceptors: ctx.interceptors.clone(),
            tool_executor: ctx.tool_executor.clone(),
        })
        .await?;
        Ok(Some(handle))
    }

    async fn assemble_output(
        &self,
        call: &ToolInvocation,
        revision: &ScriptRevision,
        exit_code: Option<i32>,
        timed_out: bool,
        out_bytes: &[u8],
        err_bytes: &[u8],
    ) -> ToolOutput {
        let combined = Self::merge_output(out_bytes, err_bytes);
        let (bounded, artifact_path) = Self::spill_if_needed(
            &self.store.root,
            &revision.name,
            revision.version,
            &combined,
            self.config.max_inline_output_bytes.max(128),
        )
        .await;

        record_audit(
            event_kind::WORKBENCH_EXECUTED,
            Some(call.session_id),
            Some(call.agent_id),
            None,
            serde_json::json!({
                "script": revision.name,
                "version": revision.version,
                "sha256": revision.sha256,
                "exit_code": exit_code,
                "timed_out": timed_out,
            }),
        );

        let summary = WorkbenchRunSummary {
            script_name: revision.name.clone(),
            version: revision.version,
            sha256: revision.sha256.clone(),
            exit_code,
            timed_out,
            output: bounded,
            artifact_path: artifact_path.clone(),
        };
        let json = serde_json::to_string_pretty(&summary).unwrap_or_default();
        let mut out = if timed_out || exit_code != Some(0) {
            ToolOutput::error(json)
        } else {
            ToolOutput::ok(json)
        };
        out.artifact_path = artifact_path;
        out
    }

    fn merge_output(stdout: &[u8], stderr: &[u8]) -> String {
        let mut s = String::from_utf8_lossy(stdout).into_owned();
        let e = String::from_utf8_lossy(stderr);
        if !e.is_empty() {
            if !s.is_empty() && !s.ends_with('\n') {
                s.push('\n');
            }
            s.push_str("[stderr]\n");
            s.push_str(&e);
        }
        s
    }

    async fn spill_if_needed(
        root: &Path,
        name: &str,
        version: u32,
        combined: &str,
        max_inline: usize,
    ) -> (String, Option<PathBuf>) {
        if combined.len() <= max_inline {
            return (combined.to_owned(), None);
        }
        let artifact = root.join(format!("{name}_v{version}_output.log"));
        let saved = tokio::fs::write(&artifact, combined)
            .await
            .ok()
            .map(|()| artifact);
        let mut end = max_inline.min(combined.len());
        while end > 0 && !combined.is_char_boundary(end) {
            end -= 1;
        }
        let mut bounded = combined[..end].to_owned();
        bounded.push_str("\n...[output truncated]");
        (bounded, saved)
    }
}

impl Tool for WorkbenchRunTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "workbench_run".into(),
            description: "Run a named programmatic script via an allowlisted interpreter (not a security sandbox).".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Logical script name for reuse/versioning." },
                    "interpreter": { "type": "string", "description": "Allowlisted interpreter (e.g. python3, node)." },
                    "code": { "type": "string", "description": "Script source; omit to re-run latest saved revision." },
                    "args": { "type": "array", "items": { "type": "string" } },
                    "timeout_ms": { "type": "integer", "minimum": 100 },
                    "operation_id": {
                        "type": "string",
                        "description": "Optional caller-supplied business key for intentional repeated runs with identical arguments."
                    }
                },
                "required": ["interpreter"]
            }),
            mutability: ToolMutability::ExecutesProcess,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn effect_class(&self) -> EffectClass {
        EffectClass::SideEffecting
    }

    fn idempotency_key(&self, inv: &ToolInvocation) -> Option<String> {
        Some(default_side_effect_idempotency_key(inv))
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let request = match self.parse_request(&call.arguments).await {
                Ok(request) => request,
                Err(RequestFailure::Tool(output)) => return Ok(output),
                Err(RequestFailure::Protocol(err)) => return Err(err),
            };
            let RunRequest {
                interpreter,
                revision: rev,
                extra_args,
                timeout_ms,
            } = request;
            let bridge_handle = self.maybe_start_bridge(&call, &ctx).await?;

            let mut process = tokio::process::Command::new(&interpreter);
            process
                .arg(&rev.path)
                .args(&extra_args)
                .current_dir(ctx.workspace.root())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if let Some(ref handle) = bridge_handle {
                process
                    .env("HARNESS_BRIDGE_ADDR", handle.addr().to_string())
                    .env("HARNESS_BRIDGE_TOKEN", handle.token())
                    .env("PYTHONPATH", &self.store.root);
            }
            let mut cmd: TokioCommandWrap = process.into();
            #[cfg(unix)]
            cmd.wrap(ProcessGroup::leader());
            #[cfg(windows)]
            cmd.wrap(JobObject);
            cmd.wrap(KillOnDrop);

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(err) => {
                    if let Some(h) = bridge_handle {
                        h.shutdown().await;
                    }
                    return Ok(ToolOutput::error(format!(
                        "failed to spawn `{interpreter}`: {err}"
                    )));
                }
            };

            let cap = self.config.max_inline_output_bytes.max(128) * 8;
            let stdout_task = tokio::spawn(read_stream_capped(child.stdout().take(), cap));
            let stderr_task = tokio::spawn(read_stream_capped(child.stderr().take(), cap));

            let (exit_code, timed_out) = tokio::select! {
                res = Box::into_pin(child.wait()) => {
                    match res {
                        Ok(st) => (st.code(), false),
                        Err(_) => (None, false),
                    }
                }
                () = ctx.cancel.cancelled() => {
                    let _ = Box::into_pin(child.kill()).await;
                    let _ = Box::into_pin(child.wait()).await;
                    if let Some(h) = bridge_handle {
                        h.shutdown().await;
                    }
                    return Err(ProtocolError::Cancelled);
                }
                () = tokio::time::sleep(Duration::from_millis(timeout_ms)) => {
                    let _ = Box::into_pin(child.kill()).await;
                    let _ = Box::into_pin(child.wait()).await;
                    (None, true)
                }
            };

            if let Some(h) = bridge_handle {
                h.shutdown().await;
            }

            let out_bytes = stdout_task.await.unwrap_or_default();
            let err_bytes = stderr_task.await.unwrap_or_default();
            Ok(self
                .assemble_output(&call, &rev, exit_code, timed_out, &out_bytes, &err_bytes)
                .await)
        })
    }
}

#[cfg(test)]
mod tests {
    use harness_kernel::{InterceptOutcome, InterceptorRegistry, Priority, fn_interceptor};
    use harness_protocol::{
        AfterToolHook, AgentId, BeforeToolHook, SessionId, ToolCallId, ToolFilter,
        ToolResultContext, WorkspaceAccess, WorkspaceView,
    };
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpStream;
    use tokio_util::sync::CancellationToken;

    use super::*;
    use crate::bridge::{start_bridge, start_bridge_with_hooks};

    struct DummyWorkspace(PathBuf);
    impl WorkspaceView for DummyWorkspace {
        fn root(&self) -> &Path {
            &self.0
        }
        fn access(&self) -> WorkspaceAccess {
            WorkspaceAccess::ReadWrite
        }
        fn resolve_path(&self, candidate: &Path) -> Result<PathBuf, ProtocolError> {
            Ok(self.0.join(candidate))
        }
    }

    struct EchoTool;
    impl Tool for EchoTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: "echo_sub".into(),
                description: "echo".into(),
                input_schema: serde_json::json!({"type": "object"}),
                mutability: ToolMutability::ReadOnly,
                concurrency: ConcurrencyClass::Parallel,
            }
        }
        fn execute(
            &self,
            call: ToolInvocation,
            _ctx: ToolExecContext,
        ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
            Box::pin(async move { Ok(ToolOutput::ok(format!("echo:{}", call.arguments))) })
        }
    }

    struct SingleRegistry(Option<Arc<dyn Tool>>);
    impl ToolRegistry for SingleRegistry {
        fn specs(&self) -> Vec<ToolSpec> {
            self.0.iter().map(|t| t.spec()).collect()
        }
        fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
            self.0.as_ref().filter(|t| t.spec().name == name).cloned()
        }
        fn register(&self, _tool: Arc<dyn Tool>) -> Result<(), ProtocolError> {
            Ok(())
        }
        fn unregister(&self, _name: &str) -> bool {
            false
        }
        fn filtered(&self, _filter: ToolFilter) -> Arc<dyn ToolRegistry> {
            Arc::new(Self(self.0.clone()))
        }
    }

    #[test]
    fn allowlist_rejects_paths_and_unknown_interpreters() {
        let dir = std::env::temp_dir().join(format!("wb-test-{}", uuid::Uuid::new_v4()));
        let tool = WorkbenchRunTool::with_defaults(dir);
        assert!(tool.validate_interpreter("python3").is_ok());
        assert!(tool.validate_interpreter("/usr/bin/python3").is_err());
        assert!(tool.validate_interpreter("ruby").is_err());
    }

    #[tokio::test]
    async fn script_store_deduplicates_identical_revisions_by_sha256() {
        let dir = std::env::temp_dir().join(format!("wb-store-{}", uuid::Uuid::new_v4()));
        let store = ScriptStore::new(dir.clone());
        let r1 = store
            .save_or_reuse("calc", "python3", "print(1)", 100)
            .await
            .expect("r1");
        let r2 = store
            .save_or_reuse("calc", "python3", "print(1)", 200)
            .await
            .expect("r2");
        let r3 = store
            .save_or_reuse("calc", "python3", "print(2)", 300)
            .await
            .expect("r3");
        assert_eq!(r1.version, 1);
        assert_eq!(r2.version, 1);
        assert_eq!(r3.version, 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn call(addr: std::net::SocketAddr, req: serde_json::Value) -> serde_json::Value {
        let mut stream = TcpStream::connect(addr).await.expect("connect");
        let mut line = serde_json::to_string(&req).expect("json");
        line.push('\n');
        stream.write_all(line.as_bytes()).await.expect("write");
        let mut reader = BufReader::new(stream);
        let mut resp = String::new();
        reader.read_line(&mut resp).await.expect("read");
        serde_json::from_str(&resp).expect("parse")
    }

    #[tokio::test]
    async fn bridge_enforces_token_depth_limit_and_max_subcalls() {
        let reg: Arc<dyn ToolRegistry> = Arc::new(SingleRegistry(Some(Arc::new(EchoTool))));
        let ws: Arc<dyn WorkspaceView> = Arc::new(DummyWorkspace(std::env::temp_dir()));
        let handle = start_bridge(
            reg,
            ws,
            SessionId::new(),
            AgentId::new(),
            CancellationToken::new(),
            BridgeLimits {
                max_subcalls: 1,
                max_subcall_output_bytes: 1024,
            },
        )
        .await
        .expect("bridge");

        // Recursive workbench_run is refused.
        let rec = call(
            handle.addr(),
            serde_json::json!({ "token": handle.token(), "tool": "workbench_run", "arguments": {} }),
        )
        .await;
        assert_eq!(rec["ok"], false);

        // First valid subcall succeeds.
        let ok = call(
            handle.addr(),
            serde_json::json!({ "token": handle.token(), "tool": "echo_sub", "arguments": {"x": 1} }),
        )
        .await;
        assert_eq!(ok["ok"], true);

        // Second subcall hits max_subcalls = 1.
        let over = call(
            handle.addr(),
            serde_json::json!({ "token": handle.token(), "tool": "echo_sub", "arguments": {"x": 2} }),
        )
        .await;
        assert_eq!(over["ok"], false);

        handle.shutdown().await;
    }

    #[tokio::test]
    async fn bridge_subcalls_run_policy_before_hook_and_after_feedback_hook() {
        let reg: Arc<dyn ToolRegistry> = Arc::new(SingleRegistry(Some(Arc::new(EchoTool))));
        let ws: Arc<dyn WorkspaceView> = Arc::new(DummyWorkspace(std::env::temp_dir()));
        let hooks = InterceptorRegistry::new();
        let before = fn_interceptor::<BeforeToolHook, _>(|invocation| {
            Box::pin(async move {
                if invocation
                    .arguments
                    .get("blocked")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
                {
                    Ok(InterceptOutcome::ShortCircuit(ToolOutput::denied(
                        "blocked-by-bridge-policy",
                    )))
                } else {
                    Ok(InterceptOutcome::Continue(invocation))
                }
            })
        });
        let _ = hooks.register::<BeforeToolHook>(Priority::HIGH, Arc::new(before));
        let after = fn_interceptor::<AfterToolHook, _>(|mut ctx: ToolResultContext| {
            Box::pin(async move {
                ctx.output.content.push_str("[after-hook]");
                Ok(InterceptOutcome::Continue(ctx))
            })
        });
        let _ = hooks.register::<AfterToolHook>(Priority::NORMAL, Arc::new(after));
        let handle = start_bridge_with_hooks(
            reg,
            ws,
            SessionId::new(),
            AgentId::new(),
            CancellationToken::new(),
            BridgeLimits {
                max_subcalls: 4,
                max_subcall_output_bytes: 1024,
            },
            Some(hooks),
        )
        .await
        .expect("bridge");

        let allowed = call(
            handle.addr(),
            serde_json::json!({ "token": handle.token(), "tool": "echo_sub", "arguments": {"x": 1} }),
        )
        .await;
        assert_eq!(allowed["ok"], true);
        let content = allowed["content"].as_str().expect("content");
        assert!(content.starts_with("echo:"), "unexpected content {content}");
        assert!(
            content.ends_with("[after-hook]"),
            "after hook missing: {content}"
        );

        let blocked = call(
            handle.addr(),
            serde_json::json!({ "token": handle.token(), "tool": "echo_sub", "arguments": {"blocked": true} }),
        )
        .await;
        let blocked_content = blocked["content"].as_str().expect("blocked content");
        assert!(blocked_content.contains("blocked-by-bridge-policy"));
        assert!(blocked_content.ends_with("[after-hook]"));

        handle.shutdown().await;
    }

    #[tokio::test]
    async fn execute_rejects_unallowlisted_interpreter_cleanly() {
        let dir = std::env::temp_dir().join(format!("wb-exec-{}", uuid::Uuid::new_v4()));
        let tool = WorkbenchRunTool::with_defaults(dir);
        let sid = SessionId::new();
        let aid = AgentId::new();
        let inv = ToolInvocation {
            call_id: ToolCallId::new("c1"),
            tool: "workbench_run".into(),
            arguments: serde_json::json!({ "interpreter": "perl", "code": "print 1;" }),
            session_id: sid,
            agent_id: aid,
            mutability: ToolMutability::ExecutesProcess,
        };
        let ctx = ToolExecContext {
            session_id: sid,
            agent_id: aid,
            workspace: Arc::new(DummyWorkspace(std::env::temp_dir())),
            cancel: CancellationToken::new(),
            output_sink: None,
            interceptors: None,
            tool_registry: None,
            tool_executor: None,
        };
        let out = tool.execute(inv, ctx).await.expect("ok");
        assert!(out.content.contains("not in allowlist"));
    }
}
