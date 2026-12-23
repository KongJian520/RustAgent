//! Persistent interactive process sessions (`session_start`, `session_send`, `session_read`,
//! `session_close`) for stateful workflows such as `gdb`, `pwntools`, reverse listeners, and
//! SSH/pivot tunnels.
//!
//! Each child is spawned in its own process group (Unix) or job object (Windows) via
//! `process_wrap` with `KillOnDrop`. Sessions are owned by the calling worker's [`SessionId`]
//! and automatically reaped as soon as that worker's [`CancellationToken`] fires (on normal
//! scope disposal, timeout, or cancellation), preventing cross-worker interference and orphan
//! leaks across multi-challenge runs.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use harness_kernel::BoxFuture;
use harness_protocol::sha256::domain_separated_sha256_hex;
use harness_protocol::{
    ConcurrencyClass, EffectClass, ProtocolError, SessionId, Tool, ToolExecContext, ToolInvocation,
    ToolMutability, ToolOutput, ToolSpec, ToolStatus,
};
#[cfg(windows)]
use process_wrap::tokio::JobObject;
#[cfg(unix)]
use process_wrap::tokio::ProcessGroup;
use process_wrap::tokio::{KillOnDrop, TokioChildWrapper, TokioCommandWrap};
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, Command};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::settings::{ToolSettings, artifact_namespace};

/// Tool name for starting a persistent interactive session.
pub const SESSION_START: &str = "session_start";
/// Tool name for writing input to an active session.
pub const SESSION_SEND: &str = "session_send";
/// Tool name for reading newly accumulated output from an active session.
pub const SESSION_READ: &str = "session_read";
/// Tool name for terminating an active session.
pub const SESSION_CLOSE: &str = "session_close";

const MAX_ACTIVE_SESSIONS: usize = 16;
const RING_BUFFER_LIMIT_BYTES: usize = 256 * 1024;
const DEFAULT_WAIT_MS: u64 = 300;
const MAX_WAIT_MS: u64 = 10_000;

enum SessionError {
    Cancelled,
    Message(String),
}

struct ManagedSession {
    owner: SessionId,
    child: Box<dyn TokioChildWrapper>,
    stdin: Option<ChildStdin>,
    output: Arc<StdMutex<VecDeque<u8>>>,
    readers: Vec<JoinHandle<()>>,
    reaper: Option<JoinHandle<()>>,
}

impl ManagedSession {
    fn drain_output(&self) -> String {
        let Ok(mut buf) = self.output.lock() else {
            return String::new();
        };
        let bytes: Vec<u8> = buf.drain(..).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn poll_exit_code(&mut self) -> Option<i32> {
        self.child
            .try_wait()
            .ok()
            .flatten()
            .map(|status| status.code().unwrap_or(-1))
    }

    async fn terminate(mut self) -> String {
        if let Some(reaper) = self.reaper.take() {
            reaper.abort();
        }
        self.stdin.take();
        let _ = Box::into_pin(self.child.kill()).await;
        let _ = Box::into_pin(self.child.wait()).await;
        let output = self.drain_output();
        for handle in self.readers {
            handle.abort();
        }
        output
    }
}

fn spawn_reader<R: AsyncRead + Unpin + Send + 'static>(
    mut reader: R,
    buffer: Arc<StdMutex<VecDeque<u8>>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut chunk = [0_u8; 4096];
        loop {
            match reader.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Ok(mut buf) = buffer.lock() {
                        for &byte in &chunk[..n] {
                            if buf.len() >= RING_BUFFER_LIMIT_BYTES {
                                buf.pop_front();
                            }
                            buf.push_back(byte);
                        }
                    }
                }
            }
        }
    })
}

async fn sleep_cancellable(wait_ms: u64, cancel: &CancellationToken) -> Result<(), SessionError> {
    let wait = Duration::from_millis(wait_ms.min(MAX_WAIT_MS));
    if wait.is_zero() {
        return Ok(());
    }
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(SessionError::Cancelled),
        () = tokio::time::sleep(wait) => Ok(()),
    }
}

