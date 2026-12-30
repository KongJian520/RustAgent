//! Lazy-loading MCP meta-tools (`mcp_list_tools` and `mcp_call`) exposed to
//! every session without bloating the base prompt with raw MCP tool schemas.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::tools::{Tool, ToolContext, ToolOutput, ToolSpec};

use super::manager::McpManager;

/// Built-in read-only meta-tool for discovering configured MCP servers and schemas.
pub const MCP_LIST_TOOLS_NAME: &str = "mcp_list_tools";
/// Built-in meta-tool for invoking a specific tool on an MCP server.
pub const MCP_CALL_TOOL_NAME: &str = "mcp_call";

/// Read-only discovery tool that lists enabled MCP servers and lazily loads
/// matching tool schemas from cache or live server `tools/list`.
pub struct McpListToolsTool {
    manager: Arc<McpManager>,
}

impl McpListToolsTool {
    /// Creates a new `mcp_list_tools` meta-tool backed by `manager`.
    #[must_use]
    pub const fn new(manager: Arc<McpManager>) -> Self {
        Self { manager }
    }
}

#[async_trait]
impl Tool for McpListToolsTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: MCP_LIST_TOOLS_NAME.to_owned(),
            description: "Discover configured MCP servers and lazily inspect their tool names and JSON input schemas before calling `mcp_call`. Call with no arguments to list servers, or pass `server_id` (and optional `query`) to inspect tools.".to_owned(),
            schema: json!({
                "type": "object",
                "properties": {
                    "server_id": {
                        "type": "string",
                        "description": "Optional MCP server id to inspect. When omitted, lists all enabled MCP servers."
                    },
                    "query": {
                        "type": "string",
                        "description": "Optional case-insensitive keyword filter matched against tool names and descriptions."
                    },
                    "refresh": {
                        "type": "boolean",
                        "description": "Force live `tools/list` refresh instead of reading the cached catalog."
                    }
                },
                "additionalProperties": false
            }),
        }
    }

    async fn call(&self, context: &ToolContext, arguments: Value) -> ToolOutput {
        let Some(map) = arguments.as_object() else {
            return ToolOutput::error("arguments must be a JSON object");
        };
        let server_id = map
            .get("server_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let query = map
            .get("query")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let refresh = map.get("refresh").and_then(Value::as_bool).unwrap_or(false);

        if let Some(id) = server_id {
            match self
                .manager
                .discover_tools(id, refresh, Some(&context.cancel))
                .await
            {
                Ok(tools) => {
                    let filtered: Vec<_> = tools
                        .into_iter()
                        .filter(|tool| {
                            query.as_deref().is_none_or(|q| {
                                tool.name.to_ascii_lowercase().contains(q)
                                    || tool.description.to_ascii_lowercase().contains(q)
                            })
                        })
                        .take(50)
                        .collect();
                    let payload = json!({
                        "server_id": id,
                        "tool_count": filtered.len(),
                        "tools": filtered,
                    });
                    ToolOutput::success(
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned()),
                    )
                }
                Err(error) => ToolOutput::error(error.to_string()),
            }
        } else {
            match self.manager.list_statuses().await {
                Ok(statuses) => {
                    let enabled: Vec<_> = statuses
                        .into_iter()
                        .filter(|s| s.config.enabled)
                        .map(|s| {
                            json!({
                                "server_id": s.config.id,
                                "description": s.config.description,
                                "connected": s.connected,
                                "cached_tool_count": s.cached_tools.len(),
                                "cached_tool_names": s.cached_tools.iter().take(20).map(|t| &t.name).collect::<Vec<_>>(),
                            })
                        })
                        .collect();
                    let payload = json!({ "servers": enabled });
                    ToolOutput::success(
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned()),
                    )
                }
                Err(error) => ToolOutput::error(error.to_string()),
            }
        }
    }
}

/// Invokes a discovered tool on an enabled MCP server.
///
/// `ReActExecutor` translates `mcp_call` authorization and audit names into
/// `mcp__<server_id>__<tool_name>` so permissions and audit entries are scoped
/// per MCP server and tool.
pub struct McpCallTool {
    manager: Arc<McpManager>,
}

impl McpCallTool {
    /// Creates a new `mcp_call` meta-tool backed by `manager`.
    #[must_use]
    pub const fn new(manager: Arc<McpManager>) -> Self {
        Self { manager }
    }
}

#[async_trait]
impl Tool for McpCallTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: MCP_CALL_TOOL_NAME.to_owned(),
            description: "Invoke a tool on a configured MCP server. Use `mcp_list_tools` first to discover `server_id`, `tool_name`, and its argument schema.".to_owned(),
            schema: json!({
                "type": "object",
                "properties": {
                    "server_id": {
                        "type": "string",
                        "description": "Target MCP server identifier."
                    },
                    "tool_name": {
                        "type": "string",
                        "description": "Tool name exposed by that MCP server."
                    },
                    "arguments": {
                        "type": "object",
                        "description": "JSON arguments object matching the tool's inputSchema."
                    }
                },
                "required": ["server_id", "tool_name"],
                "additionalProperties": false
            }),
        }
    }

    async fn call(&self, context: &ToolContext, arguments: Value) -> ToolOutput {
        let Some(map) = arguments.as_object() else {
            return ToolOutput::error("arguments must be a JSON object");
        };
        let Some(server_id) = map
            .get("server_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return ToolOutput::error("missing required argument `server_id`");
        };
        let Some(tool_name) = map
            .get("tool_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return ToolOutput::error("missing required argument `tool_name`");
        };
        let inner_args = map.get("arguments").cloned().unwrap_or_else(|| json!({}));

        match self
            .manager
            .call_tool(server_id, tool_name, inner_args, Some(&context.cancel))
            .await
        {
            Ok(output) if output.is_error => ToolOutput::error(output.content),
            Ok(output) => ToolOutput::success(output.content),
            Err(error) => ToolOutput::error(error.to_string()),
        }
    }
}
