//! Dynamic plugin UI panel registry bound to kernel scopes.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use harness_kernel::Scope;
use harness_protocol::{ProtocolError, UiPanel, UiRegistry, UiSlot};

/// Scope-aware implementation of [`UiRegistry`] managing plugin-contributed HTML panels.
#[derive(Default)]
pub struct DynamicUiRegistry {
    panels: Arc<RwLock<BTreeMap<String, Arc<dyn UiPanel>>>>,
}

impl std::fmt::Debug for DynamicUiRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let slots: Vec<String> = self
            .panels
            .read()
            .expect("ui registry lock poisoned")
            .keys()
            .cloned()
            .collect();
        f.debug_struct("DynamicUiRegistry")
            .field("slots", &slots)
            .finish()
    }
}

impl DynamicUiRegistry {
    /// Creates an empty dynamic UI panel registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn read_panels(&self) -> std::sync::RwLockReadGuard<'_, BTreeMap<String, Arc<dyn UiPanel>>> {
        self.panels.read().expect("ui registry lock poisoned")
    }

    fn write_panels(&self) -> std::sync::RwLockWriteGuard<'_, BTreeMap<String, Arc<dyn UiPanel>>> {
        self.panels.write().expect("ui registry lock poisoned")
    }
}

impl UiRegistry for DynamicUiRegistry {
    fn register_panel(&self, scope: &Scope, panel: Arc<dyn UiPanel>) -> Result<(), ProtocolError> {
        let slot_id = panel.slot().id;
        {
            let mut panels = self.write_panels();
            if panels.contains_key(&slot_id) {
                return Err(ProtocolError::Ui {
                    panel_id: slot_id,
                    message: "panel slot id already registered".into(),
                });
            }
            panels.insert(slot_id.clone(), panel);
        }

        let panels_ref = Arc::clone(&self.panels);
        let cleanup_id = slot_id.clone();
        if let Err(err) = scope.on_dispose(move || {
            let mut panels = panels_ref.write().expect("ui registry lock poisoned");
            panels.remove(&cleanup_id);
        }) {
            self.write_panels().remove(&slot_id);
            return Err(ProtocolError::Kernel(err));
        }

        Ok(())
    }

    fn list_slots(&self) -> Vec<UiSlot> {
        let mut slots: Vec<UiSlot> = self
            .read_panels()
            .values()
            .map(|panel| panel.slot())
            .collect();
        slots.sort_by(|a, b| {
            a.region
                .cmp(&b.region)
                .then_with(|| a.order.cmp(&b.order))
                .then_with(|| a.id.cmp(&b.id))
        });
        slots
    }

    fn get_panel(&self, slot_id: &str) -> Option<Arc<dyn UiPanel>> {
        self.read_panels().get(slot_id).map(Arc::clone)
    }
}
