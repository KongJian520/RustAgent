//! `OpenAI`-compatible streaming [`ModelProvider`] plugin (covering `DeepSeek`, `OpenAI`,
//! `OpenRouter`, vLLM, and Ollama) plus a zero-key [`DemoModelPlugin`] for local testing.

mod demo;
mod sse;

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use harness_kernel::{BoxFuture, KernelError, Plugin, PluginId, PluginManifest, Scope, SlotName};
use harness_protocol::{
    ChatMessage, ChatRequest, FinishReason, MessageRole, ModelDelta, ModelEventStream,
    ModelProvider, ProtocolError, ToolSpec, capability,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, mpsc};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

pub use demo::{DEMO_PLUGIN_ID, DemoModelConfig, DemoModelPlugin, DemoModelProvider};
use sse::SseDecoder;

/// Canonical plugin identifier for the OpenAI-compatible model provider.
pub const PLUGIN_ID: &str = "model.openai";

const STREAM_CHANNEL_CAPACITY: usize = 64;

fn default_base_url() -> String {
    "https://api.deepseek.com/v1".into()
}

fn default_model_name() -> String {
    "deepseek-reasoner".into()
}

fn default_api_key_env() -> String {
    "DEEPSEEK_API_KEY".into()
}

const fn default_timeout_secs() -> u64 {
    120
}

const fn default_max_retries() -> u32 {
    2
}

const fn default_retry_base_ms() -> u64 {
    500
}

/// Configuration table deserialized for `model.openai`.
#[derive(Clone, Deserialize)]
pub struct OpenAiModelConfig {
    /// Optional named capability slot (`None` or `"default"` registers the default provider).
    #[serde(default)]
    pub slot: Option<String>,
    /// Base URL for the OpenAI-compatible API (without trailing `/chat/completions`).
    #[serde(default = "default_base_url")]
    pub base_url: String,
    /// Default model identifier used when requests omit `model`.
    #[serde(default = "default_model_name")]
    pub default_model: String,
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
            .field("slot", &self.slot)
            .field("base_url", &self.base_url)
            .field("default_model", &self.default_model)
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
            slot: None,
            base_url: default_base_url(),
            default_model: default_model_name(),
            api_key_env: default_api_key_env(),
            api_key: None,
            timeout_secs: default_timeout_secs(),
            max_concurrency: None,
            max_retries: default_max_retries(),
            retry_base_ms: default_retry_base_ms(),
        }
    }
}

/// `OpenAI` Chat Completions streaming implementation of [`ModelProvider`].
pub struct OpenAiModelProvider {
    config: OpenAiModelConfig,
    client: reqwest::Client,
    semaphore: Option<Arc<Semaphore>>,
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
        })
    }

    fn resolve_api_key(&self) -> Option<String> {
        if let Some(explicit) = &self.config.api_key
            && !explicit.trim().is_empty()
        {
            return Some(explicit.clone());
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
}

impl OpenAiModelProvider {
    async fn send_with_retry(
        &self,
        wire_request: &WireChatRequest,
        url: &str,
        api_key: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<reqwest::Response, ProtocolError> {
        let max_attempts = self.config.max_retries.saturating_add(1).max(1);
        let mut last_error = None;
        for attempt in 0..max_attempts {
            let mut http_req = self.client.post(url).json(wire_request);
            if let Some(key) = api_key {
                http_req = http_req.bearer_auth(key);
            }
            let outcome = tokio::select! {
                () = cancel.cancelled() => return Err(ProtocolError::Cancelled),
                result = http_req.send() => result,
            };
            match outcome {
                Ok(resp) if resp.status().is_success() => return Ok(resp),
                Ok(resp) => {
                    let status = resp.status();
                    let retryable = status.as_u16() == 429 || status.is_server_error();
                    let body = resp.text().await.unwrap_or_default();
                    let error = ProtocolError::Model {
                        message: format!("model API returned HTTP {}: {}", status.as_u16(), body),
                        retryable,
                    };
                    if !retryable || attempt + 1 >= max_attempts {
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
                        return Err(error);
                    }
                    last_error = Some(error);
                }
            }
            let delay_ms = self
                .config
                .retry_base_ms
                .saturating_mul(1_u64 << attempt.min(16));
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

            let wire_request = WireChatRequest::from_protocol(&request, model);
            let url = self.completions_url();

            // Global concurrency gate for this provider instance: the permit is held until
            // the streaming task finishes (not just until response headers arrive).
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

            let response = self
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
        let cfg: OpenAiModelConfig =
            toml::Value::Table(config.clone())
                .try_into()
                .map_err(|source| KernelError::InvalidPluginConfig {
                    plugin_id: id.clone(),
                    source,
                })?;
        let slot = parse_optional_slot(cfg.slot.as_deref())?;
        let cap = match slot {
            Some(name) => capability::named(capability::MODEL_PROVIDER, name),
            None => capability::key(capability::MODEL_PROVIDER),
        };
        Ok(PluginManifest::new(id).provides(cap))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        Box::pin(async move {
            let id = Self::plugin_id();
            let cfg: OpenAiModelConfig =
                toml::Value::Table(config.clone())
                    .try_into()
                    .map_err(|source| KernelError::InvalidPluginConfig {
                        plugin_id: id.clone(),
                        source,
                    })?;
            let slot = parse_optional_slot(cfg.slot.as_deref())?;
            tracing::info!(
                base_url = %cfg.base_url,
                model = %cfg.default_model,
                slot = ?slot,
                "mounted model.openai"
            );
            let provider = Arc::new(
                OpenAiModelProvider::new(cfg).map_err(|err| KernelError::mount_failed(id, err))?,
            );
            match slot {
                Some(name) => scope.provide_named::<dyn ModelProvider>(name, provider)?,
                None => scope.provide::<dyn ModelProvider>(provider)?,
            }
            Ok(())
        })
    }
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
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
}

#[derive(Debug, Serialize)]
struct WireStreamOptions {
    include_usage: bool,
}

#[derive(Debug, Serialize)]
struct WireMessage {
    role: &'static str,
    content: String,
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
    fn from_protocol(req: &ChatRequest, model: String) -> Self {
        Self {
            model,
            messages: req
                .messages
                .iter()
                .map(WireMessage::from_protocol)
                .collect(),
            stream: true,
            stream_options: WireStreamOptions {
                include_usage: true,
            },
            tools: req.tools.iter().map(WireTool::from_protocol).collect(),
            max_tokens: req.max_tokens,
            temperature: req.temperature,
        }
    }
}

impl WireMessage {
    fn from_protocol(msg: &ChatMessage) -> Self {
        let role = match msg.role {
            MessageRole::System => "system",
            MessageRole::Assistant => "assistant",
            MessageRole::Tool => "tool",
            MessageRole::User | _ => "user",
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
            content: msg.content.clone(),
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
