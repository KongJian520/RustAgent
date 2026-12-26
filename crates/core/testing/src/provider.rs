//! Scripted [`ModelProvider`] test double with request recording and cancellation support.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use harness_kernel::BoxFuture;
use harness_protocol::{
    ChatRequest, FinishReason, ModelDelta, ModelEventStream, ModelProvider, ProtocolError,
    TokenUsage, ToolCallRequest,
};
use tokio_util::sync::CancellationToken;

/// One scripted response turn emitted by [`ScriptedProvider`].
#[derive(Debug)]
pub enum ScriptedTurn {
    /// Emits a text response followed by usage and a finish reason.
    Text {
        /// Assistant text content.
        content: String,
        /// Token usage reported for this step.
        usage: TokenUsage,
        /// Terminal finish reason.
        finish_reason: FinishReason,
    },
    /// Emits optional text plus one or more tool calls and `FinishReason::ToolCalls`.
    ToolCalls {
        /// Optional assistant text emitted before the tool calls.
        content: String,
        /// Structured tool call requests.
        calls: Vec<ToolCallRequest>,
        /// Token usage reported for this step.
        usage: TokenUsage,
    },
    /// Emits an explicit sequence of raw stream deltas / errors.
    Deltas(Vec<Result<ModelDelta, ProtocolError>>),
    /// Fails immediately before streaming begins.
    Error(ProtocolError),
    /// Blocks until the request's [`CancellationToken`] fires, then returns [`ProtocolError::Cancelled`].
    BlockUntilCancelled,
}

impl ScriptedTurn {
    /// Builds a simple `FinishReason::Stop` text turn with default zero usage.
    #[must_use]
    pub fn text(content: impl Into<String>) -> Self {
        Self::Text {
            content: content.into(),
            usage: TokenUsage::default(),
            finish_reason: FinishReason::Stop,
        }
    }

    /// Builds a `FinishReason::Stop` text turn with explicit token usage.
    #[must_use]
    pub fn text_with_usage(content: impl Into<String>, usage: TokenUsage) -> Self {
        Self::Text {
            content: content.into(),
            usage,
            finish_reason: FinishReason::Stop,
        }
    }

    /// Builds a tool-call turn with empty assistant text and default zero usage.
    #[must_use]
    pub fn tool_calls(calls: Vec<ToolCallRequest>) -> Self {
        Self::ToolCalls {
            content: String::new(),
            calls,
            usage: TokenUsage::default(),
        }
    }

    /// Builds a tool-call turn with optional assistant text and explicit token usage.
    #[must_use]
    pub fn tool_calls_with_usage(
        content: impl Into<String>,
        calls: Vec<ToolCallRequest>,
        usage: TokenUsage,
    ) -> Self {
        Self::ToolCalls {
            content: content.into(),
            calls,
            usage,
        }
    }

    /// Builds a raw delta-stream turn.
    #[must_use]
    pub fn deltas(deltas: Vec<Result<ModelDelta, ProtocolError>>) -> Self {
        Self::Deltas(deltas)
    }

    /// Builds an immediate pre-stream error turn.
    #[must_use]
    pub fn error(err: ProtocolError) -> Self {
        Self::Error(err)
    }

    /// Builds a turn that blocks until cancelled.
    #[must_use]
    pub const fn block_until_cancelled() -> Self {
        Self::BlockUntilCancelled
    }
}

/// Deterministic scripted [`ModelProvider`] that replays queued turns and records all requests.
#[derive(Debug, Clone)]
pub struct ScriptedProvider {
    id: String,
    default_model: String,
    turns: Arc<Mutex<VecDeque<ScriptedTurn>>>,
    recorded: Arc<Mutex<Vec<ChatRequest>>>,
}

impl ScriptedProvider {
    /// Creates a scripted provider with default id `"provider.scripted"` and model `"scripted-model"`.
    #[must_use]
    pub fn new(turns: impl IntoIterator<Item = ScriptedTurn>) -> Self {
        Self::with_id_and_model("provider.scripted", "scripted-model", turns)
    }

    /// Creates a scripted provider with custom `id` and `default_model`.
    #[must_use]
    pub fn with_id_and_model(
        id: impl Into<String>,
        default_model: impl Into<String>,
        turns: impl IntoIterator<Item = ScriptedTurn>,
    ) -> Self {
        Self {
            id: id.into(),
            default_model: default_model.into(),
            turns: Arc::new(Mutex::new(turns.into_iter().collect())),
            recorded: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Appends another scripted turn to the replay queue.
    pub fn push_turn(&self, turn: ScriptedTurn) {
        self.turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(turn);
    }

    /// Returns a snapshot of all [`ChatRequest`]s received so far in arrival order.
    #[must_use]
    pub fn recorded_requests(&self) -> Vec<ChatRequest> {
        self.recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Returns the number of requests received so far.
    #[must_use]
    pub fn request_count(&self) -> usize {
        self.recorded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Returns the number of unconsumed scripted turns remaining.
    #[must_use]
    pub fn remaining_turns(&self) -> usize {
        self.turns
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

impl ModelProvider for ScriptedProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn default_model(&self) -> &str {
        &self.default_model
    }

    fn stream_chat(
        &self,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ModelEventStream, ProtocolError>> {
        Box::pin(async move {
            self.recorded
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(request);

            let next = self
                .turns
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front();

            let Some(turn) = next else {
                return Err(ProtocolError::Model {
                    message: "scripted provider exhausted all queued turns".into(),
                    retryable: false,
                });
            };

            match turn {
                ScriptedTurn::Error(err) => Err(err),
                ScriptedTurn::BlockUntilCancelled => {
                    cancel.cancelled().await;
                    Err(ProtocolError::Cancelled)
                }
                ScriptedTurn::Text {
                    content,
                    usage,
                    finish_reason,
                } => {
                    let mut items = Vec::with_capacity(3);
                    if !content.is_empty() {
                        items.push(Ok(ModelDelta::ContentText { text: content }));
                    }
                    items.push(Ok(ModelDelta::Usage(usage)));
                    items.push(Ok(ModelDelta::Finish {
                        reason: finish_reason,
                    }));
                    let stream: ModelEventStream = Box::pin(tokio_stream::iter(items));
                    Ok(stream)
                }
                ScriptedTurn::ToolCalls {
                    content,
                    calls,
                    usage,
                } => {
                    let mut items = Vec::with_capacity(calls.len() * 2 + 3);
                    if !content.is_empty() {
                        items.push(Ok(ModelDelta::ContentText { text: content }));
                    }
                    for call in calls {
                        items.push(Ok(ModelDelta::ToolCallStart {
                            id: call.id.clone(),
                            name: call.name,
                        }));
                        items.push(Ok(ModelDelta::ToolCallArgsDelta {
                            id: call.id,
                            delta: call.arguments.to_string(),
                        }));
                    }
                    items.push(Ok(ModelDelta::Usage(usage)));
                    items.push(Ok(ModelDelta::Finish {
                        reason: FinishReason::ToolCalls,
                    }));
                    let stream: ModelEventStream = Box::pin(tokio_stream::iter(items));
                    Ok(stream)
                }
                ScriptedTurn::Deltas(items) => {
                    let stream: ModelEventStream = Box::pin(tokio_stream::iter(items));
                    Ok(stream)
                }
            }
        })
    }
}
