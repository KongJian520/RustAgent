//! Built-in and custom agent presets, with optional TOML persistence.
//!
//! Built-in `standard` and `minimal` presets are always derived from the current
//! configured model and prompt. Custom presets are stored in memory behind an
//! `RwLock` and, when a store path is configured, persisted atomically to a
//! versioned TOML document containing only custom presets.

use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Write as _};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

use crate::agent::{estimate_text_tokens, estimate_tool_spec_tokens};
use crate::tools::{
    EditFileTool, ExecTool, GlobTool, GrepTool, ReadFileTool, ReadImageTool, WriteFileTool,
};
use crate::{
    Agent, AgentContext, ChatModel, CurrentTimeTool, ModelOptions, PresetId, ReActExecutor,
    ToolRegistry,
};

/// Identifier of the built-in default preset.
pub const STANDARD_PRESET_ID: &str = "standard";
/// Identifier of the built-in minimal preset.
pub const MINIMAL_PRESET_ID: &str = "minimal";

/// System prompt used by the built-in `minimal` preset.
pub const MINIMAL_SYSTEM_PROMPT: &str = "You are a helpful software engineer assistant.";
const STANDARD_DESCRIPTION: &str = "General-purpose assistant with time and workspace file tools.";
const MINIMAL_DESCRIPTION: &str = "Software engineering assistant with workspace file tools only.";

const PRESET_STORE_VERSION: u32 = 1;

/// Reasonable input bounds keeping preset metadata and prompts bounded.
const MAX_PRESET_NAME_CHARS: usize = 128;
const MAX_PRESET_DESCRIPTION_CHARS: usize = 1_024;
const MAX_SYSTEM_PROMPT_CHARS: usize = 32_768;

/// Public metadata describing one agent preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct PresetInfo {
    /// Stable preset identifier accepted when creating a session.
    pub id: String,
    /// Human-readable preset name.
    pub name: String,
    /// Short human-readable preset description.
    pub description: String,
    /// Model-facing names of the tools exposed by the preset, sorted by name.
    pub tools: Vec<String>,
    /// Effective system prompt for this preset, when one is configured.
    pub system_prompt: Option<String>,
    /// Whether this is a read-only built-in preset.
    pub builtin: bool,
}

/// Public metadata describing one tool that presets may expose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(rename = "ToolInfo")]
pub struct PresetToolInfo {
    /// Model-facing tool name.
    pub name: String,
    /// Human-readable tool description.
    pub description: String,
}

/// Mutable fields used to create or update a custom preset.
///
/// The `id` field is used by [`PresetRegistry::create_custom`] and ignored by
/// [`PresetRegistry::update_custom`], which takes the identifier separately.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PresetDraft {
    /// Custom preset identifier.
    pub id: String,
    /// Human-readable preset name.
    pub name: String,
    /// Short human-readable preset description.
    pub description: String,
    /// Optional system prompt override for this preset.
    pub system_prompt: Option<String>,
    /// Tools exposed by the preset; must be available tool names.
    pub tools: Vec<String>,
}

/// Errors returned by custom preset CRUD operations.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PresetError {
    /// Validation of an identifier, metadata field, prompt, or tool failed.
    #[error("invalid preset: {0}")]
    Invalid(String),
    /// A preset with this identifier already exists.
    #[error("preset already exists: {0}")]
    AlreadyExists(String),
    /// No preset with this identifier exists.
    #[error("preset not found: {0}")]
    NotFound(String),
    /// Built-in presets cannot be modified or deleted.
    #[error("built-in preset is read-only: {0}")]
    Builtin(String),
    /// Persisting or loading the preset store failed, or it is unavailable.
    #[error("preset store error: {0}")]
    Store(String),
}

struct PresetEntry {
    info: PresetInfo,
    agent: Agent,
    fixed_context_tokens: u64,
    /// Tool-schema token estimate, or `None` when the agent is externally
    /// supplied and its tool schemas cannot be inspected.
    tool_tokens: Option<u64>,
}

struct PresetBuilder {
    model: Arc<dyn ChatModel>,
    max_steps: NonZeroUsize,
}

