//! Runtime provider and credential resolution.

use std::sync::Arc;

use crate::{CredentialStore, ModelError, ModelRef};

use crate::provider::config::ProviderConfigStore;
use crate::provider::resolved_model::ResolvedModel;

/// Resolves provider configuration snapshots and credentials for model calls.
pub struct ProviderRegistry {
    config: Arc<ProviderConfigStore>,
    credentials: Arc<dyn CredentialStore>,
}

impl ProviderRegistry {
    /// Creates a registry from a configuration store and credential store.
    #[must_use]
    pub fn new(config: Arc<ProviderConfigStore>, credentials: Arc<dyn CredentialStore>) -> Self {
        Self {
            config,
            credentials,
        }
    }

    /// Resolves one provider/model pair from the current configuration snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`ModelError`] when the provider, model, or credential cannot be
    /// resolved.
    pub async fn resolve(&self, model: &ModelRef) -> Result<ResolvedModel, ModelError> {
        let snapshot = self.config.snapshot().map_err(|_| ModelError::Internal)?;

        let provider = snapshot.providers.get(&model.provider_id).ok_or_else(|| {
            ModelError::ProviderNotFound {
                provider_id: model.provider_id.clone(),
            }
        })?;
        let descriptor = provider
            .models
            .iter()
            .find(|candidate| candidate.id == model.model_id)
            .ok_or_else(|| ModelError::ModelNotFound {
                provider_id: model.provider_id.clone(),
                model_id: model.model_id.clone(),
            })?;
        if !descriptor.enabled {
            return Err(ModelError::ModelDisabled {
                provider_id: model.provider_id.clone(),
                model_id: model.model_id.clone(),
            });
        }

        let credential_id = provider
            .credential_id
            .as_ref()
            .ok_or(ModelError::CredentialUnavailable)?;
        let api_key = self
            .credentials
            .resolve(credential_id)
            .await
            .map_err(|_| ModelError::CredentialUnavailable)?
            .ok_or(ModelError::CredentialUnavailable)?;

        Ok(ResolvedModel {
            provider_id: provider.id.clone(),
            model_id: descriptor.id.clone(),
            protocol: provider.protocol,
            endpoint: provider.base_url.clone(),
            api_key,
        })
    }
}
