use std::sync::Arc;

use harness_core::{CurrentTimeTool, Tool as _, ToolContext, ToolRegistry, ToolStatus};
use serde_json::{Map, Value};

#[tokio::test]
async fn current_time_tool_returns_rfc3339_utc() {
    let context = ToolContext::new(".");
    let output = CurrentTimeTool
        .call(&context, Value::Object(Map::new()))
        .await;
    assert_eq!(output.status, ToolStatus::Success);
    assert!(
        output.content.ends_with('Z'),
        "expected UTC timestamp, got {}",
        output.content
    );
}

#[test]
fn registry_registers_and_looks_up_tools() {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(CurrentTimeTool));

    let specs = registry.specs();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].name, "current_time");
    assert!(registry.get("current_time").is_some());
    assert!(registry.get("missing").is_none());
}
