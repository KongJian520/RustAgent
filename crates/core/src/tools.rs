//! Tool contracts, registry, and built-in tool implementations.

use std::fmt::Debug;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::agent::subagent::{SubagentRequest, SubagentResult};
use crate::agent::todo::{TodoApplyOutcome, TodoConfig, TodoItem, TodoList};
use crate::model::ImagePart;

/// In-process delegation runner used by [`SubagentTool`] to execute an isolated
/// child agent while honoring concurrency caps and cascading cancellation.
#[async_trait]
pub trait SubagentRunner: Send + Sync + Debug {
    /// Executes `request` under the supplied cancellation token.
    async fn run(
        &self,
        request: SubagentRequest,
        cancel: CancellationToken,
    ) -> Result<SubagentResult, String>;
}

/// Session-backed persistence sink used by [`TodoWriteTool`] and
/// [`ReActExecutor`](crate::ReActExecutor) to read, validate, commit, and
/// broadcast todo list updates atomically.
#[async_trait]
pub trait TodoSink: Send + Sync + Debug {
    /// Active turn identifier owning this execution.
    fn turn_id(&self) -> &str;

    /// Configuration controlling validation, reminders, and auto-continuation.
    fn config(&self) -> &TodoConfig;

    /// Reads the authoritative latest todo list from durable storage.
    async fn current_todos(&self) -> Option<TodoList>;

    /// Validates and persists `items`, binding them to the active turn.
    async fn update_todos(
        &self,
        items: Vec<TodoItem>,
        expected_revision: Option<u64>,
    ) -> Result<TodoApplyOutcome, String>;
}

/// Per-turn execution context shared by every tool call.
///
/// Tools resolve relative paths against [`Self::workspace_root`] and enforce
/// containment against [`Self::allowed_roots`]. When [`Self::allowed_roots`] is
/// empty, all file access is denied (deny-by-default). Long-running tools
/// should observe [`Self::cancel`] for cooperative cancellation.
#[derive(Debug, Clone)]
pub struct ToolContext {
    /// Primary workspace directory used to resolve relative paths.
    pub workspace_root: PathBuf,
    /// Effective allowlist of directories that file tools may access.
    pub allowed_roots: Vec<PathBuf>,
    /// Cooperative cancellation token for the active turn.
    pub cancel: CancellationToken,
    /// Optional session todo persistence sink for `todo_write`.
    pub todo_sink: Option<Arc<dyn TodoSink>>,
    /// Optional subagent delegation runner for `subagent`.
    pub subagent_runner: Option<Arc<dyn SubagentRunner>>,
}

impl PartialEq for ToolContext {
    fn eq(&self, other: &Self) -> bool {
        self.workspace_root == other.workspace_root && self.allowed_roots == other.allowed_roots
    }
}

impl Eq for ToolContext {}

impl ToolContext {
    /// Creates a tool context rooted at the supplied workspace directory,
    /// allowing access only within that directory.
    #[must_use]
    pub fn new(workspace_root: impl Into<PathBuf>) -> Self {
        let root = workspace_root.into();
        let allowed_roots = if root.as_os_str().is_empty() {
            Vec::new()
        } else {
            vec![root.clone()]
        };
        Self {
            workspace_root: root,
            allowed_roots,
            cancel: CancellationToken::new(),
            todo_sink: None,
            subagent_runner: None,
        }
    }

    /// Creates a tool context with an empty allowlist that denies all file access.
    #[must_use]
    pub fn deny_all() -> Self {
        Self {
            workspace_root: PathBuf::new(),
            allowed_roots: Vec::new(),
            cancel: CancellationToken::new(),
            todo_sink: None,
            subagent_runner: None,
        }
    }

    /// Creates a tool context with a primary workspace root (for relative path
    /// resolution) and an explicit effective allowlist of accessible directories.
    #[must_use]
    pub fn with_allowed_roots(
        workspace_root: impl Into<PathBuf>,
        allowed_roots: Vec<PathBuf>,
    ) -> Self {
        Self {
            workspace_root: workspace_root.into(),
            allowed_roots,
            cancel: CancellationToken::new(),
            todo_sink: None,
            subagent_runner: None,
        }
    }

    /// Attaches a cooperative cancellation token to this tool context.
    #[must_use]
    pub fn with_cancel(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }

    /// Attaches a session todo persistence sink to this tool context.
    #[must_use]
    pub fn with_todo_sink(mut self, sink: Arc<dyn TodoSink>) -> Self {
        self.todo_sink = Some(sink);
        self
    }

    /// Attaches a subagent delegation runner to this tool context.
    #[must_use]
    pub fn with_subagent_runner(mut self, runner: Arc<dyn SubagentRunner>) -> Self {
        self.subagent_runner = Some(runner);
        self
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
    /// Optional inline images returned by the tool (for example `read_image`).
    pub images: Vec<ImagePart>,
}

impl ToolOutput {
    /// Creates a successful tool output.
    #[must_use]
    pub fn success(content: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Success,
            content: content.into(),
            images: Vec::new(),
        }
    }

    /// Creates a successful tool output carrying inline images for multimodal models.
    #[must_use]
    pub fn success_with_images(content: impl Into<String>, images: Vec<ImagePart>) -> Self {
        Self {
            status: ToolStatus::Success,
            content: content.into(),
            images,
        }
    }

    /// Creates an error output that is still returned to the model.
    #[must_use]
    pub fn error(content: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Error,
            content: content.into(),
            images: Vec::new(),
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
mod exec;
mod glob;
mod grep;
mod read;
mod read_image;
mod registry;
mod schema;
mod shared;
mod subagent;
mod todo_write;
mod write;

pub use current_time::CurrentTimeTool;
pub use edit::EditFileTool;
pub use exec::ExecTool;
pub use glob::GlobTool;
pub use grep::GrepTool;
pub use read::{READ_LIMIT, READ_MAX_BYTES, READ_MAX_LINE_LENGTH, ReadFileTool};
pub use read_image::ReadImageTool;
pub use registry::ToolRegistry;
pub use subagent::{SUBAGENT_TOOL_NAME, SubagentTool};
pub use todo_write::{TODO_WRITE_TOOL_NAME, TodoWriteTool};
pub use write::WriteFileTool;
