//! In-memory [`ToolRegistry`] with an on-demand (lazy) tool catalog, immutable capability
//! ceilings, and filtered views.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use harness_protocol::{ProtocolError, Tool, ToolCapability, ToolFilter, ToolRegistry, ToolSpec};

/// Errors returned when loading or unloading tools from the optional catalog.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolCatalogError {
    /// Requested tool name does not exist in the optional catalog.
    #[error("no catalog tool named `{name}`; call tool_search first to discover names")]
    UnknownTool {
        /// Tool name requested by the caller.
        name: String,
    },
    /// Attempted to unload a tool that is not part of the optional catalog.
    #[error("`{name}` is not an optional catalog tool and cannot be unloaded")]
    NotOptionalCatalogTool {
        /// Tool name requested by the caller.
        name: String,
    },
    /// The active capability ceiling forbids loading or unloading the tool.
    #[error("capability ceiling denies {action} `{name}`")]
    CapabilityCeilingDenied {
        /// Operation name (`loading` or `unloading`).
        action: &'static str,
        /// Tool name blocked by the ceiling.
        name: String,
    },
    /// Attempted to unload a catalog tool that is not currently loaded.
    #[error("`{name}` is not currently loaded")]
    NotLoaded {
        /// Tool name requested by the caller.
        name: String,
    },
}

#[derive(Default)]
struct RegistryInner {
    /// Tools currently visible to the model (their full specs go into each request).
    visible: RwLock<BTreeMap<String, Arc<dyn Tool>>>,
    /// Optional preinstalled tools discovered via `tool_search` and activated by `tool_load`.
    catalog: Arc<RwLock<BTreeMap<String, Arc<dyn Tool>>>>,
}

/// Thread-safe tool registry holding the local tool set for a workspace.
#[derive(Clone)]
pub struct LocalToolRegistry {
    inner: Arc<RegistryInner>,
    /// When this is a per-scope overlay, fall back to the parent's always-visible tools.
    parent: Option<Arc<LocalToolRegistry>>,
    /// Optional immutable capability ceiling inherited by scoped views and lazy loading.
    ceiling: Option<ToolFilter>,
}

impl Default for LocalToolRegistry {
    fn default() -> Self {
        Self {
            inner: Arc::new(RegistryInner {
                visible: RwLock::new(BTreeMap::new()),
                catalog: Arc::new(RwLock::new(BTreeMap::new())),
            }),
            parent: None,
            ceiling: None,
        }
    }
}

impl std::fmt::Debug for LocalToolRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalToolRegistry")
            .field(
                "tools",
                &self
                    .specs()
                    .iter()
                    .map(|spec| spec.name.clone())
                    .collect::<Vec<_>>(),
            )
            .field("catalog_size", &self.catalog_size())
            .field("has_ceiling", &self.ceiling.is_some())
            .finish_non_exhaustive()
    }
}

