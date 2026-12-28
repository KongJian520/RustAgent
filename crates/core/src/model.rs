//! Provider-neutral model contracts used by the `ReAct` loop.

use std::fmt;
use std::pin::Pin;

use async_trait::async_trait;
use futures::Stream;
use serde_json::Value;
use thiserror::Error;

use crate::tools::ToolSpec;

mod id;

pub use id::{IdError, ModelId, ModelRef, ProviderId};

/// A boxed stream of model events.
pub type ModelStream =
    Pin<Box<dyn Stream<Item = Result<ModelStreamEvent, ModelError>> + Send + 'static>>;

/// A model backend that can execute a streaming chat request.
#[async_trait]
pub trait ChatModel: Send + Sync {
    /// Opens a model stream for the supplied request.
    ///
    /// # Errors
    ///
    /// Returns [`ModelError`] when the request cannot be built, the provider
    /// call fails, or the provider stream is invalid.
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError>;
}

/// Model role in a provider-neutral conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
        }
    }

    /// Creates a tool result message for a tool call.
    #[must_use]
    pub fn tool_result(call: &ToolCall, content: impl Into<String>, is_error: bool) -> Self {
        Self {
            role: Role::Tool,
            parts: vec![ContentPart::ToolResult {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                content: content.into(),
                is_error,
            }],
            provider_meta: None,
            usage: None,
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
}

impl TokenUsage {
    /// Adds another usage record into this accumulator.
    pub fn accumulate(&mut self, other: Self) {
        self.prompt_tokens = self.prompt_tokens.saturating_add(other.prompt_tokens);
        self.completion_tokens = self
            .completion_tokens
            .saturating_add(other.completion_tokens);
        self.total_tokens = self.total_tokens.saturating_add(other.total_tokens);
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