/// Registry of available agent presets.
///
/// Built-in presets are immutable and always listed first. Custom presets can
/// be created, updated, and deleted at runtime; when a store path is configured
/// every mutation is persisted atomically before it becomes visible.
pub struct PresetRegistry {
    entries: RwLock<Vec<PresetEntry>>,
    model_options: ModelOptions,
    builder: Option<PresetBuilder>,
    store_path: Option<PathBuf>,
    mcp_manager: Option<Arc<crate::mcp::McpManager>>,
    skill_registry: Option<Arc<crate::skills::SkillRegistry>>,
    web_tools: Option<(
        Arc<crate::web_tools::WebToolsStore>,
        Arc<dyn crate::credential::CredentialStore>,
    )>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetStoreFile {
    version: u32,
    #[serde(default)]
    presets: Vec<StoredPreset>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPreset {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    system_prompt: Option<String>,
    #[serde(default)]
    tools: Vec<String>,
}

impl StoredPreset {
    fn into_draft(self) -> PresetDraft {
        PresetDraft {
            id: self.id,
            name: self.name,
            description: self.description,
            system_prompt: self.system_prompt,
            tools: self.tools,
        }
    }
}

impl From<&PresetInfo> for StoredPreset {
    fn from(info: &PresetInfo) -> Self {
        Self {
            id: info.id.clone(),
            name: info.name.clone(),
            description: info.description.clone(),
            system_prompt: info.system_prompt.clone(),
            tools: info.tools.clone(),
        }
    }
}

struct NormalizedPreset {
    name: String,
    description: String,
    system_prompt: Option<String>,
    tools: Vec<String>,
}

/// Returns metadata for every built-in tool custom presets may expose, sorted
/// by tool name.
#[must_use]
pub fn available_tools() -> Vec<PresetToolInfo> {
    all_tool_registry()
        .specs()
        .into_iter()
        .map(|spec| PresetToolInfo {
            name: spec.name,
            description: spec.description,
        })
        .collect()
}

impl PresetRegistry {
    /// Builds the built-in `standard` and `minimal` presets.
    ///
    /// `standard` uses `configured_system_prompt` and exposes `current_time`
    /// plus the workspace file tools (`read`, `write`, `edit`). `minimal` uses
    /// a fixed system prompt and exposes the workspace file tools only.
    ///
    /// The returned registry stores custom presets in memory only; chain
    /// [`Self::with_store_path`] to load and persist them.
    #[must_use]
    pub fn new(
        model: Arc<dyn ChatModel>,
        model_options: ModelOptions,
        configured_system_prompt: Option<String>,
        max_steps: NonZeroUsize,
    ) -> Self {
        let configured_system_prompt = configured_system_prompt
            .map(|prompt| prompt.trim().to_owned())
            .filter(|prompt| !prompt.is_empty());

        let standard_tools = all_tool_registry();
        let standard_tool_tokens = estimate_tool_tokens(&standard_tools);
        let standard_prompt_tokens = configured_system_prompt
            .as_deref()
            .map_or(0, estimate_text_tokens);
        let standard_info = PresetInfo {
            id: STANDARD_PRESET_ID.to_owned(),
            name: "Standard".to_owned(),
            description: STANDARD_DESCRIPTION.to_owned(),
            tools: tool_names(&standard_tools),
            system_prompt: configured_system_prompt.clone(),
            builtin: true,
        };
        let standard_agent = build_agent(
            Arc::clone(&model),
            standard_tools,
            configured_system_prompt.map(Arc::from),
            model_options.clone(),
            max_steps,
        );

        let minimal_tools = tool_registry_for(&[
            "edit".to_owned(),
            "glob".to_owned(),
            "grep".to_owned(),
            "read".to_owned(),
            "read_image".to_owned(),
            "write".to_owned(),
        ]);
        let minimal_tool_tokens = estimate_tool_tokens(&minimal_tools);
        let minimal_prompt_tokens = estimate_text_tokens(MINIMAL_SYSTEM_PROMPT);
        let minimal_info = PresetInfo {
            id: MINIMAL_PRESET_ID.to_owned(),
            name: "Minimal".to_owned(),
            description: MINIMAL_DESCRIPTION.to_owned(),
            tools: tool_names(&minimal_tools),
            system_prompt: Some(MINIMAL_SYSTEM_PROMPT.to_owned()),
            builtin: true,
        };
        let minimal_agent = build_agent(
            Arc::clone(&model),
            minimal_tools,
            Some(Arc::from(MINIMAL_SYSTEM_PROMPT)),
            model_options.clone(),
            max_steps,
        );

        Self {
            entries: RwLock::new(vec![
                PresetEntry {
                    info: standard_info,
                    agent: standard_agent,
                    fixed_context_tokens: standard_prompt_tokens
                        .saturating_add(standard_tool_tokens),
                    tool_tokens: Some(standard_tool_tokens),
                },
                PresetEntry {
                    info: minimal_info,
                    agent: minimal_agent,
                    fixed_context_tokens: minimal_prompt_tokens.saturating_add(minimal_tool_tokens),
                    tool_tokens: Some(minimal_tool_tokens),
                },
            ]),
            model_options,
            builder: Some(PresetBuilder { model, max_steps }),
            store_path: None,
            mcp_manager: None,
            skill_registry: None,
            web_tools: None,
        }
    }

    /// Attaches a lazy-loading [`McpManager`](crate::mcp::McpManager) whose
    /// `mcp_list_tools` and `mcp_call` meta-tools are automatically exposed to
    /// every session regardless of preset.
    #[must_use]
    pub fn with_mcp_manager(mut self, manager: Arc<crate::mcp::McpManager>) -> Self {
        self.mcp_manager = Some(manager);
        self
    }

    /// Attaches a [`SkillRegistry`](crate::skills::SkillRegistry) for per-turn
    /// `AGENTS.md` + `<available_skills>` prompt injection and the `load_skill`
    /// built-in tool.
    #[must_use]
    pub fn with_skill_registry(mut self, registry: Arc<crate::skills::SkillRegistry>) -> Self {
        self.skill_registry = Some(registry);
        self
    }

    /// Attaches a [`WebToolsStore`](crate::web_tools::WebToolsStore) and
    /// credential store so enabled `web_fetch` / `web_search` tools are
    /// dynamically exposed to every session turn.
    #[must_use]
    pub fn with_web_tools(
        mut self,
        store: Arc<crate::web_tools::WebToolsStore>,
        credentials: Arc<dyn crate::credential::CredentialStore>,
    ) -> Self {
        self.web_tools = Some((store, credentials));
        self
    }

    /// Enables persistence for custom presets and loads any stored customs.
    ///
    /// A missing store file is treated as an empty custom preset list; the file
    /// is only created on the first mutation. Relative paths resolve against
    /// the process working directory, matching ordinary filesystem semantics.
    ///
    /// # Errors
    ///
    /// Returns [`PresetError::Store`] when the registry wraps an externally
    /// supplied agent (which cannot build custom agents), when the store file
    /// cannot be read or parsed, or when it contains unsupported, duplicate, or
    /// invalid entries.
    pub fn with_store_path(mut self, path: impl Into<PathBuf>) -> Result<Self, PresetError> {
        let path = path.into();
        if self.builder.is_none() {
            return Err(PresetError::Store(
                "custom presets are unavailable for externally supplied agents".to_owned(),
            ));
        }
        let stored = Self::load_store(&path)?;
        let mut entries = self
            .entries
            .write()
            .map_err(|_| poison_error("load preset store"))?;
        for draft in &stored {
            let entry = prepare_stored_entry(&self, &path, draft, &entries)?;
            entries.push(entry);
        }
        drop(entries);
        self.store_path = Some(path);
        Ok(self)
    }

    /// Wraps an externally constructed agent as the sole `standard` preset.
    ///
    /// Used when callers supply their own [`Agent`] instead of the built-in
    /// workspace file tools. The agent is returned unchanged by
    /// [`Self::agent_for`]; the preset metadata mirrors the built-in
    /// `standard` preset, with the agent's own system prompt and tools reported
    /// when available. Custom presets cannot be created on such a registry
    /// because it has no model/build configuration of its own.
    #[must_use]
    pub fn single_standard(agent: Agent) -> Self {
        let model_options = agent.model_options().clone();
        let system_prompt = agent.system_prompt().map(str::to_owned);
        let mut tools: Vec<String> = agent
            .tool_specs()
            .into_iter()
            .map(|spec| spec.name)
            .collect();
        tools.sort();
        let info = PresetInfo {
            id: STANDARD_PRESET_ID.to_owned(),
            name: "Standard".to_owned(),
            description: STANDARD_DESCRIPTION.to_owned(),
            tools,
            system_prompt,
            builtin: true,
        };
        Self {
            entries: RwLock::new(vec![PresetEntry {
                info,
                agent,
                fixed_context_tokens: 0,
                tool_tokens: None,
            }]),
            model_options,
            builder: None,
            store_path: None,
            mcp_manager: None,
            skill_registry: None,
            web_tools: None,
        }
    }

    /// Returns metadata for every registered preset: built-ins first in
    /// declaration order, then custom presets in creation/load order.
    #[must_use]
    pub fn definitions(&self) -> Vec<PresetInfo> {
        self.entries
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|entry| entry.info.clone())
            .collect()
    }

    /// Returns metadata for every tool that presets may expose, sorted by name.
    #[must_use]
    pub fn available_tools(&self) -> Vec<PresetToolInfo> {
        available_tools()
    }

    /// Returns the agent configured for `id`, or `None` when it is unknown.
    #[must_use]
    pub fn agent_for(&self, id: &PresetId) -> Option<Agent> {
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
        entries
            .iter()
            .find(|entry| entry.info.id == id.as_str())
            .map(|entry| self.attach_mcp_tools(entry.agent.clone()))
    }

    /// Returns the agent configured for `id` with a per-turn system prompt
    /// override, or `None` when `id` is unknown.
    ///
    /// A non-empty `override_prompt` replaces the preset's prompt for the
    /// returned agent only; `None` or a blank prompt keeps the preset prompt.
    #[must_use]
    pub fn agent_for_with_prompt(
        &self,
        id: &PresetId,
        override_prompt: Option<&str>,
    ) -> Option<Agent> {
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
        let entry = entries.iter().find(|entry| entry.info.id == id.as_str())?;
        let agent = self.attach_mcp_tools(entry.agent.clone());
        let Some(prompt) = override_prompt
            .map(str::trim)
            .filter(|prompt| !prompt.is_empty())
        else {
            return Some(agent);
        };
        Some(agent.with_system_prompt(Some(Arc::from(prompt))))
    }

    /// Returns the agent configured for a session turn, applying any per-session
    /// system prompt override, MCP meta-tools, and automatic `AGENTS.md` +
    /// `<available_skills>` injection (attaching `load_skill` when skills exist).
    #[must_use]
    pub fn agent_for_session_turn(
        &self,
        id: &PresetId,
        override_prompt: Option<&str>,
        workspace_root: &Path,
        user_text: Option<&str>,
    ) -> Option<Agent> {
        let mut agent = self.agent_for_with_prompt(id, override_prompt)?;
        if let Some((store, credentials)) = &self.web_tools {
            let cfg = store.current();
            let mut web_extra: Vec<Arc<dyn crate::tools::Tool>> = Vec::new();
            if cfg.fetch != crate::web_tools::WebFetchBackend::Disabled {
                web_extra.push(Arc::new(crate::web_tools::WebFetchTool::new(
                    Arc::clone(store),
                    Arc::clone(credentials),
                )));
            }
            if cfg.search != crate::web_tools::WebSearchBackend::Disabled {
                web_extra.push(Arc::new(crate::web_tools::WebSearchTool::new(
                    Arc::clone(store),
                    Arc::clone(credentials),
                )));
            }
            if !web_extra.is_empty() {
                agent = agent.with_extra_tools(&web_extra);
            }
        }
        let Some(registry) = &self.skill_registry else {
            return Some(agent);
        };
        let (appendix, has_skills) = registry.build_turn_appendix(workspace_root, user_text);
        if let Some(extra_prompt) = appendix {
            let combined = match agent.system_prompt() {
                Some(base) if !base.trim().is_empty() => format!("{base}\n\n{extra_prompt}"),
                _ => extra_prompt,
            };
            agent = agent.with_system_prompt(Some(Arc::from(combined)));
        }
        if has_skills {
            let tool: Arc<dyn crate::tools::Tool> = Arc::new(crate::skills::LoadSkillTool::new(
                Arc::clone(registry),
                workspace_root.to_path_buf(),
            ));
            agent = agent.with_extra_tools(&[tool]);
        }
        if agent
            .tool_specs()
            .iter()
            .any(|spec| spec.name == crate::tools::TODO_WRITE_TOOL_NAME)
        {
            let guidance = crate::agent::todo::TODO_SYSTEM_PROMPT_GUIDANCE;
            let combined = match agent.system_prompt() {
                Some(base) if !base.trim().is_empty() => format!("{base}\n\n{guidance}"),
                _ => guidance.to_owned(),
            };
            agent = agent.with_system_prompt(Some(Arc::from(combined)));
        }
        if agent
            .tool_specs()
            .iter()
            .any(|spec| spec.name == crate::tools::SUBAGENT_TOOL_NAME)
        {
            let guidance = crate::agent::subagent::SUBAGENT_SYSTEM_PROMPT_GUIDANCE;
            let combined = match agent.system_prompt() {
                Some(base) if !base.trim().is_empty() => format!("{base}\n\n{guidance}"),
                _ => guidance.to_owned(),
            };
            agent = agent.with_system_prompt(Some(Arc::from(combined)));
        }
        Some(agent)
    }

    fn attach_mcp_tools(&self, agent: Agent) -> Agent {
        let Some(manager) = &self.mcp_manager else {
            return agent;
        };
        let extra: Vec<Arc<dyn crate::tools::Tool>> = vec![
            Arc::new(crate::mcp::McpListToolsTool::new(Arc::clone(manager))),
            Arc::new(crate::mcp::McpCallTool::new(Arc::clone(manager))),
        ];
        agent.with_extra_tools(&extra)
    }

    /// Reports whether `id` names a registered preset.
    #[must_use]
    pub fn contains(&self, id: &PresetId) -> bool {
        self.entries
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|entry| entry.info.id == id.as_str())
    }

