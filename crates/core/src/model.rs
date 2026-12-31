//! Provider-neutral model contracts used by the `ReAct` loop.

use std::collections::BTreeMap;
use std::fmt;
use std::pin::Pin;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use futures::{Stream, StreamExt as _};
use serde_json::Value;
use thiserror::Error;
use ts_rs::TS;

use crate::session::TurnId;
use crate::tools::ToolSpec;

mod id;

pub use id::{IdError, ModelId, ModelRef, ProviderId};

/// A boxed stream of model events.
pub type ModelStream =
    Pin<Box<dyn Stream<Item = Result<ModelStreamEvent, ModelError>> + Send + 'static>>;

/// A model backend that can execute streaming and non-streaming chat requests.
#[async_trait]
pub trait ChatModel: Send + Sync {
    /// Opens a model stream for the supplied request.
    ///
    /// # Errors
    ///
    /// Returns [`ModelError`] when the request cannot be built, the provider
    /// call fails, or the provider stream is invalid.
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError>;

    /// Executes a chat request and returns its final response without exposing
    /// intermediate stream deltas.
    ///
    /// The default implementation drains [`Self::stream`] and returns the
    /// response carried by [`ModelStreamEvent::End`]. Providers with a native
    /// non-streaming endpoint should override this method.
    ///
    /// # Errors
    ///
    /// Returns [`ModelError`] when the request cannot be built, the provider
    /// call fails, a stream event fails, or the stream ends without an
    /// [`ModelStreamEvent::End`] event, which maps to [`ModelError::Internal`].
    async fn complete(&self, request: ModelRequest) -> Result<ModelResponse, ModelError> {
        let mut stream = self.stream(request).await?;
        let mut response = None;
        while let Some(event) = stream.next().await {
            if let ModelStreamEvent::End(model_response) = event? {
                response = Some(model_response);
            }
        }
        response.ok_or(ModelError::Internal)
    }
}

/// Model role in a provider-neutral conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, TS)]
#[ts(rename = "MessageRole", rename_all = "snake_case")]
pub enum Role {
    /// System instruction.
    System,
    /// User input.
    User,
    /// Assistant response.
    Assistant,
    /// Tool result.
    Tool,
}

impl Role {
    /// Returns the canonical snake-case role name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }
}

/// Maximum decoded size of a single inline image, in bytes (8 MiB).
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// Maximum number of inline images accepted in a single [`Message`].
pub const MAX_IMAGES_PER_MESSAGE: usize = 4;

/// Conservative pre-flight token estimate for one image attachment.
///
/// Images are billed by the provider according to resolution, not by the
/// length of their base64 payload, so the context budget assigns every image
/// this fixed estimate instead of scaling raw bytes.
pub const IMAGE_TOKEN_ESTIMATE: u64 = 1024;

/// Image MIME types accepted for inline [`ImagePart`] attachments.
pub const SUPPORTED_IMAGE_MIME_TYPES: &[&str] =
    &["image/png", "image/jpeg", "image/webp", "image/gif"];

/// Largest canonical padded base64 string that can still decode to
/// [`MAX_IMAGE_BYTES`]. Checked before decoding so oversized payloads are
/// rejected without allocating their decoded form.
const MAX_IMAGE_BASE64_LEN: usize = MAX_IMAGE_BYTES.div_ceil(3) * 4;

/// An inline image attachment carried by a user message.
///
/// `mime_type` is the canonical lowercase MIME type (for example `image/png`)
/// and `data_base64` is standard, padded base64 without a `data:` URL prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImagePart {
    /// Image media type, one of [`SUPPORTED_IMAGE_MIME_TYPES`].
    pub mime_type: String,
    /// Standard padded base64 encoding of the image bytes.
    pub data_base64: String,
    /// Optional display name or filename supplied by the client.
    pub name: Option<String>,
}

impl ImagePart {
    /// Creates a validated image part, normalizing the MIME type to lowercase.
    ///
    /// # Errors
    ///
    /// Returns a human-readable message when the MIME type is unsupported, the
    /// base64 payload is invalid, or the decoded image is empty or larger than
    /// [`MAX_IMAGE_BYTES`]. See [`validate_image_part`].
    pub fn new(
        mime_type: impl AsRef<str>,
        data_base64: impl Into<String>,
        name: Option<String>,
    ) -> Result<Self, String> {
        let mime_type = normalize_image_mime_type(mime_type.as_ref());
        let data_base64 = data_base64.into();
        validate_image_part(&mime_type, &data_base64)?;
        Ok(Self {
            mime_type,
            data_base64,
            name,
        })
    }

