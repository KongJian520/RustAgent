//! Microkernel plugin mounting [`GuardedToolExecutor`] backed by [`EffectGuard`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use harness_kernel::{
    BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope, SettingsScope,
    SettingsSection, SettingsSectionSchema, define_settings,
};
use harness_protocol::{GuardedToolExecutor, WorkspaceView, capability, now_unix_ms};
use serde::Deserialize;

use crate::{EffectGuard, EffectJournal, InMemoryEffectJournal, SqliteEffectJournal};

/// Plugin ID for the guarded tool execution / effect journal capability.
pub const CAP_EFFECTS_PLUGIN_ID: &str = "cap.effects";

define_settings! {
    /// Configuration for the `cap.effects` guarded tool execution / effect journal plugin.
    pub struct EffectsConfig {
        plugin = CAP_EFFECTS_PLUGIN_ID,
        scope = SettingsScope::HostControlPlane,
        deny_unknown_fields,
        fields {
            /// Optional SQLite path for durable effect journaling (omit for in-memory journal).
            pub journal_path: Option<PathBuf> = None,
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

fn mount_error(plugin_id: &PluginId, message: impl Into<String>) -> KernelError {
    KernelError::mount_failed(plugin_id.clone(), std::io::Error::other(message.into()))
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

/// Microkernel plugin mounting [`GuardedToolExecutor`] backed by [`EffectGuard`].
#[derive(Debug, Default)]
pub struct EffectsCapabilityPlugin;

impl EffectsCapabilityPlugin {
    /// Returns the canonical [`PluginId`] (`cap.effects`).
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CAP_EFFECTS_PLUGIN_ID)
    }
}

impl Plugin for EffectsCapabilityPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: EffectsConfig = parse_table(&id, config)?;
        Ok(PluginManifest::new(id).provides(capability::key(capability::EFFECT_GUARD)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let plugin_id = Self::plugin_id();
            let cfg: EffectsConfig = parse_table(&plugin_id, config)?;
            let workspace_root = workspace_root_of(scope);
            let guard = if let Some(path) = &cfg.journal_path {
                let journal_path = resolve_path(&workspace_root, path);
                let journal = SqliteEffectJournal::open(&journal_path)
                    .map_err(|err| mount_error(&plugin_id, format!("effect journal: {err}")))?;
                if let Err(err) = journal.recover_dispatched_as_unknown(now_unix_ms()) {
                    tracing::warn!(error = %err, "failed to recover dispatched effects as unknown");
                }
                EffectGuard::with_defaults(Arc::new(journal) as Arc<dyn EffectJournal>)
            } else {
                EffectGuard::with_defaults(
                    Arc::new(InMemoryEffectJournal::new()) as Arc<dyn EffectJournal>
                )
            };
            let executor: Arc<dyn GuardedToolExecutor> = Arc::new(guard);
            scope
                .provide::<dyn GuardedToolExecutor>(executor)
                .map_err(|err| KernelError::mount_failed(plugin_id, err))
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(EffectsConfig::schema())
    }
}
