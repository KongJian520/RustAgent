//! Ephemeral loopback JSON-RPC tool bridge for programmatic workbench scripts.
//!
//! Security & containment invariants:
//! - Binds strictly to `127.0.0.1:0` (ephemeral loopback port).
//! - Requires a fresh per-run random bearer token on every request.
//! - Routes every subcall through the caller's [`ToolRegistry`] so immutable capability
//!   ceilings cannot be bypassed.
//! - Enforces `depth == 1` by unconditionally refusing recursive `workbench_run` invocations.
//! - Enforces `max_subcalls` and `max_subcall_output_bytes`.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use harness_kernel::{InterceptOutcome, InterceptorRegistry};
use harness_protocol::{
    AfterToolHook, AgentId, BeforeToolHook, GuardedToolExecutor, ProtocolError, SessionId, Tool,
    ToolCallId, ToolExecContext, ToolInvocation, ToolOutput, ToolRegistry, ToolResultContext,
    WorkspaceView,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

/// Tiny Python shim written into the script's `PYTHONPATH` when the tool bridge is enabled.
pub const HARNESS_HOST_PY: &str = r#"import json, os, socket

def call_tool(tool, arguments=None):
    addr = os.environ["HARNESS_BRIDGE_ADDR"]
    token = os.environ["HARNESS_BRIDGE_TOKEN"]
    host, port = addr.rsplit(":", 1)
    payload = json.dumps({"token": token, "tool": tool, "arguments": arguments or {}}) + "\n"
    with socket.create_connection((host, int(port)), timeout=30) as sock:
        sock.sendall(payload.encode("utf-8"))
        data = b""
        while not data.endswith(b"\n"):
            chunk = sock.recv(4096)
            if not chunk:
                break
            data += chunk
    return json.loads(data.decode("utf-8"))
"#;

/// Configuration for the loopback tool bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BridgeLimits {
    /// Maximum tool subcalls permitted during a single script run.
    pub max_subcalls: usize,
    /// Maximum output bytes returned per subcall response.
    pub max_subcall_output_bytes: usize,
}

impl Default for BridgeLimits {
    fn default() -> Self {
        Self {
            max_subcalls: 16,
            max_subcall_output_bytes: 16_384,
        }
    }
}

#[derive(Debug, Deserialize)]
struct BridgeRequest {
    token: String,
    tool: String,
    #[serde(default)]
    arguments: serde_json::Value,
}

#[derive(Debug, Serialize, Deserialize)]
struct BridgeResponse {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

struct BridgeContext {
    registry: Arc<dyn ToolRegistry>,
    workspace: Arc<dyn WorkspaceView>,
    session_id: SessionId,
    agent_id: AgentId,
    expected_token: String,
    calls: Arc<AtomicUsize>,
    limits: BridgeLimits,
    cancel: CancellationToken,
    interceptors: Option<InterceptorRegistry>,
    tool_executor: Option<Arc<dyn GuardedToolExecutor>>,
}

/// Active loopback bridge handle; call [`Self::shutdown`] once the script finishes.
pub struct BridgeHandle {
    addr: SocketAddr,
    token: String,
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<()>,
}

impl std::fmt::Debug for BridgeHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BridgeHandle")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl BridgeHandle {
    /// Returns the bound `127.0.0.1:<port>` address.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns the per-run bearer token.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Shuts down the loopback listener cleanly.
    pub async fn shutdown(self) {
        self.shutdown.cancel();
        let _ = self.task.await;
    }
}

/// Starts an ephemeral loopback JSON-RPC bridge bound to `127.0.0.1:0`.
///
/// # Errors
///
/// Returns [`ProtocolError::Tool`] if binding the loopback TCP listener fails.
pub async fn start_bridge(
    registry: Arc<dyn ToolRegistry>,
    workspace: Arc<dyn WorkspaceView>,
    session_id: SessionId,
    agent_id: AgentId,
    cancel: CancellationToken,
    limits: BridgeLimits,
) -> Result<BridgeHandle, ProtocolError> {
    start_bridge_with_hooks(
        registry, workspace, session_id, agent_id, cancel, limits, None,
    )
    .await
}

