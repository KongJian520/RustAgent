//! Type-driven settings sections, schema registry, and typed plugin adapter.
//!
//! Settings keys are derived directly from Rust types implementing [`SettingsSection`]
//! rather than untyped string keys, ensuring compile-time checked reads and updates
//! on [`crate::ProfileDocument`] and automatic schema registration in [`SettingsRegistry`].

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{PoisonError, RwLock};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::KernelError;
use crate::future::BoxFuture;
use crate::id::PluginId;
use crate::plugin::{Plugin, PluginManifest};
use crate::scope::Scope;

/// Trust boundary / ownership scope for a plugin's settings section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsScope {
    /// Host control-plane settings stored outside the agent workspace (e.g. credentials, server state).
    HostControlPlane,
    /// Workspace-scoped settings controlling agent runtime behavior or workspace tooling.
    Workspace,
}

/// Primitive value kind inferred from a Rust field type via [`SettingValueType`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingValueKind {
    /// Boolean flag.
    Bool,
    /// Signed integer.
    Int,
    /// Unsigned integer.
    Uint,
    /// Floating-point number.
    Float,
    /// UTF-8 string.
    String,
    /// Filesystem path.
    Path,
    /// Ordered list of UTF-8 strings.
    StringList,
    /// Sensitive secret string (should be stored in a credential store rather than plain profiles).
    Secret,
    /// Nested structured object or unsupported custom value.
    Object,
}

/// Compile-time inferred schema metadata for a single field in a [`SettingsSection`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingFieldSchema {
    /// TOML/JSON field name.
    pub name: String,
    /// Value kind inferred from the Rust field type.
    pub kind: SettingValueKind,
    /// Human-readable documentation extracted from Rust doc comments.
    pub doc: String,
    /// Default value serialized as JSON when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<serde_json::Value>,
    /// Whether this field carries sensitive secret material.
    #[serde(default)]
    pub secret: bool,
    /// Whether this field is wrapped in `Option<T>`.
    #[serde(default)]
    pub optional: bool,
}

/// Complete schema metadata for a plugin's typed settings section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSectionSchema {
    /// Plugin identifier owning this settings section.
    pub plugin_id: PluginId,
    /// Human-readable summary extracted from struct doc comments.
    pub doc: String,
    /// Trust boundary owning this settings section.
    pub scope: SettingsScope,
    /// Ordered field descriptors derived from the Rust struct fields.
    pub fields: Vec<SettingFieldSchema>,
}

/// Type-level mapping from a Rust field type to [`SettingValueKind`] and optionality.
pub trait SettingValueType {
    /// Inferred schema value kind.
    const KIND: SettingValueKind;
    /// Whether the type is optional (`Option<T>`).
    const IS_OPTIONAL: bool = false;
}

impl SettingValueType for bool {
    const KIND: SettingValueKind = SettingValueKind::Bool;
}

impl SettingValueType for i32 {
    const KIND: SettingValueKind = SettingValueKind::Int;
}

impl SettingValueType for i64 {
    const KIND: SettingValueKind = SettingValueKind::Int;
}

impl SettingValueType for u32 {
    const KIND: SettingValueKind = SettingValueKind::Uint;
}

impl SettingValueType for u64 {
    const KIND: SettingValueKind = SettingValueKind::Uint;
}

impl SettingValueType for usize {
    const KIND: SettingValueKind = SettingValueKind::Uint;
}

impl SettingValueType for f64 {
    const KIND: SettingValueKind = SettingValueKind::Float;
}

impl SettingValueType for String {
    const KIND: SettingValueKind = SettingValueKind::String;
}

impl SettingValueType for PathBuf {
    const KIND: SettingValueKind = SettingValueKind::Path;
}

impl<T: SettingValueType> SettingValueType for Vec<T> {
    const KIND: SettingValueKind = match T::KIND {
        SettingValueKind::String => SettingValueKind::StringList,
        _ => SettingValueKind::Object,
    };
}

impl<T: SettingValueType> SettingValueType for Option<T> {
    const KIND: SettingValueKind = T::KIND;
    const IS_OPTIONAL: bool = true;
}

/// Strongly typed settings section whose Rust type serves as its profile lookup key.
pub trait SettingsSection:
    Serialize + DeserializeOwned + Default + Clone + Send + Sync + 'static
{
    /// Canonical plugin identifier owning this settings section.
    const PLUGIN_ID: &'static str;
    /// Trust boundary owning this settings section.
    const SCOPE: SettingsScope;

    /// Returns the validated [`PluginId`] for this settings section.
    #[must_use]
    fn plugin_id() -> PluginId {
        PluginId::from_static(Self::PLUGIN_ID)
    }

    /// Returns the auto-derived schema descriptor for this settings section.
    #[must_use]
    fn schema() -> SettingsSectionSchema;

    /// Strips any sensitive fields before persisting to plain-text overlays.
    fn sanitize_for_persistence(&mut self) {}
}

/// Serializes a default field value to JSON for use by [`define_settings!`].
#[doc(hidden)]
#[must_use]
pub fn __setting_default_json<T: Serialize>(value: &T) -> Option<serde_json::Value> {
    serde_json::to_value(value).ok()
}

