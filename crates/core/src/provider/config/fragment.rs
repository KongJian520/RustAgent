//! On-disk provider fragment DTOs.

use crate::{CredentialId, ModelId, ProviderId};
use serde::{Deserialize, Serialize};

use crate::provider::error::ProviderError;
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
    #[serde(default = "ModelFragment::default_enabled")]
    pub(super) enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) max_output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) input_modalities: Option<Vec<Modality>>,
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
        let provider = Provider {
            id: provider_id,
            name: self.name,
            protocol: self.protocol,
            base_url: self.base_url,
            credential_id,
            default_model,
            models,
        }
        .normalize();
        provider.validate()?;
        Ok(provider)
    }
}

impl ModelFragment {
    const fn default_enabled() -> bool {
        true
    }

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