/// Starts a bridge that routes every tool subcall through the caller's hook registry.
///
/// # Errors
///
/// Returns [`ProtocolError::Tool`] if binding the loopback TCP listener fails.
pub async fn start_bridge_with_hooks(
    registry: Arc<dyn ToolRegistry>,
    workspace: Arc<dyn WorkspaceView>,
    session_id: SessionId,
    agent_id: AgentId,
    cancel: CancellationToken,
    limits: BridgeLimits,
    interceptors: Option<InterceptorRegistry>,
) -> Result<BridgeHandle, ProtocolError> {
    start_bridge_with_context(BridgeStartConfig {
        registry,
        workspace,
        session_id,
        agent_id,
        cancel,
        limits,
        interceptors,
        tool_executor: None,
    })
    .await
}

/// Caller-scoped runtime context passed to [`start_bridge_with_context`].
pub struct BridgeStartConfig {
    /// Tool registry serving bridge subcalls.
    pub registry: Arc<dyn ToolRegistry>,
    /// Workspace view scoped to the calling session.
    pub workspace: Arc<dyn WorkspaceView>,
    /// Owning session identifier.
    pub session_id: SessionId,
    /// Owning agent identifier.
    pub agent_id: AgentId,
    /// Cancellation token propagated to subcalls and bridge shutdown.
    pub cancel: CancellationToken,
    /// Subcall count and output byte limits.
    pub limits: BridgeLimits,
    /// Optional caller interceptor chain.
    pub interceptors: Option<InterceptorRegistry>,
    /// Optional guarded tool executor (e.g. effect journal guard).
    pub tool_executor: Option<Arc<dyn GuardedToolExecutor>>,
}

/// Starts a bridge that routes every tool subcall through the caller's hook registry
/// and optional guarded tool executor (such as an effect journal guard).
///
/// # Errors
///
/// Returns [`ProtocolError::Tool`] if binding the loopback TCP listener fails.
pub async fn start_bridge_with_context(
    config: BridgeStartConfig,
) -> Result<BridgeHandle, ProtocolError> {
    let BridgeStartConfig {
        registry,
        workspace,
        session_id,
        agent_id,
        cancel,
        limits,
        interceptors,
        tool_executor,
    } = config;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|err| ProtocolError::Tool {
            tool: "workbench_run".into(),
            call_id: None,
            message: format!("failed to bind loopback tool bridge: {err}"),
        })?;
    let addr = listener.local_addr().map_err(|err| ProtocolError::Tool {
        tool: "workbench_run".into(),
        call_id: None,
        message: format!("failed to inspect bridge address: {err}"),
    })?;
    let token = uuid::Uuid::new_v4().to_string();
    let shutdown = cancel.child_token();
    let calls = Arc::new(AtomicUsize::new(0));

    let expected_token = token.clone();
    let loop_shutdown = shutdown.clone();
    let task = tokio::spawn(async move {
        loop {
            tokio::select! {
                () = loop_shutdown.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((stream, _peer)) = accepted else { break };
                    let bctx = BridgeContext {
                        registry: Arc::clone(&registry),
                        workspace: Arc::clone(&workspace),
                        session_id,
                        agent_id,
                        expected_token: expected_token.clone(),
                        calls: Arc::clone(&calls),
                        limits,
                        cancel: loop_shutdown.child_token(),
                        interceptors: interceptors.clone(),
                        tool_executor: tool_executor.clone(),
                    };
                    tokio::spawn(async move {
                        handle_conn(stream, bctx).await;
                    });
                }
            }
        }
    });

    Ok(BridgeHandle {
        addr,
        token,
        shutdown,
        task,
    })
}

async fn handle_conn(stream: TcpStream, bctx: BridgeContext) {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    let Ok(n) = reader.read_line(&mut line).await else {
        return;
    };
    if n == 0 {
        return;
    }

    let response = dispatch_request(&line, &bctx).await;
    if let Ok(mut json) = serde_json::to_string(&response) {
        json.push('\n');
        let _ = write_half.write_all(json.as_bytes()).await;
    }
}

