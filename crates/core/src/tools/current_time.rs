//! Built-in `current_time` tool.

use async_trait::async_trait;
use jiff::Timestamp;
use serde_json::{Value, json};

use crate::tool::{Tool, ToolOutput, ToolSpec};

/// Built-in tool that returns the current UTC time as an RFC 3339 timestamp.
pub struct CurrentTimeTool;

#[async_trait]
impl Tool for CurrentTimeTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "current_time".to_owned(),
            description: "Get the current UTC time formatted as RFC 3339.".to_owned(),
            schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        }
    }

    async fn call(&self, _arguments: Value) -> ToolOutput {
        ToolOutput::success(format!("{:.0}", Timestamp::now()))
    }
}
