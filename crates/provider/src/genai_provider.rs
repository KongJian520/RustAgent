//! `genai`-backed implementation of [`ChatModel`].

use std::sync::Arc;

use async_trait::async_trait;
use futures::StreamExt as _;
use genai::Client;
use genai::resolver::{AuthData, Endpoint, ProviderConfig};
use harness_core::{ChatModel, ExposeSecret, ModelError, ModelRequest, ModelStream, SecretString};

use crate::error::ProviderInitError;
use crate::genai_bridge;
use crate::provider::ProviderProtocol;
use crate::registry::ProviderRegistry;

/// Lists model identifiers advertised by an upstream endpoint using `genai`.
///
/// # Errors
///
/// Returns [`ModelError`] when the protocol is unsupported, the client cannot
/// be constructed, or the upstream model-listing request fails.
pub async fn discover_models(
    protocol: ProviderProtocol,
    base_url: &str,
    api_key: Option<&SecretString>,
) -> Result<Vec<String>, ModelError> {
    let adapter_kind = genai_bridge::protocol_to_adapter_kind(protocol)?;
    let client = Client::builder()
        .build()
        .map_err(|_| ModelError::Internal)?;
    let normalized = genai_bridge::normalize_endpoint(base_url);
    let auth = api_key.map_or(AuthData::None, |secret| {
        AuthData::from_single(secret.expose_secret().to_owned())
    });
    let config = ProviderConfig {
        endpoint: Some(Endpoint::from_owned(normalized)),
        auth: Some(auth),
    };
    client
        .all_model_names(adapter_kind, config)
        .await
        .map_err(|error| genai_bridge::convert_error(&error))
}

/// Executes model calls through a single shared [`genai::Client`].
pub struct GenaiProvider {
    client: Client,
    registry: Arc<ProviderRegistry>,
}

impl GenaiProvider {
    /// Builds a provider backed by a default shared [`genai::Client`].
    ///
    /// # Errors
    ///
    /// Returns [`ProviderInitError`] when the underlying HTTP client cannot be
    /// constructed.
    pub fn new(registry: Arc<ProviderRegistry>) -> Result<Self, ProviderInitError> {
        let client = Client::builder()
            .build()
            .map_err(|error| ProviderInitError::Build(error.to_string()))?;
        Ok(Self::with_client(client, registry))
    }

    /// Builds a provider from an existing [`genai::Client`].
    #[must_use]
    pub fn with_client(client: Client, registry: Arc<ProviderRegistry>) -> Self {
        Self { client, registry }
    }
}

#[async_trait]
impl ChatModel for GenaiProvider {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        let resolved = self.registry.resolve(&request.model).await?;
        let target = genai_bridge::build_service_target(&resolved)?;
        let chat_request = genai_bridge::build_chat_request(&resolved, &request)?;
        let options = genai_bridge::build_options(&request.options);
        let provider_id = resolved.provider_id;
        let model_id = resolved.model_id;

        let stream_response = self
            .client
            .exec_chat_stream(target, chat_request, Some(&options))
            .await
            .map_err(|error| genai_bridge::convert_error(&error))?;

        let mut accumulator = genai_bridge::StreamPartAccumulator::default();
        let mapped = stream_response.stream.map(move |event| match event {
            Ok(sdk_event) => {
                accumulator.record_event(&sdk_event);
                let finalized = if matches!(sdk_event, genai::chat::ChatStreamEvent::End(_)) {
                    Some(std::mem::take(&mut accumulator))
                } else {
                    None
                };
                genai_bridge::convert_stream_event(sdk_event, &provider_id, &model_id, finalized)
            }
            Err(error) => Err(genai_bridge::convert_error(&error)),
        });
        Ok(Box::pin(mapped))
    }
}
