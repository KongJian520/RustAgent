//! Lightweight MCP JSON-RPC 2.0 client supporting both `stdio` child
//! processes and `Streamable HTTP` endpoints (with JSON & SSE responses).

use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use crate::{CredentialId, CredentialStore, ExposeSecret as _};

use super::config::{McpError, McpServerConfig, McpTransportConfig};

const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const MAX_MCP_RESULT_BYTES: usize = 256 * 1024;

/// Discovered tool descriptor returned by an MCP server's `tools/list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct McpToolInfo {
    /// Raw tool name advertised by the MCP server.
    pub name: String,
    /// Optional human-readable description.
    #[serde(default)]
    pub description: String,
    /// JSON Schema for tool arguments.
    #[serde(default = "default_input_schema", rename = "inputSchema")]
    #[ts(type = "unknown")]
    pub input_schema: Value,
}

fn default_input_schema() -> Value {
    json!({"type": "object", "properties": {}})
}

/// Outcome of a single MCP `tools/call` invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpCallOutput {
    /// Formatted text output extracted from MCP content blocks.
    pub content: String,
    /// Whether the MCP server reported `isError: true`.
    pub is_error: bool,
}

/// Active connection to one MCP server.
pub(super) struct McpClient {
    transport: ClientTransport,
    next_id: AtomicU64,
    call_timeout: Duration,
}

type PendingRequests = Arc<Mutex<BTreeMap<u64, oneshot::Sender<Result<Value, McpError>>>>>;

enum ClientTransport {
    Stdio(Box<StdioTransport>),
    Http(HttpTransport),
}

struct StdioTransport {
    stdin: AsyncMutex<ChildStdin>,
    pending: PendingRequests,
    child: AsyncMutex<Child>,
    reader_task: tokio::task::JoinHandle<()>,
}

struct HttpTransport {
    client: reqwest::Client,
    url: String,
    headers: BTreeMap<String, String>,
    bearer_token: Option<String>,
    session_id: AsyncMutex<Option<String>>,
}

impl McpClient {
    /// Connects to an MCP server and completes the `initialize` handshake.
    pub(super) async fn connect(
        config: &McpServerConfig,
        credentials: Option<&Arc<dyn CredentialStore>>,
    ) -> Result<Self, McpError> {
        let startup_timeout = Duration::from_millis(config.startup_timeout_ms);
        let call_timeout = Duration::from_millis(config.call_timeout_ms);

        let transport = match &config.transport {
            McpTransportConfig::Stdio {
                command,
                args,
                cwd,
                env,
            } => ClientTransport::Stdio(Box::new(spawn_stdio(command, args, cwd.as_deref(), env)?)),
            McpTransportConfig::Http {
                url,
                credential_id,
                headers,
            } => {
                let bearer_token = resolve_bearer(credential_id.as_deref(), credentials).await?;
                let client = reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|error| {
                        McpError::Transport(format!("failed to build HTTP client: {error}"))
                    })?;
                ClientTransport::Http(HttpTransport {
                    client,
                    url: url.clone(),
                    headers: headers.clone(),
                    bearer_token,
                    session_id: AsyncMutex::new(None),
                })
            }
        };

        let mcp = Self {
            transport,
            next_id: AtomicU64::new(1),
            call_timeout,
        };

