//! Tool contracts, workspace boundary view, streaming output sinks, and tool filtering.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use harness_kernel::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::error::ProtocolError;
use crate::id::{AgentId, SessionId, ToolCallId};

/// Side-effect classification guiding scheduler concurrency and policy evaluation.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolMutability {
    /// Pure read-only inspection (safe for parallel scheduling within a step).
    ReadOnly,
    /// Creates, edits, or deletes workspace files.
    MutatesWorkspace,
    /// Spawns local child processes or shell commands.
    ExecutesProcess,
    /// Performs outbound network requests.
    Network,
}

/// Scheduling hint for running multiple tool calls in a single agent step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConcurrencyClass {
    /// May execute concurrently alongside other parallel-safe tools.
    Parallel,
    /// Must execute serially with respect to other serial tools in the same workspace.
    Serial,
}

/// Static descriptor exposed to models, policy engines, and UI inspectors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// Unique tool name (e.g. `"fs_read"`, `"shell_exec"`).
    pub name: String,
    /// Natural-language description for model tool selection.
    pub description: String,
    /// JSON Schema describing the expected arguments object.
    pub input_schema: serde_json::Value,
    /// Side-effect classification.
    pub mutability: ToolMutability,
    /// Concurrency scheduling class.
    pub concurrency: ConcurrencyClass,
}

/// Runtime invocation payload routed through `BeforeToolHook` and executed by a [`Tool`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolInvocation {
    /// Unique call identifier.
    pub call_id: ToolCallId,
    /// Target tool name.
    pub tool: String,
    /// JSON arguments object.
    pub arguments: serde_json::Value,
    /// Calling session identifier.
    pub session_id: SessionId,
    /// Calling agent identifier.
    pub agent_id: AgentId,
    /// Side-effect classification copied from the resolved [`ToolSpec`].
    pub mutability: ToolMutability,
}

/// Stream source for incremental tool output chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputStream {
    /// Standard output stream.
    Stdout,
    /// Standard error stream.
    Stderr,
    /// Structured status progress update.
    Status,
}

/// Terminal outcome status for a tool execution.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    /// Completed successfully.
    Success,
    /// Completed with a recoverable tool-level error returned to the model.
    Error,
    /// Blocked by the policy engine.
    Denied,
    /// Cancelled before completion.
    Cancelled,
}

/// Final result returned by a [`Tool`] back into the agent loop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    /// Execution outcome status.
    pub status: ToolStatus,
    /// Inline text returned to the model (truncated if oversized).
    pub content: String,
    /// Optional path to a spilled artifact file when output exceeded inline budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<PathBuf>,
}

impl ToolOutput {
    /// Constructs a successful inline tool output.
    #[must_use]
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Success,
            content: content.into(),
            artifact_path: None,
        }
    }

    /// Constructs a recoverable error output returned to the model.
    #[must_use]
    pub fn error(content: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Error,
            content: content.into(),
            artifact_path: None,
        }
    }

    /// Constructs a policy-denied output.
    #[must_use]
    pub fn denied(reason: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Denied,
            content: reason.into(),
            artifact_path: None,
        }
    }
}

/// Callback sink allowing tools to emit incremental streaming output chunks.
pub trait OutputSink: Send + Sync + 'static {
    /// Emits a chunk of incremental output.
    fn emit(&self, stream: OutputStream, chunk: String) -> BoxFuture<'_, ()>;
}

/// Access mode enforced by a [`WorkspaceView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceAccess {
    /// Read and write operations permitted within root bounds.
    ReadWrite,
    /// Only read operations permitted.
    ReadOnly,
}

