//! Model Context Protocol (MCP) lazy-loading client, configuration store,
//! disk-cached tool catalog, and meta-tools (`mcp_list_tools`, `mcp_call`).

mod client;
mod config;
mod manager;
mod tools;

pub use client::{McpCallOutput, McpToolInfo};
pub use config::{
    DEFAULT_CALL_TIMEOUT_MS, DEFAULT_STARTUP_TIMEOUT_MS, McpConfig, McpConfigStore, McpError,
    McpServerConfig, McpToolLoading, McpTransportConfig,
};
pub use manager::{McpManager, McpServerStatus, McpTestResult};
pub use tools::{MCP_CALL_TOOL_NAME, MCP_LIST_TOOLS_NAME, McpCallTool, McpListToolsTool};
