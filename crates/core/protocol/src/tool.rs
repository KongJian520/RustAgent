//! Tool contracts, workspace boundary view, streaming output sinks, effect classification,
//! and immutable tool capability filtering.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use harness_kernel::{BoxFuture, InterceptorRegistry};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::error::ProtocolError;
use crate::id::{AgentId, GoalId, SessionId, ToolCallId};
use crate::sha256::{canonical_json_string, domain_separated_sha256_hex};
use crate::storage::StateStore;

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

/// Effect durability/replay classification used by the side-effect journal.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectClass {
    /// No external side effects; never journaled.
    Pure,
    /// Safe to replay without duplicate external harm; not journaled by default.
    Idempotent,
    /// Non-idempotent side effect; must be journaled with a stable idempotency key.
    SideEffecting,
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

/// Computes the default domain-separated SHA-256 idempotency key for a `SideEffecting` tool
/// invocation from `(session_id, tool_name, canonical_args)`.
///
/// Intentionally excludes `ToolCallId`, turn id, attempt count, and timestamps so reconnects
/// or retries of the same logical call map to the same key.
#[must_use]
pub fn default_side_effect_idempotency_key(inv: &ToolInvocation) -> String {
    let session = inv.session_id.to_string();
    let canonical_args = canonical_json_string(&inv.arguments);
    domain_separated_sha256_hex(
        "harness.effect.v1",
        &[
            session.as_bytes(),
            inv.tool.as_bytes(),
            canonical_args.as_bytes(),
        ],
    )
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

/// Structured progress observation emitted by a tool independently of [`ToolStatus`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolProgressKind {
    /// Verified or observed forward progress toward a goal or criterion.
    Advanced,
    /// Tool ran but observed no forward progress.
    Stalled,
    /// Tool established or observed an external wait condition.
    Waiting,
}

/// Non-textual progress observation attached to a [`ToolOutput`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolProgressSignal {
    /// Target goal identifier, if known to the tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<GoalId>,
    /// Target acceptance criterion identifier, if applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub criterion_id: Option<String>,
    /// Observed progress kind.
    pub kind: ToolProgressKind,
    /// Compact structured evidence summary.
    pub evidence: String,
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
    /// Optional non-textual progress observations emitted by the tool.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub progress_updates: Vec<ToolProgressSignal>,
}

impl ToolOutput {
    /// Constructs a successful inline tool output.
    #[must_use]
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Success,
            content: content.into(),
            artifact_path: None,
            progress_updates: Vec::new(),
        }
    }

    /// Constructs a recoverable error output returned to the model.
    #[must_use]
    pub fn error(content: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Error,
            content: content.into(),
            artifact_path: None,
            progress_updates: Vec::new(),
        }
    }

    /// Constructs a policy-denied output.
    #[must_use]
    pub fn denied(reason: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Denied,
            content: reason.into(),
            artifact_path: None,
            progress_updates: Vec::new(),
        }
    }

    /// Attaches a structured progress observation to this output.
    #[must_use]
    pub fn with_progress(mut self, signal: ToolProgressSignal) -> Self {
        self.progress_updates.push(signal);
        self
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

/// Resolves `candidate` against `root` while canonicalizing the deepest existing ancestor
/// so symlinks inside the workspace cannot escape `root`.
///
/// `root` itself should already be canonicalized.
///
/// # Errors
///
/// Returns [`ProtocolError::WorkspaceBoundary`] if either the lexical path or the
/// canonicalized existing ancestor escapes `root`.
pub fn resolve_canonical_in_root(root: &Path, candidate: &Path) -> Result<PathBuf, ProtocolError> {
    let normalized = resolve_lexical_in_root(root, candidate)?;

    let mut probe: &Path = &normalized;
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(probe) {
            if !canonical.starts_with(root) {
                return Err(ProtocolError::WorkspaceBoundary {
                    path: candidate.display().to_string(),
                });
            }
            let mut resolved = canonical;
            for segment in tail.iter().rev() {
                resolved.push(segment);
            }
            return Ok(resolved);
        }
        // Reject dangling symlinks (whose target does not exist yet): `canonicalize` fails
        // for them, so falling through to the parent would allow `fs_write` to follow the
        // symlink and create files outside `root`.
        if let Ok(meta) = std::fs::symlink_metadata(probe)
            && meta.file_type().is_symlink()
        {
            return Err(ProtocolError::WorkspaceBoundary {
                path: candidate.display().to_string(),
            });
        }
        let Some(name) = probe.file_name() else {
            return Ok(normalized);
        };
        tail.push(name.to_os_string());
        match probe.parent() {
            Some(parent) if parent != probe => probe = parent,
            _ => return Ok(normalized),
        }
    }
}