/// Scoped filesystem boundary passed into local tools and overridden per subagent.
pub trait WorkspaceView: Send + Sync + 'static {
    /// Canonical root directory of this workspace view.
    fn root(&self) -> &Path;

    /// Access mode permitted on this workspace.
    fn access(&self) -> WorkspaceAccess;

    /// Resolves a relative or absolute candidate path and ensures it stays inside [`Self::root`].
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::WorkspaceBoundary`] if the resolved path escapes the root.
    fn resolve_path(&self, candidate: &Path) -> Result<PathBuf, ProtocolError>;
}

/// Collapses `.` and `..` path components lexically without touching the filesystem.
#[must_use]
pub fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Resolves `candidate` against `root` lexically and ensures the result stays within `root`.
///
/// # Errors
///
/// Returns [`ProtocolError::WorkspaceBoundary`] if the normalized path escapes `root`.
pub fn resolve_lexical_in_root(root: &Path, candidate: &Path) -> Result<PathBuf, ProtocolError> {
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    let normalized = normalize_lexically(&joined);
    if normalized.starts_with(root) {
        Ok(normalized)
    } else {
        Err(ProtocolError::WorkspaceBoundary {
            path: candidate.display().to_string(),
        })
    }
}

/// Execution context supplied to [`Tool::execute`].
#[derive(Clone)]
pub struct ToolExecContext {
    /// Owning session identifier.
    pub session_id: SessionId,
    /// Owning agent identifier.
    pub agent_id: AgentId,
    /// Scoped workspace view enforcing directory and write boundaries.
    pub workspace: Arc<dyn WorkspaceView>,
    /// Cancellation token bound to the calling scope.
    pub cancel: CancellationToken,
    /// Optional live output sink for streaming chunks to the event bus / Web UI.
    pub output_sink: Option<Arc<dyn OutputSink>>,
}

impl std::fmt::Debug for ToolExecContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolExecContext")
            .field("session_id", &self.session_id)
            .field("agent_id", &self.agent_id)
            .field("workspace_root", &self.workspace.root())
            .field("workspace_access", &self.workspace.access())
            .finish_non_exhaustive()
    }
}

/// Object-safe tool contract implemented by local and domain-specific tools.
pub trait Tool: Send + Sync + 'static {
    /// Returns the static descriptor for this tool.
    fn spec(&self) -> ToolSpec;

    /// Executes the tool with validated arguments and scoped context.
    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>>;
}

/// Declarative filter used to attenuate tool visibility when spawning subagents.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolFilter {
    /// When non-empty, only tools whose names appear in this set are visible.
    #[serde(default)]
    pub allow_names: BTreeSet<String>,
    /// Tools whose names appear in this set are always hidden.
    #[serde(default)]
    pub deny_names: BTreeSet<String>,
    /// When non-empty, only tools whose mutability appears in this set are visible.
    #[serde(default)]
    pub allow_mutability: BTreeSet<ToolMutability>,
}

impl ToolFilter {
    /// Returns a filter that permits only [`ToolMutability::ReadOnly`] tools.
    #[must_use]
    pub fn read_only() -> Self {
        let mut allow_mutability = BTreeSet::new();
        allow_mutability.insert(ToolMutability::ReadOnly);
        Self {
            allow_names: BTreeSet::new(),
            deny_names: BTreeSet::new(),
            allow_mutability,
        }
    }

    /// Evaluates whether a tool described by `spec` passes this filter.
    #[must_use]
    pub fn allows(&self, spec: &ToolSpec) -> bool {
        if self.deny_names.contains(&spec.name) {
            return false;
        }
        if !self.allow_names.is_empty() && !self.allow_names.contains(&spec.name) {
            return false;
        }
        if !self.allow_mutability.is_empty() && !self.allow_mutability.contains(&spec.mutability) {
            return false;
        }
        true
    }
}

/// Registry holding available tools for a scope, supporting filtered child views.
pub trait ToolRegistry: Send + Sync + 'static {
    /// Lists all visible tool specifications in deterministic order.
    fn specs(&self) -> Vec<ToolSpec>;

    /// Looks up a visible tool by name.
    fn get(&self, name: &str) -> Option<Arc<dyn Tool>>;

    /// Registers a tool dynamically, returning a cleanup closure or error if duplicated.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Tool`] if a tool with the same name is already registered.
    fn register(&self, tool: Arc<dyn Tool>) -> Result<(), ProtocolError>;

    /// Removes a tool by name, returning `true` if it was present.
    fn unregister(&self, name: &str) -> bool;

    /// Returns a read-through attenuated view applying `filter` (used for subagent scopes).
    fn filtered(&self, filter: ToolFilter) -> Arc<dyn ToolRegistry>;
    /// Creates a per-scope overlay for lazy-tool visibility when supported.
    ///
    /// The returned registry shares the underlying catalog/tools but keeps `tool_load` /
    /// `tool_unload` state local to the returned view.
    fn scoped_view(&self) -> Option<Arc<dyn ToolRegistry>> {
        None
    }
}
