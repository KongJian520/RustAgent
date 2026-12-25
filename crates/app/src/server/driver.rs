//! Pluggable session mode driver trait and registry for horizontal extensibility.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use axum::Router;

use super::runtime::{AppState, SessionRuntime};
use super::types::{SteerIntent, UploadedFileItem, WorkbenchSession};

/// Pluggable execution mode driver registered with the workbench server.
///
/// Adding a new workbench mode (e.g. `research`, `code_review`, `workflow`) only
/// requires implementing this trait and registering it in [`ModeRegistry`] —
/// without editing core session handlers or existing mode drivers.
pub(crate) trait SessionDriver: Send + Sync {
    /// Stable mode identifier matching the serialized `SessionMode` (e.g. `"chat"`, `"solve"`).
    fn id(&self) -> &'static str;

    /// Display tag attached to the initial user message when a session is created.
    fn initial_message_tag(&self) -> &'static str;

    /// Optional one-time registration of mode-specific tools into the kernel `ToolRegistry`.
    fn register_tools(&self, _state: &AppState) {}

    /// Optional mode-specific HTTP routes merged under `/api`.
    fn extra_routes(&self) -> Router<AppState> {
        Router::new()
    }

    /// Optional hook invoked when restoring persisted sessions from disk on startup.
    fn on_restore(&self, _snap: &mut WorkbenchSession, _session_dir: &Path) {}

    /// Mode-specific initialization on `POST /api/sessions` (and optional auto-start).
    fn on_create(
        &self,
        state: AppState,
        rt: Arc<SessionRuntime>,
        url: String,
        prompt: String,
        defer_start: bool,
    );

    /// Invoked on `POST /api/sessions/{id}/control` with `action == "start"`.
    fn on_start(&self, state: AppState, rt: Arc<SessionRuntime>, attachments_notice: String);

    /// Invoked on `POST /api/sessions/{id}/inbox` after the user message is enqueued & persisted.
    fn on_inbox(
        &self,
        state: AppState,
        rt: Arc<SessionRuntime>,
        intent: SteerIntent,
        raw_content: String,
        effective_content: String,
        attachments: Vec<UploadedFileItem>,
    );

    /// Invoked on `POST /api/sessions/{id}/control` with `action == "resume"`.
    fn on_resume(&self, _state: AppState, _rt: Arc<SessionRuntime>) {}

    /// Invoked when a session is paused, force-stopped, or deleted.
    fn on_deactivate(&self, _state: &AppState, _session_id: &str) {}

    /// Optional hook invoked whenever an assistant/tool text output arrives on the `EventBus`.
    fn on_output_text(&self, _rt: &SessionRuntime, _text: &str, _source: &str) {}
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
        let key = driver.id().to_owned();
        if !self.drivers.contains_key(&key) {
            self.order.push(key.clone());
        }
        self.drivers.insert(key, Arc::new(driver));
    }

    /// Looks up a registered driver by mode identifier.
    pub(crate) fn get(&self, id: &str) -> Option<Arc<dyn SessionDriver>> {
        self.drivers.get(id).cloned()
    }

    /// Iterates over all registered drivers in registration order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = Arc<dyn SessionDriver>> + '_ {
        self.order
            .iter()
            .filter_map(|k| self.drivers.get(k).cloned())
    }
}