    /// Validates this part against the inline image limits.
    ///
    /// # Errors
    ///
    /// Returns the same human-readable messages as [`validate_image_part`].
    pub fn validate(&self) -> Result<(), String> {
        validate_image_part(&self.mime_type, &self.data_base64)
    }
}

/// Normalizes an image MIME type to lowercase without surrounding whitespace.
///
/// Callers should store the normalized value in [`ImagePart::mime_type`]; the
/// validator itself accepts case-insensitive MIME types.
#[must_use]
pub fn normalize_image_mime_type(mime_type: &str) -> String {
    mime_type.trim().to_ascii_lowercase()
}

/// Validates one inline image attachment before it enters a [`Message`].
///
/// The MIME type is compared case-insensitively after trimming whitespace
/// against [`SUPPORTED_IMAGE_MIME_TYPES`]. `data_base64` must be canonical
/// standard base64 (padded, no whitespace, no `data:` URL prefix) whose decoded
/// length is in `1..=MAX_IMAGE_BYTES`.
///
/// # Errors
///
/// Returns a human-readable message that never echoes the base64 payload when:
///
/// - the MIME type is not in [`SUPPORTED_IMAGE_MIME_TYPES`];
/// - the base64 payload is empty or malformed;
/// - the decoded image is empty or exceeds [`MAX_IMAGE_BYTES`].
pub fn validate_image_part(mime_type: &str, data_base64: &str) -> Result<(), String> {
    let normalized_mime = normalize_image_mime_type(mime_type);
    if !SUPPORTED_IMAGE_MIME_TYPES.contains(&normalized_mime.as_str()) {
        let alias_hint = if normalized_mime == "image/jpg" {
            " (use `image/jpeg` instead of `image/jpg`)"
        } else {
            ""
        };
        return Err(format!(
            "unsupported image MIME type `{}`{alias_hint}; supported types: {}",
            mime_type.trim(),
            SUPPORTED_IMAGE_MIME_TYPES.join(", ")
        ));
    }
    if data_base64.is_empty() {
        return Err("image data is empty".to_owned());
    }
    if data_base64.len() > MAX_IMAGE_BASE64_LEN {
        return Err(format!(
            "image data is too large: {} base64 characters exceed the maximum of {MAX_IMAGE_BYTES} decoded bytes",
            data_base64.len()
        ));
    }
    let decoded = BASE64_STANDARD
        .decode(data_base64)
        .map_err(|error| format!("invalid base64 image data: {error}"))?;
    if decoded.is_empty() {
        return Err("image data is empty".to_owned());
    }
    if decoded.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "image data is too large: {} bytes exceeds the maximum of {MAX_IMAGE_BYTES} bytes",
            decoded.len()
        ));
    }
    Ok(())
}

/// Validates that a message carries at most [`MAX_IMAGES_PER_MESSAGE`] images.
///
/// # Errors
///
/// Returns a human-readable message when `count` exceeds the per-message limit.
pub fn validate_image_count(count: usize) -> Result<(), String> {
    if count > MAX_IMAGES_PER_MESSAGE {
        return Err(format!(
            "too many images: {count} exceeds the maximum of {MAX_IMAGES_PER_MESSAGE} images per message"
        ));
    }
    Ok(())
}

/// A tool call received from a model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    /// Provider-generated call identifier.
    pub call_id: String,
    /// Tool name.
    pub name: String,
    /// Parsed JSON arguments.
    pub arguments: Value,
}

/// A part of a provider-neutral message.
#[derive(Debug, Clone, PartialEq)]
pub enum ContentPart {
    /// User-visible text.
    Text(String),
    /// An inline image attachment (only valid on user messages).
    Image(ImagePart),
    /// Model reasoning text.
    Reasoning(String),
    /// A model tool call.
    ToolCall(ToolCall),
    /// A tool result returned to the model.
    ToolResult {
        /// Identifier of the originating tool call.
        call_id: String,
        /// Tool name used for providers that require it.
        name: String,
        /// Text content returned by the tool.
        content: String,
        /// Whether the tool reported an error.
        is_error: bool,
    },
}

