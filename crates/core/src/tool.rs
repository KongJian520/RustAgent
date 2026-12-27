//! Tool contracts, built-in implementations, and the tool registry.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use jiff::Timestamp;
use serde_json::{Map, Value};

/// Provider-neutral description of a tool exposed to a model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    /// Tool name.
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// JSON Schema for tool arguments.
    pub schema: Value,
}

/// Outcome status of a tool execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    /// The tool completed normally.
    Success,
    /// The tool failed in a way that can be reported back to the model.
    Error,
}

/// Result returned from a tool to the model loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    /// Whether the tool succeeded or failed.
    pub status: ToolStatus,
    /// Text content sent back to the model as the tool result.
    pub content: String,
}

impl ToolOutput {
    /// Creates a successful tool output.
    #[must_use]
    pub fn success(content: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Success,
            content: content.into(),
        }
    }

    /// Creates an error output that is still returned to the model.
    #[must_use]
    pub fn error(content: impl Into<String>) -> Self {
        Self {
            status: ToolStatus::Error,
            content: content.into(),
        }
    }
}

/// A tool that can be advertised to and invoked by the model.
#[async_trait]
pub trait Tool: Send + Sync {
    /// Returns the model-facing tool specification.
    fn spec(&self) -> ToolSpec;

    /// Executes the tool with JSON arguments supplied by the model.
    async fn call(&self, arguments: Value) -> ToolOutput;
}

/// Registry of tools indexed by their model-facing name.
#[derive(Default)]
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
}

/// Built-in tool that returns the current UTC time as an RFC 3339 timestamp.
pub struct CurrentTimeTool;

#[async_trait]
impl Tool for CurrentTimeTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "current_time".to_owned(),
            description: "Get the current UTC time formatted as RFC 3339.".to_owned(),
            schema: empty_object_schema(),
        }
    }

    async fn call(&self, _arguments: Value) -> ToolOutput {
        ToolOutput::success(format!("{:.0}", Timestamp::now()))
    }
}

fn empty_object_schema() -> Value {
    let mut schema = Map::new();
    schema.insert("type".to_owned(), Value::String("object".to_owned()));
    schema.insert("properties".to_owned(), Value::Object(Map::new()));
    schema.insert("additionalProperties".to_owned(), Value::Bool(false));
    Value::Object(schema)
}
