//! Model provider trait, chat request/response structures, and streaming delta types.

use std::path::PathBuf;
use std::pin::Pin;

use futures_core::Stream;
use harness_kernel::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::error::ProtocolError;
use crate::id::ToolCallId;
use crate::tool::ToolSpec;

/// Role of a message in a model conversation history.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    /// System-level instructions.
    System,
    /// User input or steering message.
    User,
    /// Assistant response (text, reasoning, and/or tool calls).
    Assistant,
    /// Tool execution observation returned to the model.
    Tool,
}

/// Trusted internal provenance of a non-assistant/tool model-visible instruction message.
///
/// For `Assistant` and `Tool` messages, provenance is already conveyed by [`MessageRole`] and
/// this field defaults to [`MessageOrigin::User`] without participating in wire projection.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageOrigin {
    /// Standard user-authored input (and default for leading system, assistant, and tool messages).
    #[default]
    User,
    /// Harness-generated continuation reminder.
    Continuation,
    /// Harness control message injected at a safe turn boundary.
    Control,
    /// Context-compaction summary placed at `History[0]`.
    CompactionSummary,
}

impl MessageOrigin {
    /// Returns `true` if this origin is the default [`MessageOrigin::User`].
    #[must_use]
    pub const fn is_default(&self) -> bool {
        matches!(self, Self::User)
    }
}

/// Input modality supported by a model (e.g. `text`, `image`).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputModality {
    /// Standard text prompts and tool outputs.
    Text,
    /// Visual image inputs (encoded as OpenAI-compatible `image_url` data URIs on the wire).
    Image,
}

/// Reference to a local workspace image attached to a message.
///
/// Session logs store only this lightweight reference; raw base64 bytes are encoded
/// on demand at the provider wire boundary when the target model supports [`InputModality::Image`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageAttachment {
    /// Absolute path to the image file on disk.
    pub path: PathBuf,
    /// MIME type of the image (e.g. `"image/png"`, `"image/jpeg"`).
    pub mime: String,
    /// Optional human-readable display name (e.g. original filename).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Structured tool invocation emitted by an assistant turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallRequest {
    /// Call identifier matching subsequent tool outputs.
    pub id: ToolCallId,
    /// Target tool name.
    pub name: String,
    /// JSON arguments payload.
    pub arguments: serde_json::Value,
}

/// A single message sent to or received from a [`ModelProvider`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// Author role.
    pub role: MessageRole,
    /// Trusted internal origin for non-assistant/tool instruction messages.
    #[serde(default, skip_serializing_if = "MessageOrigin::is_default")]
    pub origin: MessageOrigin,
    /// Primary text content.
    #[serde(default)]
    pub content: String,
    /// Optional image attachments referenced by this message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageAttachment>,
    /// Optional chain-of-thought / reasoning content (e.g. DeepSeek-R1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// Tool calls requested by an assistant message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallRequest>,
    /// Correlating call identifier when `role == MessageRole::Tool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<ToolCallId>,
    /// Optional out-of-band artifact path associated with a spilled tool observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_path: Option<PathBuf>,
}

impl ChatMessage {
    /// Constructs a system message.
    #[must_use]
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::System,
            origin: MessageOrigin::User,
            content: content.into(),
            images: Vec::new(),
            reasoning: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            artifact_path: None,
        }
    }

    /// Constructs a user-authored message.
    #[must_use]
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            origin: MessageOrigin::User,
            content: content.into(),
            images: Vec::new(),
            reasoning: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            artifact_path: None,
        }
    }

    /// Constructs a user-authored message with image attachment references.
    #[must_use]
    pub fn user_with_images(content: impl Into<String>, images: Vec<ImageAttachment>) -> Self {
        Self {
            role: MessageRole::User,
            origin: MessageOrigin::User,
            content: content.into(),
            images,
            reasoning: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            artifact_path: None,
        }
    }

    /// Constructs a harness-generated continuation reminder message.
    #[must_use]
    pub fn continuation(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            origin: MessageOrigin::Continuation,
            content: content.into(),
            images: Vec::new(),
            reasoning: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            artifact_path: None,
        }
    }

    /// Constructs a harness-injected control message.
    #[must_use]
    pub fn control(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            origin: MessageOrigin::Control,
            content: content.into(),
            images: Vec::new(),
            reasoning: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            artifact_path: None,
        }
    }

    /// Constructs a context-compaction summary message intended for `History[0]`.
    #[must_use]
    pub fn compaction_summary(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            origin: MessageOrigin::CompactionSummary,
            content: content.into(),
            images: Vec::new(),
            reasoning: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            artifact_path: None,
        }
    }

    /// Constructs an assistant text message.
    #[must_use]
    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Assistant,
            origin: MessageOrigin::User,
            content: content.into(),
            images: Vec::new(),
            reasoning: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            artifact_path: None,
        }
    }

    /// Constructs a tool observation message linked to `call_id`.
    #[must_use]
    pub fn tool_result(call_id: ToolCallId, content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Tool,
            origin: MessageOrigin::User,
            content: content.into(),
            images: Vec::new(),
            reasoning: None,
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id),
            artifact_path: None,
        }
    }

    /// Constructs a tool observation message with an out-of-band spilled artifact reference.
    #[must_use]
    pub fn tool_result_with_artifact(
        call_id: ToolCallId,
        content: impl Into<String>,
        artifact_path: Option<PathBuf>,
    ) -> Self {
        Self {
            role: MessageRole::Tool,
            origin: MessageOrigin::User,
            content: content.into(),
            images: Vec::new(),
            reasoning: None,
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id),
            artifact_path,
        }
    }
}

