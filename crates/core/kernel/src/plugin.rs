//! Plugin trait, declarative manifests, and explicit factory catalog.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::KernelError;
use crate::future::BoxFuture;
use crate::id::{CapabilityKey, PluginId};
use crate::scope::Scope;
use crate::settings::{SettingsSection, SettingsSectionSchema, TypedPlugin, TypedPluginAdapter};

/// Declarative capability metadata describing what a [`Plugin`] provides and depends on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    /// Unique identifier of this plugin.
    pub id: PluginId,
    /// Capabilities provided by this plugin into the shared kernel registry.
    pub provides: Vec<CapabilityKey>,
    /// Hard capability dependencies that must be mounted before this plugin.
    pub requires: Vec<CapabilityKey>,
    /// Optional capability dependencies that, when enabled, trigger ordered mounting
    /// and cascade reloads if changed.
    pub optional: Vec<CapabilityKey>,
}

impl PluginManifest {
    /// Creates a manifest with the given plugin identifier and empty capability lists.
    #[must_use]
    pub fn new(id: PluginId) -> Self {
        Self {
            id,
            provides: Vec::new(),
            requires: Vec::new(),
            optional: Vec::new(),
        }
    }

    /// Appends a provided capability to this manifest.
    #[must_use]
    pub fn provides(mut self, capability: CapabilityKey) -> Self {
        self.provides.push(capability);
        self
    }

    /// Appends a required capability dependency to this manifest.
    #[must_use]
    pub fn requires(mut self, capability: CapabilityKey) -> Self {
        self.requires.push(capability);
        self
    }

    /// Appends an optional capability dependency to this manifest.
    #[must_use]
    pub fn optional(mut self, capability: CapabilityKey) -> Self {
        self.optional.push(capability);
        self
    }
}

/// Top-level extension point implemented by every subsystem (storage, model, tools, runners, web).
pub trait Plugin: Send + Sync + 'static {
    /// Returns this plugin's capability manifest for the provided profile settings.
    ///
    /// This runs before the kernel disposes any active plugins during reconciliation,
    /// allowing invalid configuration or slot declarations to fail fast without disruption.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError`] if `config` contains invalid settings needed to compute the manifest.
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError>;

    /// Mounts services, interceptors, event listeners, and background tasks into `scope`.
    ///
    /// If mounting returns an error, the kernel immediately disposes `scope` to unwind any
    /// partial registrations.
    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>>;

    /// Returns the optional auto-derived [`SettingsSectionSchema`] exposed by this plugin.
    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        None
    }
}

/// Factory able to instantiate fresh [`Plugin`] instances across profile reconciliations.
pub trait PluginFactory: Send + Sync + 'static {
    /// Returns the plugin identifier handled by this factory.
    fn id(&self) -> &PluginId;

    /// Returns the capability manifest of plugins created by this factory for `config`.
    ///
    /// # Errors
    ///
    /// Propagates any error returned by [`Plugin::manifest`].
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        self.create().manifest(config)
    }

    /// Returns the optional [`SettingsSectionSchema`] exposed by plugins created by this factory.
    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        self.create().settings_schema()
    }

    /// Instantiates a fresh plugin instance.
    fn create(&self) -> Box<dyn Plugin>;
}

struct FnPluginFactory<F> {
    id: PluginId,
    build: F,
}

impl<F> PluginFactory for FnPluginFactory<F>
where
    F: Fn() -> Box<dyn Plugin> + Send + Sync + 'static,
{
    fn id(&self) -> &PluginId {
        &self.id
    }

    fn create(&self) -> Box<dyn Plugin> {
        (self.build)()
    }
}

/// Explicit compile-time catalog of available plugins (no pre-main global constructors).
#[derive(Default)]
pub struct PluginCatalog {
    factories: BTreeMap<PluginId, Box<dyn PluginFactory>>,
}

impl fmt::Debug for PluginCatalog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ids: Vec<&str> = self.factories.keys().map(PluginId::as_str).collect();
        f.debug_struct("PluginCatalog")
            .field("plugins", &ids)
            .finish()
    }
}

impl PluginCatalog {
    /// Creates an empty plugin catalog.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a [`PluginFactory`] into this catalog.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::DuplicatePlugin`] if a factory with the same [`PluginId`] already exists.
    pub fn register(&mut self, factory: impl PluginFactory) -> Result<&mut Self, KernelError> {
        let id = factory.id().clone();
        if self.factories.contains_key(&id) {
            return Err(KernelError::DuplicatePlugin { plugin_id: id });
        }
        self.factories.insert(id, Box::new(factory));
        Ok(self)
    }

    /// Convenience helper registering a plugin constructor closure.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::DuplicatePlugin`] if `id` is already registered.
    pub fn register_fn<F>(&mut self, id: PluginId, build: F) -> Result<&mut Self, KernelError>
    where
        F: Fn() -> Box<dyn Plugin> + Send + Sync + 'static,
    {
        self.register(FnPluginFactory { id, build })
    }

    /// Convenience helper registering a [`TypedPlugin`] whose config type derives both its
    /// [`PluginId`] and [`SettingsSectionSchema`].
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::DuplicatePlugin`] if the plugin ID is already registered.
    pub fn register_typed<P>(&mut self) -> Result<&mut Self, KernelError>
    where
        P: TypedPlugin + Default + 'static,
    {
        self.register_fn(P::Config::plugin_id(), || {
            Box::new(TypedPluginAdapter(P::default()))
        })
    }

    /// Collects all auto-derived [`SettingsSectionSchema`] definitions declared by registered factories.
    #[must_use]
    pub fn settings_schemas(&self) -> Vec<SettingsSectionSchema> {
        self.factories
            .values()
            .filter_map(|factory| factory.settings_schema())
            .collect()
    }

    /// Looks up a registered factory by identifier.
    #[must_use]
    pub fn get(&self, id: &PluginId) -> Option<&dyn PluginFactory> {
        self.factories.get(id).map(Box::as_ref)
    }

    /// Returns `true` if `id` is registered in this catalog.
    #[must_use]
    pub fn contains(&self, id: &PluginId) -> bool {
        self.factories.contains_key(id)
    }

    /// Returns the number of registered plugin factories.
    #[must_use]
    pub fn len(&self) -> usize {
        self.factories.len()
    }

    /// Returns `true` if the catalog has no registered factories.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.factories.is_empty()
    }

    /// Iterates over all registered plugin identifiers in deterministic order.
    pub fn plugin_ids(&self) -> impl Iterator<Item = &PluginId> {
        self.factories.keys()
    }
}
