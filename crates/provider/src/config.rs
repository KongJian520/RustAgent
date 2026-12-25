//! Configuration types and preset/slot resolution for `provider.openai`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use harness_kernel::SlotName;
use harness_protocol::InputModality;
use serde::{Deserialize, Serialize};

const fn default_timeout_secs() -> u64 {
    120
}

const fn default_max_retries() -> u32 {
    2
}

const fn default_retry_base_ms() -> u64 {
    500
}

fn default_api_key_env() -> String {
    "OPENAI_API_KEY".into()
}

/// Per-model token capacity limits (`context_window` and `max_output_tokens`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelLimitsConfig {
    /// Total context window size in tokens (e.g. `131072`, `1048576`, `4194304`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// Maximum output tokens per generation (e.g. `8192`, `65536`, `131072`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
}

/// Errors produced when validating or resolving `provider.openai` configuration.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderConfigError {
    /// No provider entries were configured under `plugins."provider.openai".providers`.
    #[error(
        "provider.openai requires at least one `[[plugins.\"provider.openai\".providers]]` entry"
    )]
    EmptyProviders,
    /// A provider entry had an empty or whitespace-only `name`.
    #[error("provider entry #{index} has an empty `name`")]
    EmptyProviderName {
        /// Zero-based index of the invalid entry.
        index: usize,
    },
    /// Two provider entries resolved to the same name.
    #[error("duplicate provider name `{name}`")]
    DuplicateProviderName {
        /// The duplicated provider name.
        name: String,
    },
    /// An entry referenced a preset identifier that is not built in.
    #[error("unknown provider preset `{preset}` (supported: deepseek)")]
    UnknownPreset {
        /// The unrecognized preset identifier.
        preset: String,
    },
    /// Neither `base_url` nor a preset supplying one was set for the provider.
    #[error("provider `{name}` is missing `base_url`")]
    MissingBaseUrl {
        /// Name of the provider missing `base_url`.
        name: String,
    },
    /// A provider name could not be parsed as a valid kernel [`SlotName`].
    #[error("invalid provider name `{name}`: {reason}")]
    InvalidSlotName {
        /// The invalid provider name.
        name: String,
        /// Human-readable validation error from [`SlotName::try_new`].
        reason: String,
    },
    /// The configured `default` provider did not match any declared provider name.
    #[error(
        "default provider `{default}` is not defined; available providers: {}",
        available.join(", ")
    )]
    UndefinedDefaultProvider {
        /// Configured default provider name.
        default: String,
        /// Declared provider names in sorted order.
        available: Vec<String>,
    },
}

/// Returns default `(base_url, default_model, api_key_env)` for known built-in presets.
#[must_use]
pub fn preset_defaults(preset: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match preset {
        "deepseek" => Some((
            "https://api.deepseek.com/v1",
            "deepseek-reasoner",
            "DEEPSEEK_API_KEY",
        )),
        _ => None,
    }
}

/// One named OpenAI-compatible provider entry in `[[plugins."provider.openai".providers]]`.
#[derive(Clone, Serialize, Deserialize)]
pub struct ProviderEntryConfig {
    /// Named capability slot used to route this provider (`flash`, `pro`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional built-in preset: currently `deepseek` fills the official base URL/model/key env.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Base URL for the OpenAI-compatible API (without trailing `/chat/completions`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Default model identifier used when requests omit `model`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// Enabled model identifiers exposed by this provider (used by UI model pickers & fallback).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// Environment variable name holding the bearer API key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    /// Optional explicit API key override (prefer `api_key_env` for production).
    ///
    /// Never serialized so plaintext secrets cannot be persisted into `profile.patch.toml`.
    #[serde(default, skip_serializing)]
    pub api_key: Option<String>,
    /// HTTP request timeout in seconds.
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    /// Optional global cap on in-flight streaming calls through this provider instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrency: Option<usize>,
    /// Retries for retryable send failures / HTTP 429 / 5xx before giving up.
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,
    /// Base exponential-backoff delay in milliseconds for retries.
    #[serde(default = "default_retry_base_ms")]
    pub retry_base_ms: u64,
    /// Per-model supported input modalities (e.g. `["text", "image"]`; defaults to `["text"]`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_modalities: BTreeMap<String, Vec<InputModality>>,
    /// Per-model context window and max output token overrides.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_limits: BTreeMap<String, ModelLimitsConfig>,
}

/// Configuration table deserialized for `provider.openai`.
#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProviderPluginConfig {
    /// Provider name used for the default `dyn ModelProvider` slot (first entry if omitted).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// Named OpenAI-compatible provider entries.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<ProviderEntryConfig>,
}