async fn dispatch_request(raw_line: &str, bctx: &BridgeContext) -> BridgeResponse {
    let req: BridgeRequest = match serde_json::from_str(raw_line) {
        Ok(r) => r,
        Err(err) => {
            return BridgeResponse {
                ok: false,
                status: None,
                content: None,
                error: Some(format!("invalid bridge JSON request: {err}")),
            };
        }
    };

    if req.token != bctx.expected_token {
        return BridgeResponse {
            ok: false,
            status: None,
            content: None,
            error: Some("unauthorized bridge token".into()),
        };
    }

    if req.tool == "workbench_run" {
        return BridgeResponse {
            ok: false,
            status: None,
            content: None,
            error: Some("recursive workbench_run subcalls are forbidden (depth limit = 1)".into()),
        };
    }

    let count = bctx.calls.fetch_add(1, Ordering::SeqCst) + 1;
    if count > bctx.limits.max_subcalls {
        return BridgeResponse {
            ok: false,
            status: None,
            content: None,
            error: Some(format!(
                "bridge subcall limit exceeded (max {})",
                bctx.limits.max_subcalls
            )),
        };
    }

    let Some(tool) = bctx.registry.get(&req.tool) else {
        return BridgeResponse {
            ok: false,
            status: None,
            content: None,
            error: Some(format!("tool `{}` is not permitted or not found", req.tool)),
        };
    };

    let spec = tool.spec();
    let inv = ToolInvocation {
        call_id: ToolCallId::new(format!("bridge-{count}")),
        tool: req.tool,
        arguments: req.arguments,
        session_id: bctx.session_id,
        agent_id: bctx.agent_id,
        mutability: spec.mutability,
    };
    let ctx = ToolExecContext {
        session_id: bctx.session_id,
        agent_id: bctx.agent_id,
        workspace: Arc::clone(&bctx.workspace),
        cancel: bctx.cancel.clone(),
        output_sink: None,
        interceptors: bctx.interceptors.clone(),
        tool_registry: Some(Arc::clone(&bctx.registry)),
        tool_executor: bctx.tool_executor.clone(),
    };

    match run_subcall(
        tool.as_ref(),
        inv,
        ctx,
        bctx.interceptors.as_ref(),
        bctx.tool_executor.as_deref(),
    )
    .await
    {
        Ok(out) => {
            let mut end = out.content.len().min(bctx.limits.max_subcall_output_bytes);
            while end > 0 && !out.content.is_char_boundary(end) {
                end -= 1;
            }
            BridgeResponse {
                ok: true,
                status: Some(format!("{:?}", out.status).to_lowercase()),
                content: Some(out.content[..end].to_owned()),
                error: None,
            }
        }
        Err(err) => BridgeResponse {
            ok: false,
            status: None,
            content: None,
            error: Some(err.to_string()),
        },
    }
}

async fn run_subcall(
    tool: &dyn Tool,
    invocation: ToolInvocation,
    ctx: ToolExecContext,
    hooks: Option<&InterceptorRegistry>,
    tool_executor: Option<&dyn GuardedToolExecutor>,
) -> Result<ToolOutput, ProtocolError> {
    let exec = |inv: ToolInvocation, c: ToolExecContext| async move {
        if let Some(executor) = tool_executor {
            executor.execute_guarded(tool, inv, c).await
        } else {
            tool.execute(inv, c).await
        }
    };
    let Some(hooks) = hooks else {
        return exec(invocation, ctx).await;
    };
    let audit_invocation = invocation.clone();
    let raw = match hooks.run::<BeforeToolHook>(invocation).await? {
        InterceptOutcome::ShortCircuit(output) => output,
        InterceptOutcome::Continue(invocation) => exec(invocation, ctx).await?,
    };
    match hooks
        .run::<AfterToolHook>(ToolResultContext {
            invocation: audit_invocation,
            output: raw,
        })
        .await?
    {
        InterceptOutcome::Continue(ctx) => Ok(ctx.output),
        InterceptOutcome::ShortCircuit(output) => Ok(output),
    }
}
