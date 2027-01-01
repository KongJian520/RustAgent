//! Built-in `todo_write` tool allowing the model to maintain a structured
//! session task list with optimistic concurrency and single-active-item checks.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agent::todo::{TodoItem, TodoStatus};
use crate::tools::{Tool, ToolContext, ToolOutput, ToolSpec};

/// Model-facing tool name for updating the session todo list.
pub const TODO_WRITE_TOOL_NAME: &str = "todo_write";

/// Built-in tool that replaces the session's structured todo list atomically.
#[derive(Debug, Default)]
pub struct TodoWriteTool;

#[derive(Debug, Deserialize)]
struct TodoWriteArgs {
    items: Vec<TodoItem>,
    #[serde(default)]
    expected_revision: Option<u64>,
}

#[async_trait]
impl Tool for TodoWriteTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: TODO_WRITE_TOOL_NAME.to_owned(),
            description: "Replace the session's structured task list to track multi-step work. \
                          Always send the complete list with stable item IDs and keep at most one \
                          item `in_progress` at a time."
                .to_owned(),
            schema: json!({
                "type": "object",
                "properties": {
                    "items": {
                        "type": "array",
                        "description": "Complete ordered list of task items.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {
                                    "type": "string",
                                    "description": "Stable unique identifier for this item (e.g. '1', 'store')."
                                },
                                "content": {
                                    "type": "string",
                                    "description": "Short imperative description of the step."
                                },
                                "status": {
                                    "type": "string",
                                    "enum": ["pending", "in_progress", "completed", "cancelled"],
                                    "description": "Current lifecycle status of the item."
                                }
                            },
                            "required": ["id", "content", "status"],
                            "additionalProperties": false
                        }
                    },
                    "expected_revision": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Optional optimistic concurrency revision from the previous update."
                    }
                },
                "required": ["items"],
                "additionalProperties": false
            }),
        }
    }

    async fn call(&self, context: &ToolContext, arguments: Value) -> ToolOutput {
        let parsed: TodoWriteArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => {
                return ToolOutput::error(format!("invalid `todo_write` arguments: {error}"));
            }
        };

        let Some(sink) = &context.todo_sink else {
            return ToolOutput::error("todo list storage is unavailable in this execution context");
        };

        match sink
            .update_todos(parsed.items, parsed.expected_revision)
            .await
        {
            Ok(outcome) => {
                let counts = outcome.list.counts();
                let active = outcome
                    .list
                    .items
                    .iter()
                    .find(|item| item.status == TodoStatus::InProgress)
                    .map(|item| item.content.as_str());
                let active_note =
                    active.map_or_default(|content| format!(", in_progress: \"{content}\""));
                let noop_note = if outcome.meaningful {
                    ""
                } else {
                    " (unchanged)"
                };
                ToolOutput::success(format!(
                    "Todo list updated (revision {}, {}/{} completed{active_note}){noop_note}",
                    outcome.list.revision,
                    counts.completed,
                    counts.active_total(),
                ))
            }
            Err(error) => ToolOutput::error(error),
        }
    }
}
