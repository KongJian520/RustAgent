//! In-memory [`ToolRegistry`] with an on-demand (lazy) tool catalog and filtered views.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use harness_protocol::{ProtocolError, Tool, ToolFilter, ToolRegistry, ToolSpec};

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
}

impl Default for LocalToolRegistry {
    fn default() -> Self {
        Self {
            inner: Arc::new(RegistryInner {
                visible: RwLock::new(BTreeMap::new()),
                catalog: Arc::new(RwLock::new(BTreeMap::new())),
            }),
            parent: None,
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
            .finish()
    }
}

impl LocalToolRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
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

    /// Number of hidden catalog tools.
    #[must_use]
    pub fn catalog_size(&self) -> usize {
        self.catalog_read().len()
    }

    /// All catalog tool specs (including ones currently loaded).
    #[must_use]
    pub fn catalog_specs(&self) -> Vec<ToolSpec> {
        self.catalog_read()
            .values()
            .map(|tool| tool.spec())
            .collect()
    }

    /// Whether `name` is currently visible to the model.
    #[must_use]
    pub fn is_loaded(&self, name: &str) -> bool {
        self.visible_read().contains_key(name)
    }

    /// Searches the catalog by whitespace-separated, case-insensitive query tokens.
    ///
    /// Returns up to `limit` `(spec, loaded)` pairs ordered by match score then name.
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
    /// Returns a message when `name` is not in the catalog.
    pub fn load(&self, name: &str) -> Result<ToolSpec, String> {
        let Some(tool) = self.catalog_read().get(name).cloned() else {
            return Err(format!(
                "no catalog tool named `{name}`; call tool_search first to discover names"
            ));
        };
        let spec = tool.spec();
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
    /// Returns a message when the tool is not part of the optional catalog or is not loaded.
    pub fn unload(&self, name: &str) -> Result<(), String> {
        if !self.catalog_read().contains_key(name) {
            return Err(format!(
                "`{name}` is not an optional catalog tool and cannot be unloaded"
            ));
        }
        if self.visible_write().remove(name).is_some() {
            Ok(())
        } else {
            Err(format!("`{name}` is not currently loaded"))
        }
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
    }

    fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.visible_read()
            .get(name)
            .cloned()
            .or_else(|| self.parent.as_ref().and_then(|parent| parent.get(name)))
    }

    fn register(&self, tool: Arc<dyn Tool>) -> Result<(), ProtocolError> {
        let name = tool.spec().name;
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
        let child = Arc::new(LocalToolRegistry {
            inner: Arc::new(RegistryInner {
                visible: RwLock::new(BTreeMap::new()),
                catalog: Arc::clone(&self.inner.catalog),
            }),
            parent: Some(Arc::new(self.clone())),
        });
        let weak = Arc::downgrade(&child);
        for tool in [
            Arc::new(crate::catalog::ToolSearchTool::new(weak.clone())) as Arc<dyn Tool>,
            Arc::new(crate::catalog::ToolLoadTool::new(weak.clone())),
            Arc::new(crate::catalog::ToolUnloadTool::new(weak)),
        ] {
            if let Err(err) = child.register(tool) {
                tracing::warn!(error = %err, "failed to install scoped tool meta-tools");
                return None;
            }
        }
        Some(child)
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
        if !filter.allow_names.is_empty() {
            if self.filter.allow_names.is_empty() {
                merged.allow_names = filter.allow_names;
            } else {
                merged.allow_names = self
                    .filter
                    .allow_names
                    .intersection(&filter.allow_names)
                    .cloned()
                    .collect::<BTreeSet<_>>();
            }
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

#[cfg(test)]
mod tests {
    use harness_kernel::BoxFuture;
    use harness_protocol::{
        ConcurrencyClass, ProtocolError, ToolExecContext, ToolInvocation, ToolOutput, ToolRegistry,
        ToolSpec,
    };
    use serde_json::json;

    use super::*;

    struct DummyTool {
        name: &'static str,
        description: &'static str,
    }

    impl Tool for DummyTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: self.name.into(),
                description: self.description.into(),
                input_schema: json!({"type": "object"}),
                mutability: harness_protocol::ToolMutability::ReadOnly,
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
            .register(Arc::new(DummyTool {
                name: "fs_read",
                description: "read a file",
            }))
            .expect("visible");
        registry
            .register_lazy(Arc::new(DummyTool {
                name: "sqlmap_scan",
                description: "SQL injection scanner for web apps",
            }))
            .expect("lazy");
        registry
            .register_lazy(Arc::new(DummyTool {
                name: "whatweb_scan",
                description: "web technology fingerprinting",
            }))
            .expect("lazy2");

        assert_eq!(
            registry.specs().len(),
            1,
            "lazy tool must not be sent to model"
        );
        assert!(registry.get("sqlmap_scan").is_none());
        assert_eq!(registry.catalog_size(), 2);

        let hits = registry.search_catalog("sql injection", 5);
        assert_eq!(hits[0].0.name, "sqlmap_scan");
        assert!(!hits[0].1, "not loaded yet");
        assert_eq!(registry.search_catalog("*", 10).len(), 2);

        let spec = registry.load("sqlmap_scan").expect("load");
        assert_eq!(spec.name, "sqlmap_scan");
        assert!(registry.get("sqlmap_scan").is_some());
        assert_eq!(registry.specs().len(), 2, "loaded spec becomes visible");
        let hits = registry.search_catalog("sql injection", 5);
        assert!(hits[0].1, "hit is marked loaded");

        registry.unload("sqlmap_scan").expect("unload");
        assert_eq!(registry.specs().len(), 1);
        assert!(
            registry.unload("fs_read").is_err(),
            "builtin cannot be unloaded"
        );
        assert!(registry.load("does-not-exist").is_err());
    }
}