        let init_params = json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": "rust-agent-harness",
                "version": env!("CARGO_PKG_VERSION"),
            }
        });
        mcp.request_with_timeout("initialize", init_params, startup_timeout, None)
            .await?;
        let _ = mcp.notify("notifications/initialized", json!({})).await;
        Ok(mcp)
    }

    /// Lists all tools advertised by the server (following pagination cursors).
    pub(super) async fn list_tools(
        &self,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<McpToolInfo>, McpError> {
        let mut all_tools = Vec::new();
        let mut cursor: Option<String> = None;

        for _ in 0..32 {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let result = self
                .request_with_timeout("tools/list", params, self.call_timeout, cancel)
                .await?;
            let tools_val = result.get("tools").cloned().unwrap_or_else(|| json!([]));
            let page: Vec<McpToolInfo> = serde_json::from_value(tools_val).map_err(|error| {
                McpError::Transport(format!("invalid MCP tools/list response: {error}"))
            })?;
            all_tools.extend(page);

            cursor = result
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        Ok(all_tools)
    }

    /// Invokes one tool on the MCP server.
    pub(super) async fn call_tool(
        &self,
        tool_name: &str,
        arguments: Value,
        cancel: Option<&CancellationToken>,
    ) -> Result<McpCallOutput, McpError> {
        let params = json!({
            "name": tool_name,
            "arguments": arguments,
        });
        let result = self
            .request_with_timeout("tools/call", params, self.call_timeout, cancel)
            .await?;
        Ok(parse_call_result(&result))
    }

    /// Gracefully terminates any underlying child process.
    pub(super) async fn shutdown(&self) {
        if let ClientTransport::Stdio(stdio) = &self.transport {
            stdio.reader_task.abort();
            let mut child = stdio.child.lock().await;
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), McpError> {
        let body = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        match &self.transport {
            ClientTransport::Stdio(transport) => {
                let mut line = serde_json::to_string(&body).map_err(|error| {
                    McpError::Transport(format!("failed to serialize notification: {error}"))
                })?;
                line.push('\n');
                let mut stdin = transport.stdin.lock().await;
                stdin.write_all(line.as_bytes()).await.map_err(|error| {
                    McpError::Transport(format!("failed to write to MCP stdin: {error}"))
                })?;
                stdin.flush().await.map_err(|error| {
                    McpError::Transport(format!("failed to flush MCP stdin: {error}"))
                })?;
                Ok(())
            }
            ClientTransport::Http(http) => {
                let _ = send_http_jsonrpc(http, &body, Duration::from_secs(10)).await;
                Ok(())
            }
        }
    }

    async fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value, McpError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });

        let fut = async {
            match &self.transport {
                ClientTransport::Stdio(stdio) => send_stdio_request(stdio, id, &body).await,
                ClientTransport::Http(http) => send_http_jsonrpc(http, &body, timeout).await,
            }
        };

        let result = if let Some(token) = cancel {
            tokio::select! {
                biased;
                () = token.cancelled() => return Err(McpError::Transport("MCP request cancelled".to_owned())),
                () = tokio::time::sleep(timeout) => return Err(McpError::Transport(format!("MCP `{method}` timed out after {}ms", timeout.as_millis()))),
                res = fut => res,
            }
        } else {
            tokio::time::timeout(timeout, fut).await.map_err(|_| {
                McpError::Transport(format!(
                    "MCP `{method}` timed out after {}ms",
                    timeout.as_millis()
                ))
            })?
        };

        if let ClientTransport::Stdio(stdio) = &self.transport
            && result.is_err()
        {
            let mut pending = stdio
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            pending.remove(&id);
        }
        result
    }
}

fn spawn_stdio(
    command: &str,
    args: &[String],
    cwd: Option<&str>,
    env: &BTreeMap<String, String>,
) -> Result<StdioTransport, McpError> {
    let mut cmd = Command::new(command);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|error| {
        McpError::Transport(format!("failed to spawn MCP command `{command}`: {error}"))
    })?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| McpError::Transport("MCP child stdin unavailable".to_owned()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| McpError::Transport("MCP child stdout unavailable".to_owned()))?;

    let pending: PendingRequests = Arc::new(Mutex::new(BTreeMap::new()));
    let pending_reader = Arc::clone(&pending);

    let reader_task = tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let Some(id) = msg.get("id").and_then(Value::as_u64) else {
                continue;
            };
            let reply = extract_jsonrpc_result(&msg);
            let tx = {
                let mut guard = pending_reader
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.remove(&id)
            };
            if let Some(tx) = tx {
                let _ = tx.send(reply);
            }
        }
        // Fail any remaining waiters if stdout closed.
        let waiters: Vec<_> = {
            let mut guard = pending_reader
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *guard).into_values().collect()
        };
        for tx in waiters {
            let _ = tx.send(Err(McpError::Transport(
                "MCP server process closed stdout".to_owned(),
            )));
        }
    });

    Ok(StdioTransport {
        stdin: AsyncMutex::new(stdin),
        pending,
        child: AsyncMutex::new(child),
        reader_task,
    })
}

async fn send_stdio_request(
    transport: &StdioTransport,
    id: u64,
    body: &Value,
) -> Result<Value, McpError> {
    let (tx, rx) = oneshot::channel();
    {
        let mut guard = transport
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.insert(id, tx);
    }
    let mut line = serde_json::to_string(body)
        .map_err(|error| McpError::Transport(format!("failed to serialize request: {error}")))?;
    line.push('\n');
    {
        let mut stdin = transport.stdin.lock().await;
        if let Err(error) = stdin.write_all(line.as_bytes()).await {
            let mut guard = transport
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.remove(&id);
            return Err(McpError::Transport(format!(
                "failed to write to MCP stdin: {error}"
            )));
        }
        if let Err(error) = stdin.flush().await {
            let mut guard = transport
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.remove(&id);
            return Err(McpError::Transport(format!(
                "failed to flush MCP stdin: {error}"
            )));
        }
    }
    rx.await
        .map_err(|_| McpError::Transport("MCP server connection dropped".to_owned()))?
}

