//! Built-in agent presets and the per-session preset registry.

use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;

use harness_core::agent::{estimate_text_tokens, estimate_tool_spec_tokens};
use harness_core::fs_tools::{EditFileTool, ReadFileTool, WriteFileTool};
use harness_core::{
    Agent, AgentContext, ChatModel, CurrentTimeTool, ModelOptions, PresetId, ReActExecutor,
    ToolRegistry,
};
use serde::Serialize;

/// Identifier of the built-in default preset.
pub const STANDARD_PRESET_ID: &str = "standard";
/// Identifier of the built-in minimal preset.
pub const MINIMAL_PRESET_ID: &str = "minimal";

const MINIMAL_SYSTEM_PROMPT: &str = "You are a helpful software engineer assistant.";
const STANDARD_DESCRIPTION: &str = "General-purpose assistant with time and workspace file tools.";
const MINIMAL_DESCRIPTION: &str = "Software engineering assistant with workspace file tools only.";

/// Public metadata describing one agent preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PresetInfo {
    /// Stable preset identifier accepted when creating a session.
    pub id: String,
    /// Human-readable preset name.
    pub name: String,
    /// Short human-readable preset description.
    pub description: String,
    /// Model-facing names of the tools exposed by the preset.
    pub tools: Vec<String>,
}

struct PresetEntry {
    info: PresetInfo,
    agent: Agent,
    fixed_context_tokens: u64,
}

/// Registry of available agent presets.
///
/// Each preset owns a fully configured [`Agent`] sharing the process chat
/// model and model options while keeping its own tool registry, system prompt,
/// and `ReAct` executor.
pub struct PresetRegistry {
    entries: Vec<PresetEntry>,
}

impl PresetRegistry {
    /// Builds the built-in `standard` and `minimal` presets.
    ///
    /// `standard` uses `configured_system_prompt` and exposes `current_time`
    /// plus the workspace file tools (`read`, `write`, `edit`). `minimal` uses
    /// a fixed system prompt and exposes the workspace file tools only.
    #[must_use]
    pub fn new(
        model: Arc<dyn ChatModel>,
        workspace_root: impl AsRef<Path>,
        model_options: ModelOptions,
        configured_system_prompt: Option<String>,
        max_steps: NonZeroUsize,
    ) -> Self {
        let root = workspace_root.as_ref().to_path_buf();

        let standard_tools = tool_registry(&root, true);
        let standard_info = PresetInfo {
            id: STANDARD_PRESET_ID.to_owned(),
            name: "Standard".to_owned(),
            description: STANDARD_DESCRIPTION.to_owned(),
            tools: expected_tool_names(true),
        };
        let standard_fixed_tokens =
            fixed_context_tokens(configured_system_prompt.as_deref(), &standard_tools);
        let standard_agent = build_agent(
            Arc::clone(&model),
            standard_tools,
            configured_system_prompt.map(Arc::from),
            model_options.clone(),
            max_steps,
        );

        let minimal_tools = tool_registry(&root, false);
        let minimal_info = PresetInfo {
            id: MINIMAL_PRESET_ID.to_owned(),
            name: "Minimal".to_owned(),
            description: MINIMAL_DESCRIPTION.to_owned(),
            tools: expected_tool_names(false),
        };
        let minimal_fixed_tokens =
            fixed_context_tokens(Some(MINIMAL_SYSTEM_PROMPT), &minimal_tools);
        let minimal_agent = build_agent(
            model,
            minimal_tools,
            Some(Arc::from(MINIMAL_SYSTEM_PROMPT)),
            model_options,
            max_steps,
        );

        Self {
            entries: vec![
                PresetEntry {
                    info: standard_info,
                    agent: standard_agent,
                    fixed_context_tokens: standard_fixed_tokens,
                },
                PresetEntry {
                    info: minimal_info,
                    agent: minimal_agent,
                    fixed_context_tokens: minimal_fixed_tokens,
                },
            ],
        }
    }

