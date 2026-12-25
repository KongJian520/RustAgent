//! Pluggable session mode driver trait, capability handles, and mode registry.
//!
//! External domain crates (such as `harness-domain-cyber-web`) implement [`SessionDriver`]
//! and interact with the core workbench server exclusively through the narrow capability handles
//! [`WorkbenchContext`] and [`SessionHandle`]. Internal server state (`AppState`, `SessionRuntime`)
//! remains strictly private to `ai-harness`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use harness_kernel::{Kernel, Scope};
use harness_protocol::{
    ControlMessage, ControlPriority, ControlSource, SessionId, SessionInbox, Tool, ToolRegistry,
    now_unix_ms,
};
use tokio_util::sync::CancellationToken;

use super::event_bus::{push_audit, resolve_target_session};
use super::runtime::{AppState, SessionRuntime, estimate_context_pct, finish_with_error};
use super::types::{
    ChatMessageRecord, DispatcherTunables, ServerSseEvent, SteerIntent, UploadedFileItem,
    WorkbenchSession,
};

/// Controlled host capability handle passed to [`SessionDriver`] implementations and domain tools.
///
/// Hides internal server locks and maps while exposing safe, audited operations.
#[derive(Clone)]
pub struct WorkbenchContext {
    state: AppState,
}

impl WorkbenchContext {
    pub(crate) const fn new(state: AppState) -> Self {
        Self { state }
    }

    /// Returns the booted microkernel instance.
    #[must_use]
    pub fn kernel(&self) -> &Arc<Kernel> {
        &self.state.kernel
    }

    /// Returns the microkernel's root [`Scope`] for resolving mounted capabilities.
    #[must_use]
    pub fn root_scope(&self) -> Scope {
        self.state.kernel.root_scope()
    }

    /// Returns the configured workbench persistence directory.
    #[must_use]
    pub fn state_dir(&self) -> &Path {
        &self.state.state_dir
    }

    /// Registers (or replaces by name) a tool in the kernel's mounted [`ToolRegistry`].
    pub fn register_tool(&self, tool: Arc<dyn Tool>) {
        if let Some(registry) = self.state.kernel.root_scope().resolve::<dyn ToolRegistry>() {
            let name = tool.spec().name;
            let _ = registry.unregister(&name);
            if let Err(err) = registry.register(tool) {
                tracing::warn!(tool = %name, error = %err, "failed to register driver tool");
            }
        }
    }

    /// Looks up a live session handle by its public session identifier.
    #[must_use]
    pub fn session(&self, public_id: &str) -> Option<SessionHandle> {
        let rt = self
            .state
            .sessions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(public_id)
            .cloned()?;
        Some(SessionHandle::new(rt))
    }

    /// Resolves the owning session handle for an event/tool call's optional [`SessionId`],
    /// falling back to the active background session if registered.
    #[must_use]
    pub fn resolve_session(&self, session_id: Option<SessionId>) -> Option<SessionHandle> {
        resolve_target_session(&self.state, session_id).map(SessionHandle::new)
    }

    /// Returns a snapshot of the live orchestrator dispatcher tunables.
    #[must_use]
    pub fn dispatcher_defaults(&self) -> DispatcherTunables {
        self.state
            .dispatcher_defaults
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Marks `public_id` as the fallback session receiving ephemeral child-worker events.
    pub fn set_active_background_session(&self, public_id: impl Into<String>) {
        *self
            .state
            .active_background_session
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(public_id.into());
    }

    /// Clears the active background session marker if it currently matches `public_id`.
    pub fn clear_active_background_session(&self, public_id: &str) {
        let mut active = self
            .state
            .active_background_session
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if active.as_deref() == Some(public_id) {
            *active = None;
        }
    }
}

/// Controlled per-session capability handle exposed to [`SessionDriver`] implementations.
///
/// Ensures all snapshot mutations, SSE broadcasts, audit entries, and task cancellations
/// go through the core workbench runtime's locking and persistence invariants.
#[derive(Clone)]
pub struct SessionHandle {
    rt: Arc<SessionRuntime>,
}

impl SessionHandle {
    pub(crate) const fn new(rt: Arc<SessionRuntime>) -> Self {
        Self { rt }
    }