    /// Returns the conservative estimate of fixed prompt and tool tokens for `id`.
    ///
    /// The estimate covers the preset's system prompt and exposed tool specs;
    /// callers add conversation message estimates to decide whether automatic
    /// compaction is due. Returns `None` for unknown presets. Presets wrapped
    /// with [`Self::single_standard`] report `0` because an externally supplied
    /// [`Agent`] does not expose its tool schemas.
    #[must_use]
    pub fn fixed_context_tokens(&self, id: &PresetId) -> Option<u64> {
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
        entries
            .iter()
            .find(|entry| entry.info.id == id.as_str())
            .map(|entry| entry.fixed_context_tokens)
    }

    /// Like [`Self::fixed_context_tokens`], but estimates with a non-empty
    /// per-turn prompt override in place of the preset's prompt.
    #[must_use]
    pub fn fixed_context_tokens_with_prompt(
        &self,
        id: &PresetId,
        override_prompt: Option<&str>,
    ) -> Option<u64> {
        let entries = self.entries.read().unwrap_or_else(PoisonError::into_inner);
        let entry = entries.iter().find(|entry| entry.info.id == id.as_str())?;
        let Some(tool_tokens) = entry.tool_tokens else {
            return Some(0);
        };
        let Some(prompt) = override_prompt
            .map(str::trim)
            .filter(|prompt| !prompt.is_empty())
        else {
            return Some(entry.fixed_context_tokens);
        };
        Some(estimate_text_tokens(prompt).saturating_add(tool_tokens))
    }