/// Opaque provider state attached to a message.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProviderMeta {
    /// Provider identity.
    pub provider: String,
    /// Model identity that produced the state.
    pub model: Option<String>,
    /// Provider-specific replay payload.
    pub replay_state: Option<Value>,
}

/// A provider-neutral conversation message.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    /// Message role.
    pub role: Role,
    /// Ordered message parts.
    pub parts: Vec<ContentPart>,
    /// Opaque provider replay metadata.
    pub provider_meta: Option<ProviderMeta>,
    /// Optional single-call token usage associated with an assistant reply.
    pub usage: Option<TokenUsage>,
    /// Turn that durably produced this message, when known.
    ///
    /// Legacy messages and messages constructed outside a session turn leave
    /// this as `None`; persisted session messages carry the owning turn id.
    pub turn_id: Option<TurnId>,
}

impl Message {
    /// Creates a user message.
    #[must_use]
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            parts: vec![ContentPart::Text(content.into())],
            provider_meta: None,
            usage: None,
            turn_id: None,
        }
    }

    /// Creates a user message carrying optional text and inline images.
    ///
    /// `Some("")` and `None` both omit the text part. Parts preserve the
    /// supplied order: text first (when non-empty), then images in `images`
    /// order. The caller is responsible for validating each [`ImagePart`] and
    /// enforcing [`MAX_IMAGES_PER_MESSAGE`] before calling this constructor.
    #[must_use]
    pub fn user_with_images(text: Option<&str>, images: Vec<ImagePart>) -> Self {
        let text = text.filter(|value| !value.is_empty());
        let mut parts = Vec::with_capacity(images.len() + usize::from(text.is_some()));
        if let Some(text) = text {
            parts.push(ContentPart::Text(text.to_owned()));
        }
        parts.extend(images.into_iter().map(ContentPart::Image));
        Self {
            role: Role::User,
            parts,
            provider_meta: None,
            usage: None,
            turn_id: None,
        }
    }

    /// Creates an assistant message.
    #[must_use]
    pub fn assistant(parts: Vec<ContentPart>) -> Self {
        Self {
            role: Role::Assistant,
            parts,
            provider_meta: None,
            usage: None,
            turn_id: None,
        }
    }

    /// Creates a tool result message for a tool call.
    #[must_use]
    pub fn tool_result(call: &ToolCall, content: impl Into<String>, is_error: bool) -> Self {
        Self::tool_result_with_images(call, content, is_error, Vec::new())
    }

    /// Creates a tool result message that also attaches inline images for multimodal models.
    #[must_use]
    pub fn tool_result_with_images(
        call: &ToolCall,
        content: impl Into<String>,
        is_error: bool,
        images: Vec<ImagePart>,
    ) -> Self {
        let mut parts = Vec::with_capacity(1 + images.len());
        parts.push(ContentPart::ToolResult {
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            content: content.into(),
            is_error,
        });
        parts.extend(images.into_iter().map(ContentPart::Image));
        Self {
            role: Role::Tool,
            parts,
            provider_meta: None,
            usage: None,
            turn_id: None,
        }
    }

    /// Returns the concatenated text parts of this message.
    #[must_use]
    pub fn text(&self) -> String {
        self.parts
            .iter()
            .filter_map(|part| match part {
                ContentPart::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }

    /// Returns all tool calls contained in this message.
    #[must_use]
    pub fn tool_calls(&self) -> Vec<ToolCall> {
        self.parts
            .iter()
            .filter_map(|part| match part {
                ContentPart::ToolCall(call) => Some(call.clone()),
                _ => None,
            })
            .collect()
    }

    /// Returns all image attachments contained in this message, in part order.
    #[must_use]
    pub fn images(&self) -> Vec<&ImagePart> {
        self.parts
            .iter()
            .filter_map(|part| match part {
                ContentPart::Image(image) => Some(image),
                _ => None,
            })
            .collect()
    }

    /// Returns `true` when this message contains at least one image attachment.
    #[must_use]
    pub fn has_images(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, ContentPart::Image(_)))
    }
}

/// Provider-neutral reasoning effort hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningEffort {
    /// Explicitly request no reasoning.
    Zero,
    /// Low reasoning effort.
    Low,
    /// Medium reasoning effort.
    Medium,
    /// High reasoning effort.
    High,
    /// Extra-high reasoning effort.
    XHigh,
    /// Maximum reasoning effort.
    Max,
    /// Legacy minimal reasoning effort.
    Minimal,
    /// Provider-specific reasoning token budget.
    Budget(u32),
}

