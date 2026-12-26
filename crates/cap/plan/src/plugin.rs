//! Microkernel plugin registering `plan_read` / `plan_update` tools and [`BeforeAssembleHook`].

use std::sync::Arc;

use harness_kernel::{
    define_settings, BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Priority, Scope,
    SettingsScope, SettingsSection, SettingsSectionSchema,
};
use harness_protocol::{capability, BeforeAssembleHook, SystemClock, Tool, ToolRegistry};
use serde::Deserialize;

use crate::{PlanConfig, PlanContextInterceptor, PlanReadTool, PlanUpdateTool, SessionPlanStore};

/// Plugin ID for the session plan tools and prompt-injection hook.
pub const CAP_PLAN_PLUGIN_ID: &str = "cap.plan";

define_settings! {
    /// Configuration for the `cap.plan` session plan tools plugin.
    pub struct PlanCapConfig {
        plugin = CAP_PLAN_PLUGIN_ID,
        scope = SettingsScope::Workspace,
        deny_unknown_fields,
        fields {}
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

fn register_tool(
    plugin_id: &PluginId,
    registry: &Arc<dyn ToolRegistry>,
    tool: Arc<dyn Tool>,
) -> Result<(), KernelError> {
    registry
        .register(tool)
        .map_err(|err| KernelError::mount_failed(plugin_id.clone(), err))
}

/// Microkernel plugin registering `plan_read` / `plan_update` tools and [`BeforeAssembleHook`].
#[derive(Debug, Default)]
pub struct PlanCapabilityPlugin;

impl PlanCapabilityPlugin {
    /// Returns the canonical [`PluginId`] (`cap.plan`).
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CAP_PLAN_PLUGIN_ID)
    }
}

impl Plugin for PlanCapabilityPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: PlanCapConfig = parse_table(&id, config)?;
        Ok(PluginManifest::new(id)
            .provides(capability::key(capability::PLAN_TOOLS))
            .requires(capability::key(capability::TOOL_REGISTRY)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let plugin_id = Self::plugin_id();
            let _: PlanCapConfig = parse_table(&plugin_id, config)?;
            let registry = scope
                .resolve::<dyn ToolRegistry>()
                .ok_or_else(|| mount_error(&plugin_id, "tools.local must be mounted"))?;
            let store = Arc::new(SessionPlanStore::new(PlanConfig::default()));
            register_tool(
                &plugin_id,
                &registry,
                Arc::new(PlanReadTool::with_system_clock(Arc::clone(&store))),
            )?;
            register_tool(
                &plugin_id,
                &registry,
                Arc::new(PlanUpdateTool::with_system_clock(Arc::clone(&store))),
            )?;
            let interceptor = Arc::new(PlanContextInterceptor::new(store, Arc::new(SystemClock)));
            scope
                .intercept_global::<BeforeAssembleHook>(Priority::NORMAL, interceptor)
                .map_err(|err| KernelError::mount_failed(plugin_id, err))?;
            Ok(())
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(PlanCapConfig::schema())
    }
}