    /// Returns the model request options configured for `id`.
    #[must_use]
    pub fn model_options_for(&self, id: &PresetId) -> Option<&ModelOptions> {
        self.contains(id).then_some(&self.model_options)
    }

    /// Creates a custom preset.
    ///
    /// When a store path is configured the updated custom preset list is
    /// persisted atomically before the new preset becomes visible; a
    /// persistence failure leaves the registry unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`PresetError::Invalid`] for malformed identifiers, metadata,
    /// prompts, or tools; [`PresetError::AlreadyExists`] when the identifier
    /// collides with a built-in or custom preset; and [`PresetError::Store`]
    /// when persistence fails or custom presets are unavailable.
    pub fn create_custom(&self, draft: &PresetDraft) -> Result<PresetInfo, PresetError> {
        let id = PresetId::new(draft.id.as_str())
            .map_err(|error| PresetError::Invalid(format!("invalid preset id: {error}")))?;
        let normalized = normalize_draft(draft)?;
        let builder = self.builder.as_ref().ok_or_else(|| {
            PresetError::Store(
                "custom presets are unavailable for externally supplied agents".to_owned(),
            )
        })?;
        let mut entries = self
            .entries
            .write()
            .map_err(|_| poison_error("create preset"))?;
        if entries.iter().any(|entry| entry.info.id == id.as_str()) {
            return Err(PresetError::AlreadyExists(id.as_str().to_owned()));
        }
        let entry = build_custom_entry(builder, &self.model_options, &id, &normalized);
        let info = entry.info.clone();
        entries.push(entry);
        if let Err(error) = self.persist_custom(&entries) {
            entries.pop();
            return Err(error);
        }
        Ok(info)
    }

