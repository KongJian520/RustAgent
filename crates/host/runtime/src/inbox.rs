//! Persistent control inbox capability plugin (`cap.inbox`).

use std::sync::Arc;

use harness_kernel::{
    define_settings, BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope,
    SettingsScope, SettingsSection, SettingsSectionSchema,
};
use harness_protocol::{capability, now_unix_ms, SessionInbox, StateStore};
use serde::Deserialize;

/// Plugin ID for the persistent control inbox capability.
pub const CAP_INBOX_PLUGIN_ID: &str = "cap.inbox";

define_settings! {
    /// Configuration for the `cap.inbox` persistent control inbox plugin.
    pub struct InboxCapConfig {
        plugin = CAP_INBOX_PLUGIN_ID,
        scope = SettingsScope::HostControlPlane,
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

/// Microkernel plugin mounting [`SessionInbox`] with optional [`StateStore`] persistence.
#[derive(Debug, Default)]
pub struct InboxCapabilityPlugin;

impl InboxCapabilityPlugin {
    /// Returns the canonical [`PluginId`] (`cap.inbox`).
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(CAP_INBOX_PLUGIN_ID)
    }
}

impl Plugin for InboxCapabilityPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let _: InboxCapConfig = parse_table(&id, config)?;
        Ok(PluginManifest::new(id)
            .provides(capability::key(capability::SESSION_INBOX))
            .optional(capability::key(capability::STATE_STORE)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let plugin_id = Self::plugin_id();
            let _: InboxCapConfig = parse_table(&plugin_id, config)?;
            let inbox = Arc::new(SessionInbox::default());
            if let Some(store) = scope.resolve::<dyn StateStore>() {
                inbox.attach_persistence(store, "runtime", "session_inbox");
                if let Err(err) = inbox.restore_persisted(now_unix_ms()).await {
                    tracing::warn!(error = %err, "failed to restore persisted inbox; starting empty");
                }
            }
            scope
                .provide::<SessionInbox>(inbox)
                .map_err(|err| KernelError::mount_failed(plugin_id, err))
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(InboxCapConfig::schema())
    }
}
