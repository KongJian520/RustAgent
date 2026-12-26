//! `OpenAI`-compatible streaming [`ModelProvider`] plugin (covering `DeepSeek`, `OpenAI`,
//! `OpenRouter`, vLLM, and Ollama) plus a zero-key [`DemoModelPlugin`] for local testing.

mod config;
mod demo;
mod sse;
mod wire;

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use harness_kernel::{
    BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope, SettingFieldSchema,
    SettingValueKind, SettingsScope, SettingsSectionSchema,
};
use harness_protocol::{
    capability, ChatRequest, CredentialStore, FinishReason, InputModality, ModelDelta,
    ModelEventStream, ModelProvider, ProtocolError, ProviderErrorKind,
};
use tokio::sync::{mpsc, Semaphore};
use tokio_stream::wrappers::ReceiverStream;
use tokio_stream::StreamExt;
use tokio_util::sync::CancellationToken;

pub use config::{
    preset_defaults, ModelLimitsConfig, OpenAiModelConfig, ProviderConfigError,
    ProviderEntryConfig, ProviderPluginConfig,
};
pub use demo::{DemoModelConfig, DemoModelPlugin, DemoModelProvider, DEMO_PLUGIN_ID};
use sse::SseDecoder;
use wire::WireChatRequest;
pub use wire::{project_wire_request_json, project_wire_request_json_with_vision};

/// Canonical plugin identifier for the OpenAI-compatible model provider.
pub const PLUGIN_ID: &str = "provider.openai";

const STREAM_CHANNEL_CAPACITY: usize = 64;

/// `OpenAI` Chat Completions streaming implementation of [`ModelProvider`].
pub struct OpenAiModelProvider {
    config: OpenAiModelConfig,
    client: reqwest::Client,
    semaphore: Option<Arc<Semaphore>>,
    credentials: Option<Arc<dyn CredentialStore>>,
}