impl LocalToolRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a view of this registry bounded by an immutable [`ToolCapability`] ceiling.
    #[must_use]
    pub fn with_capability(&self, capability: &ToolCapability) -> Arc<dyn ToolRegistry> {
        self.filtered(capability.filter().clone())
    }

    fn allows_spec(&self, spec: &ToolSpec) -> bool {
        self.ceiling
            .as_ref()
            .is_none_or(|filter| filter.allows(spec))
    }

    fn visible_read(&self) -> std::sync::RwLockReadGuard<'_, BTreeMap<String, Arc<dyn Tool>>> {
        self.inner
            .visible
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn visible_write(&self) -> std::sync::RwLockWriteGuard<'_, BTreeMap<String, Arc<dyn Tool>>> {
        self.inner
            .visible
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn catalog_read(&self) -> std::sync::RwLockReadGuard<'_, BTreeMap<String, Arc<dyn Tool>>> {
        self.inner
            .catalog
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn catalog_write(&self) -> std::sync::RwLockWriteGuard<'_, BTreeMap<String, Arc<dyn Tool>>> {
        self.inner
            .catalog
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Registers a tool into the hidden catalog (not sent to the model until loaded).
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Tool`] when the name already exists visibly or in the catalog.
    pub fn register_lazy(&self, tool: Arc<dyn Tool>) -> Result<(), ProtocolError> {
        let spec = tool.spec();
        let name = spec.name.clone();
        if self.visible_read().contains_key(&name) || self.catalog_read().contains_key(&name) {
            return Err(ProtocolError::Tool {
                tool: name,
                call_id: None,
                message: "a tool with this name is already registered".into(),
            });
        }
        self.catalog_write().insert(name, tool);
        Ok(())
    }

    /// Number of hidden catalog tools permitted by the active ceiling.
    #[must_use]
    pub fn catalog_size(&self) -> usize {
        self.catalog_read()
            .values()
            .filter(|tool| self.allows_spec(&tool.spec()))
            .count()
    }

    /// All catalog tool specs (including ones currently loaded) permitted by the active ceiling.
    #[must_use]
    pub fn catalog_specs(&self) -> Vec<ToolSpec> {
        self.catalog_read()
            .values()
            .map(|tool| tool.spec())
            .filter(|spec| self.allows_spec(spec))
            .collect()
    }

    /// Whether `name` is currently visible to the model.
    #[must_use]
    pub fn is_loaded(&self, name: &str) -> bool {
        self.visible_read()
            .get(name)
            .is_some_and(|tool| self.allows_spec(&tool.spec()))
    }

    /// Searches the catalog by whitespace-separated, case-insensitive query tokens.
    ///
    /// Returns up to `limit` `(spec, loaded)` pairs ordered by match score then name.
    /// Tools excluded by the active capability ceiling are never returned.
    #[must_use]
    pub fn search_catalog(&self, query: &str, limit: usize) -> Vec<(ToolSpec, bool)> {
        let query_lower = query.to_lowercase();
        let tokens: Vec<&str> = query_lower.split_whitespace().collect();
        let star = query_lower.trim() == "*";
        let visible = self.visible_read();
        let catalog = self.catalog_read();
        let mut scored: Vec<(usize, ToolSpec, bool)> = catalog
            .values()
            .filter_map(|tool| {
                let spec = tool.spec();
                if !self.allows_spec(&spec) {
                    return None;
                }
                let loaded = visible.contains_key(&spec.name);
                if star {
                    return Some((0, spec, loaded));
                }
                if tokens.is_empty() {
                    return None;
                }
                let haystack = format!("{} {}", spec.name, spec.description).to_lowercase();
                let mut score = 0usize;
                for token in &tokens {
                    if spec.name.to_lowercase().contains(token) {
                        score += 3;
                    }
                    if haystack.contains(token) {
                        score += 1;
                    }
                }
                if score == 0 {
                    return None;
                }
                if spec.name.to_lowercase().contains(&query_lower) {
                    score += 5;
                }
                Some((score, spec, loaded))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        scored
            .into_iter()
            .take(limit.max(1))
            .map(|(_, spec, loaded)| (spec, loaded))
            .collect()
    }

    /// Moves a catalog tool into the visible set (idempotent if already loaded).
    ///
    /// # Errors
    ///
    /// Returns [`ToolCatalogError`] when `name` is not in the catalog or is blocked by the capability ceiling.
    pub fn load(&self, name: &str) -> Result<ToolSpec, ToolCatalogError> {
        let Some(tool) = self.catalog_read().get(name).cloned() else {
            return Err(ToolCatalogError::UnknownTool {
                name: name.to_owned(),
            });
        };
        let spec = tool.spec();
        if !self.allows_spec(&spec) {
            harness_protocol::record_audit(
                "tool.capability.denied",
                None,
                None,
                None,
                serde_json::json!({
                    "action": "tool_load",
                    "tool": spec.name,
                    "mutability": spec.mutability,
                }),
            );
            return Err(ToolCatalogError::CapabilityCeilingDenied {
                action: "loading",
                name: spec.name,
            });
        }
        let mut visible = self.visible_write();
        if !visible.contains_key(name) {
            visible.insert(name.to_owned(), tool);
        }
        Ok(spec)
    }

    /// Hides a previously loaded catalog tool again (reduces tool-list context usage).
    ///
    /// # Errors
    ///
    /// Returns [`ToolCatalogError`] when the tool is not part of the optional catalog or is not loaded.
    pub fn unload(&self, name: &str) -> Result<(), ToolCatalogError> {
        let Some(tool) = self.catalog_read().get(name).cloned() else {
            return Err(ToolCatalogError::NotOptionalCatalogTool {
                name: name.to_owned(),
            });
        };
        if !self.allows_spec(&tool.spec()) {
            return Err(ToolCatalogError::CapabilityCeilingDenied {
                action: "unloading",
                name: name.to_owned(),
            });
        }
        if self.visible_write().remove(name).is_some() {
            Ok(())
        } else {
            Err(ToolCatalogError::NotLoaded {
                name: name.to_owned(),
            })
        }
    }

    fn build_scoped_overlay(&self, ceiling: Option<ToolFilter>) -> Option<Arc<LocalToolRegistry>> {
        let effective_ceiling = match (&self.ceiling, ceiling) {
            (Some(parent), Some(child)) => Some(parent.intersect(&child)),
            (Some(parent), None) => Some(parent.clone()),
            (None, Some(child)) => Some(child),
            (None, None) => None,
        };
        let child = Arc::new(LocalToolRegistry {
            inner: Arc::new(RegistryInner {
                visible: RwLock::new(BTreeMap::new()),
                catalog: Arc::clone(&self.inner.catalog),
            }),
            parent: Some(Arc::new(self.clone())),
            ceiling: effective_ceiling,
        });
        let weak = Arc::downgrade(&child);
        for tool in [
            Arc::new(crate::catalog::ToolSearchTool::new(weak.clone())) as Arc<dyn Tool>,
            Arc::new(crate::catalog::ToolLoadTool::new(weak.clone())),
            Arc::new(crate::catalog::ToolUnloadTool::new(weak)),
        ] {
            if child.allows_spec(&tool.spec())
                && let Err(err) = child.register(tool)
            {
                tracing::warn!(error = %err, "failed to install scoped tool meta-tools");
                return None;
            }
        }
        Some(child)
    }
}

impl ToolRegistry for LocalToolRegistry {
    fn specs(&self) -> Vec<ToolSpec> {
        let mut specs = self
            .parent
            .as_ref()
            .map(|parent| {
                parent
                    .specs()
                    .into_iter()
                    .filter(|spec| {
                        !matches!(
                            spec.name.as_str(),
                            "tool_search" | "tool_load" | "tool_unload"
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        specs.extend(self.visible_read().values().map(|tool| tool.spec()));
        specs
            .into_iter()
            .filter(|spec| self.allows_spec(spec))
            .collect()
    }

    fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        let tool = self
            .visible_read()
            .get(name)
            .cloned()
            .or_else(|| self.parent.as_ref().and_then(|parent| parent.get(name)))?;
        self.allows_spec(&tool.spec()).then_some(tool)
    }

    fn register(&self, tool: Arc<dyn Tool>) -> Result<(), ProtocolError> {
        let spec = tool.spec();
        if !self.allows_spec(&spec) {
            return Err(ProtocolError::PolicyDenied {
                operation: spec.name,
                reason: "tool violates immutable capability ceiling".into(),
            });
        }
        let name = spec.name;
        let mut map = self.visible_write();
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
        self.visible_write().remove(name).is_some()
    }

    fn scoped_view(&self) -> Option<Arc<dyn ToolRegistry>> {
        self.build_scoped_overlay(None)
            .map(|child| child as Arc<dyn ToolRegistry>)
    }

    fn filtered(&self, filter: ToolFilter) -> Arc<dyn ToolRegistry> {
        let effective = self
            .ceiling
            .as_ref()
            .map_or(filter.clone(), |parent| parent.intersect(&filter));
        Arc::new(FilteredRegistry {
            inner: self.clone(),
            filter: effective,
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
        if self.filter.allows(&tool.spec()) {
            Some(tool)
        } else {
            harness_protocol::record_audit(
                "tool.capability.denied",
                None,
                None,
                None,
                serde_json::json!({
                    "action": "tool_get",
                    "tool": name,
                }),
            );
            None
        }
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
        let merged = self.filter.intersect(&filter);
        Arc::new(FilteredRegistry {
            inner: self.inner.clone(),
            filter: merged,
        })
    }

    fn scoped_view(&self) -> Option<Arc<dyn ToolRegistry>> {
        let child = self.inner.build_scoped_overlay(Some(self.filter.clone()))?;
        Some(Arc::new(FilteredRegistry {
            inner: (*child).clone(),
            filter: self.filter.clone(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use harness_kernel::BoxFuture;
    use harness_protocol::{
        ConcurrencyClass, ProtocolError, ToolExecContext, ToolInvocation, ToolMutability,
        ToolOutput, ToolRegistry, ToolSpec,
    };
    use serde_json::json;

    use super::*;

    struct DummyTool {
        name: &'static str,
        description: &'static str,
        mutability: ToolMutability,
    }

    impl DummyTool {
        const fn read_only(name: &'static str, description: &'static str) -> Self {
            Self {
                name,
                description,
                mutability: ToolMutability::ReadOnly,
            }
        }

        const fn mutating(
            name: &'static str,
            description: &'static str,
            mutability: ToolMutability,
        ) -> Self {
            Self {
                name,
                description,
                mutability,
            }
        }
    }

    impl Tool for DummyTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: self.name.into(),
                description: self.description.into(),
                input_schema: json!({"type": "object"}),
                mutability: self.mutability,
                concurrency: ConcurrencyClass::Parallel,
            }
        }

        fn execute(
            &self,
            _call: ToolInvocation,
            _ctx: ToolExecContext,
        ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
            Box::pin(async { Ok(ToolOutput::ok("dummy")) })
        }
    }

    #[test]
    fn lazy_catalog_hides_tools_until_search_and_load() {
        let registry = LocalToolRegistry::new();
        registry
            .register(Arc::new(DummyTool::read_only("fs_read", "read a file")))
            .expect("visible");
        registry
            .register_lazy(Arc::new(DummyTool::read_only(
                "sqlmap_scan",
                "SQL injection scanner for web apps",
            )))
            .expect("lazy");
        registry
            .register_lazy(Arc::new(DummyTool::read_only(
                "whatweb_scan",
                "web technology fingerprinting",
            )))
            .expect("lazy2");

        assert_eq!(registry.specs().len(), 1);
        assert!(registry.get("sqlmap_scan").is_none());
        assert_eq!(registry.catalog_size(), 2);

        let hits = registry.search_catalog("sql injection", 5);
        assert_eq!(hits[0].0.name, "sqlmap_scan");
        assert!(!hits[0].1);
        assert_eq!(registry.search_catalog("*", 10).len(), 2);

        let spec = registry.load("sqlmap_scan").expect("load");
        assert_eq!(spec.name, "sqlmap_scan");
        assert!(registry.get("sqlmap_scan").is_some());
        assert_eq!(registry.specs().len(), 2);
        let hits = registry.search_catalog("sql injection", 5);
        assert!(hits[0].1);

        registry.unload("sqlmap_scan").expect("unload");
        assert_eq!(registry.specs().len(), 1);
        assert!(registry.unload("fs_read").is_err());
        assert!(registry.load("does-not-exist").is_err());
    }

    #[test]
    fn capability_ceiling_cannot_be_widened_by_lazy_load_register_or_child_filter() {
        let registry = LocalToolRegistry::new();
        registry
            .register(Arc::new(DummyTool::read_only("fs_read", "read a file")))
            .expect("fs_read");
        registry
            .register(Arc::new(DummyTool::mutating(
                "exec_cmd",
                "execute process",
                ToolMutability::ExecutesProcess,
            )))
            .expect("exec_cmd");
        registry
            .register_lazy(Arc::new(DummyTool::mutating(
                "net_probe",
                "outbound network scanner",
                ToolMutability::Network,
            )))
            .expect("net_probe");

        let ro_view = registry.with_capability(&ToolCapability::read_only());
        assert_eq!(ro_view.specs().len(), 1);
        assert_eq!(ro_view.specs()[0].name, "fs_read");
        assert!(ro_view.get("exec_cmd").is_none());
        assert!(
            ro_view
                .register(Arc::new(DummyTool::read_only("extra", "x")))
                .is_err()
        );

        // Scoped view inherits ceiling and blocks loading network tools.
        let scoped = ro_view.scoped_view().expect("scoped view");
        assert!(scoped.get("net_probe").is_none());
        assert!(scoped.get("exec_cmd").is_none());

        // None preset denies everything even after parent registers new tools.
        let none_view = registry.with_capability(&ToolCapability::none());
        registry
            .register(Arc::new(DummyTool::read_only("later_tool", "added later")))
            .expect("later_tool");
        assert!(none_view.specs().is_empty(), "deny_all must hide all tools");
        assert!(none_view.get("later_tool").is_none());

        // Disjoint nested allow_names collapses to deny-all (never widens).
        let mut a = ToolFilter::default();
        a.allow_names.insert("fs_read".into());
        let mut b = ToolFilter::default();
        b.allow_names.insert("later_tool".into());
        let narrowed = registry.filtered(a).filtered(b);
        assert!(narrowed.specs().is_empty(), "nested ceiling must not widen");
        assert!(narrowed.get("fs_read").is_none());
        assert!(narrowed.get("later_tool").is_none());
    }
}