/// Optional execution wrapper (such as an effect journal guard) applied to tool calls,
/// including nested subcalls dispatched through the workbench bridge.
pub trait GuardedToolExecutor: Send + Sync + 'static {
    /// Executes `tool` with `invocation` and `ctx`, enforcing any configured runtime guards.
    fn execute_guarded<'a>(
        &'a self,
        tool: &'a dyn Tool,
        invocation: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'a, Result<ToolOutput, ProtocolError>>;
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
    /// Optional interceptor registry of the calling agent scope.
    ///
    /// Nested tool dispatchers (such as the workbench bridge) use this to run the same
    /// before/after hook pipeline as a direct runner tool call.
    pub interceptors: Option<InterceptorRegistry>,
    /// Optional scoped tool registry of the calling agent scope.
    ///
    /// Nested tool dispatchers MUST prefer this over any mount-time root registry so
    /// per-scope [`ToolCapability`] ceilings cannot be bypassed.
    pub tool_registry: Option<Arc<dyn ToolRegistry>>,
    /// Optional guarded tool executor (e.g. side-effect journal guard) propagated to
    /// nested tool dispatchers.
    pub tool_executor: Option<Arc<dyn GuardedToolExecutor>>,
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

    /// Returns the side-effect classification for effect journaling.
    ///
    /// Defaults to [`EffectClass::Pure`] for [`ToolMutability::ReadOnly`] tools and
    /// [`EffectClass::SideEffecting`] conservatively for all other mutabilities.
    fn effect_class(&self) -> EffectClass {
        match self.spec().mutability {
            ToolMutability::ReadOnly => EffectClass::Pure,
            _ => EffectClass::SideEffecting,
        }
    }

    /// Returns a stable idempotency key for this invocation.
    ///
    /// - [`EffectClass::Pure`] and [`EffectClass::Idempotent`] return `None` by default.
    /// - [`EffectClass::SideEffecting`] returns a domain-separated SHA-256 of
    ///   `(session_id, tool_name, canonical_args)` and MUST NOT return `None`.
    /// - Tools whose semantics permit intentional duplicate executions with identical arguments
    ///   must override this method to incorporate a caller-supplied business key or operation id.
    fn idempotency_key(&self, inv: &ToolInvocation) -> Option<String> {
        match self.effect_class() {
            EffectClass::Pure | EffectClass::Idempotent => None,
            EffectClass::SideEffecting => Some(default_side_effect_idempotency_key(inv)),
        }
    }

    /// Whether a journaled `Failed` effect with the same idempotency key may be retried.
    fn retryable_on_effect_failure(&self) -> bool {
        false
    }

    /// Executes the tool with validated arguments and scoped context.
    fn execute(
        &self,
        call: ToolInvocation,
        ctx: ToolExecContext,
    ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>>;
}

