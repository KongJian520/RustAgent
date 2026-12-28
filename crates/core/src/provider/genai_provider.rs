//! `genai`-backed implementation of [`ChatModel`].

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::StreamExt as _;
use genai::Client;
use genai::chat::ChatStreamEvent;

use crate::provider::error::ProviderInitError;
use crate::provider::genai_bridge::{GenaiBridge, StreamPartAccumulator};
use crate::provider::registry::ProviderRegistry;
use crate::{ChatModel, ModelError, ModelId, ModelRequest, ModelResponse, ModelStream, ProviderId};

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

        let started = Instant::now();
        let stream_response = self
            .client
            .exec_chat_stream(target, chat_request, Some(&options))
            .await
            .map_err(|error| GenaiBridge::convert_error(&error))?;

        let mut accumulator = StreamPartAccumulator::default();
        let mut telemetry = StreamTelemetry::new(started);
        let mapped = stream_response.stream.map(move |event| match event {
            Ok(sdk_event) => {
                telemetry.observe(&sdk_event, &provider_id, &model_id);
                accumulator.record_event(&sdk_event);
                let finalized = if matches!(sdk_event, ChatStreamEvent::End(_)) {
                    Some(std::mem::take(&mut accumulator))
                } else {
                    None
                };
                GenaiBridge::convert_stream_event(sdk_event, &provider_id, &model_id, finalized)
            }
            Err(error) => {
                tracing::debug!(
                    provider_id = %provider_id,
                    model_id = %model_id,
                    elapsed_ms = elapsed_millis(started.elapsed()),
                    heartbeats = telemetry.heartbeats,
                    error = %error,
                    "model stream failed"
                );
                Err(GenaiBridge::convert_error(&error))
            }
        });
        Ok(Box::pin(mapped))
    }

    async fn complete(&self, request: ModelRequest) -> Result<ModelResponse, ModelError> {
        let resolved = self.registry.resolve(&request.model).await?;
        let target = GenaiBridge::build_service_target(&resolved)?;
        let chat_request = GenaiBridge::build_chat_request(&resolved, &request)?;
        let options = GenaiBridge::build_options(&request.options);
        let provider_id = resolved.provider_id;
        let model_id = resolved.model_id;

        let started = Instant::now();
        let response = self
            .client
            .exec_chat(target, chat_request, Some(&options))
            .await
            .map_err(|error| GenaiBridge::convert_error(&error))?;
        tracing::info!(
            provider_id = %provider_id,
            model_id = %model_id,
            elapsed_ms = elapsed_millis(started.elapsed()),
            "non-streaming model call completed"
        );
        GenaiBridge::convert_chat_response(response, &provider_id, &model_id)
    }
}

/// Per-stream latency and heartbeat observations.
///
/// Time-to-first-output starts when the stream is requested and stops at the
/// first text, reasoning, or tool-call chunk; terminal metadata is logged when
/// the stream reports its end.
struct StreamTelemetry {
    started: Instant,
    first_output: Option<Duration>,
    heartbeats: u64,
}

impl StreamTelemetry {
    fn new(started: Instant) -> Self {
        Self {
            started,
            first_output: None,
            heartbeats: 0,
        }
    }

    fn observe(&mut self, event: &ChatStreamEvent, provider_id: &ProviderId, model_id: &ModelId) {
        match event {
            ChatStreamEvent::Chunk(_)
            | ChatStreamEvent::ReasoningChunk(_)
            | ChatStreamEvent::ToolCallChunk(_) => {
                if self.first_output.is_none() {
                    let elapsed = self.started.elapsed();
                    self.first_output = Some(elapsed);
                    tracing::debug!(
                        provider_id = %provider_id,
                        model_id = %model_id,
                        time_to_first_output_ms = elapsed_millis(elapsed),
                        "model stream produced first output"
                    );
                }
            }
            ChatStreamEvent::Heartbeat => {
                self.heartbeats = self.heartbeats.saturating_add(1);
                tracing::debug!(
                    provider_id = %provider_id,
                    model_id = %model_id,
                    heartbeats = self.heartbeats,
                    elapsed_ms = elapsed_millis(self.started.elapsed()),
                    "model stream heartbeat"
                );
            }
            ChatStreamEvent::End(_) => {
                tracing::info!(
                    provider_id = %provider_id,
                    model_id = %model_id,
                    time_to_first_output_ms = ?self.first_output.map(elapsed_millis),
                    elapsed_ms = elapsed_millis(self.started.elapsed()),
                    heartbeats = self.heartbeats,
                    "model stream completed"
                );
            }
            ChatStreamEvent::Start | ChatStreamEvent::ThoughtSignatureChunk(_) => {}
        }
    }
}

fn elapsed_millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}
