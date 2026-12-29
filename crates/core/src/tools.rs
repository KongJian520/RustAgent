//! Tool contracts, registry, and built-in tool implementations.

use async_trait::async_trait;
use serde_json::Value;

use std::path::PathBuf;

/// Per-turn execution context shared by every tool call.
///
/// Tools resolve relative paths and enforce containment against
/// [`Self::workspace_root`], which lets each turn target a different
/// workspace without rebuilding the tool registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolContext {
    /// Workspace directory that bounds file tool access for this turn.
    pub workspace_root: PathBuf,
}

impl ToolContext {
    /// Creates a tool context rooted at the supplied workspace directory.
    #[must_use]
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: workspace_root.into(),
        }
    }
}

/// Provider-neutral description of a tool exposed to a model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    /// Tool name.
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// JSON Schema for tool arguments.
    pub schema: Value,
}

/// Outcome status of a tool execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    /// The tool completed normally.
    Success,
    /// The tool failed in a way that can be reported back to the model.
    Error,
}

/// Result returned from a tool to the model loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    /// Whether the tool succeeded or failed.
    pub status: ToolStatus,
    /// Text content sent back to the model as the tool result.
    pub content: String,
}

impl ToolOutput {
    /// Creates a successful tool output.
    #[must_use]
    pub fn success(content: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Success,
            content: content.into(),
        }
    }

    /// Creates an error output that is still returned to the model.
    #[must_use]
    pub fn error(content: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Error,
            content: content.into(),
        }
    }
}

/// A tool that can be advertised to and invoked by the model.
#[async_trait]
pub trait Tool: Send + Sync {
    /// Returns the model-facing tool specification.
    fn spec(&self) -> ToolSpec;

    /// Executes the tool with per-turn context and JSON arguments supplied by
    /// the model.
    async fn call(&self, context: &ToolContext, arguments: Value) -> ToolOutput;
}

mod current_time;
mod edit;
mod read;
mod registry;
mod schema;
mod shared;
mod write;

pub use current_time::CurrentTimeTool;
pub use edit::EditFileTool;
pub use read::{READ_LIMIT, READ_MAX_BYTES, READ_MAX_LINE_LENGTH, ReadFileTool};
pub use registry::ToolRegistry;
pub use write::WriteFileTool;