/// Provider-neutral verbosity hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verbosity {
    /// Concise responses.
    Low,
    /// Balanced responses.
    Medium,
    /// Detailed responses.
    High,
}

/// Provider service-tier preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceTier {
    /// Flex processing: lower cost, slower responses.
    Flex,
    /// Automatic tier selection.
    Auto,
    /// Provider default tier.
    Default,
}

/// Tool selection preference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolChoice {
    /// Let the model decide whether to call tools.
    Auto,
    /// Prevent tool calls.
    None,
    /// Require at least one tool call.
    Required,
    /// Require a call to the named tool.
    Tool(String),
}

/// Prompt-cache policy preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheControl {
    /// Default ephemeral cache.
    Ephemeral,
    /// Provider memory cache.
    Memory,
    /// Explicit five-minute ephemeral cache.
    Ephemeral5m,
    /// Extended one-hour ephemeral cache.
    Ephemeral1h,
    /// Extended 24-hour ephemeral cache.
    Ephemeral24h,
}

/// Named JSON schema for structured model output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonSpec {
    /// Schema name; providers may restrict it to `-` and `_` characters.
    pub name: String,
    /// Optional human-readable description.
    pub description: Option<String>,
    /// JSON schema enforced on the response.
    pub schema: Value,
}

/// Requested response format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResponseFormat {
    /// Request JSON-mode output without a schema.
    JsonMode,
    /// Request structured output conforming to the supplied JSON schema.
    JsonSpec(JsonSpec),
}

/// Model request options independent of any provider.
#[derive(Debug, Clone, Default)]
pub struct ModelOptions {
    /// Maximum output tokens.
    pub max_tokens: Option<u32>,
    /// Sampling temperature.
    pub temperature: Option<f64>,
    /// Nucleus sampling probability.
    pub top_p: Option<f64>,
    /// Stop sequences.
    pub stop_sequences: Option<Vec<String>>,
    /// Reasoning effort hint.
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Verbosity hint.
    pub verbosity: Option<Verbosity>,
    /// Whether the provider should include reasoning output.
    pub include_reasoning: Option<bool>,
    /// Whether the provider should include usage in streaming responses.
    pub include_usage: Option<bool>,
    /// Whether to extract inline reasoning markup into reasoning content.
    pub normalize_reasoning_content: Option<bool>,
    /// Deterministic sampling seed, when supported.
    pub seed: Option<u64>,
    /// Service-tier preference.
    pub service_tier: Option<ServiceTier>,
    /// Tool selection preference.
    pub tool_choice: Option<ToolChoice>,
    /// Requested response format.
    pub response_format: Option<ResponseFormat>,
    /// Provider prompt-cache key.
    pub prompt_cache_key: Option<String>,
    /// Request-level prompt-cache policy.
    pub cache_control: Option<CacheControl>,
    /// Maximum wait for streaming response headers, in seconds.
    pub stream_header_timeout_secs: Option<u64>,
    /// Maximum wait for each streaming response chunk, in seconds.
    pub stream_read_timeout_secs: Option<u64>,
    /// Extra HTTP headers sent with the request.
    pub extra_headers: BTreeMap<String, String>,
    /// Provider-specific extra request body fields.
    pub extra_body: Option<Value>,
    /// Whether to capture the raw HTTP response body when supported.
    pub capture_raw_body: Option<bool>,
    /// Whether to log raw provider stream frames for debugging.
    pub log_raw_frames: Option<bool>,
}

/// A provider-neutral model request.
#[derive(Debug, Clone)]
pub struct ModelRequest {
    /// Provider-qualified model selection.
    pub model: ModelRef,
    /// Optional system instruction.
    pub system: Option<String>,
    /// Conversation messages.
    pub messages: Vec<Message>,
    /// Tools exposed to the model.
    pub tools: Vec<ToolSpec>,
    /// Model options.
    pub options: ModelOptions,
}

/// Normalized finish reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishReason {
    /// Model completed naturally.
    Completed,
    /// Output token limit reached.
    MaxTokens,
    /// Model requested tool calls.
    ToolCall,
    /// Content filtered.
    ContentFilter,
    /// Stop sequence matched.
    StopSequence,
    /// Another provider-specific reason.
    Other(String),
}

