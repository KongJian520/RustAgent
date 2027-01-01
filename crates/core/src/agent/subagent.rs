//! In-process subagent delegation types, permission filtering, and result
//! envelope formatting.

use serde::{Deserialize, Serialize};

use crate::model::{ModelRef, ReasoningEffort, TokenUsage};

/// Default maximum steps a delegated subagent may take.
pub const DEFAULT_SUBAGENT_MAX_STEPS: usize = 15;
/// Default wall-clock timeout (in seconds) for a delegated subagent.
pub const DEFAULT_SUBAGENT_TIMEOUT_SECS: u64 = 180;
/// Maximum concurrent subagents allowed within one parent turn.
pub const DEFAULT_SUBAGENT_CONCURRENCY: usize = 4;

/// Permission boundary applied to a delegated subagent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentMode {
    /// Exposes only read-only tools (auto-allowed, zero destructive risk).
    #[default]
    ReadOnly,
    /// Inherits the parent preset's toolset (minus recursion/todo mutators),
    /// routing mutating calls through the parent session's approval broker.
    Inherit,
}

impl SubagentMode {
    /// Canonical snake-case identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Inherit => "inherit",
        }
    }
}

/// Request passed to a [`SubagentRunner`](crate::tools::SubagentRunner).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRequest {
    /// Short task title shown in the parent UI card.
    pub label: String,
    /// Concrete task instructions for the subagent.
    pub prompt: String,
    /// Tool permission mode (`read_only` or `inherit`).
    pub mode: SubagentMode,
    /// Optional preset identifier from `PresetRegistry` to reuse as the child role.
    pub preset_id: Option<String>,
    /// Optional model override (`"provider/model"` or `"model"` inheriting parent provider).
    pub model: Option<String>,
    /// Optional reasoning effort override.
    pub reasoning_effort: Option<ReasoningEffort>,
}

/// Completion state of a delegated subagent run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentStatus {
    /// The subagent produced a final answer normally.
    Completed,
    /// The subagent stopped after hitting its step budget.
    MaxStepsReached,
}

impl SubagentStatus {
    /// Canonical snake-case identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::MaxStepsReached => "max_steps_reached",
        }
    }
}

/// Summary returned from a completed subagent execution to the parent tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentResult {
    /// Short task title echoed from the request.
    pub label: String,
    /// Effective permission mode.
    pub mode: SubagentMode,
    /// Preset identifier actually used.
    pub preset_id: String,
    /// Model actually used.
    pub model: ModelRef,
    /// Final textual summary produced by the subagent.
    pub summary: String,
    /// Number of model steps executed by the subagent.
    pub steps_executed: usize,
    /// Number of tool calls invoked by the subagent.
    pub tool_calls_count: usize,
    /// Total tokens consumed by the subagent (isolated from parent `last_context`).
    pub usage: TokenUsage,
    /// Whether the subagent completed cleanly or hit its step budget.
    pub status: SubagentStatus,
}

/// Soft system-prompt guidance appended when `subagent` is available.
pub const SUBAGENT_SYSTEM_PROMPT_GUIDANCE: &str = "\
## Subagent Delegation (`subagent`)
- For broad codebase research, multi-page web exploration, or independent read-only review, delegate focused subtasks to `subagent` (default `mode: \"read_only\"`) so intermediate output stays out of the main context.
- You may issue multiple `subagent` calls in a single turn to run independent investigations in parallel.
- Set `preset_id` to reuse any built-in or user-configured preset as the subagent's role, and use `mode: \"inherit\"` only when the subtask must edit files or run commands (approvals still apply).";

/// Returns `true` if `name` is allowed for a `read_only` subagent.
///
/// Explicitly blocks `"subagent"` (anti-recursion depth = 1) and `"todo_write"`
/// (parent turn owns its task list).
#[must_use]
pub fn is_subagent_read_only_tool(name: &str) -> bool {
    if matches!(name, "subagent" | "todo_write") {
        return false;
    }
    crate::tool_policy::is_read_only_tool(name) || matches!(name, "web_fetch" | "search_web")
}

/// Sanitizes an attribute value so quotes and newlines cannot break the envelope.
fn sanitize_attr(raw: &str) -> String {
    raw.replace(['\r', '\n'], " ")
        .replace('"', "'")
        .replace(['<', '>'], "")
        .trim()
        .to_owned()
}

/// Formats a [`SubagentResult`] into a compact XML-like envelope consumed by
/// both the parent LLM and the frontend `SubagentResultView` card.
#[must_use]
pub fn format_subagent_envelope(result: &SubagentResult) -> String {
    let label = sanitize_attr(&result.label);
    let preset = sanitize_attr(&result.preset_id);
    let model = format!("{}/{}", result.model.provider_id, result.model.model_id);
    let model_attr = sanitize_attr(&model);
    let body = if result.summary.trim().is_empty() {
        "(subagent returned no text summary)"
    } else {
        result.summary.trim()
    };
    format!(
        "<subagent label=\"{label}\" mode=\"{}\" preset=\"{preset}\" model=\"{model_attr}\" status=\"{}\" steps=\"{}\" tool_calls=\"{}\" tokens=\"{}\">\n{body}\n</subagent>",
        result.mode.as_str(),
        result.status.as_str(),
        result.steps_executed,
        result.tool_calls_count,
        result.usage.total_tokens,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ModelId, ProviderId};

    #[test]
    fn read_only_filter_allows_research_and_blocks_mutators_and_recursion() {
        assert!(is_subagent_read_only_tool("read"));
        assert!(is_subagent_read_only_tool("glob"));
        assert!(is_subagent_read_only_tool("grep"));
        assert!(is_subagent_read_only_tool("read_image"));
        assert!(is_subagent_read_only_tool("web_fetch"));
        assert!(is_subagent_read_only_tool("search_web"));
        assert!(is_subagent_read_only_tool("current_time"));
        assert!(!is_subagent_read_only_tool("write"));
        assert!(!is_subagent_read_only_tool("edit"));
        assert!(!is_subagent_read_only_tool("exec"));
        assert!(!is_subagent_read_only_tool("subagent"));
        assert!(!is_subagent_read_only_tool("todo_write"));
    }

    #[test]
    fn envelope_formats_metadata_and_sanitizes_label_attributes() {
        let result = SubagentResult {
            label: "check \"locks\"\n<tag>".to_owned(),
            mode: SubagentMode::ReadOnly,
            preset_id: "standard".to_owned(),
            model: ModelRef::new(
                ProviderId::new("openai").expect("provider"),
                ModelId::new("gpt-5").expect("model"),
            ),
            summary: "Found two lock sites.".to_owned(),
            steps_executed: 3,
            tool_calls_count: 5,
            usage: TokenUsage {
                prompt_tokens: 300,
                completion_tokens: 120,
                total_tokens: 420,
                cached_tokens: 0,
                cache_creation_tokens: 0,
                reasoning_tokens: 0,
            },
            status: SubagentStatus::Completed,
        };
        let env = format_subagent_envelope(&result);
        assert!(env.starts_with(
            "<subagent label=\"check 'locks' tag\" mode=\"read_only\" preset=\"standard\" model=\"openai/gpt-5\" status=\"completed\" steps=\"3\" tool_calls=\"5\" tokens=\"420\">\n"
        ));
        assert!(env.ends_with("\nFound two lock sites.\n</subagent>"));
    }
}
