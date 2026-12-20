//! In-memory [`ToolRegistry`] implementation with read-only attenuated filtered views.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use harness_protocol::{ProtocolError, Tool, ToolFilter, ToolRegistry, ToolSpec};

/// Thread-safe tool registry holding the local tool set for a workspace.
#[derive(Clone, Default)]
pub struct LocalToolRegistry {
    inner: Arc<RwLock<BTreeMap<String, Arc<dyn Tool>>>>,
}

impl std::fmt::Debug for LocalToolRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalToolRegistry")
            .field(
                "tools",
                &self
                    .specs()
                    .iter()
                    .map(|s| s.name.clone())
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl LocalToolRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn read_map(&self) -> std::sync::RwLockReadGuard<'_, BTreeMap<String, Arc<dyn Tool>>> {
        self.inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write_map(&self) -> std::sync::RwLockWriteGuard<'_, BTreeMap<String, Arc<dyn Tool>>> {
        self.inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl ToolRegistry for LocalToolRegistry {
    fn specs(&self) -> Vec<ToolSpec> {
        self.read_map().values().map(|tool| tool.spec()).collect()
    }

    fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.read_map().get(name).cloned()
    }

    fn register(&self, tool: Arc<dyn Tool>) -> Result<(), ProtocolError> {
        let name = tool.spec().name;
        let mut map = self.write_map();
        if map.contains_key(&name) {
            return Err(ProtocolError::Tool {
                tool: name,
                call_id: None,
                message: "a tool with this name is already registered".into(),
            });
        }
        map.insert(name, tool);
        Ok(())
    }

    fn unregister(&self, name: &str) -> bool {
        self.write_map().remove(name).is_some()
    }

    fn filtered(&self, filter: ToolFilter) -> Arc<dyn ToolRegistry> {
        Arc::new(FilteredRegistry {
            inner: self.clone(),
            filter,
        })
    }
}

struct FilteredRegistry {
    inner: LocalToolRegistry,
    filter: ToolFilter,
}

impl ToolRegistry for FilteredRegistry {
    fn specs(&self) -> Vec<ToolSpec> {
        self.inner
            .specs()
            .into_iter()
            .filter(|spec| self.filter.allows(spec))
            .collect()
    }

    fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        let tool = self.inner.get(name)?;
        self.filter.allows(&tool.spec()).then_some(tool)
    }

    fn register(&self, _tool: Arc<dyn Tool>) -> Result<(), ProtocolError> {
        Err(ProtocolError::Tool {
            tool: "<filtered>".into(),
            call_id: None,
            message: "cannot register tools into a filtered read-only view".into(),
        })
    }

    fn unregister(&self, _name: &str) -> bool {
        false
    }

    fn filtered(&self, filter: ToolFilter) -> Arc<dyn ToolRegistry> {
        let mut merged = self.filter.clone();
        merged.deny_names.extend(filter.deny_names);
        if filter.allow_names.is_empty() {
            merged.allow_names = self.filter.allow_names.clone();
        } else if self.filter.allow_names.is_empty() {
            merged.allow_names = filter.allow_names;
        } else {
            merged.allow_names = self
                .filter
                .allow_names
                .intersection(&filter.allow_names)
                .cloned()
                .collect();
        }
        if !filter.allow_mutability.is_empty() {
            if merged.allow_mutability.is_empty() {
                merged.allow_mutability = filter.allow_mutability;
            } else {
                merged.allow_mutability = merged
                    .allow_mutability
                    .intersection(&filter.allow_mutability)
                    .copied()
                    .collect();
            }
        }
        Arc::new(FilteredRegistry {
            inner: self.inner.clone(),
            filter: merged,
        })
    }
}