    /// Replaces a custom preset's metadata, prompt, and tools.
    ///
    /// Built-in presets are immutable. Persistence follows the same atomic
    /// semantics as [`Self::create_custom`].
    ///
    /// # Errors
    ///
    /// Returns [`PresetError::Invalid`] for invalid metadata, prompts, or
    /// tools; [`PresetError::NotFound`] for unknown identifiers;
    /// [`PresetError::Builtin`] for built-in presets; and
    /// [`PresetError::Store`] when persistence fails or custom presets are
    /// unavailable.
    pub fn update_custom(
        &self,
        id: &PresetId,
        draft: &PresetDraft,
    ) -> Result<PresetInfo, PresetError> {
        let normalized = normalize_draft(draft)?;
        let builder = self.builder.as_ref().ok_or_else(|| {
            PresetError::Store(
                "custom presets are unavailable for externally supplied agents".to_owned(),
            )
        })?;
        let mut entries = self
            .entries
            .write()
            .map_err(|_| poison_error("update preset"))?;
        let Some(index) = entries
            .iter()
            .position(|entry| entry.info.id == id.as_str())
        else {
            return Err(PresetError::NotFound(id.as_str().to_owned()));
        };
        if entries[index].info.builtin {
            return Err(PresetError::Builtin(id.as_str().to_owned()));
        }
        let replacement = build_custom_entry(builder, &self.model_options, id, &normalized);
        let info = replacement.info.clone();
        let previous = std::mem::replace(&mut entries[index], replacement);
        if let Err(error) = self.persist_custom(&entries) {
            entries[index] = previous;
            return Err(error);
        }
        Ok(info)
    }