impl fmt::Debug for OpenAiModelProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiModelProvider")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl OpenAiModelProvider {
    /// Builds a new OpenAI-compatible streaming provider from `config`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Model`] if constructing the underlying HTTP client fails.
    pub fn new(config: OpenAiModelConfig) -> Result<Self, ProtocolError> {
        Self::new_with_credentials(config, None)
    }

    /// Builds a new OpenAI-compatible streaming provider wired to an optional [`CredentialStore`].
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Model`] if constructing the underlying HTTP client fails.
    pub fn new_with_credentials(
        config: OpenAiModelConfig,
        credentials: Option<Arc<dyn CredentialStore>>,
    ) -> Result<Self, ProtocolError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.timeout_secs.max(1)))
            .build()
            .map_err(|err| ProtocolError::Model {
                message: format!("failed to build http client: {err}"),
                retryable: false,
            })?;
        let semaphore = config
            .max_concurrency
            .filter(|limit| *limit > 0)
            .map(|limit| Arc::new(Semaphore::new(limit)));
        Ok(Self {
            config,
            client,
            semaphore,
            credentials,
        })
    }

    fn resolve_api_key(&self) -> Option<String> {
        if let Some(explicit) = &self.config.api_key
            && !explicit.trim().is_empty()
        {
            return Some(explicit.clone());
        }
        if let Some(store) = &self.credentials
            && let Some(val) = store.resolve(&self.config.api_key_env)
            && !val.trim().is_empty()
        {
            return Some(val);
        }
        std::env::var(&self.config.api_key_env)
            .ok()
            .filter(|v| !v.trim().is_empty())
    }

    fn completions_url(&self) -> String {
        let trimmed = self.config.base_url.trim_end_matches('/');
        if trimmed.ends_with("/chat/completions") {
            trimmed.to_owned()
        } else {
            format!("{trimmed}/chat/completions")
        }
    }

    fn configured_max_output_tokens(&self, model: &str) -> Option<u32> {
        self.config
            .model_limits
            .get(model)
            .and_then(|lim| lim.max_output_tokens)
            .filter(|&v| v > 0)
    }

    async fn send_with_retry(
        &self,
        wire_request: &WireChatRequest,
        url: &str,
        api_key: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<(reqwest::Response, Option<tokio::sync::OwnedSemaphorePermit>), ProtocolError> {
        let max_attempts = self.config.max_retries.saturating_add(1).max(1);
        let mut last_error = None;
        let mut retry_after_ms = None;
        for attempt in 0..max_attempts {
            // Acquire only for the actual send; the permit is dropped while backing off and
            // handed back to the caller for the streaming lifetime on success.
            let permit = if let Some(semaphore) = &self.semaphore {
                tokio::select! {
                    () = cancel.cancelled() => return Err(ProtocolError::Cancelled),
                    acquired = semaphore.clone().acquire_owned() => Some(acquired.map_err(|_| ProtocolError::Model {
                        message: "model concurrency semaphore is closed".into(),
                        retryable: false,
                    })?),
                }
            } else {
                None
            };
            let mut http_req = self.client.post(url).json(wire_request);
            if let Some(key) = api_key {
                http_req = http_req.bearer_auth(key);
            }
            let outcome = tokio::select! {
                () = cancel.cancelled() => return Err(ProtocolError::Cancelled),
                result = http_req.send() => result,
            };
            match outcome {
                Ok(resp) if resp.status().is_success() => return Ok((resp, permit)),
                Ok(resp) => {
                    let status = resp.status();
                    let retryable = status.as_u16() == 429 || status.is_server_error();
                    retry_after_ms = resp
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| value.parse::<u64>().ok())
                        .map(|secs| secs.saturating_mul(1000).min(60_000));
                    let body = resp.text().await.unwrap_or_default();
                    let error = classify_http_error(status, &body);
                    if !retryable || attempt + 1 >= max_attempts {
                        tracing::warn!(
                            url = %url,
                            status = %status,
                            attempt = attempt + 1,
                            error = %error,
                            "model HTTP request failed permanently"
                        );
                        return Err(error);
                    }
                    last_error = Some(error);
                }
                Err(err) => {
                    let retryable = err.is_timeout() || err.is_connect();
                    let error = ProtocolError::Model {
                        message: format!("request to {url} failed: {err}"),
                        retryable,
                    };
                    if !retryable || attempt + 1 >= max_attempts {
                        tracing::warn!(
                            url = %url,
                            attempt = attempt + 1,
                            error = %error,
                            "model transport request failed permanently"
                        );
                        return Err(error);
                    }
                    last_error = Some(error);
                }
            }
            drop(permit);
            let exponential = self
                .config
                .retry_base_ms
                .saturating_mul(1_u64 << attempt.min(16));
            // Small local-time jitter avoids synchronized retry storms across workers.
            let jitter_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |time| u64::from(time.subsec_nanos()) / 1_000_000);
            let delay_ms = exponential
                .saturating_add(jitter_ms % 250)
                .max(retry_after_ms.take().unwrap_or(0));
            if let Some(error) = &last_error {
                tracing::warn!(
                    attempt = attempt + 1,
                    delay_ms,
                    error = %error,
                    "model request failed; retrying"
                );
            }
            tokio::select! {
                () = cancel.cancelled() => return Err(ProtocolError::Cancelled),
                () = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
            }
        }
        Err(last_error.unwrap_or_else(|| ProtocolError::Model {
            message: "model request failed without an error".into(),
            retryable: false,
        }))
    }
}

/// Classifies an upstream HTTP error status + response body into a structured [`ProtocolError`].
#[must_use]
pub fn classify_http_error(status: reqwest::StatusCode, body: &str) -> ProtocolError {
    let code = status.as_u16();
    let message = format!("model API returned HTTP {code}: {body}");
    if code == 413 {
        return ProtocolError::ModelClassified {
            kind: ProviderErrorKind::PayloadTooLarge,
            message,
            retryable: false,
        };
    }
    if code == 429 || status.is_server_error() {
        return ProtocolError::ModelClassified {
            kind: ProviderErrorKind::Transient,
            message,
            retryable: true,
        };
    }
    if code == 400 {
        let lower = body.to_ascii_lowercase();
        if lower.contains("context_length_exceeded")
            || lower.contains("maximum context length")
            || lower.contains("too many tokens")
            || lower.contains("prompt is too long")
            || lower.contains("context window")
        {
            return ProtocolError::ModelClassified {
                kind: ProviderErrorKind::ContextLimit,
                message,
                retryable: false,
            };
        }
    }
    ProtocolError::Model {
        message,
        retryable: false,
    }
}

impl ModelProvider for OpenAiModelProvider {
    fn id(&self) -> &'static str {
        PLUGIN_ID
    }

    fn default_model(&self) -> &str {
        &self.config.default_model
    }

    fn input_modalities(&self, model: Option<&str>) -> Vec<InputModality> {
        let target = model
            .filter(|m| !m.trim().is_empty())
            .unwrap_or(&self.config.default_model);
        let mut modalities = self
            .config
            .model_modalities
            .get(target)
            .cloned()
            .unwrap_or_default();
        if !modalities.contains(&InputModality::Text) {
            modalities.insert(0, InputModality::Text);
        }
        modalities
    }

    fn stream_chat(
        &self,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ModelEventStream, ProtocolError>> {
        Box::pin(async move {
            let api_key = self.resolve_api_key();
            let model = request
                .model
                .clone()
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| self.config.default_model.clone());
            let supports_vision = self.supports_vision(Some(&model));
            let effective_max_tokens = request
                .max_tokens
                .or_else(|| self.configured_max_output_tokens(&model));

            let mut wire_request =
                WireChatRequest::from_protocol_async(&request, model, supports_vision).await;
            wire_request.max_tokens = effective_max_tokens;
            let url = self.completions_url();

            let (response, permit) = self
                .send_with_retry(&wire_request, &url, api_key.as_deref(), &cancel)
                .await?;

            let (tx, rx) =
                mpsc::channel::<Result<ModelDelta, ProtocolError>>(STREAM_CHANNEL_CAPACITY);
            let mut byte_stream = response.bytes_stream();

            tokio::spawn(async move {
                let _permit = permit;
                let mut decoder = SseDecoder::new();
                let mut saw_finish = false;

                loop {
                    let next_chunk = tokio::select! {
                        biased;
                        () = cancel.cancelled() => {
                            let _ = tx.send(Ok(ModelDelta::Finish { reason: FinishReason::Cancelled })).await;
                            return;
                        }
                        chunk = byte_stream.next() => chunk,
                    };

                    match next_chunk {
                        Some(Ok(bytes)) => {
                            let events = match decoder.push_bytes(&bytes) {
                                Ok(items) => items,
                                Err(err) => {
                                    let _ = tx.send(Err(err)).await;
                                    return;
                                }
                            };
                            for delta in events {
                                if matches!(delta, ModelDelta::Finish { .. }) {
                                    saw_finish = true;
                                }
                                if tx.send(Ok(delta)).await.is_err() {
                                    return;
                                }
                            }
                        }
                        Some(Err(err)) => {
                            let _ = tx
                                .send(Err(ProtocolError::ModelClassified {
                                    kind: ProviderErrorKind::Transient,
                                    message: format!("error reading model stream: {err}"),
                                    retryable: true,
                                }))
                                .await;
                            return;
                        }
                        None => break,
                    }
                }

                match decoder.finish() {
                    Ok(trailing) => {
                        for delta in trailing {
                            if matches!(delta, ModelDelta::Finish { .. }) {
                                saw_finish = true;
                            }
                            if tx.send(Ok(delta)).await.is_err() {
                                return;
                            }
                        }
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err)).await;
                        return;
                    }
                }

                if !saw_finish {
                    let final_item = if decoder.saw_done() {
                        Ok(ModelDelta::Finish {
                            reason: FinishReason::Stop,
                        })
                    } else {
                        Err(ProtocolError::ModelClassified {
                            kind: ProviderErrorKind::StreamTruncated,
                            message: "stream ended without a finish reason or [DONE] marker".into(),
                            retryable: true,
                        })
                    };
                    let _ = tx.send(final_item).await;
                }
            });

            let stream: ModelEventStream = Box::pin(ReceiverStream::new(rx));
            Ok(stream)
        })
    }
}

/// Kernel plugin mounting [`OpenAiModelProvider`] under [`capability::MODEL_PROVIDER`].
#[derive(Debug, Default)]
pub struct OpenAiModelPlugin;

impl OpenAiModelPlugin {
    /// Returns the validated [`PluginId`] for this plugin.
    #[must_use]
    pub fn plugin_id() -> PluginId {
        PluginId::from_static(PLUGIN_ID)
    }

    fn config_error(id: PluginId, err: ProviderConfigError) -> KernelError {
        KernelError::mount_failed(
            id,
            std::io::Error::new(std::io::ErrorKind::InvalidInput, err),
        )
    }
}

impl Plugin for OpenAiModelPlugin {
    fn manifest(&self, config: &toml::Table) -> Result<PluginManifest, KernelError> {
        let id = Self::plugin_id();
        let cfg: ProviderPluginConfig =
            toml::Value::Table(config.clone())
                .try_into()
                .map_err(|source| KernelError::InvalidPluginConfig {
                    plugin_id: id.clone(),
                    source,
                })?;
        let (providers, _default) = cfg
            .resolve_providers()
            .map_err(|err| Self::config_error(id.clone(), err))?;
        let mut manifest = PluginManifest::new(id)
            .provides(capability::key(capability::MODEL_PROVIDER))
            .optional(capability::key(capability::CREDENTIAL_STORE));
        for provider in &providers {
            manifest = manifest.provides(capability::named(
                capability::MODEL_PROVIDER,
                provider.slot.clone(),
            ));
        }
        Ok(manifest)
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let cfg: ProviderPluginConfig =
                toml::Value::Table(config.clone())
                    .try_into()
                    .map_err(|source| KernelError::InvalidPluginConfig {
                        plugin_id: id.clone(),
                        source,
                    })?;
            let (providers, default_name) = cfg
                .resolve_providers()
                .map_err(|err| Self::config_error(id.clone(), err))?;
            let credentials = scope.resolve::<dyn CredentialStore>();
            for entry in providers {
                let is_default = entry.name == default_name;
                tracing::info!(
                    provider = %entry.name,
                    base_url = %entry.config.base_url,
                    model = %entry.config.default_model,
                    default = is_default,
                    "mounted provider.openai instance"
                );
                let provider: Arc<dyn ModelProvider> = Arc::new(
                    OpenAiModelProvider::new_with_credentials(entry.config, credentials.clone())
                        .map_err(|err| KernelError::mount_failed(id.clone(), err))?,
                );
                if is_default {
                    scope.provide::<dyn ModelProvider>(Arc::clone(&provider))?;
                }
                scope.provide_named::<dyn ModelProvider>(entry.slot, provider)?;
            }
            Ok(())
        })
    }

    fn settings_schema(&self) -> Option<SettingsSectionSchema> {
        Some(SettingsSectionSchema {
            plugin_id: Self::plugin_id(),
            doc: "OpenAI-compatible streaming model provider slots and default routing.".to_owned(),
            scope: SettingsScope::HostControlPlane,
            fields: vec![
                SettingFieldSchema {
                    name: "default".to_owned(),
                    kind: SettingValueKind::String,
                    doc: "Default provider slot name used when callers omit an explicit slot."
                        .to_owned(),
                    default_value: None,
                    secret: false,
                    optional: true,
                },
                SettingFieldSchema {
                    name: "providers".to_owned(),
                    kind: SettingValueKind::Object,
                    doc: "Configured OpenAI-compatible provider entries (managed via the Providers tab)."
                        .to_owned(),
                    default_value: Some(serde_json::json!([])),
                    secret: false,
                    optional: false,
                },
            ],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_context_limit_and_payload_too_large_http_errors() {
        let p413 = classify_http_error(reqwest::StatusCode::PAYLOAD_TOO_LARGE, "too large");
        assert!(p413.is_payload_too_large());
        assert!(!p413.is_context_limit());

        let ctx = classify_http_error(
            reqwest::StatusCode::BAD_REQUEST,
            r#"{"error":{"code":"context_length_exceeded","message":"maximum context length"}}"#,
        );
        assert!(ctx.is_context_limit());
        assert!(!ctx.is_payload_too_large());

        let rate = classify_http_error(reqwest::StatusCode::TOO_MANY_REQUESTS, "rate limit");
        assert_eq!(
            rate.provider_error_kind(),
            Some(ProviderErrorKind::Transient)
        );
    }

    async fn spawn_mock_sse_server(body: &'static str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock sse");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0_u8; 4096];
                let _ = socket.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        format!("http://{addr}/v1")
    }

    #[tokio::test]
    async fn stream_truncation_without_finish_or_done_returns_retryable_error() {
        let base_url =
            spawn_mock_sse_server("data: {\"choices\":[{\"delta\":{\"content\":\"half\"}}]}\n\n")
                .await;
        let provider = OpenAiModelProvider::new(OpenAiModelConfig {
            base_url,
            default_model: "mock".into(),
            max_retries: 0,
            ..OpenAiModelConfig::default()
        })
        .expect("provider");
        let mut stream = provider
            .stream_chat(
                ChatRequest {
                    model: None,
                    messages: vec![harness_protocol::ChatMessage::user("hi")],
                    tools: Vec::new(),
                    tool_choice: None,
                    max_tokens: None,
                    temperature: None,
                },
                CancellationToken::new(),
            )
            .await
            .expect("stream start");

        let mut saw_error = false;
        let mut saw_finish = false;
        while let Some(item) = stream.next().await {
            match item {
                Ok(ModelDelta::Finish { .. }) => saw_finish = true,
                Ok(_) => {}
                Err(err) => {
                    assert_eq!(
                        err.provider_error_kind(),
                        Some(ProviderErrorKind::StreamTruncated)
                    );
                    assert!(err.is_retryable_stream_error());
                    saw_error = true;
                }
            }
        }
        assert!(
            saw_error,
            "truncated stream must emit StreamTruncated error"
        );
        assert!(
            !saw_finish,
            "truncated stream must not synthesize Finish::Stop"
        );
    }

    #[tokio::test]
    async fn stream_ending_with_done_marker_finishes_cleanly() {
        let base_url = spawn_mock_sse_server(
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
        )
        .await;
        let provider = OpenAiModelProvider::new(OpenAiModelConfig {
            base_url,
            default_model: "mock".into(),
            max_retries: 0,
            ..OpenAiModelConfig::default()
        })
        .expect("provider");
        let mut stream = provider
            .stream_chat(
                ChatRequest {
                    model: None,
                    messages: vec![harness_protocol::ChatMessage::user("hi")],
                    tools: Vec::new(),
                    tool_choice: None,
                    max_tokens: None,
                    temperature: None,
                },
                CancellationToken::new(),
            )
            .await
            .expect("stream start");

        let mut finish = None;
        while let Some(item) = stream.next().await {
            let delta = item.expect("stream ending with [DONE] must succeed");
            if let ModelDelta::Finish { reason } = delta {
                finish = Some(reason);
            }
        }
        assert_eq!(finish, Some(FinishReason::Stop));
    }
}