    /// Wraps an externally constructed agent as the sole `standard` preset.
    ///
    /// Used when callers supply their own [`Agent`] instead of the built-in
    /// workspace file tools. The agent is returned unchanged by
    /// [`Self::agent_for`]; the preset metadata mirrors the built-in
    /// `standard` preset.
    #[must_use]
    pub fn single_standard(agent: Agent) -> Self {
        let info = PresetInfo {
            id: STANDARD_PRESET_ID.to_owned(),
            name: "Standard".to_owned(),
            description: STANDARD_DESCRIPTION.to_owned(),
            tools: expected_tool_names(true),
        };
        Self {
            entries: vec![PresetEntry {
                info,
                agent,
                fixed_context_tokens: 0,
            }],
        }
    }

    /// Returns metadata for every registered preset in declaration order.
    #[must_use]
    pub fn definitions(&self) -> Vec<PresetInfo> {
        self.entries
            .iter()
            .map(|entry| entry.info.clone())
            .collect()
    }

    /// Returns the agent configured for `id`, or `None` when it is unknown.
    #[must_use]
    pub fn agent_for(&self, id: &PresetId) -> Option<Agent> {
        self.find(id).map(|entry| entry.agent.clone())
    }

    /// Reports whether `id` names a registered preset.
    #[must_use]
    pub fn contains(&self, id: &PresetId) -> bool {
        self.find(id).is_some()
    }

    /// Returns the conservative estimate of fixed prompt tokens for `id`.
    ///
    /// The estimate covers the preset's system prompt and exposed tool specs;
    /// callers add conversation message estimates to decide whether automatic
    /// compaction is due. Returns `None` for unknown presets. Presets wrapped
    /// with [`Self::single_standard`] report `0` because an externally supplied
    /// [`Agent`] does not expose its system prompt or tool schemas.
    #[must_use]
    pub fn fixed_context_tokens(&self, id: &PresetId) -> Option<u64> {
        self.find(id).map(|entry| entry.fixed_context_tokens)
    }

    fn find(&self, id: &PresetId) -> Option<&PresetEntry> {
        self.entries
            .iter()
            .find(|entry| entry.info.id == id.as_str())
    }
}

fn fixed_context_tokens(system_prompt: Option<&str>, tools: &ToolRegistry) -> u64 {
    let prompt_tokens = system_prompt.map_or(0, estimate_text_tokens);
    tools
        .specs()
        .iter()
        .map(estimate_tool_spec_tokens)
        .fold(prompt_tokens, u64::saturating_add)
}

fn tool_registry(workspace_root: &Path, include_current_time: bool) -> ToolRegistry {
    let mut tools = ToolRegistry::new();
    if include_current_time {
        tools.register(Arc::new(CurrentTimeTool));
    }
    tools.register(Arc::new(ReadFileTool::new(workspace_root.to_path_buf())));
    tools.register(Arc::new(WriteFileTool::new(workspace_root.to_path_buf())));
    tools.register(Arc::new(EditFileTool::new(workspace_root.to_path_buf())));
    tools
}

fn expected_tool_names(include_current_time: bool) -> Vec<String> {
    let mut names = Vec::new();
    if include_current_time {
        names.push("current_time".to_owned());
    }
    names.extend(["read", "write", "edit"].into_iter().map(str::to_owned));
    names
}

fn build_agent(
    model: Arc<dyn ChatModel>,
    tools: ToolRegistry,
    system_prompt: Option<Arc<str>>,
    model_options: ModelOptions,
    max_steps: NonZeroUsize,
) -> Agent {
    let context = Arc::new(AgentContext {
        model,
        tools: Arc::new(tools),
        system_prompt,
        model_options,
    });
    Agent::new(context, Arc::new(ReActExecutor::new(max_steps)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_named_tools(include_current_time: bool) {
        assert_eq!(
            expected_tool_names(include_current_time),
            if include_current_time {
                vec!["current_time", "read", "write", "edit"]
            } else {
                vec!["read", "write", "edit"]
            }
        );
    }

    #[test]
    fn expected_tool_names_lists_whitelisted_tools_in_order() {
        assert_named_tools(true);
        assert_named_tools(false);
    }
}