/// Joins consecutive Rust doc comment literals captured by [`define_settings!`] into one trimmed string.
#[doc(hidden)]
#[must_use]
pub fn __join_doc_lines(lines: &[&str]) -> String {
    lines
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Declares a strongly typed [`SettingsSection`] struct with auto-derived schema metadata.
///
/// The Rust struct type itself becomes the key for [`crate::ProfileDocument::section`],
/// [`crate::ProfileDocument::set_section`], and [`crate::ProfileDocument::update_section`],
/// eliminating raw string keys across plugins and server handlers.
#[macro_export]
macro_rules! define_settings {
    (
        $(#[doc = $sdoc:literal])*
        $vis:vis struct $name:ident {
            plugin = $plugin:expr,
            scope = $scope:expr,
            deny_unknown_fields,
            fields {
                $(
                    $(#[doc = $fdoc:literal])*
                    $fvis:vis $field:ident : $fty:ty = $default:expr
                ),* $(,)?
            }
        }
    ) => {
        $(#[doc = $sdoc])*
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(default, deny_unknown_fields)]
        $vis struct $name {
            $(
                $(#[doc = $fdoc])*
                $fvis $field: $fty,
            )*
        }

        $crate::define_settings!(@impl $name, [$($sdoc),*], $plugin, $scope, [
            $( ([$($fdoc),*], $field, $fty, $default) ),*
        ]);
    };
    (
        $(#[doc = $sdoc:literal])*
        $vis:vis struct $name:ident {
            plugin = $plugin:expr,
            scope = $scope:expr,
            fields {
                $(
                    $(#[doc = $fdoc:literal])*
                    $fvis:vis $field:ident : $fty:ty = $default:expr
                ),* $(,)?
            }
        }
    ) => {
        $(#[doc = $sdoc])*
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(default)]
        $vis struct $name {
            $(
                $(#[doc = $fdoc])*
                $fvis $field: $fty,
            )*
        }

        $crate::define_settings!(@impl $name, [$($sdoc),*], $plugin, $scope, [
            $( ([$($fdoc),*], $field, $fty, $default) ),*
        ]);
    };
    (
        @impl $name:ident, [$($sdoc:literal),*], $plugin:expr, $scope:expr, [
            $( ([$($fdoc:literal),*], $field:ident, $fty:ty, $default:expr) ),*
        ]
    ) => {
        impl Default for $name {
            fn default() -> Self {
                Self {
                    $( $field: $default, )*
                }
            }
        }

        impl $crate::SettingsSection for $name {
            const PLUGIN_ID: &'static str = $plugin;
            const SCOPE: $crate::SettingsScope = $scope;

            fn schema() -> $crate::SettingsSectionSchema {
                let defaults = Self::default();
                let _ = &defaults;
                $crate::SettingsSectionSchema {
                    plugin_id: Self::plugin_id(),
                    doc: $crate::__join_doc_lines(&[$($sdoc),*]),
                    scope: Self::SCOPE,
                    fields: vec![
                        $(
                            $crate::SettingFieldSchema {
                                name: stringify!($field).to_owned(),
                                kind: <$fty as $crate::SettingValueType>::KIND,
                                doc: $crate::__join_doc_lines(&[$($fdoc),*]),
                                default_value: $crate::__setting_default_json(&defaults.$field),
                                secret: false,
                                optional: <$fty as $crate::SettingValueType>::IS_OPTIONAL,
                            },
                        )*
                    ],
                }
            }
        }
    };
}

/// Thread-safe registry of auto-derived [`SettingsSectionSchema`] entries exposed by a kernel.
#[derive(Debug, Default)]
pub struct SettingsRegistry {
    schemas: RwLock<BTreeMap<PluginId, SettingsSectionSchema>>,
}

impl SettingsRegistry {
    /// Creates an empty settings registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers the schema inferred from [`SettingsSection`] type `T`.
    pub fn register<T: SettingsSection>(&self) {
        self.register_schema(T::schema());
    }

    /// Inserts or replaces a prebuilt [`SettingsSectionSchema`].
    pub fn register_schema(&self, schema: SettingsSectionSchema) {
        let mut guard = self.schemas.write().unwrap_or_else(PoisonError::into_inner);
        guard.insert(schema.plugin_id.clone(), schema);
    }

    /// Looks up a registered schema by [`PluginId`].
    #[must_use]
    pub fn get(&self, id: &PluginId) -> Option<SettingsSectionSchema> {
        let guard = self.schemas.read().unwrap_or_else(PoisonError::into_inner);
        guard.get(id).cloned()
    }

    /// Looks up a registered schema by its strongly typed [`SettingsSection`] key.
    #[must_use]
    pub fn get_typed<T: SettingsSection>(&self) -> Option<SettingsSectionSchema> {
        self.get(&T::plugin_id())
    }

    /// Returns all registered schemas in deterministic [`PluginId`] order.
    #[must_use]
    pub fn list(&self) -> Vec<SettingsSectionSchema> {
        let guard = self.schemas.read().unwrap_or_else(PoisonError::into_inner);
        guard.values().cloned().collect()
    }
}

/// Typed variant of [`Plugin`] that parses its [`SettingsSection`] automatically and exposes
/// its inferred schema to [`SettingsRegistry`].
pub trait TypedPlugin: Send + Sync + 'static {
    /// Strongly typed configuration section for this plugin.
    type Config: SettingsSection;

    /// Returns the plugin's capability manifest for the already-parsed `config`.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError`] if `config` contains invalid capability or slot declarations.
    fn manifest(&self, config: &Self::Config) -> Result<PluginManifest, KernelError>;

    /// Mounts services, interceptors, listeners, and tasks into `scope` using parsed `config`.
    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: Self::Config,
    ) -> BoxFuture<'a, Result<(), KernelError>>;
}

/// Adapter exposing any [`TypedPlugin`] as a standard [`Plugin`].
#[derive(Debug, Default)]
pub struct TypedPluginAdapter<P>(pub P);

impl<P: TypedPlugin> Plugin for TypedPluginAdapter<P> {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let parsed: P::Config =
            toml::Value::Table(config.clone())
                .try_into()
                .map_err(|source| KernelError::InvalidPluginConfig {
                    plugin_id: P::Config::plugin_id(),
                    source,
                })?;
        self.0.manifest(&parsed)
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let parsed: P::Config =
                toml::Value::Table(config.clone())
                    .try_into()
                    .map_err(|source| KernelError::InvalidPluginConfig {
                        plugin_id: P::Config::plugin_id(),
                        source,
                    })?;
            self.0.mount(scope, parsed).await
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(P::Config::schema())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::{
        ProfileDocument, SettingValueKind, SettingsRegistry, SettingsScope, SettingsSection,
    };

    define_settings! {
        /// Sample workspace plugin settings.
        pub struct SampleSettings {
            plugin = "sample.plugin",
            scope = SettingsScope::Workspace,
            deny_unknown_fields,
            fields {
                /// Maximum retry attempts.
                pub max_retries: u32 = 3,
                /// Optional custom directory.
                pub custom_dir: Option<PathBuf> = None,
                /// Optional label.
                pub label: Option<String> = None,
                /// Feature tags.
                pub tags: Vec<String> = vec!["alpha".into()],
            }
        }
    }

    #[test]
    fn define_settings_infers_schema_and_roundtrips_profile() {
        let schema = SampleSettings::schema();
        assert_eq!(schema.plugin_id.as_str(), "sample.plugin");
        assert_eq!(schema.scope, SettingsScope::Workspace);
        assert_eq!(schema.doc, "Sample workspace plugin settings.");
        assert_eq!(schema.fields.len(), 4);
        assert_eq!(schema.fields[0].name, "max_retries");
        assert_eq!(schema.fields[0].kind, SettingValueKind::Uint);
        assert!(!schema.fields[0].optional);
        assert_eq!(schema.fields[0].default_value, Some(serde_json::json!(3)));
        assert_eq!(schema.fields[1].name, "custom_dir");
        assert_eq!(schema.fields[1].kind, SettingValueKind::Path);
        assert!(schema.fields[1].optional);
        assert_eq!(
            schema.fields[1].default_value,
            Some(serde_json::Value::Null)
        );
        assert_eq!(schema.fields[2].name, "label");
        assert_eq!(schema.fields[2].kind, SettingValueKind::String);
        assert!(schema.fields[2].optional);
        assert_eq!(schema.fields[3].name, "tags");
        assert_eq!(schema.fields[3].kind, SettingValueKind::StringList);

        let mut profile = ProfileDocument::new();
        assert_eq!(
            profile
                .section::<SampleSettings>()
                .expect("default section"),
            SampleSettings::default()
        );

        profile
            .update_section::<SampleSettings>(|cfg| {
                cfg.max_retries = 7;
                cfg.label = Some("beta".into());
            })
            .expect("update section");

        let loaded: SampleSettings = profile.section().expect("reload section");
        assert_eq!(loaded.max_retries, 7);
        assert_eq!(loaded.custom_dir, None);
        assert_eq!(loaded.label.as_deref(), Some("beta"));
        assert_eq!(loaded.tags, vec!["alpha".to_owned()]);

        let registry = SettingsRegistry::new();
        registry.register::<SampleSettings>();
        assert_eq!(registry.get_typed::<SampleSettings>(), Some(schema));
    }

    #[test]
    fn set_section_preserves_existing_enabled_flag() {
        let mut profile = ProfileDocument::new();
        profile.set_section_enabled::<SampleSettings>(false);
        profile
            .update_section::<SampleSettings>(|cfg| cfg.max_retries = 9)
            .expect("update disabled section");
        let entry = profile
            .plugins
            .get(&SampleSettings::plugin_id())
            .expect("entry exists");
        assert!(!entry.enabled);
        let parsed: SampleSettings = profile.section().expect("read");
        assert_eq!(parsed.max_retries, 9);
    }
}
