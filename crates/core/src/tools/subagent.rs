//! Built-in `subagent` tool for delegating focused tasks to isolated in-process
//! child agents with `read_only` or `inherit` tool boundaries and preset reuse.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agent::subagent::{SubagentMode, SubagentRequest, format_subagent_envelope};
use crate::model::ReasoningEffort;
use crate::tools::{Tool, ToolContext, ToolOutput, ToolSpec};

/// Model-facing tool name for delegating a subtask to a child agent.
pub const SUBAGENT_TOOL_NAME: &str = "subagent";

/// Built-in tool that runs an isolated in-process subagent and returns its
/// structured summary envelope.
#[derive(Debug, Default)]
pub struct SubagentTool;

#[derive(Debug, Deserialize)]
struct SubagentArgs {
    label: String,
    prompt: String,
    #[serde(default)]
    mode: SubagentMode,
    #[serde(default)]
    preset_id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    reasoning_effort: Option<String>,
}

fn parse_reasoning_effort(raw: Option<&str>) -> Result<Option<ReasoningEffort>, String> {
    let Some(value) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    match value.to_ascii_lowercase().as_str() {
        "none" | "zero" => Ok(Some(ReasoningEffort::Zero)),
        "minimal" => Ok(Some(ReasoningEffort::Minimal)),
        "low" => Ok(Some(ReasoningEffort::Low)),
        "medium" => Ok(Some(ReasoningEffort::Medium)),
        "high" => Ok(Some(ReasoningEffort::High)),
        "xhigh" => Ok(Some(ReasoningEffort::XHigh)),
        "max" => Ok(Some(ReasoningEffort::Max)),
        other => Err(format!(
            "unsupported `reasoning_effort` value `{other}` (expected none, minimal, low, medium, high, xhigh, or max)"
        )),
    }
}

#[async_trait]
impl Tool for SubagentTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: SUBAGENT_TOOL_NAME.to_owned(),
            description: "Delegate a focused subtask to an isolated in-process subagent. \
                          Intermediate tool calls stay inside the subagent's own context and only \
                          its final summary is returned. Multiple `subagent` calls in one turn \
                          execute in parallel."
                .to_owned(),
            schema: json!({
                "type": "object",
                "properties": {
                    "label": {
                        "type": "string",
                        "description": "Short task title displayed on the subagent card (e.g. 'Audit SQLite locks')."
                    },
                    "prompt": {
                        "type": "string",
                        "description": "Concrete instructions, scope, and desired output format for the subagent."
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["read_only", "inherit"],
                        "description": "Permission boundary. `read_only` (default) allows only read/search/web tools; `inherit` exposes the preset's tools with approvals."
                    },
                    "preset_id": {
                        "type": "string",
                        "description": "Optional preset id from Presets to reuse as the subagent's role and system prompt."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional model override (`provider_id/model_id` or `model_id` inheriting parent provider)."
                    },
                    "reasoning_effort": {
                        "type": "string",
                        "enum": ["none", "minimal", "low", "medium", "high", "xhigh", "max"],
                        "description": "Optional reasoning effort override for this subagent."
                    }
                },
                "required": ["label", "prompt"],
                "additionalProperties": false
            }),
        }
    }

    async fn call(&self, context: &ToolContext, arguments: Value) -> ToolOutput {
        let parsed: SubagentArgs = match serde_json::from_value(arguments) {
            Ok(args) => args,
            Err(error) => {
                return ToolOutput::error(format!("invalid `subagent` arguments: {error}"));
            }
        };

        let label = parsed.label.trim().to_owned();
        if label.is_empty() {
            return ToolOutput::error("`subagent` requires a non-empty `label`");
        }
        let prompt = parsed.prompt.trim().to_owned();
        if prompt.is_empty() {
            return ToolOutput::error("`subagent` requires a non-empty `prompt`");
        }

        let Some(runner) = &context.subagent_runner else {
            return ToolOutput::error("subagent execution is unavailable in this context");
        };

        let reasoning_effort = match parse_reasoning_effort(parsed.reasoning_effort.as_deref()) {
            Ok(effort) => effort,
            Err(error) => return ToolOutput::error(error),
        };

        let request = SubagentRequest {
            label,
            prompt,
            mode: parsed.mode,
            preset_id: parsed
                .preset_id
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty()),
            model: parsed
                .model
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty()),
            reasoning_effort,
        };

        match runner.run(request, context.cancel.clone()).await {
            Ok(result) => ToolOutput::success(format_subagent_envelope(&result)),
            Err(error) => ToolOutput::error(error),
        }
    }
}