/// Declarative filter used to attenuate tool visibility when spawning subagents or scoping sessions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolFilter {
    /// When `true`, no tools are visible or callable (even if dynamically registered later).
    #[serde(default)]
    pub deny_all: bool,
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
    /// Returns a filter that denies all tools (`none` preset).
    #[must_use]
    pub fn none() -> Self {
        Self {
            deny_all: true,
            allow_names: BTreeSet::new(),
            deny_names: BTreeSet::new(),
            allow_mutability: BTreeSet::new(),
        }
    }

    /// Returns a filter that permits only [`ToolMutability::ReadOnly`] tools.
    #[must_use]
    pub fn read_only() -> Self {
        let mut allow_mutability = BTreeSet::new();
        allow_mutability.insert(ToolMutability::ReadOnly);
        Self {
            deny_all: false,
            allow_names: BTreeSet::new(),
            deny_names: BTreeSet::new(),
            allow_mutability,
        }
    }

    /// Computes the monotonic intersection of `self` and `other`, guaranteeing that
    /// child filters can only narrow (never widen) the parent capability ceiling.
    #[must_use]
    pub fn intersect(&self, other: &Self) -> Self {
        let mut deny_all = self.deny_all || other.deny_all;
        let mut deny_names = self.deny_names.clone();
        deny_names.extend(other.deny_names.iter().cloned());

        let allow_names = match (self.allow_names.is_empty(), other.allow_names.is_empty()) {
            (true, true) => BTreeSet::new(),
            (true, false) => other.allow_names.clone(),
            (false, true) => self.allow_names.clone(),
            (false, false) => {
                let inter: BTreeSet<String> = self
                    .allow_names
                    .intersection(&other.allow_names)
                    .cloned()
                    .collect();
                if inter.is_empty() {
                    deny_all = true;
                }
                inter
            }
        };

        let allow_mutability = match (
            self.allow_mutability.is_empty(),
            other.allow_mutability.is_empty(),
        ) {
            (true, true) => BTreeSet::new(),
            (true, false) => other.allow_mutability.clone(),
            (false, true) => self.allow_mutability.clone(),
            (false, false) => {
                let inter: BTreeSet<ToolMutability> = self
                    .allow_mutability
                    .intersection(&other.allow_mutability)
                    .copied()
                    .collect();
                if inter.is_empty() {
                    deny_all = true;
                }
                inter
            }
        };

        Self {
            deny_all,
            allow_names,
            deny_names,
            allow_mutability,
        }
    }

    /// Evaluates whether a tool described by `spec` passes this filter.
    #[must_use]
    pub fn allows(&self, spec: &ToolSpec) -> bool {
        if self.deny_all {
            return false;
        }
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

/// Immutable runtime capability ceiling attached to an agent or session scope.
///
/// Wraps a [`ToolFilter`] that can only be narrowed via [`Self::narrow`] and never widened
/// by dynamic registration, lazy tool loading, or child scopes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCapability {
    filter: ToolFilter,
}

impl ToolCapability {
    /// Creates an unrestricted capability ceiling.
    #[must_use]
    pub fn unrestricted() -> Self {
        Self {
            filter: ToolFilter::default(),
        }
    }

    /// Creates a `read_only` capability ceiling.
    #[must_use]
    pub fn read_only() -> Self {
        Self {
            filter: ToolFilter::read_only(),
        }
    }

    /// Creates a `none` capability ceiling denying all tools.
    #[must_use]
    pub fn none() -> Self {
        Self {
            filter: ToolFilter::none(),
        }
    }

    /// Wraps an explicit [`ToolFilter`] as an immutable capability ceiling.
    #[must_use]
    pub const fn from_filter(filter: ToolFilter) -> Self {
        Self { filter }
    }

    /// Returns a narrowed child capability intersecting `self` with `child`.
    #[must_use]
    pub fn narrow(&self, child: &ToolFilter) -> Self {
        Self {
            filter: self.filter.intersect(child),
        }
    }

    /// Returns whether `spec` is permitted by this ceiling.
    #[must_use]
    pub fn allows(&self, spec: &ToolSpec) -> bool {
        self.filter.allows(spec)
    }

    /// Returns the underlying immutable [`ToolFilter`].
    #[must_use]
    pub const fn filter(&self) -> &ToolFilter {
        &self.filter
    }

    /// Persists this immutable capability ceiling under the session's runtime-state key.
    ///
    /// # Errors
    ///
    /// Returns a serialization or storage error when the snapshot cannot be written.
    pub async fn save_snapshot(
        &self,
        store: &dyn StateStore,
        session_id: SessionId,
    ) -> Result<(), ProtocolError> {
        let json = serde_json::to_string(self).map_err(|err| ProtocolError::Storage {
            message: format!("failed to serialize tool capability snapshot: {err}"),
        })?;
        store
            .save_runtime_state("tool_capability", &session_id.to_string(), &json)
            .await
    }

    /// Loads a persisted capability ceiling for `session_id`, if one exists.
    ///
    /// # Errors
    ///
    /// Returns a storage error when the stored JSON cannot be read or decoded.
    pub async fn load_snapshot(
        store: &dyn StateStore,
        session_id: SessionId,
    ) -> Result<Option<Self>, ProtocolError> {
        let Some(raw) = store
            .load_runtime_state("tool_capability", &session_id.to_string())
            .await?
        else {
            return Ok(None);
        };
        serde_json::from_str(&raw)
            .map(Some)
            .map_err(|err| ProtocolError::Storage {
                message: format!("invalid persisted tool capability snapshot: {err}"),
            })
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
    /// `tool_unload` state local to the returned view, preserving any active capability ceiling.
    fn scoped_view(&self) -> Option<Arc<dyn ToolRegistry>> {
        None
    }
}