/// Resolved runtime configuration of one OpenAI-compatible provider.
#[derive(Clone, Deserialize)]
pub struct OpenAiModelConfig {
    /// Base URL for the OpenAI-compatible API (without trailing `/chat/completions`).
    pub base_url: String,
    /// Default model identifier used when requests omit `model`.
    pub default_model: String,
    /// Per-model supported input modalities (e.g. `["text", "image"]`; defaults to `["text"]`).
    #[serde(default)]
    pub model_modalities: BTreeMap<String, Vec<InputModality>>,
    /// Per-model context window and max output token overrides.
    #[serde(default)]
    pub model_limits: BTreeMap<String, ModelLimitsConfig>,
    /// Environment variable name holding the bearer API key.
    #[serde(default = "default_api_key_env")]
    pub api_key_env: String,
    /// Optional explicit API key override (prefer `api_key_env` for production).
    #[serde(default)]
    pub api_key: Option<String>,
    /// HTTP request timeout in seconds.
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    /// Optional global cap on in-flight streaming calls through this provider instance.
    #[serde(default)]
    pub max_concurrency: Option<usize>,
    /// Retries for retryable send failures / HTTP 429 / 5xx before giving up.
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,
    /// Base exponential-backoff delay in milliseconds for retries.
    #[serde(default = "default_retry_base_ms")]
    pub retry_base_ms: u64,
}

impl fmt::Debug for OpenAiModelConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiModelConfig")
            .field("base_url", &self.base_url)
            .field("default_model", &self.default_model)
            .field("model_modalities", &self.model_modalities)
            .field("model_limits", &self.model_limits)
            .field("api_key_env", &self.api_key_env)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("timeout_secs", &self.timeout_secs)
            .field("max_concurrency", &self.max_concurrency)
            .field("max_retries", &self.max_retries)
            .field("retry_base_ms", &self.retry_base_ms)
            .finish()
    }
}

impl Default for OpenAiModelConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.deepseek.com/v1".into(),
            default_model: "deepseek-reasoner".into(),
            model_modalities: BTreeMap::new(),
            model_limits: BTreeMap::new(),
            api_key_env: "DEEPSEEK_API_KEY".into(),
            api_key: None,
            timeout_secs: default_timeout_secs(),
            max_concurrency: None,
            max_retries: default_max_retries(),
            retry_base_ms: default_retry_base_ms(),
        }
    }
}

pub(crate) struct ResolvedProvider {
    pub(crate) name: String,
    pub(crate) slot: SlotName,
    pub(crate) config: OpenAiModelConfig,
}