impl fmt::Display for FinishReason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Completed => formatter.write_str("completed"),
            Self::MaxTokens => formatter.write_str("max_tokens"),
            Self::ToolCall => formatter.write_str("tool_call"),
            Self::ContentFilter => formatter.write_str("content_filter"),
            Self::StopSequence => formatter.write_str("stop_sequence"),
            Self::Other(raw) => formatter.write_str(raw),
        }
    }
}

/// Token usage accumulated across model calls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenUsage {
    /// Prompt/input tokens.
    pub prompt_tokens: u64,
    /// Completion/output tokens.
    pub completion_tokens: u64,
    /// Total tokens.
    pub total_tokens: u64,
    /// Prompt tokens served from a provider cache (a subset of `prompt_tokens`).
    pub cached_tokens: u64,
    /// Prompt tokens written to a provider cache (a subset of `prompt_tokens`).
    pub cache_creation_tokens: u64,
    /// Completion tokens spent on reasoning (a subset of `completion_tokens`).
    pub reasoning_tokens: u64,
}

impl TokenUsage {
    /// Adds another usage record into this accumulator.
    pub fn accumulate(&mut self, other: Self) {
        self.prompt_tokens = self.prompt_tokens.saturating_add(other.prompt_tokens);
        self.completion_tokens = self
            .completion_tokens
            .saturating_add(other.completion_tokens);
        self.total_tokens = self.total_tokens.saturating_add(other.total_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(other.cached_tokens);
        self.cache_creation_tokens = self
            .cache_creation_tokens
            .saturating_add(other.cache_creation_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(other.reasoning_tokens);
    }
}

/// A provider-neutral model response.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelResponse {
    /// Assistant message produced by the model.
    pub message: Message,
    /// Token usage reported for this model call, or `None` when the provider
    /// omitted usage metadata.
    pub usage: Option<TokenUsage>,
    /// Normalized finish reason.
    pub finish_reason: Option<FinishReason>,
}

/// Events emitted by a model stream.
#[derive(Debug, Clone)]
pub enum ModelStreamEvent {
    /// Stream started.
    Start,
    /// A text delta.
    TextDelta(String),
    /// A reasoning delta.
    ReasoningDelta(String),
    /// A tool-call delta.
    ToolCallDelta(ToolCall),
    /// An opaque provider-state delta.
    ProviderStateDelta(String),
    /// Keep-alive heartbeat.
    Heartbeat,
    /// Final accumulated response.
    End(ModelResponse),
}

/// Errors produced by a model backend.
#[derive(Debug, Error)]
pub enum ModelError {
    /// Provider response could not be translated into a valid model response.
    #[error("internal model error")]
    Internal,
    /// A required provider credential is not configured.
    #[error("credential unavailable")]
    CredentialUnavailable,
    /// The provider is not present in the current provider snapshot.
    #[error("provider not found: {provider_id}")]
    ProviderNotFound {
        /// Provider identifier.
        provider_id: ProviderId,
    },
    /// The model is not configured for the selected provider.
    #[error("model not found: {provider_id}/{model_id}")]
    ModelNotFound {
        /// Provider identifier.
        provider_id: ProviderId,
        /// Model identifier.
        model_id: ModelId,
    },
    /// The model exists but is disabled.
    #[error("model is disabled: {provider_id}/{model_id}")]
    ModelDisabled {
        /// Provider identifier.
        provider_id: ProviderId,
        /// Model identifier.
        model_id: ModelId,
    },
    /// The provider configuration is invalid.
    #[error("invalid model configuration")]
    InvalidConfiguration,
    /// The requested capability is not supported.
    #[error("unsupported model capability")]
    UnsupportedCapability,
    /// The provider uses a protocol that has no adapter.
    #[error("unsupported provider protocol: {protocol}")]
    UnsupportedProtocol {
        /// Protocol identifier.
        protocol: String,
    },
    /// The provider asked the caller to retry later.
    #[error("provider rate limited")]
    RateLimited,
    /// The provider rejected authentication.
    #[error("provider authentication failed")]
    AuthenticationFailed,
    /// The model request timed out.
    #[error("model request timed out")]
    Timeout,
    /// The model transport failed.
    #[error("model transport failed")]
    Transport,
    /// The upstream provider returned an error.
    #[error("upstream model request failed")]
    Upstream,
    /// The model request was cancelled.
    #[error("model request cancelled")]
    Cancelled,
}
