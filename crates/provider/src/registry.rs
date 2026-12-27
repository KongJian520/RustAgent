//! Runtime provider resolution and model-call orchestration.

use std::sync::Arc;

use async_trait::async_trait;
use harness_core::{ChatModel, CredentialStore, ModelError, ModelRef, ModelRequest, ModelStream};

use crate::adapters::OpenAiChatAdapter;
use crate::config::ProviderConfigStore;
use crate::error::ProviderInitError;
use crate::resolved_model::ResolvedModel;
use crate::router::{ProtocolAdapter, ProtocolRouter};

/// Resolves Provider configuration and dispatches model calls.
pub struct ProviderRegistry {
    config: Arc<ProviderConfigStore>,
    credentials: Arc<dyn CredentialStore>,
    router: ProtocolRouter,
}

impl ProviderRegistry {
    /// Creates a registry from its explicit components.
    #[must_use]
    pub fn new(
        config: Arc<ProviderConfigStore>,
        credentials: Arc<dyn CredentialStore>,
        router: ProtocolRouter,
    ) -> Self {
        Self {
            config,
            credentials,
            router,
        }
    }

    /// Creates a registry with the built-in `OpenAI` Chat adapter.
    ///
    /// # Errors
    ///
    /// Returns [`ProviderInitError`] when the underlying transport client
    /// cannot be constructed.
    pub fn with_openai_chat(
        config: Arc<ProviderConfigStore>,
        credentials: Arc<dyn CredentialStore>,
    ) -> Result<Self, ProviderInitError> {
        let adapter = OpenAiChatAdapter::new()?;
        Ok(Self::new(config, credentials, ProtocolRouter::new(adapter)))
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

#[async_trait]
impl ChatModel for ProviderRegistry {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        let resolved = self.resolve(&request.model).await?;
        let adapter: &dyn ProtocolAdapter = self.router.route(resolved.protocol)?;
        adapter.stream(&resolved, request).await
    }
}
