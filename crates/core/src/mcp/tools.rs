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
            description: "Discover configured MCP servers and lazily inspect their tools before calling `mcp_call`. Call with no arguments to list servers, pass `server_id` (and optional `query`) to list compact tool summaries, or pass `server_id` + `tool_name` to fetch a tool's full JSON `input_schema`.".to_owned(),
            schema: json!({
                "type": "object",
                "properties": {
                    "server_id": {
                        "type": "string",
                        "description": "Optional MCP server id to inspect. When omitted, lists all enabled MCP servers."
                    },
                    "tool_name": {
                        "type": "string",
                        "description": "Optional exact tool name on `server_id` to inspect with its full `input_schema`."
                    },
                    "query": {
                        "type": "string",
                        "description": "Optional case-insensitive keyword filter matched against tool names and descriptions."
                    },
                    "include_schema": {
                        "type": "boolean",
                        "description": "Include full `input_schema` in list results (defaults to false; capped at 10 tools to save context)."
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
        let tool_name = map
            .get("tool_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let query = map
            .get("query")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let include_schema = map
            .get("include_schema")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let refresh = map.get("refresh").and_then(Value::as_bool).unwrap_or(false);

        if let Some(id) = server_id {
            match self
                .manager
                .discover_tools(id, refresh, Some(&context.cancel))
                .await
            {
                Ok(tools) => format_server_tools_output(
                    id,
                    tools,
                    tool_name,
                    query.as_deref(),
                    include_schema,
                ),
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

/// Formats `mcp_list_tools` results for a single server.
///
/// Omits heavy `input_schema` payloads by default so browsing large MCP servers
/// does not flood context; pass `tool_name` (or `include_schema = true`) to
/// inspect full schemas on demand.
fn format_server_tools_output(
    server_id: &str,
    tools: Vec<super::McpToolInfo>,
    tool_name: Option<&str>,
    query: Option<&str>,
    include_schema: bool,
) -> ToolOutput {
    if let Some(target) = tool_name {
        let found = tools.iter().find(|tool| tool.name == target).or_else(|| {
            tools
                .iter()
                .find(|tool| tool.name.eq_ignore_ascii_case(target))
        });
        return match found {
            Some(tool) => {
                let payload = json!({
                    "server_id": server_id,
                    "tool": tool,
                });
                ToolOutput::success(
                    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned()),
                )
            }
            None => ToolOutput::error(format!(
                "tool `{target}` not found on MCP server `{server_id}`"
            )),
        };
    }

    let total_tools = tools.len();
    let matched: Vec<_> = tools
        .into_iter()
        .filter(|tool| {
            query.is_none_or(|q| {
                tool.name.to_ascii_lowercase().contains(q)
                    || tool.description.to_ascii_lowercase().contains(q)
            })
        })
        .collect();
    let matched_count = matched.len();
    let limit = if include_schema { 10 } else { 80 };
    let items: Vec<Value> = matched
        .into_iter()
        .take(limit)
        .map(|tool| {
            if include_schema {
                json!(tool)
            } else {
                json!({
                    "name": tool.name,
                    "description": summarize_description(&tool.description),
                })
            }
        })
        .collect();
    let payload = json!({
        "server_id": server_id,
        "total_tools": total_tools,
        "matched_count": matched_count,
        "returned_count": items.len(),
        "schemas_included": include_schema,
        "hint": if include_schema {
            Value::Null
        } else {
            Value::String(
                "Call mcp_list_tools with `tool_name` to inspect full input_schema before calling `mcp_call`."
                    .to_owned(),
            )
        },
        "tools": items,
    });
    ToolOutput::success(serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned()))
}

/// Keeps list summaries compact so discovering large MCP servers does not flood context.
fn summarize_description(description: &str) -> String {
    const MAX_CHARS: usize = 140;
    let first_line = description.lines().next().unwrap_or("").trim();
    if first_line.chars().count() <= MAX_CHARS {
        first_line.to_owned()
    } else {
        let truncated: String = first_line.chars().take(MAX_CHARS).collect();
        format!("{truncated}…")
    }
}
