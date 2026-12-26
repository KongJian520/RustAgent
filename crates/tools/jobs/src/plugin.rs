//! Microkernel plugin registering background job management tools.

use std::path::PathBuf;
use std::sync::Arc;

use harness_kernel::{
    BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope, SettingsScope,
    SettingsSection, SettingsSectionSchema, define_settings,
};
use harness_protocol::{
    SessionInbox, StateStore, SystemClock, ToolRegistry, WorkspaceView, capability, now_unix_ms,
};
use serde::Deserialize;

use crate::{JobConfig, JobManager, job_tools};

/// Plugin ID for the background job tools.
pub const CAP_JOBS_PLUGIN_ID: &str = "cap.jobs";

define_settings! {
    /// Configuration for the `cap.jobs` background job management plugin.
    pub struct JobsCapConfig {
        plugin = CAP_JOBS_PLUGIN_ID,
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

fn workspace_root_of(scope: &Scope) -> PathBuf {
    scope.resolve::<dyn WorkspaceView>().map_or_else(
        || std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        |view| view.root().to_path_buf(),
    )
}

/// Microkernel plugin registering background job management tools.
#[derive(Debug, Default)]
pub struct JobsCapabilityPlugin;

impl JobsCapabilityPlugin {
    /// Returns the canonical [`PluginId`] (`cap.jobs`).
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CAP_JOBS_PLUGIN_ID)
    }
}

impl Plugin for JobsCapabilityPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: JobsCapConfig = parse_table(&id, config)?;
        Ok(PluginManifest::new(id)
            .provides(capability::key(capability::JOB_TOOLS))
            .requires(capability::key(capability::TOOL_REGISTRY))
            .optional(capability::key(capability::SESSION_INBOX))
            .optional(capability::key(capability::STATE_STORE)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let plugin_id = Self::plugin_id();
            let _: JobsCapConfig = parse_table(&plugin_id, config)?;
            let registry = scope
                .resolve::<dyn ToolRegistry>()
                .ok_or_else(|| mount_error(&plugin_id, "tools.local must be mounted"))?;
            let workspace_root = workspace_root_of(scope);
            let config = JobConfig {
                artifact_dir: Some(workspace_root.join(".harness/job-artifacts")),
                ..JobConfig::default()
            };
            let mut manager = JobManager::new(config, Arc::new(SystemClock));
            if let Some(inbox) = scope.resolve::<SessionInbox>() {
                manager = manager.with_inbox(inbox);
            }
            if let Some(store) = scope.resolve::<dyn StateStore>() {
                manager = manager.with_state_store(store, "runtime", "jobs");
                if let Err(err) = manager.restore_from_state_store(now_unix_ms()).await {
                    tracing::warn!(error = %err, "failed to restore persisted jobs; starting empty");
                }
            }
            let manager = Arc::new(manager);
            for tool in job_tools(manager) {
                registry
                    .register(tool)
                    .map_err(|err| KernelError::mount_failed(plugin_id.clone(), err))?;
            }
            Ok(())
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(JobsCapConfig::schema())
    }
}