    /// Deletes a custom preset.
    ///
    /// Built-in presets cannot be deleted. Persistence follows the same atomic
    /// semantics as [`Self::create_custom`].
    ///
    /// # Errors
    ///
    /// Returns [`PresetError::NotFound`] for unknown identifiers,
    /// [`PresetError::Builtin`] for built-in presets, and
    /// [`PresetError::Store`] when persistence fails.
    pub fn delete_custom(&self, id: &PresetId) -> Result<(), PresetError> {
        let mut entries = self
            .entries
            .write()
            .map_err(|_| poison_error("delete preset"))?;
        let Some(index) = entries
            .iter()
            .position(|entry| entry.info.id == id.as_str())
        else {
            return Err(PresetError::NotFound(id.as_str().to_owned()));
        };
        if entries[index].info.builtin {
            return Err(PresetError::Builtin(id.as_str().to_owned()));
        }
        let removed = entries.remove(index);
        if let Err(error) = self.persist_custom(&entries) {
            entries.insert(index, removed);
            return Err(error);
        }
        Ok(())
    }

    fn load_store(path: &Path) -> Result<Vec<PresetDraft>, PresetError> {
        let raw = match fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(PresetError::Store(format!(
                    "failed to read preset store `{}`: {error}",
                    path.display()
                )));
            }
        };
        let file: PresetStoreFile = toml::from_str(&raw).map_err(|error| {
            PresetError::Store(format!(
                "failed to parse preset store `{}`: {error}",
                path.display()
            ))
        })?;
        if file.version != PRESET_STORE_VERSION {
            return Err(PresetError::Store(format!(
                "unsupported preset store version {} in `{}` (expected {PRESET_STORE_VERSION})",
                file.version,
                path.display()
            )));
        }
        let mut seen = BTreeSet::new();
        let mut drafts = Vec::with_capacity(file.presets.len());
        for stored in file.presets {
            if !seen.insert(stored.id.clone()) {
                return Err(PresetError::Store(format!(
                    "duplicate preset id `{}` in `{}`",
                    stored.id,
                    path.display()
                )));
            }
            drafts.push(stored.into_draft());
        }
        Ok(drafts)
    }

    fn persist_custom(&self, entries: &[PresetEntry]) -> Result<(), PresetError> {
        let Some(path) = &self.store_path else {
            return Ok(());
        };
        let presets = entries
            .iter()
            .filter(|entry| !entry.info.builtin)
            .map(|entry| StoredPreset::from(&entry.info))
            .collect();
        let file = PresetStoreFile {
            version: PRESET_STORE_VERSION,
            presets,
        };
        let raw = toml::to_string_pretty(&file).map_err(|error| {
            PresetError::Store(format!("failed to serialize preset store: {error}"))
        })?;
        write_store_atomically(path, &raw)
    }
}

