//! Provider profile codec: reading [`ProviderEntryView`] and patching `provider.openai` TOML.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use axum::http::StatusCode;
use harness_kernel::{PluginConfigEntry, PluginId, ProfileDocument, Scope};
use harness_protocol::{
    now_unix_ms, CredentialInfo, CredentialSource, CredentialStore, InputModality,
};
use harness_provider::{
    preset_defaults, ModelLimitsConfig, ProviderEntryConfig, ProviderPluginConfig,
};

use super::super::types::{ModelLimitsView, ProviderEntryPatch, ProviderEntryView};
use super::discovery::ModelDiscoveryParser;

const DEFAULT_TIMEOUT_SECS: u64 = 120;
const DEFAULT_MAX_RETRIES: u32 = 2;
const DEFAULT_RETRY_BASE_MS: u64 = 500;

pub(super) struct ProviderConfigCodec<'a> {
    scope: &'a Scope,
}

impl<'a> ProviderConfigCodec<'a> {
    pub(super) const fn new(scope: &'a Scope) -> Self {
        Self { scope }
    }

    pub(super) fn extract_providers(
        &self,
        profile: &ProfileDocument,
    ) -> (String, Vec<ProviderEntryView>) {
        let mut default_provider = String::new();
        let mut providers = Vec::new();
        if let Some(entry) = profile
            .plugins
            .get(&PluginId::from_static("provider.openai"))
        {
            let plugin_cfg: ProviderPluginConfig = match toml::Value::Table(entry.settings.clone())
                .try_into()
            {
                Ok(cfg) => cfg,
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "failed to deserialize provider.openai settings; returning empty provider list"
                    );
                    ProviderPluginConfig::default()
                }
            };
            if let Some(def) = plugin_cfg.default {
                default_provider = def;
            }
            for item in plugin_cfg.providers {
                if let Some(view) = self.build_entry_view(item, &default_provider) {
                    providers.push(view);
                }
            }
        }
        if default_provider.is_empty()
            && let Some(first) = providers.first_mut()
        {
            first.is_default = true;
            default_provider.clone_from(&first.name);
        }
        (default_provider, providers)
    }

    pub(super) fn apply_patch(
        &self,
        next_profile: &mut ProfileDocument,
        providers: Option<Vec<ProviderEntryPatch>>,
        default_provider: Option<String>,
        active_model: Option<&str>,
    ) -> Result<(), (StatusCode, String)> {
        if providers.is_none() && default_provider.is_none() && active_model.is_none() {
            return Ok(());
        }
        let entry = next_profile
            .plugins
            .entry(PluginId::from_static("provider.openai"))
            .or_insert_with(PluginConfigEntry::enabled);

        if let Some(providers) = providers {
            let cred_store = self.scope.resolve::<dyn CredentialStore>();
            let mut used_key_refs = HashSet::<String>::new();
            let mut seq: usize = 0;
            let mut arr = Vec::with_capacity(providers.len());
            for prov in providers {
                arr.push(Self::build_provider_table(
                    prov,
                    cred_store.as_ref(),
                    &mut used_key_refs,
                    &mut seq,
                )?);
            }
            entry
                .settings
                .insert("providers".into(), toml::Value::Array(arr));
        }

        if let Some(def) = default_provider {
            let trimmed = def.trim();
            if trimmed.is_empty() {
                entry.settings.remove("default");
            } else {
                entry
                    .settings
                    .insert("default".into(), toml::Value::String(trimmed.to_owned()));
            }
        }

        if let Some(active_model) = active_model.map(str::trim)
            && !active_model.is_empty()
        {
            Self::update_active_model(entry, active_model);
        }
        Ok(())
    }

    fn update_active_model(entry: &mut PluginConfigEntry, active_model: &str) {
        let active_prov_name = entry
            .settings
            .get("default")
            .and_then(toml::Value::as_str)
            .map(ToOwned::to_owned);
        if let Some(toml::Value::Array(arr)) = entry.settings.get_mut("providers") {
            let target_idx = arr
                .iter()
                .position(|v| {
                    active_prov_name.as_deref().is_some_and(|want| {
                        v.get("name").and_then(toml::Value::as_str) == Some(want)
                    })
                })
                .or_else(|| (!arr.is_empty()).then_some(0));
            if let Some(idx) = target_idx
                && let Some(tbl) = arr[idx].as_table_mut()
            {
                tbl.insert(
                    "default_model".into(),
                    toml::Value::String(active_model.to_owned()),
                );
            }
        }
    }

    fn build_entry_view(
        &self,
        cfg: ProviderEntryConfig,
        default_provider: &str,
    ) -> Option<ProviderEntryView> {
        let name = cfg.name.unwrap_or_default();
        if name.is_empty() {
            return None;
        }
        let preset = cfg.preset.unwrap_or_default();
        let (def_url, def_model, _) = Self::preset_defaults(&preset);
        let base_url = cfg
            .base_url
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| def_url.to_owned());
        let mut models: Vec<String> = cfg
            .models
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let default_model = cfg
            .default_model
            .filter(|s| !s.is_empty())
            .or_else(|| models.first().cloned())
            .unwrap_or_else(|| def_model.to_owned());
        if models.is_empty() && !default_model.is_empty() {
            models.push(default_model.clone());
        }
        let fallback_ref = format!("harness.cred.{name}");
        let api_key_env = cfg
            .api_key_env
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_ref);
        let model_modalities = Self::decode_model_modalities(cfg.model_modalities);
        let model_limits = Self::decode_model_limits(cfg.model_limits);
        let credential = self.inspect_credential(&api_key_env);
        Some(ProviderEntryView {
            is_default: !default_provider.is_empty() && name == default_provider,
            name,
            preset,
            base_url,
            default_model,
            models,
            model_modalities,
            model_limits,
            api_key_env,
            timeout_secs: cfg.timeout_secs,
            max_concurrency: cfg.max_concurrency,
            credential,
        })
    }

    fn decode_model_modalities(
        modalities_map: BTreeMap<String, Vec<InputModality>>,
    ) -> BTreeMap<String, Vec<String>> {
        let mut out = BTreeMap::new();
        for (model_id, items) in modalities_map {
            let key = model_id.trim();
            if key.is_empty() {
                continue;
            }
            let raw: Vec<String> = items
                .into_iter()
                .filter_map(|m| match m {
                    InputModality::Text => Some("text".to_owned()),
                    InputModality::Image => Some("image".to_owned()),
                    _ => None,
                })
                .collect();
            out.insert(
                key.to_owned(),
                ModelDiscoveryParser::normalize_modality_list(&raw),
            );
        }
        out
    }

    fn decode_model_limits(
        limits_map: BTreeMap<String, ModelLimitsConfig>,
    ) -> BTreeMap<String, ModelLimitsView> {
        let mut out = BTreeMap::new();
        for (model_id, limits) in limits_map {
            let key = model_id.trim();
            if key.is_empty() {
                continue;
            }
            let context_window = limits.context_window.filter(|&v| v > 0);
            let max_output_tokens = limits.max_output_tokens.filter(|&v| v > 0);
            if context_window.is_some() || max_output_tokens.is_some() {
                out.insert(
                    key.to_owned(),
                    ModelLimitsView {
                        context_window,
                        max_output_tokens,
                    },
                );
            }
        }
        out
    }

    fn build_provider_table(
        prov: ProviderEntryPatch,
        cred_store: Option<&Arc<dyn CredentialStore>>,
        used_key_refs: &mut HashSet<String>,
        seq: &mut usize,
    ) -> Result<toml::Value, (StatusCode, String)> {
        let trimmed_name = prov.name.trim();
        if trimmed_name.is_empty() {
            return Err((
                StatusCode::BAD_REQUEST,
                "provider name must not be empty".to_owned(),
            ));
        }
        let preset =
            (prov.preset.as_deref().map(str::trim) == Some("deepseek")).then(|| "deepseek".into());
        let base_url = prov
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let cleaned_models: Vec<String> = prov
            .models
            .unwrap_or_default()
            .into_iter()
            .map(|m| m.trim().to_owned())
            .filter(|m| !m.is_empty())
            .collect();
        let model_modalities = prov
            .model_modalities
            .map(Self::encode_model_modalities)
            .unwrap_or_default();
        let model_limits = prov
            .model_limits
            .map(Self::encode_model_limits)
            .unwrap_or_default();
        let effective_default_model = prov
            .default_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| cleaned_models.first().cloned());
        let resolved_key_ref = Self::resolve_and_store_key(
            trimmed_name,
            prov.api_key_env.as_deref(),
            prov.api_key.as_deref(),
            cred_store,
            used_key_refs,
            seq,
        )?;

        let cfg = ProviderEntryConfig {
            name: Some(trimmed_name.to_owned()),
            preset,
            base_url,
            default_model: effective_default_model,
            models: cleaned_models,
            api_key_env: Some(resolved_key_ref),
            api_key: None,
            timeout_secs: prov.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS),
            max_concurrency: prov.max_concurrency.filter(|&max_c| max_c > 0),
            max_retries: DEFAULT_MAX_RETRIES,
            retry_base_ms: DEFAULT_RETRY_BASE_MS,
            model_modalities,
            model_limits,
        };
        toml::Value::try_from(cfg).map_err(|err| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to serialize provider config: {err}"),
            )
        })
    }

    fn encode_model_modalities(
        modalities_map: BTreeMap<String, Vec<String>>,
    ) -> BTreeMap<String, Vec<InputModality>> {
        let mut out = BTreeMap::new();
        for (model_id, raw_mods) in modalities_map {
            let key = model_id.trim();
            if key.is_empty() {
                continue;
            }
            let normalized = ModelDiscoveryParser::normalize_modality_list(&raw_mods);
            let typed = normalized
                .into_iter()
                .map(|m| {
                    if m == "image" {
                        InputModality::Image
                    } else {
                        InputModality::Text
                    }
                })
                .collect();
            out.insert(key.to_owned(), typed);
        }
        out
    }

    fn encode_model_limits(
        limits_map: BTreeMap<String, ModelLimitsView>,
    ) -> BTreeMap<String, ModelLimitsConfig> {
        let mut out = BTreeMap::new();
        for (model_id, limits) in limits_map {
            let key = model_id.trim();
            if key.is_empty() {
                continue;
            }
            let context_window = limits.context_window.filter(|&v| v > 0);
            let max_output_tokens = limits.max_output_tokens.filter(|&v| v > 0);
            if context_window.is_some() || max_output_tokens.is_some() {
                out.insert(
                    key.to_owned(),
                    ModelLimitsConfig {
                        context_window,
                        max_output_tokens,
                    },
                );
            }
        }
        out
    }

    fn resolve_and_store_key(
        trimmed_name: &str,
        api_key_env: Option<&str>,
        api_key: Option<&str>,
        cred_store: Option<&Arc<dyn CredentialStore>>,
        used_key_refs: &mut HashSet<String>,
        seq: &mut usize,
    ) -> Result<String, (StatusCode, String)> {
        let resolved_key_ref = match api_key_env.map(str::trim).filter(|s| !s.is_empty()) {
            Some(explicit) if !used_key_refs.contains(explicit) => explicit.to_owned(),
            _ => loop {
                *seq += 1;
                let cand = format!("harness.cred.{}-{seq}", now_unix_ms());
                if !used_key_refs.contains(&cand) {
                    break cand;
                }
            },
        };
        used_key_refs.insert(resolved_key_ref.clone());
        if let Some(secret) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
            let store = cred_store.ok_or_else(|| {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "CredentialStore capability plugin is not mounted".to_owned(),
                )
            })?;
            store.set(&resolved_key_ref, secret).map_err(|err| {
                tracing::warn!(
                    provider = %trimmed_name,
                    key_ref = %resolved_key_ref,
                    error = %err,
                    "failed to store provider api key"
                );
                (StatusCode::BAD_REQUEST, err.to_string())
            })?;
        }
        Ok(resolved_key_ref)
    }

    fn inspect_credential(&self, key_ref: &str) -> CredentialInfo {
        if let Some(store) = self.scope.resolve::<dyn CredentialStore>() {
            return store.describe(key_ref);
        }
        match std::env::var(key_ref) {
            Ok(val) if !val.trim().is_empty() => CredentialInfo {
                key_ref: key_ref.to_owned(),
                configured: true,
                source: CredentialSource::Env,
                masked_preview: None,
                writable: false,
            },
            _ => CredentialInfo {
                key_ref: key_ref.to_owned(),
                configured: false,
                source: CredentialSource::None,
                masked_preview: None,
                writable: false,
            },
        }
    }

    fn preset_defaults(preset: &str) -> (&'static str, &'static str, &'static str) {
        if let Some(defaults) = preset_defaults(preset) {
            return defaults;
        }
        match preset {
            "openai" => ("https://api.openai.com/v1", "gpt-4o", "OPENAI_API_KEY"),
            "openrouter" => (
                "https://openrouter.ai/api/v1",
                "anthropic/claude-sonnet-4",
                "OPENROUTER_API_KEY",
            ),
            "ollama" => (
                "http://127.0.0.1:11434/v1",
                "qwen2.5-coder:14b",
                "OLLAMA_API_KEY",
            ),
            _ => ("", "", "OPENAI_API_KEY"),
        }
    }
}