impl ProviderPluginConfig {
    pub(crate) fn resolve_providers(
        &self,
    ) -> Result<(Vec<ResolvedProvider>, String), ProviderConfigError> {
        if self.providers.is_empty() {
            return Err(ProviderConfigError::EmptyProviders);
        }
        let mut resolved = Vec::with_capacity(self.providers.len());
        let mut names = BTreeSet::new();
        for (index, entry) in self.providers.iter().enumerate() {
            let name = entry
                .name
                .clone()
                .map_or_else(|| format!("provider{index}"), |raw| raw.trim().to_owned());
            if name.is_empty() {
                return Err(ProviderConfigError::EmptyProviderName { index });
            }
            if !names.insert(name.clone()) {
                return Err(ProviderConfigError::DuplicateProviderName { name });
            }
            let mut base_url = entry.base_url.clone();
            let mut default_model = entry.default_model.clone();
            let mut api_key_env = entry.api_key_env.clone();
            if let Some(preset) = entry.preset.as_deref() {
                let (preset_base_url, preset_default_model, preset_api_key_env) =
                    preset_defaults(preset).ok_or_else(|| ProviderConfigError::UnknownPreset {
                        preset: preset.to_owned(),
                    })?;
                if base_url.is_none() {
                    base_url = Some(preset_base_url.into());
                }
                if default_model.is_none() {
                    default_model = Some(preset_default_model.into());
                }
                if api_key_env.is_none() {
                    api_key_env = Some(preset_api_key_env.into());
                }
            }
            let base_url = base_url
                .ok_or_else(|| ProviderConfigError::MissingBaseUrl { name: name.clone() })?;
            let default_model = default_model
                .filter(|m| !m.trim().is_empty())
                .or_else(|| entry.models.iter().find(|m| !m.trim().is_empty()).cloned())
                .unwrap_or_default();
            let api_key_env = api_key_env.unwrap_or_else(default_api_key_env);
            let slot = SlotName::try_new(name.clone()).map_err(|err| {
                ProviderConfigError::InvalidSlotName {
                    name: name.clone(),
                    reason: err.to_string(),
                }
            })?;
            resolved.push(ResolvedProvider {
                name,
                slot,
                config: OpenAiModelConfig {
                    base_url,
                    default_model,
                    model_modalities: entry.model_modalities.clone(),
                    model_limits: entry.model_limits.clone(),
                    api_key_env,
                    api_key: entry.api_key.clone(),
                    timeout_secs: entry.timeout_secs,
                    max_concurrency: entry.max_concurrency,
                    max_retries: entry.max_retries,
                    retry_base_ms: entry.retry_base_ms,
                },
            });
        }
        let default = self
            .default
            .clone()
            .map(|raw| raw.trim().to_owned())
            .filter(|raw| !raw.is_empty())
            .unwrap_or_else(|| resolved[0].name.clone());
        if !names.contains(&default) {
            return Err(ProviderConfigError::UndefinedDefaultProvider {
                default,
                available: names.into_iter().collect(),
            });
        }
        Ok((resolved, default))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> ProviderEntryConfig {
        ProviderEntryConfig {
            name: Some(name.into()),
            preset: None,
            base_url: None,
            default_model: None,
            models: Vec::new(),
            model_modalities: BTreeMap::new(),
            model_limits: BTreeMap::new(),
            api_key_env: None,
            api_key: None,
            timeout_secs: default_timeout_secs(),
            max_concurrency: None,
            max_retries: default_max_retries(),
            retry_base_ms: default_retry_base_ms(),
        }
    }

    #[test]
    fn resolves_named_providers_and_deepseek_preset() {
        let mut flash = entry("flash");
        flash.base_url = Some("http://10.0.0.1:8000/v1".into());
        flash.default_model = Some("model-a".into());
        flash.api_key_env = Some("KEY_A".into());
        flash.max_concurrency = Some(4);

        let mut deepseek = entry("deep");
        deepseek.preset = Some("deepseek".into());

        let plugin = ProviderPluginConfig {
            default: Some("flash".into()),
            providers: vec![flash, deepseek],
        };
        let (resolved, default) = plugin.resolve_providers().expect("resolve");
        assert_eq!(default, "flash");
        assert_eq!(resolved.len(), 2);
        assert_eq!(resolved[0].name, "flash");
        assert_eq!(resolved[0].config.max_concurrency, Some(4));
        assert_eq!(resolved[1].name, "deep");
        assert_eq!(resolved[1].config.base_url, "https://api.deepseek.com/v1");
        assert_eq!(resolved[1].config.default_model, "deepseek-reasoner");
        assert_eq!(resolved[1].config.api_key_env, "DEEPSEEK_API_KEY");

        let plugin = ProviderPluginConfig {
            default: None,
            providers: vec![entry("dup"), entry("dup")],
        };
        assert!(plugin.resolve_providers().is_err());

        let plugin = ProviderPluginConfig {
            default: Some("missing".into()),
            providers: vec![entry("flash")],
        };
        assert!(plugin.resolve_providers().is_err());
    }

    #[test]
    fn serialize_omits_api_key_and_roundtrips_toml() {
        let mut flash = entry("flash");
        flash.base_url = Some("http://10.0.0.1:8000/v1".into());
        flash.default_model = Some("model-a".into());
        flash.models = vec!["model-a".into(), "model-b".into()];
        flash.api_key_env = Some("KEY_A".into());
        flash.api_key = Some("sk-secret-value".into());
        flash.timeout_secs = 90;
        flash.max_concurrency = Some(4);
        flash.max_retries = 3;
        flash.retry_base_ms = 250;
        flash.model_modalities.insert(
            "model-b".into(),
            vec![InputModality::Text, InputModality::Image],
        );
        flash.model_limits.insert(
            "model-b".into(),
            ModelLimitsConfig {
                context_window: Some(131_072),
                max_output_tokens: Some(8192),
            },
        );

        let entry_toml = toml::to_string(&flash).expect("serialize entry to toml");
        assert!(!entry_toml.contains("sk-secret-value"));
        assert!(!entry_toml.contains("api_key ="));

        let entry_value = toml::Value::try_from(&flash).expect("serialize entry to toml::Value");
        assert!(
            entry_value
                .as_table()
                .is_some_and(|table| !table.contains_key("api_key"))
        );

        let mut deepseek = entry("deep");
        deepseek.preset = Some("deepseek".into());

        let plugin = ProviderPluginConfig {
            default: Some("flash".into()),
            providers: vec![flash, deepseek],
        };
        let encoded = toml::to_string(&plugin).expect("serialize plugin config to toml");
        assert!(!encoded.contains("sk-secret-value"));
        assert!(!encoded.contains("api_key ="));

        let decoded: ProviderPluginConfig =
            toml::from_str(&encoded).expect("deserialize plugin config from toml");
        assert_eq!(decoded.default.as_deref(), Some("flash"));
        assert_eq!(decoded.providers.len(), 2);

        let first = &decoded.providers[0];
        assert_eq!(first.name.as_deref(), Some("flash"));
        assert_eq!(first.base_url.as_deref(), Some("http://10.0.0.1:8000/v1"));
        assert_eq!(first.default_model.as_deref(), Some("model-a"));
        assert_eq!(first.models, vec!["model-a", "model-b"]);
        assert_eq!(first.api_key_env.as_deref(), Some("KEY_A"));
        assert_eq!(first.api_key, None);
        assert_eq!(first.timeout_secs, 90);
        assert_eq!(first.max_concurrency, Some(4));
        assert_eq!(first.max_retries, 3);
        assert_eq!(first.retry_base_ms, 250);
        assert_eq!(
            first.model_modalities.get("model-b"),
            Some(&vec![InputModality::Text, InputModality::Image])
        );
        assert_eq!(
            first.model_limits.get("model-b"),
            Some(&ModelLimitsConfig {
                context_window: Some(131_072),
                max_output_tokens: Some(8192),
            })
        );

        let second = &decoded.providers[1];
        assert_eq!(second.name.as_deref(), Some("deep"));
        assert_eq!(second.preset.as_deref(), Some("deepseek"));
        assert_eq!(second.api_key, None);
    }
}