/// Request payload dispatched to a [`ModelProvider`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    /// Target model identifier (empty means use provider default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Ordered conversation history.
    pub messages: Vec<ChatMessage>,
    /// Tools available to the model for this step.
    #[serde(default)]
    pub tools: Vec<ToolSpec>,
    /// Optional provider-native `tool_choice` value (e.g. forced function call during wrap-up).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<serde_json::Value>,
    /// Optional maximum output token limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// Optional sampling temperature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
}

/// Token consumption and prompt-cache accounting reported by a model step.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    /// Total input prompt tokens.
    pub prompt_tokens: u64,
    /// Input tokens served from prompt cache, if reported.
    pub cached_prompt_tokens: u64,
    /// Generated output tokens (including reasoning tokens when applicable).
    pub completion_tokens: u64,
    /// Subset of output tokens attributed to reasoning/thinking, if reported.
    pub reasoning_tokens: u64,
}

/// Reason a model generation stream terminated.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    /// Natural stop sequence or end-of-turn.
    Stop,
    /// Model emitted one or more tool calls.
    ToolCalls,
    /// Output token limit reached.
    Length,
    /// Output filtered by provider safety controls.
    ContentFilter,
    /// Stream was cancelled locally.
    Cancelled,
}

/// Incremental streaming chunk emitted by a [`ModelProvider`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelDelta {
    /// Incremental reasoning / chain-of-thought text.
    ReasoningText {
        /// Text delta.
        text: String,
    },
    /// Incremental visible assistant content text.
    ContentText {
        /// Text delta.
        text: String,
    },
    /// Start of a streamed tool call.
    ToolCallStart {
        /// Call identifier.
        id: ToolCallId,
        /// Target tool name.
        name: String,
    },
    /// Incremental JSON argument fragment for an in-flight tool call.
    ToolCallArgsDelta {
        /// Call identifier.
        id: ToolCallId,
        /// Raw JSON fragment.
        delta: String,
    },
    /// Token usage update.
    Usage(TokenUsage),
    /// Terminal generation finish marker.
    Finish {
        /// Termination reason.
        reason: FinishReason,
    },
}

/// Complete materialized assistant response (also used by `BeforeModelHook` short-circuits).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelResponse {
    /// Complete assembled assistant message.
    pub message: ChatMessage,
    /// Token usage statistics for this step.
    pub usage: TokenUsage,
    /// Termination reason.
    pub finish_reason: FinishReason,
}

/// Boxed async stream of [`ModelDelta`] items returned by [`ModelProvider::stream_chat`].
pub type ModelEventStream =
    Pin<Box<dyn Stream<Item = Result<ModelDelta, ProtocolError>> + Send + 'static>>;

/// Object-safe model provider contract implemented by adapters (e.g. `harness-provider`).
pub trait ModelProvider: Send + Sync + 'static {
    /// Stable provider identifier (e.g. `"openai"`).
    fn id(&self) -> &str;

    /// Default model name configured for this provider.
    fn default_model(&self) -> &str;

    /// Returns the input modalities supported by `model` (defaults to `self.default_model()`).
    fn input_modalities(&self, _model: Option<&str>) -> Vec<InputModality> {
        vec![InputModality::Text]
    }

    /// Returns `true` when `model` is configured to accept image inputs.
    fn supports_vision(&self, model: Option<&str>) -> bool {
        self.input_modalities(model).contains(&InputModality::Image)
    }

    /// Initiates a streaming chat completion request.
    fn stream_chat(
        &self,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ModelEventStream, ProtocolError>>;
}
