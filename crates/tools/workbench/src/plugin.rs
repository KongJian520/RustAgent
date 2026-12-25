//! Microkernel plugin registering the `workbench_run` script execution tool.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use harness_kernel::{
    BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope, SettingsScope,
    SettingsSection, SettingsSectionSchema, define_settings,
};
use harness_protocol::{HarnessPaths, SystemClock, ToolRegistry, WorkspaceView, capability};
use serde::Deserialize;

use crate::{ScriptStore, WorkbenchConfig, WorkbenchRunTool};

/// Plugin ID for the script workbench tool.
pub const CAP_WORKBENCH_PLUGIN_ID: &str = "cap.workbench";

define_settings! {
    /// Configuration for the `cap.workbench` script execution plugin.
    pub struct WorkbenchCapConfig {
        plugin = CAP_WORKBENCH_PLUGIN_ID,
        scope = SettingsScope::Workspace,
        deny_unknown_fields,
        fields {
            /// Optional directory for materialized workbench scripts; defaults to `<workspace>/.harness/workbench-scripts`.
            pub scripts_dir: Option<PathBuf> = None,
            /// Enable the ephemeral loopback tool bridge (only for trusted local use).
            pub bridge: bool = false,
        }
    }
}

fn parse_table<T: for<'de> Deserialize<'de>>(
    plugin_id: &PluginId,
    config: &toml::Table,
) -> Result<T, KernelError> {
    toml::Value::Table(config.clone())
        .try_into()
        .map_err(|source| KernelError::InvalidPluginConfig {
            plugin_id: plugin_id.clone(),
            source,
        })
}

fn mount_error(plugin_id: &PluginId, message: &str) -> KernelError {
    KernelError::mount_failed(plugin_id.clone(), std::io::Error::other(message))
}

fn resolve_path(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}

fn workspace_root_of(scope: &Scope) -> PathBuf {
    scope.resolve::<dyn WorkspaceView>().map_or_else(
        || std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        |view| view.root().to_path_buf(),
    )
}

/// Microkernel plugin registering the `workbench_run` script execution tool.
#[derive(Debug, Default)]
pub struct WorkbenchCapabilityPlugin;

impl WorkbenchCapabilityPlugin {
    /// Returns the canonical [`PluginId`] (`cap.workbench`).
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CAP_WORKBENCH_PLUGIN_ID)
    }
}

impl Plugin for WorkbenchCapabilityPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: WorkbenchCapConfig = parse_table(&id, config)?;
        Ok(PluginManifest::new(id)
            .provides(capability::key(capability::WORKBENCH_TOOLS))
            .requires(capability::key(capability::TOOL_REGISTRY)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let plugin_id = Self::plugin_id();
            let cfg: WorkbenchCapConfig = parse_table(&plugin_id, config)?;
            let registry = scope
                .resolve::<dyn ToolRegistry>()
                .ok_or_else(|| mount_error(&plugin_id, "tools.local must be mounted"))?;
            let workspace_root = workspace_root_of(scope);
            let root = cfg.scripts_dir.as_ref().map_or_else(
                || {
                    scope.resolve::<HarnessPaths>().map_or_else(
                        || workspace_root.join(".harness/workbench-scripts"),
                        |paths| paths.scripts_dir.clone(),
                    )
                },
                |path| resolve_path(&workspace_root, path),
            );
            let store = Arc::new(ScriptStore::new(root));
            let wb_cfg = WorkbenchConfig {
                enable_tool_bridge: cfg.bridge,
                ..WorkbenchConfig::default()
            };
            let tool = WorkbenchRunTool::new(wb_cfg, store, Arc::new(SystemClock));
            let tool = if cfg.bridge {
                tool.with_bridge_registry(Arc::clone(&registry))
            } else {
                tool
            };
            registry
                .register(Arc::new(tool))
                .map_err(|err| KernelError::mount_failed(plugin_id, err))
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(WorkbenchCapConfig::schema())
    }
}
