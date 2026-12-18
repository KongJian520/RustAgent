//! Framework-agnostic server-driven UI panel contracts for pluggable Web consoles.

use std::collections::BTreeMap;
use std::sync::Arc;

use harness_kernel::{BoxFuture, Scope};
use serde::{Deserialize, Serialize};

use crate::error::ProtocolError;

/// Named region in the Web console layout where a plugin can mount its UI contribution.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotRegion {
    /// Primary left-hand navigation item.
    SidebarNav,
    /// Center main workspace view.
    MainWorkspace,
    /// Right-hand collapsible inspector drawer.
    RightInspector,
    /// High-visibility top banner (e.g. pending policy approval alert).
    ApprovalBanner,
}

/// Declarative descriptor published by a plugin contributing an HTMX HTML fragment panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSlot {
    /// Unique slot identifier (also forms `/plugins/{id}/...` route namespace).
    pub id: String,
    /// Target shell layout region.
    pub region: SlotRegion,
    /// Display title shown in tabs or headers.
    pub title: String,
    /// Sort order within the target region (lower values appear first).
    pub order: i32,
    /// SSE event names that should trigger HTMX partial refreshes of this panel.
    #[serde(default)]
    pub refresh_events: Vec<String>,
}

/// Framework-agnostic HTML fragment provider implemented by plugins without depending on Axum.
///
/// The Web shell (`crates/web`) mounts each registered [`UiPanel`] onto HTTP GET/POST endpoints
/// automatically and removes them when the owning plugin's [`Scope`] is disposed.
pub trait UiPanel: Send + Sync + 'static {
    /// Returns the slot metadata describing where this panel mounts.
    fn slot(&self) -> UiSlot;

    /// Renders the panel's current HTML fragment for a `GET` / HTMX refresh request.
    fn render<'a>(
        &'a self,
        query: &'a BTreeMap<String, String>,
    ) -> BoxFuture<'a, Result<String, ProtocolError>>;

    /// Handles an interactive HTMX `POST` action dispatched to `/plugins/{id}/action/{action}`
    /// and returns the replacement HTML fragment.
    fn handle_action<'a>(
        &'a self,
        action: &'a str,
        form: &'a BTreeMap<String, String>,
    ) -> BoxFuture<'a, Result<String, ProtocolError>>;
}

/// Registry exposed by `crates/web` allowing any backend plugin to contribute UI panels
/// bound to its lifecycle [`Scope`].
pub trait UiRegistry: Send + Sync + 'static {
    /// Registers a [`UiPanel`] tied to `scope`; disposal of `scope` removes the panel automatically.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Ui`] if a panel with the same slot id is already registered,
    /// or [`ProtocolError::Kernel`] if `scope` is already disposed.
    fn register_panel(&self, scope: &Scope, panel: Arc<dyn UiPanel>) -> Result<(), ProtocolError>;

    /// Lists all currently registered UI slots ordered by `(region, order, id)`.
    fn list_slots(&self) -> Vec<UiSlot>;

    /// Resolves a registered panel by its slot identifier.
    fn get_panel(&self, slot_id: &str) -> Option<Arc<dyn UiPanel>>;
}