    /// Returns the session's public string identifier.
    #[must_use]
    pub fn public_id(&self) -> &str {
        &self.rt.public_id
    }

    /// Returns the session's kernel [`SessionId`].
    #[must_use]
    pub fn session_id(&self) -> SessionId {
        self.rt.session_id
    }

    /// Returns the session's persistence directory (where `session.json` and driver state live).
    #[must_use]
    pub fn session_dir(&self) -> PathBuf {
        self.rt
            .session_path
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    }

    /// Returns the session's isolated workspace directory.
    #[must_use]
    pub fn workspace_dir(&self) -> &Path {
        &self.rt.workspace_dir
    }

    /// Returns the session's steering [`SessionInbox`].
    #[must_use]
    pub fn inbox(&self) -> Arc<SessionInbox> {
        Arc::clone(&self.rt.inbox)
    }

    /// Returns a cloned snapshot of the current [`WorkbenchSession`].
    #[must_use]
    pub fn read_snapshot(&self) -> WorkbenchSession {
        self.rt.read_snapshot()
    }

    /// Atomically mutates the session snapshot, refreshes context/timestamp metadata,
    /// and persists `session.json` to disk.
    pub fn update_snapshot(&self, f: impl FnOnce(&mut WorkbenchSession)) {
        self.rt.update_snapshot(f);
    }

    /// Estimates context window utilization percentage for a given snapshot.
    #[must_use]
    pub fn estimate_context_pct(snap: &WorkbenchSession) -> u8 {
        estimate_context_pct(snap)
    }

    /// Broadcasts a core or custom SSE event to connected clients watching this session.
    pub fn emit(&self, event: impl Into<ServerSseEvent>) {
        self.rt.emit(event.into());
    }

    /// Prepends an [`super::types::AuditItem`] to the session snapshot and emits an SSE audit event.
    pub fn record_audit(&self, event: &str, detail: impl Into<String>) {
        push_audit(&self.rt, event, detail.into());
    }

    /// Appends a user message to the session snapshot and persists it.
    pub fn inject_user_message(&self, tag: Option<String>, text: String) {
        let msg_id = format!("u-{}", now_unix_ms());
        self.rt.update_snapshot(|s| {
            s.messages
                .push(ChatMessageRecord::user(msg_id, tag, text, Vec::new()));
        });
    }

    /// Enqueues a user-originated steering message into this session's [`SessionInbox`].
    pub fn enqueue_hint(&self, priority: ControlPriority, content: String) {
        self.rt.inbox.enqueue(ControlMessage::new(
            ControlSource::User,
            priority,
            content,
            now_unix_ms(),
        ));
    }

    /// Marks the session as errored, appends an error assistant message, emits SSE, and records audit.
    pub fn finish_with_error(&self, message: &str) {
        finish_with_error(&self.rt, message);
    }

    /// Cancels and aborts any active task running for this session.
    ///
    /// Returns `true` if a live unfinished task was aborted.
    #[must_use]
    pub fn abort_active_task(&self) -> bool {
        self.rt.abort_active_task()
    }

    /// Replaces this session's cancellation token with a fresh uncancelled token and returns it.
    #[must_use]
    pub fn reset_cancel(&self) -> CancellationToken {
        self.rt.reset_cancel()
    }

    /// Registers a managed Tokio task handle for this session (aborting any prior task).
    pub fn set_task_handle(&self, handle: tokio::task::JoinHandle<()>) {
        self.rt.set_task_handle(handle);
    }

    /// Clears the active task handle and scope cancellation token when a task finishes.
    pub fn clear_task_handle(&self) {
        self.rt.clear_task_handle();
    }

