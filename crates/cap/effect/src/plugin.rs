//! Microkernel plugin mounting [`GuardedToolExecutor`] backed by [`EffectGuard`].

use std::path::PathBuf;
use std::sync::Arc;

use harness_kernel::{
    BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope, SettingsScope,
    SettingsSection, SettingsSectionSchema, define_settings,
};
use harness_protocol::{GuardedToolExecutor, capability};
use serde::Deserialize;

use crate::{EffectGuard, EffectJournal, InMemoryEffectJournal};

/// Plugin ID for the guarded tool execution / effect journal capability.
pub const CAP_EFFECTS_PLUGIN_ID: &str = "cap.effects";

define_settings! {
    /// Configuration for the `cap.effects` guarded tool execution / effect journal plugin.
    pub struct EffectsConfig {
        plugin = CAP_EFFECTS_PLUGIN_ID,
        scope = SettingsScope::HostControlPlane,
        deny_unknown_fields,
        fields {
            /// Deprecated legacy path option; durable journaling now uses the unified `storage.sqlite` database when mounted.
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
        Ok(PluginManifest::new(id)
            .provides(capability::key(capability::EFFECT_GUARD))
            .optional(capability::key(capability::STATE_STORE)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let plugin_id = Self::plugin_id();
            let cfg: EffectsConfig = parse_table(&plugin_id, config)?;
            if let Some(ref legacy_path) = cfg.journal_path {
                tracing::debug!(
                    path = %legacy_path.display(),
                    "cap.effects journal_path is superseded by unified storage.sqlite journal"
                );
            }
            let journal: Arc<dyn EffectJournal> = scope
                .resolve::<dyn EffectJournal>()
                .unwrap_or_else(|| Arc::new(InMemoryEffectJournal::new()));
            let guard = EffectGuard::with_defaults(journal);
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