/// Manages persistent interactive child processes with per-worker ownership isolation and
/// automatic process-group cleanup when a worker scope cancels or disposes.
#[derive(Clone, Default)]
pub struct SessionManager {
    sessions: Arc<AsyncMutex<HashMap<String, ManagedSession>>>,
    next_id: Arc<AtomicU64>,
}

impl SessionManager {
    /// Creates an empty session manager.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    async fn reap_exited(&self) {
        let exited: Vec<ManagedSession> = {
            let mut map = self.sessions.lock().await;
            let dead_ids: Vec<String> = map
                .iter_mut()
                .filter_map(|(id, session)| session.poll_exit_code().map(|_| id.clone()))
                .collect();
            dead_ids
                .into_iter()
                .filter_map(|id| map.remove(&id))
                .collect()
        };
        for session in exited {
            let _ = session.terminate().await;
        }
    }

    async fn reap_by_id(&self, session_id: &str) {
        let session = {
            let mut map = self.sessions.lock().await;
            map.remove(session_id)
        };
        if let Some(mut session) = session {
            // Avoid aborting the currently executing reaper task itself.
            session.reaper.take();
            let _ = session.terminate().await;
        }
    }

    async fn start(
        &self,
        owner: SessionId,
        program: &str,
        args: &[String],
        cwd: &Path,
        wait_ms: u64,
        cancel: &CancellationToken,
    ) -> Result<(String, String, Option<i32>), SessionError> {
        if cancel.is_cancelled() {
            return Err(SessionError::Cancelled);
        }
        self.reap_exited().await;
        {
            let map = self.sessions.lock().await;
            if map.len() >= MAX_ACTIVE_SESSIONS {
                return Err(SessionError::Message(format!(
                    "maximum active sessions ({MAX_ACTIVE_SESSIONS}) reached; close an existing \
                     session with `session_close` first"
                )));
            }
        }
        let mut cmd = Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut wrapped: TokioCommandWrap = cmd.into();
        #[cfg(unix)]
        wrapped.wrap(ProcessGroup::leader());
        #[cfg(windows)]
        wrapped.wrap(JobObject);
        wrapped.wrap(KillOnDrop);

        let mut child = wrapped
            .spawn()
            .map_err(|err| SessionError::Message(format!("failed to spawn `{program}`: {err}")))?;
        let stdin = child.stdin().take();
        let output = Arc::new(StdMutex::new(VecDeque::new()));
        let mut readers = Vec::new();
        if let Some(stdout) = child.stdout().take() {
            readers.push(spawn_reader(stdout, Arc::clone(&output)));
        }
        if let Some(stderr) = child.stderr().take() {
            readers.push(spawn_reader(stderr, Arc::clone(&output)));
        }

        let id_num = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let session_id = format!("sess-{id_num}");
        let reaper_manager = self.clone();
        let reaper_id = session_id.clone();
        let reaper_cancel = cancel.clone();
        let reaper = tokio::spawn(async move {
            reaper_cancel.cancelled().await;
            reaper_manager.reap_by_id(&reaper_id).await;
        });

        self.sessions.lock().await.insert(
            session_id.clone(),
            ManagedSession {
                owner,
                child,
                stdin,
                output,
                readers,
                reaper: Some(reaper),
            },
        );

        sleep_cancellable(wait_ms, cancel).await?;
        let (initial_output, exit_code) = self.read(owner, &session_id, 0, cancel).await?;
        Ok((session_id, initial_output, exit_code))
    }

    async fn send(
        &self,
        owner: SessionId,
        session_id: &str,
        input: &str,
        append_newline: bool,
        wait_ms: u64,
        cancel: &CancellationToken,
    ) -> Result<(String, Option<i32>), SessionError> {
        {
            let mut map = self.sessions.lock().await;
            let Some(session) = map.get_mut(session_id) else {
                return Err(SessionError::Message(format!(
                    "session `{session_id}` does not exist"
                )));
            };
            if session.owner != owner {
                return Err(SessionError::Message(format!(
                    "session `{session_id}` does not exist"
                )));
            }
            let Some(stdin) = session.stdin.as_mut() else {
                return Err(SessionError::Message(format!(
                    "session `{session_id}` stdin is closed"
                )));
            };
            let mut payload = input.as_bytes().to_vec();
            if append_newline && !input.ends_with('\n') {
                payload.push(b'\n');
            }
            stdin.write_all(&payload).await.map_err(|err| {
                SessionError::Message(format!("failed to write to `{session_id}`: {err}"))
            })?;
            stdin.flush().await.map_err(|err| {
                SessionError::Message(format!("failed to flush `{session_id}`: {err}"))
            })?;
        }
        self.read(owner, session_id, wait_ms, cancel).await
    }

    async fn read(
        &self,
        owner: SessionId,
        session_id: &str,
        wait_ms: u64,
        cancel: &CancellationToken,
    ) -> Result<(String, Option<i32>), SessionError> {
        sleep_cancellable(wait_ms, cancel).await?;
        let mut map = self.sessions.lock().await;
        let Some(session) = map.get_mut(session_id) else {
            return Err(SessionError::Message(format!(
                "session `{session_id}` does not exist"
            )));
        };
        if session.owner != owner {
            return Err(SessionError::Message(format!(
                "session `{session_id}` does not exist"
            )));
        }
        let exit_code = session.poll_exit_code();
        let text = session.drain_output();
        Ok((text, exit_code))
    }

    async fn close(&self, owner: SessionId, session_id: &str) -> Result<String, String> {
        let session = {
            let mut map = self.sessions.lock().await;
            match map.get(session_id) {
                Some(entry) if entry.owner == owner => map.remove(session_id),
                _ => None,
            }
        };
        let Some(session) = session else {
            return Err(format!("session `{session_id}` does not exist"));
        };
        Ok(session.terminate().await)
    }

    /// Terminates and reaps all active sessions (called when the owning scope is disposed).
    pub async fn close_all(&self) {
        let drained: Vec<(String, ManagedSession)> = {
            let mut map = self.sessions.lock().await;
            map.drain().collect()
        };
        if !drained.is_empty() {
            tracing::info!(
                count = drained.len(),
                "terminating remaining interactive sessions"
            );
        }
        for (_, session) in drained {
            let _ = session.terminate().await;
        }
    }
}

