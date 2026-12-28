//! On-disk provider fragment DTOs.

use harness_core::{CredentialId, ModelId, ProviderId};
use serde::{Deserialize, Serialize};

use crate::error::ProviderError;
use crate::provider::{Modality, ModelDescriptor, Provider, ProviderProtocol};

pub(super) const FRAGMENT_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProviderFragment {
    pub(super) version: u32,
    pub(super) name: String,
    pub(super) protocol: ProviderProtocol,
    pub(super) base_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) credential: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) default_model: Option<String>,
    #[serde(default)]
    pub(super) models: Vec<ModelFragment>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ModelFragment {
    pub(super) id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) name: Option<String>,
    #[serde(default = "default_enabled")]
    pub(super) enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) max_output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) input_modalities: Option<Vec<Modality>>,
}

const fn default_enabled() -> bool {
    true
}

impl ProviderFragment {
    pub(super) fn from_provider(provider: &Provider) -> Self {
        Self {
            version: FRAGMENT_VERSION,
            name: provider.name.clone(),
            protocol: provider.protocol,
            base_url: provider.base_url.clone(),
            credential: provider
                .credential_id
                .as_ref()
                .map(|id| id.as_str().to_owned()),
            default_model: provider.default_model.as_ref().map(ToString::to_string),
            models: provider
                .models
                .iter()
                .map(ModelFragment::from_descriptor)
                .collect(),
        }
    }

    pub(super) fn into_provider(self, provider_id: ProviderId) -> Result<Provider, ProviderError> {
        if self.version != FRAGMENT_VERSION {
            return Err(ProviderError::UnsupportedVersion(self.version));
        }
        let credential_id = self
            .credential
            .map(CredentialId::new)
            .transpose()
            .map_err(|error| ProviderError::InvalidConfiguration(error.to_string()))?;
        let mut models = Vec::with_capacity(self.models.len());
        for model in self.models {
            models.push(model.into_descriptor()?);
        }
        let default_model = self
            .default_model
            .map(ModelId::new)
            .transpose()
            .map_err(|error| ProviderError::InvalidConfiguration(error.to_string()))?;
        let provider = normalize_provider(Provider {
            id: provider_id,
            name: self.name,
            protocol: self.protocol,
            base_url: self.base_url,
            credential_id,
            default_model,
            models,
        });
        validate_provider_fields(
            &provider.name,
            &provider.base_url,
            provider.default_model.as_ref(),
            &provider.models,
        )?;
        Ok(provider)
    }
}

impl ModelFragment {
    fn from_descriptor(descriptor: &ModelDescriptor) -> Self {
        Self {
            id: descriptor.id.to_string(),
            name: Some(descriptor.name.clone()),
            enabled: descriptor.enabled,
            context_window: descriptor.context_window,
            max_output_tokens: descriptor.max_output_tokens,
            input_modalities: descriptor.input_modalities.clone(),
        }
    }

    fn into_descriptor(self) -> Result<ModelDescriptor, ProviderError> {
        let id = ModelId::new(self.id)
            .map_err(|error| ProviderError::InvalidConfiguration(error.to_string()))?;
        let name = self.name.unwrap_or_else(|| id.to_string());
        Ok(ModelDescriptor {
            id,
            name,
            enabled: self.enabled,
            context_window: self.context_window,
            max_output_tokens: self.max_output_tokens,
            input_modalities: self.input_modalities,
        })
    }
}

/// Normalizes user-facing provider fields before validation or persistence.
pub(super) fn normalize_provider(mut provider: Provider) -> Provider {
    provider.name = provider.name.trim().to_owned();
    for model in &mut provider.models {
        model.name = model.name.trim().to_owned();
    }
    provider
}

pub(super) fn validate_provider_fields(
    name: &str,
    base_url: &str,
    default_model: Option<&ModelId>,
    models: &[ModelDescriptor],
) -> Result<(), ProviderError> {
    if name.trim().is_empty() {
        return Err(ProviderError::InvalidConfiguration(
            "`name` must not be empty".to_owned(),
        ));
    }
    let url = url::Url::parse(base_url).map_err(|error| {
        ProviderError::InvalidConfiguration(format!("`base_url` is invalid: {error}"))
    })?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(ProviderError::InvalidConfiguration(
            "`base_url` must use http or https and include a host".to_owned(),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ProviderError::InvalidConfiguration(
            "`base_url` must not contain embedded credentials".to_owned(),
        ));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(ProviderError::InvalidConfiguration(
            "`base_url` must not contain a query string or fragment".to_owned(),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for model in models {
        if !seen.insert(model.id.clone()) {
            return Err(ProviderError::InvalidConfiguration(format!(
                "duplicate model id `{}`",
                model.id
            )));
        }
        if model.name.trim().is_empty() {
            return Err(ProviderError::InvalidConfiguration(format!(
                "model `{}` name must not be empty",
                model.id
            )));
        }
    }
    if let Some(default_model) = default_model {
        let Some(model) = models.iter().find(|model| &model.id == default_model) else {
            return Err(ProviderError::InvalidConfiguration(format!(
                "default model `{default_model}` is not configured"
            )));
        };
        if !model.enabled {
            return Err(ProviderError::InvalidConfiguration(format!(
                "default model `{default_model}` must be enabled"
            )));
        }
    }
    Ok(())
}
