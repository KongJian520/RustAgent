//! Registry of available tools indexed by model-facing name.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::tools::{Tool, ToolSpec};

/// Registry of tools indexed by their model-facing name.
#[derive(Clone, Default)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or replaces a tool by its specification name.
    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        let name = tool.spec().name;
        self.tools.insert(name, tool);
    }

    /// Returns model-facing specifications for all registered tools.
    #[must_use]
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.tools.values().map(|tool| tool.spec()).collect()
    }

    /// Looks up a tool by name.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    /// Retains only tools whose model-facing name satisfies `predicate`.
    pub fn retain(&mut self, mut predicate: impl FnMut(&str) -> bool) {
        self.tools.retain(|name, _| predicate(name));
    }
}