fn format_session_body(session_id: &str, exit_code: Option<i32>, output: &str) -> String {
    let status_line = match exit_code {
        Some(code) => format!("session_id: {session_id}\nstatus: exited ({code})"),
        None => format!("session_id: {session_id}\nstatus: running"),
    };
    if output.is_empty() {
        format!("{status_line}\noutput: (none)")
    } else {
        format!("{status_line}\noutput:\n{output}")
    }
}

fn resolve_cwd(ctx: &ToolExecContext, cwd: Option<&str>) -> Result<PathBuf, ToolOutput> {
    let Some(raw) = cwd.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(ctx.workspace.root().to_path_buf());
    };
    ctx.workspace
        .resolve_path(Path::new(raw))
        .map_err(|err| ToolOutput::error(format!("invalid cwd: {err}")))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartArgs {
    program: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    wait_ms: Option<u64>,
}

/// Starts a persistent interactive process session.
#[derive(Clone)]
pub struct SessionStartTool {
    manager: SessionManager,
    settings: Arc<ToolSettings>,
}

impl SessionStartTool {
    /// Creates a `session_start` tool backed by `manager`.
    #[must_use]
    pub fn new(manager: SessionManager, settings: Arc<ToolSettings>) -> Self {
        Self { manager, settings }
    }
}

