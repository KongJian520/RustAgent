//! `SKILL.md` progressive-disclosure loader plugin for `ai-harness-rs`.
//!
//! Integrates directly with `harness-context` via [`BeforeAssembleHook`]:
//! 1. **Tier 1 (Catalog)**: injects a deterministic, cache-stable `<available_skills>` section
//!    into [`harness_protocol::ContextSectionKind::WorkspaceRules`], so it is ordered strictly
//!    between `StaticSystem` and `DynamicState` and counted in the context token budget.
//! 2. **Tier 2 (On-demand body & resources)**: registers `skill_load` and `skill_read_resource`
//!    into [`ToolRegistry`], returning full instructions as tool outputs in conversation history
//!    without mutating the leading system prompt prefix.

mod parser;
mod store;
#[cfg(test)]
mod tests;
mod tools;

use std::path::PathBuf;
use std::sync::Arc;

use harness_kernel::{
    BoxFuture, InterceptOutcome, InterceptResult, Interceptor, KernelError, Plugin, PluginId,
    PluginManifest, Priority, Scope,
};
use harness_protocol::{
    BeforeAssembleHook, ContextAssembleRequest, ContextSection, ToolRegistry, capability,
};
use serde::Deserialize;
use thiserror::Error;

pub use parser::{ParsedSkill, parse_skill_markdown};
pub use store::{
    LoadedSkill, SKILL_FILENAME, SKILLS_CATALOG_SECTION_LABEL, SkillMeta, SkillRegistry,
};
pub use tools::{SKILL_LOAD, SKILL_READ_RESOURCE, SkillLoadTool, SkillReadResourceTool};

/// Canonical plugin identifier for the skills loader plugin.
pub const PLUGIN_ID: &str = "skills";

const fn default_max_skill_bytes() -> usize {
    64 * 1024
}

const fn default_max_resource_bytes() -> usize {
    128 * 1024
}

fn default_dirs() -> Vec<String> {
    vec!["skills".into()]
}

/// Errors produced while parsing, discovering, or loading skills.
#[derive(Debug, Error)]
pub enum SkillError {
    /// Skill frontmatter is missing, unterminated, or violates naming constraints.
    #[error("invalid SKILL.md frontmatter in `{path}`: {reason}")]
    InvalidFrontmatter {
        /// Path to the malformed `SKILL.md` file.
        path: PathBuf,
        /// Human-readable validation failure reason.
        reason: String,
    },
    /// Requested skill name does not exist in the registry.
    #[error("skill `{name}` not found")]
    NotFound {
        /// Requested skill name.
        name: String,
    },
    /// Requested resource path escapes the skill root or does not point to a regular file.
    #[error("invalid resource path `{path}` for skill `{skill}`")]
    InvalidResourcePath {
        /// Owning skill name.
        skill: String,
        /// Rejected relative resource path.
        path: String,
    },
    /// File size exceeds the configured byte cap.
    #[error("file `{path}` is {bytes} bytes, exceeding limit of {max_bytes} bytes")]
    FileTooLarge {
        /// Oversized file path.
        path: PathBuf,
        /// Actual byte length.
        bytes: u64,
        /// Configured maximum byte length.
        max_bytes: usize,
    },
    /// Filesystem I/O failure while reading a skill or resource.
    #[error("I/O error reading `{path}`: {source}")]
    Io {
        /// Target file path.
        path: PathBuf,
        /// Underlying OS error.
        #[source]
        source: std::io::Error,
    },
}

/// Configuration table deserialized for `skills`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SkillsConfig {
    /// Ordered list of directories to scan for `<dir>/<skill>/SKILL.md` (later overrides earlier).
    #[serde(default = "default_dirs")]
    pub dirs: Vec<String>,
    /// Maximum allowed byte size for a single `SKILL.md` file.
    #[serde(default = "default_max_skill_bytes")]
    pub max_skill_bytes: usize,
    /// Maximum allowed byte size for a single bundled resource file.
    #[serde(default = "default_max_resource_bytes")]
    pub max_resource_bytes: usize,
}

impl Default for SkillsConfig {
    fn default() -> Self {
        Self {
            dirs: default_dirs(),
            max_skill_bytes: default_max_skill_bytes(),
            max_resource_bytes: default_max_resource_bytes(),
        }
    }
}

struct SkillCatalogInterceptor {
    section: ContextSection,
}

impl Interceptor<BeforeAssembleHook> for SkillCatalogInterceptor {
    fn intercept(
        &self,
        mut payload: ContextAssembleRequest,
    ) -> BoxFuture<'_, InterceptResult<BeforeAssembleHook>> {
        Box::pin(async move {
            let already_present = payload
                .sections
                .iter()
                .any(|section| section.label == SKILLS_CATALOG_SECTION_LABEL);
            if !already_present {
                payload.sections.push(self.section.clone());
            }
            Ok(InterceptOutcome::Continue(payload))
        })
    }
}

/// Kernel plugin mounting [`SkillRegistry`], injecting the `WorkspaceRules` catalog via
/// [`BeforeAssembleHook`], and registering `skill_load` / `skill_read_resource`.
#[derive(Debug, Default)]
pub struct SkillsPlugin;

impl SkillsPlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

impl Plugin for SkillsPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: SkillsConfig = toml::Value::Table(config.clone())
            .try_into()
            .map_err(|source| KernelError::InvalidPluginConfig {
                plugin_id: id.clone(),
                source,
            })?;
        Ok(PluginManifest::new(id)
            .provides(capability::key(capability::SKILL_REGISTRY))
            .requires(capability::key(capability::CONTEXT_ASSEMBLER))
            .optional(capability::key(capability::TOOL_REGISTRY)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let cfg: SkillsConfig =
                toml::Value::Table(config.clone())
                    .try_into()
                    .map_err(|source| KernelError::InvalidPluginConfig {
                        plugin_id: id.clone(),
                        source,
                    })?;

            let registry = Arc::new(SkillRegistry::discover(
                &cfg.dirs,
                cfg.max_skill_bytes,
                cfg.max_resource_bytes,
            ));
            scope.provide::<SkillRegistry>(Arc::clone(&registry))?;

            if let Some(section) = registry.render_catalog_section() {
                scope.intercept_global::<BeforeAssembleHook>(
                    Priority::NORMAL,
                    Arc::new(SkillCatalogInterceptor { section }),
                )?;

                if let Some(tool_registry) = scope.resolve::<dyn ToolRegistry>() {
                    tool_registry
                        .register(Arc::new(SkillLoadTool::new(Arc::clone(&registry))))
                        .map_err(|err| KernelError::mount_failed(id.clone(), err))?;
                    if let Err(err) = tool_registry
                        .register(Arc::new(SkillReadResourceTool::new(Arc::clone(&registry))))
                    {
                        let _ = tool_registry.unregister(SKILL_LOAD);
                        return Err(KernelError::mount_failed(id, err));
                    }
                    let cleanup_registry = Arc::clone(&tool_registry);
                    scope.on_dispose(move || {
                        let _ = cleanup_registry.unregister(SKILL_LOAD);
                        let _ = cleanup_registry.unregister(SKILL_READ_RESOURCE);
                    })?;
                }
                tracing::info!(
                    skill_count = registry.len(),
                    dirs = ?cfg.dirs,
                    "mounted skills plugin"
                );
            } else {
                tracing::debug!(dirs = ?cfg.dirs, "mounted skills plugin with 0 skills");
            }

            Ok(())
        })
    }
}
