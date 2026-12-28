//! Helpers for repairing tool-call groups left incomplete by cancelled,
//! failed, or crashed turns.

use crate::{ContentPart, Message, Role, ToolCall};

/// Tool result content recorded when a tool call did not finish.
pub(super) const SYNTHETIC_TOOL_RESULT_CONTENT: &str =
    "Tool execution did not complete because the turn was cancelled or failed.";

/// Builds the synthetic error result recorded for an unfinished tool call.
pub(super) fn synthetic_tool_result(call: &ToolCall) -> Message {
    Message::tool_result(call, SYNTHETIC_TOOL_RESULT_CONTENT, true)
}

/// Returns assistant tool calls in `messages` that have no matching tool result,
/// preserving the order in which they were issued.
pub(super) fn unresolved_tool_calls(messages: &[Message]) -> Vec<ToolCall> {
    let mut pending: Vec<ToolCall> = Vec::new();
    for message in messages {
        for part in &message.parts {
            match part {
                ContentPart::ToolCall(call) if message.role == Role::Assistant => {
                    if !pending
                        .iter()
                        .any(|existing| existing.call_id == call.call_id)
                    {
                        pending.push(call.clone());
                    }
                }
                ContentPart::ToolResult { call_id, .. } => {
                    pending.retain(|call| &call.call_id != call_id);
                }
                _ => {}
            }
        }
    }
    pending
}