fn prepare_stored_entry(
    registry: &PresetRegistry,
    path: &Path,
    draft: &PresetDraft,
    entries: &[PresetEntry],
) -> Result<PresetEntry, PresetError> {
    let id = PresetId::new(draft.id.clone()).map_err(|error| {
        PresetError::Store(format!(
            "invalid preset `{}` in `{}`: {error}",
            draft.id,
            path.display()
        ))
    })?;
    let normalized = normalize_draft(draft).map_err(|error| {
        PresetError::Store(format!(
            "invalid preset `{id}` in `{}`: {error}",
            path.display()
        ))
    })?;
    if entries.iter().any(|entry| entry.info.id == id.as_str()) {
        return Err(PresetError::Store(format!(
            "duplicate preset id `{id}` in `{}`",
            path.display()
        )));
    }
    let builder = registry.builder.as_ref().ok_or_else(|| {
        PresetError::Store(
            "custom presets are unavailable for externally supplied agents".to_owned(),
        )
    })?;
    Ok(build_custom_entry(
        builder,
        &registry.model_options,
        &id,
        &normalized,
    ))
}

fn build_custom_entry(
    builder: &PresetBuilder,
    model_options: &ModelOptions,
    id: &PresetId,
    draft: &NormalizedPreset,
) -> PresetEntry {
    let tools = tool_registry_for(&draft.tools);
    let tool_tokens = estimate_tool_tokens(&tools);
    let tool_names = tool_names(&tools);
    let prompt_tokens = draft
        .system_prompt
        .as_deref()
        .map_or(0, estimate_text_tokens);
    let info = PresetInfo {
        id: id.as_str().to_owned(),
        name: draft.name.clone(),
        description: draft.description.clone(),
        tools: tool_names,
        system_prompt: draft.system_prompt.clone(),
        builtin: false,
    };
    let agent = build_agent(
        Arc::clone(&builder.model),
        tools,
        draft.system_prompt.clone().map(Arc::from),
        model_options.clone(),
        builder.max_steps,
    );
    PresetEntry {
        info,
        agent,
        fixed_context_tokens: prompt_tokens.saturating_add(tool_tokens),
        tool_tokens: Some(tool_tokens),
    }
}

