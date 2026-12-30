//! Official `rmcp` SDK client wrapper supporting both `stdio` child processes
//! (`TokioChildProcess`) and `Streamable HTTP` endpoints (`StreamableHttpClientTransport`).

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::{CallToolRequestParams, CallToolResult};
use rmcp::service::{RoleClient, RunningService, ServiceExt as _};
use rmcp::transport::child_process::{ConfigureCommandExt as _, TokioChildProcess};
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use crate::{CredentialId, CredentialStore, ExposeSecret as _};

use super::config::{McpError, McpServerConfig, McpTransportConfig};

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

/// Active `rmcp` client connection to one MCP server.
pub(super) struct McpClient {
    service: AsyncMutex<Option<RunningService<RoleClient, ()>>>,
    call_timeout: Duration,
}

impl McpClient {
    /// Connects to an MCP server via `rmcp` and completes the MCP `initialize` handshake.
    pub(super) async fn connect(
        config: &McpServerConfig,
        credentials: Option<&Arc<dyn CredentialStore>>,
    ) -> Result<Self, McpError> {
        let startup_timeout = Duration::from_millis(config.startup_timeout_ms);
        let call_timeout = Duration::from_millis(config.call_timeout_ms);

        let service = match &config.transport {
            McpTransportConfig::Stdio {
                command,
                args,
                cwd,
                env,
            } => {
                let args = args.clone();
                let cwd = cwd.clone();
                let env = env.clone();
                let transport =
                    TokioChildProcess::new(Command::new(command).configure(move |cmd| {
                        cmd.args(&args).stderr(Stdio::null());
                        if let Some(dir) = &cwd {
                            cmd.current_dir(dir);
                        }
                        for (k, v) in &env {
                            cmd.env(k, v);
                        }
                    }))
                    .map_err(|error| {
                        McpError::Transport(format!(
                            "failed to spawn MCP command `{command}`: {error}"
                        ))
                    })?;

                tokio::time::timeout(startup_timeout, ().serve(transport))
                    .await
                    .map_err(|_| {
                        McpError::Transport(format!(
                            "MCP stdio handshake timed out after {}ms",
                            startup_timeout.as_millis()
                        ))
                    })?
                    .map_err(|error| {
                        McpError::Transport(format!("MCP stdio handshake failed: {error}"))
                    })?
            }
            McpTransportConfig::Http {
                url,
                credential_id,
                headers,
            } => {
                let mut http_cfg = StreamableHttpClientTransportConfig::with_uri(url.as_str());
                if let Some(token) = resolve_bearer(credential_id.as_deref(), credentials).await? {
                    http_cfg = http_cfg.auth_header(token);
                }
                if !headers.is_empty() {
                    let mut custom = HashMap::with_capacity(headers.len());
                    for (k, v) in headers {
                        let name = HeaderName::from_bytes(k.as_bytes()).map_err(|error| {
                            McpError::InvalidConfig(format!("invalid HTTP header `{k}`: {error}"))
                        })?;
                        let val = HeaderValue::from_str(v).map_err(|error| {
                            McpError::InvalidConfig(format!(
                                "invalid HTTP header value for `{k}`: {error}"
                            ))
                        })?;
                        custom.insert(name, val);
                    }
                    http_cfg = http_cfg.custom_headers(custom);
                }
                let http_client = reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|error| {
                        McpError::Transport(format!("failed to build MCP HTTP client: {error}"))
                    })?;
                let transport = StreamableHttpClientTransport::with_client(http_client, http_cfg);

                tokio::time::timeout(startup_timeout, ().serve(transport))
                    .await
                    .map_err(|_| {
                        McpError::Transport(format!(
                            "MCP HTTP handshake timed out after {}ms",
                            startup_timeout.as_millis()
                        ))
                    })?
                    .map_err(|error| {
                        McpError::Transport(format!("MCP HTTP handshake failed: {error}"))
                    })?
            }
        };

        Ok(Self {
            service: AsyncMutex::new(Some(service)),
            call_timeout,
        })
    }

    /// Lists all tools advertised by the server (handling pagination via `rmcp`).
    pub(super) async fn list_tools(
        &self,
        cancel: Option<&CancellationToken>,
    ) -> Result<Vec<McpToolInfo>, McpError> {
        let peer = self.peer().await?;
        let tools = self
            .run_with_timeout_and_cancel("tools/list", peer.list_all_tools(), cancel)
            .await?;

        Ok(tools
            .into_iter()
            .map(|tool| McpToolInfo {
                name: tool.name.into_owned(),
                description: tool
                    .description
                    .map_or_default(std::borrow::Cow::into_owned),
                input_schema: Value::Object((*tool.input_schema).clone()),
            })
            .collect())
    }

    /// Invokes one tool on the MCP server.
    pub(super) async fn call_tool(
        &self,
        tool_name: &str,
        arguments: Value,
        cancel: Option<&CancellationToken>,
    ) -> Result<McpCallOutput, McpError> {
        let peer = self.peer().await?;
        let mut params = CallToolRequestParams::new(tool_name.to_owned());
        if let Value::Object(map) = arguments {
            params = params.with_arguments(map);
        }
        let result = self
            .run_with_timeout_and_cancel("tools/call", peer.call_tool(params), cancel)
            .await?;
        Ok(format_call_result(&result))
    }

    /// Gracefully closes the `rmcp` service and terminates any child process.
    pub(super) async fn shutdown(&self) {
        let service = self.service.lock().await.take();
        if let Some(running) = service {
            let _ = running.cancel().await;
        }
    }

    async fn peer(&self) -> Result<rmcp::service::Peer<RoleClient>, McpError> {
        let guard = self.service.lock().await;
        guard
            .as_ref()
            .map(|running| running.peer().clone())
            .ok_or_else(|| McpError::Transport("MCP client is shut down".to_owned()))
    }

    async fn run_with_timeout_and_cancel<T, E, F>(
        &self,
        method: &str,
        fut: F,
        cancel: Option<&CancellationToken>,
    ) -> Result<T, McpError>
    where
        F: std::future::Future<Output = Result<T, E>>,
        E: std::fmt::Display,
    {
        let timeout = self.call_timeout;
        let res = if let Some(token) = cancel {
            tokio::select! {
                biased;
                () = token.cancelled() => {
                    return Err(McpError::Transport("MCP request cancelled".to_owned()));
                }
                () = tokio::time::sleep(timeout) => {
                    return Err(McpError::Transport(format!(
                        "MCP `{method}` timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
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
        res.map_err(|error| McpError::Transport(format!("MCP `{method}` failed: {error}")))
    }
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

fn format_call_result(result: &CallToolResult) -> McpCallOutput {
    let is_error = result.is_error.unwrap_or(false);
    let mut parts = Vec::new();
    for item in &result.content {
        if let Some(text) = item.as_text() {
            parts.push(text.text.clone());
        } else if let Ok(raw) = serde_json::to_string(item) {
            parts.push(raw);
        }
    }
    if parts.is_empty()
        && let Some(structured) = &result.structured_content
        && let Ok(raw) = serde_json::to_string_pretty(structured)
    {
        parts.push(raw);
    }
    let mut content = parts.join("\n");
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
