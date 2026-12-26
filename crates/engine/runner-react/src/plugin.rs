//! Kernel plugin registration and fallback read-only workspace for `runner.react`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use harness_kernel::{
    BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope, SettingsSection,
    SettingsSectionSchema, SlotName,
};
use harness_protocol::{AgentRunner, ProtocolError, WorkspaceAccess, WorkspaceView, capability};

use crate::{PLUGIN_ID, ReactRunner, ReactRunnerConfig};

pub(crate) struct FallbackWorkspace {
    root: PathBuf,
}

impl FallbackWorkspace {
    pub(crate) fn current_dir() -> Self {
        let root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        Self { root }
    }
}

impl WorkspaceView for FallbackWorkspace {
    fn root(&self) -> &Path {
        &self.root
    }

    fn access(&self) -> WorkspaceAccess {
        WorkspaceAccess::ReadOnly
    }

    fn resolve_path(&self, candidate: &Path) -> Result<PathBuf, ProtocolError> {
        harness_protocol::resolve_lexical_in_root(&self.root, candidate)
    }
}

fn parse_optional_slot(raw: Option<&str>) -> Result<Option<SlotName>, KernelError> {
    match raw {
        None | Some("" | "default") => Ok(None),
        Some(custom) => Ok(Some(SlotName::try_new(custom)?)),
    }
}

/// Kernel plugin mounting [`ReactRunner`] under [`capability::AGENT_RUNNER`].
#[derive(Debug, Default)]
pub struct ReactRunnerPlugin;

impl ReactRunnerPlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }
}

impl Plugin for ReactRunnerPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let cfg: ReactRunnerConfig =
            toml::Value::Table(config.clone())
                .try_into()
                .map_err(|source| KernelError::InvalidPluginConfig {
                    plugin_id: id.clone(),
                    source,
                })?;
        let slot = parse_optional_slot(cfg.slot.as_deref())?;
        let cap = match slot {
            Some(name) => capability::named(capability::AGENT_RUNNER, name),
            None => capability::key(capability::AGENT_RUNNER),
        };
        Ok(PluginManifest::new(id)
            .provides(cap)
            .requires(capability::key(capability::MODEL_PROVIDER))
            .optional(capability::key(capability::EVENT_LOG_STORE))
            .optional(capability::key(capability::STATE_STORE))
            .optional(capability::key(capability::CONTEXT_ASSEMBLER))
            .optional(capability::key(capability::TOOL_REGISTRY)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let cfg: ReactRunnerConfig =
                toml::Value::Table(config.clone())
                    .try_into()
                    .map_err(|source| KernelError::InvalidPluginConfig {
                        plugin_id: id,
                        source,
                    })?;
            let slot = parse_optional_slot(cfg.slot.as_deref())?;
            if let Some(ref name) = slot {
                tracing::info!(
                    max_steps_per_turn = cfg.max_steps_per_turn,
                    slot = %name,
                    "mounted runner.react"
                );
            } else {
                tracing::info!(
                    max_steps_per_turn = cfg.max_steps_per_turn,
                    "mounted runner.react"
                );
            }
            let runner = Arc::new(ReactRunner::new(cfg));
            match slot {
                Some(name) => scope.provide_named::<dyn AgentRunner>(name, runner)?,
                None => scope.provide::<dyn AgentRunner>(runner)?,
            }
            Ok(())
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(ReactRunnerConfig::schema())
    }
}