impl Tool for SessionStartTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SESSION_START.into(),
            description: "Start a persistent interactive process (e.g. gdb, python3 -u, nc, ssh, \
                          bash) whose stdin/stdout stays open across turns. Always close sessions \
                          with `session_close` when finished."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "program": {"type": "string", "description": "Executable name or path (e.g. 'gdb', 'python3', 'bash')."},
                    "args": {"type": "array", "items": {"type": "string"}, "description": "Optional argv arguments."},
                    "cwd": {"type": "string", "description": "Optional working directory relative to workspace root."},
                    "wait_ms": {"type": "integer", "minimum": 0, "maximum": 10000, "description": "Milliseconds to wait for initial output (default 300)."}
                },
                "required": ["program"],
                "additionalProperties": false
            }),
            mutability: ToolMutability::ExecutesProcess,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn effect_class(&self) -> EffectClass {
        EffectClass::SideEffecting
    }

    fn idempotency_key(&self, inv: &ToolInvocation) -> Option<String> {
        let session = inv.session_id.to_string();
        let args = inv
            .arguments
            .get("args")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let program = inv
            .arguments
            .get("program")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let mut parts: Vec<&[u8]> = vec![session.as_bytes(), program.as_bytes()];
        for arg in &args {
            parts.push(arg.as_bytes());
        }
        Some(domain_separated_sha256_hex(
            "harness.session_start.v1",
            &parts,
        ))
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: StartArgs = match serde_json::from_value(call.arguments) {
                Ok(args) => args,
                Err(err) => return Ok(ToolOutput::error(format!("invalid arguments: {err}"))),
            };
            let program = args.program.trim();
            if program.is_empty() {
                return Ok(ToolOutput::error("program must not be empty"));
            }
            let cwd = match resolve_cwd(&ctx, args.cwd.as_deref()) {
                Ok(dir) => dir,
                Err(out) => return Ok(out),
            };
            let wait_ms = args.wait_ms.unwrap_or(DEFAULT_WAIT_MS);
            match self
                .manager
                .start(
                    ctx.session_id,
                    program,
                    &args.args,
                    &cwd,
                    wait_ms,
                    &ctx.cancel,
                )
                .await
            {
                Ok((id, output, exit_code)) => {
                    let body = format_session_body(&id, exit_code, &output);
                    let ns = artifact_namespace(ctx.workspace.root());
                    Ok(self
                        .settings
                        .finalize(&ns, SESSION_START, &call.call_id, body, ToolStatus::Success)
                        .await)
                }
                Err(SessionError::Cancelled) => Err(ProtocolError::Cancelled),
                Err(SessionError::Message(err)) => Ok(ToolOutput::error(err)),
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendArgs {
    session_id: String,
    input: String,
    #[serde(default = "default_true")]
    append_newline: bool,
    #[serde(default)]
    wait_ms: Option<u64>,
}

const fn default_true() -> bool {
    true
}

/// Writes input to an active interactive session and returns newly accumulated output.
#[derive(Clone)]
pub struct SessionSendTool {
    manager: SessionManager,
    settings: Arc<ToolSettings>,
}

impl SessionSendTool {
    /// Creates a `session_send` tool backed by `manager`.
    #[must_use]
    pub fn new(manager: SessionManager, settings: Arc<ToolSettings>) -> Self {
        Self { manager, settings }
    }
}

impl Tool for SessionSendTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SESSION_SEND.into(),
            description: "Send input to a running interactive session and read newly produced \
                          output."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "session_id": {"type": "string", "description": "Session identifier returned by session_start."},
                    "input": {"type": "string", "description": "Text to write to stdin."},
                    "append_newline": {"type": "boolean", "description": "Append '\\n' if not present (default true)."},
                    "wait_ms": {"type": "integer", "minimum": 0, "maximum": 10000, "description": "Milliseconds to wait for output (default 300)."}
                },
                "required": ["session_id", "input"],
                "additionalProperties": false
            }),
            mutability: ToolMutability::ExecutesProcess,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn effect_class(&self) -> EffectClass {
        EffectClass::SideEffecting
    }

    fn idempotency_key(&self, inv: &ToolInvocation) -> Option<String> {
        let session = inv.session_id.to_string();
        let target = inv
            .arguments
            .get("session_id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let input = inv
            .arguments
            .get("input")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        Some(domain_separated_sha256_hex(
            "harness.session_send.v1",
            &[session.as_bytes(), target.as_bytes(), input.as_bytes()],
        ))
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: SendArgs = match serde_json::from_value(call.arguments) {
                Ok(args) => args,
                Err(err) => return Ok(ToolOutput::error(format!("invalid arguments: {err}"))),
            };
            let wait_ms = args.wait_ms.unwrap_or(DEFAULT_WAIT_MS);
            match self
                .manager
                .send(
                    ctx.session_id,
                    &args.session_id,
                    &args.input,
                    args.append_newline,
                    wait_ms,
                    &ctx.cancel,
                )
                .await
            {
                Ok((output, exit_code)) => {
                    let body = format_session_body(&args.session_id, exit_code, &output);
                    let ns = artifact_namespace(ctx.workspace.root());
                    Ok(self
                        .settings
                        .finalize(&ns, SESSION_SEND, &call.call_id, body, ToolStatus::Success)
                        .await)
                }
                Err(SessionError::Cancelled) => Err(ProtocolError::Cancelled),
                Err(SessionError::Message(err)) => Ok(ToolOutput::error(err)),
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    session_id: String,
    #[serde(default)]
    wait_ms: Option<u64>,
}

/// Reads newly accumulated output from an active interactive session.
#[derive(Clone)]
pub struct SessionReadTool {
    manager: SessionManager,
    settings: Arc<ToolSettings>,
}

impl SessionReadTool {
    /// Creates a `session_read` tool backed by `manager`.
    #[must_use]
    pub fn new(manager: SessionManager, settings: Arc<ToolSettings>) -> Self {
        Self { manager, settings }
    }
}

impl Tool for SessionReadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SESSION_READ.into(),
            description: "Read newly buffered stdout/stderr from a running interactive session."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "session_id": {"type": "string", "description": "Session identifier returned by session_start."},
                    "wait_ms": {"type": "integer", "minimum": 0, "maximum": 10000, "description": "Milliseconds to wait before draining output (default 300)."}
                },
                "required": ["session_id"],
                "additionalProperties": false
            }),
            mutability: ToolMutability::ExecutesProcess,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: ReadArgs = match serde_json::from_value(call.arguments) {
                Ok(args) => args,
                Err(err) => return Ok(ToolOutput::error(format!("invalid arguments: {err}"))),
            };
            let wait_ms = args.wait_ms.unwrap_or(DEFAULT_WAIT_MS);
            match self
                .manager
                .read(ctx.session_id, &args.session_id, wait_ms, &ctx.cancel)
                .await
            {
                Ok((output, exit_code)) => {
                    let body = format_session_body(&args.session_id, exit_code, &output);
                    let ns = artifact_namespace(ctx.workspace.root());
                    Ok(self
                        .settings
                        .finalize(&ns, SESSION_READ, &call.call_id, body, ToolStatus::Success)
                        .await)
                }
                Err(SessionError::Cancelled) => Err(ProtocolError::Cancelled),
                Err(SessionError::Message(err)) => Ok(ToolOutput::error(err)),
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseArgs {
    session_id: String,
}

/// Terminates an active interactive session and returns remaining buffered output.
#[derive(Clone)]
pub struct SessionCloseTool {
    manager: SessionManager,
}

impl SessionCloseTool {
    /// Creates a `session_close` tool backed by `manager`.
    #[must_use]
    pub fn new(manager: SessionManager) -> Self {
        Self { manager }
    }
}

impl Tool for SessionCloseTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SESSION_CLOSE.into(),
            description: "Terminate an interactive session started with `session_start`.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "session_id": {"type": "string", "description": "Session identifier to close."}
                },
                "required": ["session_id"],
                "additionalProperties": false
            }),
            mutability: ToolMutability::ExecutesProcess,
            concurrency: ConcurrencyClass::Serial,
        }
    }

    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
        Box::pin(async move {
            let args: CloseArgs = match serde_json::from_value(call.arguments) {
                Ok(args) => args,
                Err(err) => return Ok(ToolOutput::error(format!("invalid arguments: {err}"))),
            };
            match self.manager.close(ctx.session_id, &args.session_id).await {
                Ok(rem) => Ok(ToolOutput::ok(format!(
                    "closed session `{}`{}",
                    args.session_id,
                    if rem.is_empty() {
                        String::new()
                    } else {
                        format!("\nremaining output:\n{rem}")
                    }
                ))),
                Err(err) => Ok(ToolOutput::error(err)),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ECHO_SCRIPT: &str = "import sys\nfor line in sys.stdin:\n    sys.stdout.write('echo:' + line)\n    sys.stdout.flush()\n";

    fn echo_command() -> (&'static str, Vec<String>) {
        if cfg!(windows) {
            (
                "py",
                vec!["-3".into(), "-u".into(), "-c".into(), ECHO_SCRIPT.into()],
            )
        } else {
            (
                "python3",
                vec!["-u".into(), "-c".into(), ECHO_SCRIPT.into()],
            )
        }
    }

    #[tokio::test]
    async fn session_lifecycle_start_send_read_close_and_cleanup() {
        let manager = SessionManager::new();
        let owner = SessionId::new();
        let cwd = std::env::temp_dir();
        let cancel = CancellationToken::new();
        let (program, args) = echo_command();
        let (id, _, exit_code) = manager
            .start(owner, program, &args, &cwd, 100, &cancel)
            .await
            .ok()
            .expect("start echo process");
        assert!(exit_code.is_none());

        let (out, exit_code) = manager
            .send(owner, &id, "hello interactive", true, 400, &cancel)
            .await
            .ok()
            .expect("send");
        assert!(exit_code.is_none());
        assert!(out.contains("hello interactive"));

        let _ = manager.close(owner, &id).await.expect("close");
        assert!(manager.read(owner, &id, 0, &cancel).await.is_err());

        let (id2, _, _) = manager
            .start(owner, program, &args, &cwd, 100, &cancel)
            .await
            .ok()
            .expect("start 2");
        manager.close_all().await;
        assert!(manager.read(owner, &id2, 0, &cancel).await.is_err());
    }

    #[tokio::test]
    async fn session_isolates_access_by_owner_session_id() {
        let manager = SessionManager::new();
        let owner_a = SessionId::new();
        let owner_b = SessionId::new();
        let cwd = std::env::temp_dir();
        let cancel = CancellationToken::new();
        let (program, args) = echo_command();

        let (id, _, _) = manager
            .start(owner_a, program, &args, &cwd, 100, &cancel)
            .await
            .ok()
            .expect("start echo process");

        assert!(manager.read(owner_b, &id, 0, &cancel).await.is_err());
        assert!(
            manager
                .send(owner_b, &id, "hi", true, 0, &cancel)
                .await
                .is_err()
        );
        assert!(manager.close(owner_b, &id).await.is_err());

        let _ = manager.close(owner_a, &id).await.expect("owner_a close");
    }

    #[tokio::test]
    async fn session_auto_reaps_when_owner_cancel_fires() {
        let manager = SessionManager::new();
        let owner = SessionId::new();
        let cwd = std::env::temp_dir();
        let cancel = CancellationToken::new();
        let (program, args) = echo_command();

        let (id, _, _) = manager
            .start(owner, program, &args, &cwd, 100, &cancel)
            .await
            .ok()
            .expect("start echo process");

        cancel.cancel();
        let probe_cancel = CancellationToken::new();
        for _ in 0..80 {
            if manager.read(owner, &id, 0, &probe_cancel).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("session `{id}` was not reaped after owner cancel fired");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn session_close_all_kills_grandchildren_in_process_group() {
        let manager = SessionManager::new();
        let owner = SessionId::new();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("harness-session-pgid-{nanos}"));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let cancel = CancellationToken::new();

        let script = "import subprocess,time; child=subprocess.Popen(['sleep','30']); \
                      open('gc.pid','w').write(str(child.pid)); time.sleep(30)";
        let (_id, _, _) = manager
            .start(
                owner,
                "python3",
                &["-c".into(), script.into()],
                &dir,
                250,
                &cancel,
            )
            .await
            .ok()
            .expect("start python3");

        let pid = std::fs::read_to_string(dir.join("gc.pid"))
            .expect("gc.pid")
            .trim()
            .to_owned();
        manager.close_all().await;

        let alive = matches!(
            std::process::Command::new("kill")
                .arg("-0")
                .arg(&pid)
                .status(),
            Ok(status) if status.success()
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            !alive,
            "grandchild sleep process {pid} survived session process-group cleanup"
        );
    }
}