    /// Records the active child scope cancellation token so `abort_active_task` cancels it cleanly.
    pub fn set_scope_cancel(&self, token: CancellationToken) {
        self.rt.set_scope_cancel(token);
    }
}

/// Pluggable execution mode driver registered with the workbench server.
///
/// Adding a new workbench mode (e.g. `solve`, `research`, `code_review`) only requires
/// implementing this trait and registering it via [`super::WorkbenchBuilder::with_driver`] —
/// without modifying core session handlers or existing mode drivers.
pub trait SessionDriver: Send + Sync {
    /// Stable mode identifier matching the serialized [`super::types::SessionMode`] (e.g. `"chat"`, `"solve"`).
    fn id(&self) -> &'static str;

    /// Display tag attached to the initial user message when a session is created.
    fn initial_message_tag(&self) -> &'static str;

    /// Optional one-time (and post-reconcile) registration of mode-specific tools into the kernel.
    fn register_tools(&self, _ctx: &WorkbenchContext) {}

    /// Optional mode-specific HTTP routes merged under `/api`.
    fn extra_routes(&self, _ctx: WorkbenchContext) -> Router {
        Router::new()
    }

    /// Optional hook invoked when restoring persisted sessions from disk on startup.
    fn on_restore(&self, _snap: &mut WorkbenchSession, _session_dir: &Path) {}

    /// Mode-specific initialization on `POST /api/sessions` (and optional auto-start).
    fn on_create(
        &self,
        ctx: WorkbenchContext,
        session: SessionHandle,
        url: String,
        prompt: String,
        defer_start: bool,
    );

    /// Invoked on `POST /api/sessions/{id}/control` with `action == "start"`.
    fn on_start(&self, ctx: WorkbenchContext, session: SessionHandle, attachments_notice: String);

    /// Invoked on `POST /api/sessions/{id}/inbox` after the user message is enqueued & persisted.
    fn on_inbox(
        &self,
        ctx: WorkbenchContext,
        session: SessionHandle,
        intent: SteerIntent,
        raw_content: String,
        effective_content: String,
        attachments: Vec<UploadedFileItem>,
    );

    /// Invoked on `POST /api/sessions/{id}/control` with `action == "resume"`.
    fn on_resume(&self, _ctx: WorkbenchContext, _session: SessionHandle) {}

    /// Invoked when a session is paused, force-stopped, or deleted.
    fn on_deactivate(&self, _ctx: &WorkbenchContext, _session_id: &str) {}

    /// Optional hook invoked whenever an assistant/tool text output arrives on the `EventBus`.
    fn on_output_text(&self, _session: &SessionHandle, _text: &str, _source: &str) {}
}

/// Explicit registry of [`SessionDriver`] implementations keyed by mode ID.
#[derive(Clone, Default)]
pub(crate) struct ModeRegistry {
    drivers: HashMap<String, Arc<dyn SessionDriver>>,
    order: Vec<String>,
}

impl ModeRegistry {
    /// Creates an empty mode registry.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Registers (or replaces) a mode driver by its stable [`SessionDriver::id`].
    pub(crate) fn register<D: SessionDriver + 'static>(&mut self, driver: D) {
        self.register_arc(Arc::new(driver));
    }

    /// Registers (or replaces) a boxed/shared mode driver by its stable [`SessionDriver::id`].
    pub(crate) fn register_arc(&mut self, driver: Arc<dyn SessionDriver>) {
        let key = driver.id().to_owned();
        if !self.drivers.contains_key(&key) {
            self.order.push(key.clone());
        }
        self.drivers.insert(key, driver);
    }

    /// Looks up a registered driver by mode identifier.
    pub(crate) fn get(&self, id: &str) -> Option<Arc<dyn SessionDriver>> {
        self.drivers.get(id).cloned()
    }

    /// Returns registered driver IDs in registration order.
    pub(crate) fn ids(&self) -> Vec<String> {
        self.order.clone()
    }

    /// Iterates over all registered drivers in registration order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = Arc<dyn SessionDriver>> + '_ {
        self.order
            .iter()
            .filter_map(|k| self.drivers.get(k).cloned())
    }
}
