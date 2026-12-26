//! Layered declarative TOML profiles with deterministic deep-merge semantics.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::KernelError;
use crate::id::PluginId;
use crate::settings::SettingsSection;

const fn default_enabled() -> bool {
    true
}

/// Declarative activation and configuration entry for a single plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginConfigEntry {
    /// Whether this plugin should be mounted in the active profile.
    #[serde(default = "default_enabled")]
    pub enabled: bool,

    /// Plugin-specific configuration key/value pairs.
    #[serde(flatten)]
    pub settings: toml::Table,
}

impl Default for PluginConfigEntry {
    fn default() -> Self {
        Self {
            enabled: true,
            settings: toml::Table::new(),
        }
    }
}

impl PluginConfigEntry {
    /// Creates an enabled entry with an empty settings table.
    #[must_use]
    pub fn enabled() -> Self {
        Self::default()
    }

    /// Creates a disabled entry with an empty settings table.
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            settings: toml::Table::new(),
        }
    }

    /// Creates an enabled entry with the provided settings table.
    #[must_use]
    pub fn with_settings(settings: toml::Table) -> Self {
        Self {
            enabled: true,
            settings,
        }
    }

    /// Parses the settings table into a strongly typed plugin config struct.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::InvalidPluginConfig`] if deserialization fails.
    pub fn parse_settings<T>(&self, plugin_id: &PluginId) -> Result<T, KernelError>
    where
        T: serde::de::DeserializeOwned,
    {
        toml::Value::Table(self.settings.clone())
            .try_into()
            .map_err(|source| KernelError::InvalidPluginConfig {
                plugin_id: plugin_id.clone(),
                source,
            })
    }

    /// Returns a merged entry where `overlay` recursively overrides keys in `self`.
    #[must_use]
    pub fn merge(&self, overlay: &Self) -> Self {
        let mut merged = self.settings.clone();
        deep_merge_table(&mut merged, &overlay.settings);
        Self {
            enabled: overlay.enabled,
            settings: merged,
        }
    }
}

/// Layered declarative profile describing which plugins are enabled and how they are configured.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProfileDocument {
    /// Deterministic map of plugin identifiers to their desired configuration.
    #[serde(default)]
    pub plugins: BTreeMap<PluginId, PluginConfigEntry>,
}

impl ProfileDocument {
    /// Creates an empty profile with no plugins enabled.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses a profile document from a TOML string.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ProfileParse`] if the TOML is malformed or invalid.
    pub fn from_toml_str(raw: &str) -> Result<Self, KernelError> {
        toml::from_str(raw).map_err(|source| KernelError::ProfileParse { source })
    }

    /// Loads a single profile file from disk.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::ProfileIo`] or [`KernelError::ProfileParse`].
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, KernelError> {
        let path_ref = path.as_ref();
        let content = fs::read_to_string(path_ref).map_err(|source| KernelError::ProfileIo {
            path: path_ref.to_path_buf(),
            source,
        })?;
        Self::from_toml_str(&content)
    }

    /// Loads and deep-merges an ordered sequence of profile files.
    ///
    /// Later files override earlier files on key collisions while preserving non-overlapping
    /// nested tables.
    ///
    /// # Errors
    ///
    /// Returns the first I/O or TOML parse error encountered.
    pub fn load_layers<P: AsRef<Path>>(paths: &[P]) -> Result<Self, KernelError> {
        let mut combined = Self::new();
        for path in paths {
            let layer = Self::from_file(path)?;
            combined = combined.merge(&layer);
        }
        Ok(combined)
    }

    /// Inserts or replaces a plugin entry in this profile.
    pub fn insert(&mut self, plugin_id: PluginId, entry: PluginConfigEntry) {
        self.plugins.insert(plugin_id, entry);
    }

    /// Reads and deserializes a strongly typed [`SettingsSection`] from this profile.
    ///
    /// Returns `Ok(T::default())` when the plugin entry is absent.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::InvalidPluginConfig`] if the stored TOML table cannot be
    /// deserialized into `T`.
    pub fn section<T: SettingsSection>(&self) -> Result<T, KernelError> {
        let plugin_id = T::plugin_id();
        match self.plugins.get(&plugin_id) {
            Some(entry) => entry.parse_settings(&plugin_id),
            None => Ok(T::default()),
        }
    }

    /// Serializes and writes a strongly typed [`SettingsSection`] into this profile.
    ///
    /// Preserves the existing `enabled` flag if the entry is already present; otherwise inserts
    /// an enabled entry.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::SettingsSerialize`] if `config` cannot be serialized as a TOML table.
    pub fn set_section<T: SettingsSection>(&mut self, config: &T) -> Result<(), KernelError> {
        let plugin_id = T::plugin_id();
        let value =
            toml::Value::try_from(config).map_err(|source| KernelError::SettingsSerialize {
                plugin_id: plugin_id.clone(),
                source,
            })?;
        let table = match value {
            toml::Value::Table(table) => table,
            _ => toml::Table::new(),
        };
        let entry = self
            .plugins
            .entry(plugin_id)
            .or_insert_with(PluginConfigEntry::enabled);
        entry.settings = table;
        Ok(())
    }

    /// Reads a strongly typed [`SettingsSection`], applies `f`, and writes the result back.
    ///
    /// # Errors
    ///
    /// Propagates deserialization or serialization errors from [`Self::section`] / [`Self::set_section`].
    pub fn update_section<T: SettingsSection>(
        &mut self,
        f: impl FnOnce(&mut T),
    ) -> Result<(), KernelError> {
        let mut current = self.section::<T>()?;
        f(&mut current);
        self.set_section(&current)
    }

    /// Enables or disables the plugin entry associated with [`SettingsSection`] type `T`.
    pub fn set_section_enabled<T: SettingsSection>(&mut self, enabled: bool) {
        let entry = self
            .plugins
            .entry(T::plugin_id())
            .or_insert_with(PluginConfigEntry::disabled);
        entry.enabled = enabled;
    }

    /// Deep-merges `overlay` on top of `self` and returns the combined profile.
    #[must_use]
    pub fn merge(&self, overlay: &Self) -> Self {
        let mut merged = self.plugins.clone();
        for (plugin_id, overlay_entry) in &overlay.plugins {
            match merged.get(plugin_id) {
                Some(base_entry) => {
                    merged.insert(plugin_id.clone(), base_entry.merge(overlay_entry));
                }
                None => {
                    merged.insert(plugin_id.clone(), overlay_entry.clone());
                }
            }
        }
        Self { plugins: merged }
    }

    /// Iterates over all enabled plugins in deterministic `PluginId` order.
    pub fn enabled_plugins(&self) -> impl Iterator<Item = (&PluginId, &PluginConfigEntry)> {
        self.plugins.iter().filter(|(_, entry)| entry.enabled)
    }
}

fn deep_merge_table(base: &mut toml::Table, overlay: &toml::Table) {
    for (key, overlay_val) in overlay {
        match (base.get_mut(key), overlay_val) {
            (Some(toml::Value::Table(base_sub)), toml::Value::Table(overlay_sub)) => {
                deep_merge_table(base_sub, overlay_sub);
            }
            _ => {
                base.insert(key.clone(), overlay_val.clone());
            }
        }
    }
}
