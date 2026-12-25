//! Error types produced by `harness-kernel`.

use std::path::PathBuf;

use thiserror::Error;

use crate::id::{CapabilityKey, PluginId, ScopeId};

/// Errors returned by kernel operations, dependency resolution, and plugin lifecycle management.
#[non_exhaustive]
#[derive(Debug, Error)]
pub enum KernelError {
    /// An identifier failed syntactic validation.
    #[error("invalid {kind}: `{value}`")]
    InvalidIdentifier {
        /// Human-readable identifier kind.
        kind: &'static str,
        /// The rejected raw string value.
        value: String,
    },

    /// A plugin referenced by a profile was not registered in the catalog.
    #[error("unknown plugin `{plugin_id}`")]
    UnknownPlugin {
        /// Unregistered plugin identifier.
        plugin_id: PluginId,
    },

    /// Attempted to register two factories with the same plugin identifier.
    #[error("duplicate plugin registration `{plugin_id}`")]
    DuplicatePlugin {
        /// Conflicting plugin identifier.
        plugin_id: PluginId,
    },

    /// Two plugins declared or registered the same capability slot concurrently.
    #[error("duplicate capability `{capability}`")]
    DuplicateCapability {
        /// Conflicting capability descriptor.
        capability: String,
    },

    /// A plugin requires a capability not provided by any enabled plugin.
    #[error("plugin `{plugin_id}` requires missing capability `{capability}`")]
    MissingCapability {
        /// Plugin declaring the unmet requirement.
        plugin_id: PluginId,
        /// Missing capability key.
        capability: CapabilityKey,
    },

    /// A required service was not found in the scope chain or shared registry.
    #[error("service `{service}` not found in scope chain")]
    ServiceNotFound {
        /// Type name and optional slot of the missing service.
        service: String,
    },

    /// The enabled plugin dependency graph contains a cycle.
    #[error("cyclic plugin dependency involving: {}", plugins.join(" -> "))]
    DependencyCycle {
        /// Plugin identifiers involved in the dependency cycle.
        plugins: Vec<String>,
    },

    /// Attempted to mutate or mount into a scope that has already been disposed.
    #[error("scope `{scope_id}` is already disposed")]
    ScopeDisposed {
        /// Identifier of the disposed scope.
        scope_id: ScopeId,
    },

    /// A plugin failed during its `mount` phase.
    #[error("failed to mount plugin `{plugin_id}`: {message}")]
    PluginMountFailed {
        /// Identifier of the plugin whose mount failed.
        plugin_id: PluginId,
        /// Human-readable failure cause.
        message: String,
        /// Optional underlying error source.
        #[source]
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
    },

    /// Failed to deserialize plugin configuration from a profile table.
    #[error("invalid configuration for plugin `{plugin_id}`: {source}")]
    InvalidPluginConfig {
        /// Identifier of the plugin whose config failed to parse.
        plugin_id: PluginId,
        /// TOML deserialization error.
        #[source]
        source: toml::de::Error,
    },

    /// Failed to serialize a typed settings section into a TOML table.
    #[error("failed to serialize configuration for plugin `{plugin_id}`: {source}")]
    SettingsSerialize {
        /// Identifier of the plugin whose settings failed to serialize.
        plugin_id: PluginId,
        /// TOML serialization error.
        #[source]
        source: toml::ser::Error,
    },

    /// Failed to read a profile file from disk.
    #[error("failed to read profile `{path}`: {source}")]
    ProfileIo {
        /// Path of the unreadable profile file.
        path: PathBuf,
        /// Underlying filesystem I/O error.
        #[source]
        source: std::io::Error,
    },

    /// Failed to parse a profile document as TOML.
    #[error("failed to parse profile TOML: {source}")]
    ProfileParse {
        /// TOML parser error.
        #[source]
        source: toml::de::Error,
    },
}

impl KernelError {
    /// Wraps any domain error into a [`KernelError::PluginMountFailed`].
    #[must_use]
    pub fn mount_failed(
        plugin_id: PluginId,
        err: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Self::PluginMountFailed {
            plugin_id,
            message: err.to_string(),
            source: Some(Box::new(err)),
        }
    }
}
