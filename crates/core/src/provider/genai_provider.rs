//! `genai`-backed implementation of [`ChatModel`].

use std::sync::Arc;

use crate::{ChatModel, ModelError, ModelRequest, ModelStream};
use async_trait::async_trait;
use futures::StreamExt as _;
use genai::Client;

use crate::provider::error::ProviderInitError;
use crate::provider::genai_bridge::{GenaiBridge, StreamPartAccumulator};
use crate::provider::registry::ProviderRegistry;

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
        let target = GenaiBridge::build_service_target(&resolved)?;
        let chat_request = GenaiBridge::build_chat_request(&resolved, &request)?;
        let options = GenaiBridge::build_options(&request.options);
        let provider_id = resolved.provider_id;
        let model_id = resolved.model_id;

        let stream_response = self
            .client
            .exec_chat_stream(target, chat_request, Some(&options))
            .await
            .map_err(|error| GenaiBridge::convert_error(&error))?;

        let mut accumulator = StreamPartAccumulator::default();
        let mapped = stream_response.stream.map(move |event| match event {
            Ok(sdk_event) => {
                accumulator.record_event(&sdk_event);
                let finalized = if matches!(sdk_event, genai::chat::ChatStreamEvent::End(_)) {
                    Some(std::mem::take(&mut accumulator))
                } else {
                    None
                };
                GenaiBridge::convert_stream_event(sdk_event, &provider_id, &model_id, finalized)
            }
            Err(error) => Err(GenaiBridge::convert_error(&error)),
        });
        Ok(Box::pin(mapped))
    }
}