fn normalize_draft(draft: &PresetDraft) -> Result<NormalizedPreset, PresetError> {
    let name = draft.name.trim();
    if name.is_empty() {
        return Err(PresetError::Invalid(
            "preset name must not be empty".to_owned(),
        ));
    }
    if name.chars().count() > MAX_PRESET_NAME_CHARS {
        return Err(PresetError::Invalid(format!(
            "preset name must be at most {MAX_PRESET_NAME_CHARS} characters"
        )));
    }
    let description = draft.description.trim();
    if description.chars().count() > MAX_PRESET_DESCRIPTION_CHARS {
        return Err(PresetError::Invalid(format!(
            "preset description must be at most {MAX_PRESET_DESCRIPTION_CHARS} characters"
        )));
    }
    let system_prompt = draft
        .system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|prompt| !prompt.is_empty())
        .map(str::to_owned);
    if let Some(prompt) = &system_prompt
        && prompt.chars().count() > MAX_SYSTEM_PROMPT_CHARS
    {
        return Err(PresetError::Invalid(format!(
            "preset system prompt must be at most {MAX_SYSTEM_PROMPT_CHARS} characters"
        )));
    }
    let available: BTreeSet<String> = available_tools()
        .into_iter()
        .map(|tool| tool.name)
        .collect();
    let mut tools = BTreeSet::new();
    for raw in &draft.tools {
        let tool = raw.trim();
        if tool.is_empty() {
            return Err(PresetError::Invalid(
                "tool name must not be empty".to_owned(),
            ));
        }
        if !available.contains(tool) {
            return Err(PresetError::Invalid(format!("unknown tool `{tool}`")));
        }
        tools.insert(tool.to_owned());
    }
    Ok(NormalizedPreset {
        name: name.to_owned(),
        description: description.to_owned(),
        system_prompt,
        tools: tools.into_iter().collect(),
    })
}

fn write_store_atomically(path: &Path, raw: &str) -> Result<(), PresetError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    if let Some(parent) = parent {
        fs::create_dir_all(parent).map_err(|error| {
            PresetError::Store(format!(
                "failed to create preset store directory `{}`: {error}",
                parent.display()
            ))
        })?;
    }
    let directory = parent.unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(directory).map_err(|error| {
        PresetError::Store(format!(
            "failed to create temporary preset store in `{}`: {error}",
            directory.display()
        ))
    })?;
    temp.write_all(raw.as_bytes()).map_err(|error| {
        PresetError::Store(format!("failed to write temporary preset store: {error}"))
    })?;
    temp.as_file().sync_all().map_err(|error| {
        PresetError::Store(format!("failed to flush temporary preset store: {error}"))
    })?;
    temp.persist(path).map_err(|error| {
        PresetError::Store(format!(
            "failed to persist preset store `{}`: {}",
            path.display(),
            error.error
        ))
    })?;
    Ok(())
}

fn poison_error(operation: &str) -> PresetError {
    PresetError::Store(format!(
        "preset registry lock poisoned while attempting to {operation}"
    ))
}

fn estimate_tool_tokens(tools: &ToolRegistry) -> u64 {
    tools
        .specs()
        .iter()
        .map(estimate_tool_spec_tokens)
        .fold(0, u64::saturating_add)
}

fn all_tool_registry() -> ToolRegistry {
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(CurrentTimeTool));
    tools.register(Arc::new(ReadFileTool));
    tools.register(Arc::new(ReadImageTool));
    tools.register(Arc::new(WriteFileTool));
    tools.register(Arc::new(EditFileTool));
    tools.register(Arc::new(GlobTool));
    tools.register(Arc::new(GrepTool));
    tools.register(Arc::new(ExecTool));
    tools.register(Arc::new(crate::tools::TodoWriteTool));
    tools.register(Arc::new(crate::tools::SubagentTool));
    tools
}

fn tool_registry_for(names: &[String]) -> ToolRegistry {
    let all = all_tool_registry();
    let mut tools = ToolRegistry::new();
    for name in names {
        if let Some(tool) = all.get(name) {
            tools.register(tool);
        }
    }
    tools
}

fn tool_names(tools: &ToolRegistry) -> Vec<String> {
    tools.specs().into_iter().map(|spec| spec.name).collect()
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
