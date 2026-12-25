//! `OpenAI`-compatible streaming [`ModelProvider`] plugin (covering `DeepSeek`, `OpenAI`,
//! `OpenRouter`, vLLM, and Ollama) plus a zero-key [`DemoModelPlugin`] for local testing.

mod demo;
mod sse;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope, SlotName};
use harness_protocol::{
    ChatMessage, ChatRequest, CredentialStore, FinishReason, ImageAttachment, InputModality,
    MessageOrigin, MessageRole, ModelDelta, ModelEventStream, ModelProvider, ProtocolError,
    ProviderErrorKind, ToolSpec, capability,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, mpsc};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

pub use demo::{DEMO_PLUGIN_ID, DemoModelConfig, DemoModelPlugin, DemoModelProvider};
use sse::SseDecoder;

/// Canonical plugin identifier for the OpenAI-compatible model provider.
pub const PLUGIN_ID: &str = "provider.openai";

const STREAM_CHANNEL_CAPACITY: usize = 64;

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

/// One named OpenAI-compatible provider entry in `[[plugins."provider.openai".providers]]`.
#[derive(Clone, Deserialize)]
pub struct ProviderEntryConfig {
    /// Named capability slot used to route this provider (`flash`, `pro`, ...).
    #[serde(default)]
    pub name: Option<String>,
    /// Optional built-in preset: currently `deepseek` fills the official base URL/model/key env.
    #[serde(default)]
    pub preset: Option<String>,
    /// Base URL for the OpenAI-compatible API (without trailing `/chat/completions`).
    #[serde(default)]
    pub base_url: Option<String>,
    /// Default model identifier used when requests omit `model`.
    #[serde(default)]
    pub default_model: Option<String>,
    /// Enabled model identifiers exposed by this provider (used by UI model pickers & fallback).
    #[serde(default)]
    pub models: Vec<String>,
    /// Per-model supported input modalities (e.g. `["text", "image"]`; defaults to `["text"]`).
    #[serde(default)]
    pub model_modalities: BTreeMap<String, Vec<InputModality>>,
    /// Per-model context window and max output token overrides.
    #[serde(default)]
    pub model_limits: BTreeMap<String, ModelLimitsConfig>,
    /// Environment variable name holding the bearer API key.
    #[serde(default)]
    pub api_key_env: Option<String>,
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

/// Configuration table deserialized for `provider.openai`.
#[derive(Clone, Deserialize, Default)]
#[serde(default)]
struct ProviderPluginConfig {
    /// Provider name used for the default `dyn ModelProvider` slot (first entry if omitted).
    default: Option<String>,
    providers: Vec<ProviderEntryConfig>,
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

struct ResolvedProvider {
    name: String,
    slot: SlotName,
    config: OpenAiModelConfig,
}

fn provider_config_error(id: PluginId, message: impl Into<String>) -> KernelError {
    KernelError::mount_failed(
        id,
        std::io::Error::new(std::io::ErrorKind::InvalidInput, message.into()),
    )
}

fn resolve_providers(
    plugin: &ProviderPluginConfig,
) -> Result<(Vec<ResolvedProvider>, String), String> {
    use std::collections::BTreeSet;

    if plugin.providers.is_empty() {
        return Err(
            "provider.openai requires at least one `[[plugins.\"provider.openai\".providers]]` entry"
                .into(),
        );
    }
    let mut resolved = Vec::with_capacity(plugin.providers.len());
    let mut names = BTreeSet::new();
    for (index, entry) in plugin.providers.iter().enumerate() {
        let name = entry
            .name
            .clone()
            .map_or_else(|| format!("provider{index}"), |raw| raw.trim().to_owned());
        if name.is_empty() {
            return Err(format!("provider entry #{index} has an empty `name`"));
        }
        if !names.insert(name.clone()) {
            return Err(format!("duplicate provider name `{name}`"));
        }
        let mut base_url = entry.base_url.clone();
        let mut default_model = entry.default_model.clone();
        let mut api_key_env = entry.api_key_env.clone();
        match entry.preset.as_deref() {
            None => {}
            Some("deepseek") => {
                if base_url.is_none() {
                    base_url = Some("https://api.deepseek.com/v1".into());
                }
                if default_model.is_none() {
                    default_model = Some("deepseek-reasoner".into());
                }
                if api_key_env.is_none() {
                    api_key_env = Some("DEEPSEEK_API_KEY".into());
                }
            }
            Some(other) => {
                return Err(format!(
                    "unknown provider preset `{other}` (supported: deepseek)"
                ));
            }
        }
        let base_url =
            base_url.ok_or_else(|| format!("provider `{name}` is missing `base_url`"))?;
        let default_model = default_model
            .filter(|m| !m.trim().is_empty())
            .or_else(|| entry.models.iter().find(|m| !m.trim().is_empty()).cloned())
            .unwrap_or_default();
        let api_key_env = api_key_env.unwrap_or_else(default_api_key_env);
        let slot = SlotName::try_new(name.clone())
            .map_err(|err| format!("invalid provider name `{name}`: {err}"))?;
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
    let default = plugin
        .default
        .clone()
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
        .unwrap_or_else(|| resolved[0].name.clone());
    if !names.contains(&default) {
        return Err(format!(
            "default provider `{default}` is not defined; available providers: {}",
            names.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok((resolved, default))
}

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

impl OpenAiModelProvider {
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

            let mut wire_request = WireChatRequest::from_protocol(&request, model, supports_vision);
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
                                .send(Err(ProtocolError::Model {
                                    message: format!("error reading model stream: {err}"),
                                    retryable: true,
                                }))
                                .await;
                            return;
                        }
                        None => break,
                    }
                }

                if let Ok(trailing) = decoder.finish() {
                    for delta in trailing {
                        if matches!(delta, ModelDelta::Finish { .. }) {
                            saw_finish = true;
                        }
                        if tx.send(Ok(delta)).await.is_err() {
                            return;
                        }
                    }
                }

                if !saw_finish {
                    let _ = tx
                        .send(Ok(ModelDelta::Finish {
                            reason: FinishReason::Stop,
                        }))
                        .await;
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
}

fn parse_optional_slot(raw: Option<&str>) -> Result<Option<SlotName>, KernelError> {
    match raw {
        None | Some("" | "default") => Ok(None),
        Some(custom) => Ok(Some(SlotName::try_new(custom)?)),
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
        let (providers, _default) = resolve_providers(&cfg)
            .map_err(|message| provider_config_error(id.clone(), message))?;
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
            let (providers, default_name) = resolve_providers(&cfg)
                .map_err(|message| provider_config_error(id.clone(), message))?;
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
}

const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

/// Projects a protocol [`ChatRequest`] into its OpenAI-compatible wire JSON representation
/// (text-only mode).
///
/// # Errors
///
/// Returns [`serde_json::Error`] if serializing the wire DTO fails.
pub fn project_wire_request_json(
    req: &ChatRequest,
    model: &str,
) -> Result<serde_json::Value, serde_json::Error> {
    project_wire_request_json_with_vision(req, model, false)
}

/// Projects a protocol [`ChatRequest`] into its OpenAI-compatible wire JSON representation,
/// optionally encoding attached images as `image_url` data URIs when `supports_vision` is `true`.
///
/// # Errors
///
/// Returns [`serde_json::Error`] if serializing the wire DTO fails.
pub fn project_wire_request_json_with_vision(
    req: &ChatRequest,
    model: &str,
    supports_vision: bool,
) -> Result<serde_json::Value, serde_json::Error> {
    serde_json::to_value(WireChatRequest::from_protocol(
        req,
        model.to_owned(),
        supports_vision,
    ))
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(TABLE[((triple >> 18) & 0x3f) as usize]));
        out.push(char::from(TABLE[((triple >> 12) & 0x3f) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[((triple >> 6) & 0x3f) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[(triple & 0x3f) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

fn detect_image_mime(bytes: &[u8], fallback: &str) -> String {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png".into();
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg".into();
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif".into();
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp".into();
    }
    if fallback.starts_with("image/") {
        fallback.to_owned()
    } else {
        "application/octet-stream".into()
    }
}

fn load_image_data_uri(img: &ImageAttachment) -> Result<String, String> {
    let meta = std::fs::metadata(&img.path)
        .map_err(|err| format!("failed to stat {}: {err}", img.path.display()))?;
    if meta.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "image {} exceeds {} MiB limit",
            img.path.display(),
            MAX_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    let bytes = std::fs::read(&img.path)
        .map_err(|err| format!("failed to read {}: {err}", img.path.display()))?;
    let mime = detect_image_mime(&bytes, &img.mime);
    if !mime.starts_with("image/") {
        return Err(format!(
            "file {} is not a supported image format",
            img.path.display()
        ));
    }
    Ok(format!("data:{mime};base64,{}", encode_base64(&bytes)))
}

#[derive(Debug, Serialize)]
struct WireChatRequest {
    model: String,
    messages: Vec<WireMessage>,
    stream: bool,
    stream_options: WireStreamOptions,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
}

#[derive(Debug, Serialize)]
struct WireStreamOptions {
    include_usage: bool,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum WireContent {
    Text(String),
    Parts(Vec<WireContentPart>),
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireContentPart {
    Text { text: String },
    ImageUrl { image_url: WireImageUrl },
}

#[derive(Debug, Serialize)]
struct WireImageUrl {
    url: String,
}

#[derive(Debug, Serialize)]
struct WireMessage {
    role: &'static str,
    content: WireContent,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<WireToolCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
}

#[derive(Debug, Serialize)]
struct WireToolCall {
    id: String,
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireFunctionCall,
}

#[derive(Debug, Serialize)]
struct WireFunctionCall {
    name: String,
    arguments: String,
}

#[derive(Debug, Serialize)]
struct WireTool {
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireFunctionDef,
}

#[derive(Debug, Serialize)]
struct WireFunctionDef {
    name: String,
    description: String,
    parameters: serde_json::Value,
}

impl WireChatRequest {
    fn from_protocol(req: &ChatRequest, model: String, supports_vision: bool) -> Self {
        Self {
            model,
            messages: req
                .messages
                .iter()
                .enumerate()
                .map(|(idx, msg)| WireMessage::from_protocol(msg, idx == 0, supports_vision))
                .collect(),
            stream: true,
            stream_options: WireStreamOptions {
                include_usage: true,
            },
            tools: req.tools.iter().map(WireTool::from_protocol).collect(),
            tool_choice: req.tool_choice.clone(),
            max_tokens: req.max_tokens,
            temperature: req.temperature,
        }
    }
}

fn prefix_with_origin_tag(tag: &str, content: &str) -> String {
    if content.is_empty() {
        tag.to_owned()
    } else {
        format!("{tag}\n{content}")
    }
}

fn build_user_wire_content(
    base_text: String,
    images: &[ImageAttachment],
    supports_vision: bool,
) -> WireContent {
    if images.is_empty() {
        return WireContent::Text(base_text);
    }
    if !supports_vision {
        let labels: Vec<String> = images
            .iter()
            .map(|img| {
                img.label
                    .clone()
                    .unwrap_or_else(|| img.path.display().to_string())
            })
            .collect();
        let note = format!(
            "[注意：用户附带了 {} 张图片（{}），但当前模型仅配置为支持文本输入，未以视觉方式传入图片像素。]",
            images.len(),
            labels.join(", ")
        );
        let combined = if base_text.trim().is_empty() {
            note
        } else {
            format!("{base_text}\n\n{note}")
        };
        return WireContent::Text(combined);
    }

    let mut parts = Vec::with_capacity(images.len() + 1);
    let mut warnings = Vec::new();
    let mut image_parts = Vec::new();
    for img in images {
        match load_image_data_uri(img) {
            Ok(url) => image_parts.push(WireContentPart::ImageUrl {
                image_url: WireImageUrl { url },
            }),
            Err(err) => {
                tracing::warn!(error = %err, "skipping unreadable image attachment");
                warnings.push(format!("[图片加载失败：{err}]"));
            }
        }
    }
    let mut text = base_text;
    if !warnings.is_empty() {
        if !text.trim().is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&warnings.join("\n"));
    }
    if image_parts.is_empty() {
        return WireContent::Text(text);
    }
    if !text.is_empty() {
        parts.push(WireContentPart::Text { text });
    }
    parts.extend(image_parts);
    WireContent::Parts(parts)
}

impl WireMessage {
    fn from_protocol(msg: &ChatMessage, is_leading: bool, supports_vision: bool) -> Self {
        let (role, text_content) = match msg.role {
            MessageRole::Assistant => ("assistant", msg.content.clone()),
            MessageRole::Tool => ("tool", msg.content.clone()),
            _ => match msg.origin {
                MessageOrigin::Continuation => (
                    "user",
                    prefix_with_origin_tag("[continuation]", &msg.content),
                ),
                MessageOrigin::Control => {
                    ("user", prefix_with_origin_tag("[control]", &msg.content))
                }
                MessageOrigin::CompactionSummary => (
                    "user",
                    prefix_with_origin_tag("[compaction summary]", &msg.content),
                ),
                _ => {
                    let wire_role = if matches!(msg.role, MessageRole::System) && is_leading {
                        "system"
                    } else {
                        "user"
                    };
                    (wire_role, msg.content.clone())
                }
            },
        };
        let content = if role == "user" && !msg.images.is_empty() {
            build_user_wire_content(text_content, &msg.images, supports_vision)
        } else {
            WireContent::Text(text_content)
        };
        let tool_calls = msg
            .tool_calls
            .iter()
            .map(|tc| WireToolCall {
                id: tc.id.as_str().to_owned(),
                kind: "function",
                function: WireFunctionCall {
                    name: tc.name.clone(),
                    arguments: tc.arguments.to_string(),
                },
            })
            .collect();
        Self {
            role,
            content,
            tool_calls,
            tool_call_id: msg.tool_call_id.as_ref().map(|id| id.as_str().to_owned()),
        }
    }
}

impl WireTool {
    fn from_protocol(spec: &ToolSpec) -> Self {
        Self {
            kind: "function",
            function: WireFunctionDef {
                name: spec.name.clone(),
                description: spec.description.clone(),
                parameters: spec.input_schema.clone(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use harness_protocol::ToolCallId;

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
    fn base64_encoder_matches_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn wire_projection_encodes_images_for_vision_models_and_degrades_for_text_only() {
        let tmp_path =
            std::env::temp_dir().join(format!("harness-vision-test-{}.png", std::process::id()));
        let png_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
        std::fs::write(&tmp_path, png_bytes).expect("write temp png");

        let req = ChatRequest {
            model: Some("gpt-4o".into()),
            messages: vec![ChatMessage::user_with_images(
                "看下这张图",
                vec![ImageAttachment {
                    path: tmp_path.clone(),
                    mime: "application/octet-stream".into(),
                    label: Some("shot.png".into()),
                }],
            )],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: None,
            temperature: None,
        };

        let vision_wire = project_wire_request_json_with_vision(&req, "gpt-4o", true)
            .expect("project vision wire");
        let parts = vision_wire["messages"][0]["content"]
            .as_array()
            .expect("multipart array content");
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[0]["text"], "看下这张图");
        assert_eq!(parts[1]["type"], "image_url");
        let url = parts[1]["image_url"]["url"].as_str().expect("data uri");
        assert!(url.starts_with("data:image/png;base64,"), "got {url}");

        let text_wire = project_wire_request_json_with_vision(&req, "deepseek-chat", false)
            .expect("project text wire");
        let content = text_wire["messages"][0]["content"]
            .as_str()
            .expect("plain string content for text-only model");
        assert!(content.contains("看下这张图"));
        assert!(content.contains("shot.png"));
        assert!(content.contains("仅配置为支持文本输入"));

        let _ = std::fs::remove_file(&tmp_path);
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
        let (resolved, default) = resolve_providers(&plugin).expect("resolve");
        assert_eq!(default, "flash");
        assert_eq!(resolved.len(), 2);
        assert_eq!(resolved[0].name, "flash");
        assert_eq!(resolved[0].config.max_concurrency, Some(4));
        assert_eq!(resolved[1].name, "deep");
        assert_eq!(resolved[1].config.base_url, "https://api.deepseek.com/v1");
        assert_eq!(resolved[1].config.default_model, "deepseek-reasoner");
        assert_eq!(resolved[1].config.api_key_env, "DEEPSEEK_API_KEY");

        let mut duplicate = entry("flash");
        duplicate.base_url = Some("x".into());
        duplicate.default_model = Some("y".into());
        let plugin = ProviderPluginConfig {
            default: None,
            providers: vec![entry("dup"), entry("dup")],
        };
        let _ = duplicate;
        assert!(resolve_providers(&plugin).is_err());

        let plugin = ProviderPluginConfig {
            default: Some("missing".into()),
            providers: vec![entry("flash")],
        };
        assert!(resolve_providers(&plugin).is_err());
    }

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

    #[test]
    fn wire_projection_maps_internal_origins_to_prefixed_user_without_leaking_origin() {
        let mut system_with_control_origin = ChatMessage::system("internal control");
        system_with_control_origin.origin = MessageOrigin::Control;

        let req = ChatRequest {
            model: Some("test-model".into()),
            messages: vec![
                ChatMessage::system("leading system"),
                ChatMessage::compaction_summary("earlier summary"),
                ChatMessage::user("actual user prompt"),
                ChatMessage::assistant("working on it"),
                ChatMessage::tool_result(ToolCallId::new("c1"), "tool output"),
                ChatMessage::continuation("continue verification"),
                system_with_control_origin,
            ],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: None,
            temperature: None,
        };

        let wire = project_wire_request_json(&req, "test-model").expect("project wire json");
        let messages = wire["messages"].as_array().expect("messages array");
        assert_eq!(messages.len(), 7);

        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[0]["content"], "leading system");

        assert_eq!(messages[1]["role"], "user");
        assert_eq!(
            messages[1]["content"],
            "[compaction summary]\nearlier summary"
        );

        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[2]["content"], "actual user prompt");

        assert_eq!(messages[3]["role"], "assistant");
        assert_eq!(messages[3]["content"], "working on it");

        assert_eq!(messages[4]["role"], "tool");
        assert_eq!(messages[4]["content"], "tool output");

        assert_eq!(messages[5]["role"], "user");
        assert_eq!(
            messages[5]["content"],
            "[continuation]\ncontinue verification"
        );

        assert_eq!(messages[6]["role"], "user");
        assert_eq!(messages[6]["content"], "[control]\ninternal control");

        for (idx, msg) in messages.iter().enumerate() {
            assert!(msg.get("origin").is_none());
            if idx > 0 {
                assert_ne!(msg["role"], "system");
            }
        }
    }
}