async fn send_http_jsonrpc(
    http: &HttpTransport,
    body: &Value,
    timeout: Duration,
) -> Result<Value, McpError> {
    let mut req = http
        .client
        .post(&http.url)
        .timeout(timeout)
        .header("Accept", "application/json, text/event-stream")
        .header("Content-Type", "application/json");
    if let Some(token) = &http.bearer_token {
        req = req.header("Authorization", format!("Bearer {token}"));
    }
    for (k, v) in &http.headers {
        req = req.header(k.as_str(), v.as_str());
    }
    if let Some(sid) = http.session_id.lock().await.as_deref() {
        req = req.header("Mcp-Session-Id", sid);
    }

    let response = req
        .json(body)
        .send()
        .await
        .map_err(|error| McpError::Transport(format!("MCP HTTP request failed: {error}")))?;

    if let Some(sid) = response
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned)
    {
        *http.session_id.lock().await = Some(sid);
    }

    let status = response.status();
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let text = response.text().await.map_err(|error| {
        McpError::Transport(format!("failed to read MCP HTTP response: {error}"))
    })?;

    if !status.is_success() {
        return Err(McpError::Transport(format!(
            "MCP HTTP error {status}: {}",
            text.chars().take(300).collect::<String>()
        )));
    }
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    if content_type.contains("text/event-stream") {
        let mut last_msg: Option<Value> = None;
        for line in text.lines() {
            if let Some(data) = line.strip_prefix("data:")
                && let Ok(parsed) = serde_json::from_str::<Value>(data.trim())
                && (parsed.get("result").is_some() || parsed.get("error").is_some())
            {
                last_msg = Some(parsed);
            }
        }
        let msg = last_msg.ok_or_else(|| {
            McpError::Transport("MCP SSE response contained no JSON-RPC result".to_owned())
        })?;
        return extract_jsonrpc_result(&msg);
    }

    let msg: Value = serde_json::from_str(&text)
        .map_err(|error| McpError::Transport(format!("invalid MCP JSON response: {error}")))?;
    extract_jsonrpc_result(&msg)
}

async fn resolve_bearer(
    credential_id: Option<&str>,
    credentials: Option<&Arc<dyn CredentialStore>>,
) -> Result<Option<String>, McpError> {
    let Some(id_raw) = credential_id else {
        return Ok(None);
    };
    let Some(store) = credentials else {
        return Ok(None);
    };
    let id = CredentialId::new(id_raw.to_owned())
        .map_err(|error| McpError::InvalidConfig(format!("invalid credential_id: {error}")))?;
    let secret = store.resolve(&id).await.map_err(|error| {
        McpError::Transport(format!("failed to resolve MCP credential: {error}"))
    })?;
    Ok(secret.map(|s| s.expose_secret().to_owned()))
}

fn extract_jsonrpc_result(msg: &Value) -> Result<Value, McpError> {
    if let Some(err) = msg.get("error") {
        let code = err.get("code").and_then(Value::as_i64).unwrap_or(-1);
        let message = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("unknown MCP error");
        return Err(McpError::Transport(format!(
            "MCP JSON-RPC error ({code}): {message}"
        )));
    }
    Ok(msg.get("result").cloned().unwrap_or(Value::Null))
}

fn parse_call_result(result: &Value) -> McpCallOutput {
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut parts = Vec::new();
    if let Some(items) = result.get("content").and_then(Value::as_array) {
        for item in items {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                parts.push(text.to_owned());
            } else if let Ok(raw) = serde_json::to_string(item) {
                parts.push(raw);
            }
        }
    }
    if parts.is_empty()
        && let Some(structured) = result.get("structuredContent")
        && let Ok(raw) = serde_json::to_string_pretty(structured)
    {
        parts.push(raw);
    }
    let mut content = if parts.is_empty() {
        serde_json::to_string(result).unwrap_or_default()
    } else {
        parts.join("\n")
    };
    if content.len() > MAX_MCP_RESULT_BYTES {
        let mut end = MAX_MCP_RESULT_BYTES;
        while !content.is_char_boundary(end) && end > 0 {
            end -= 1;
        }
        content.truncate(end);
        content.push_str("\n\n[MCP tool output truncated at 256 KiB]");
    }
    McpCallOutput { content, is_error }
}
