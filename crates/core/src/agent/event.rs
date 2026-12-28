//! Execution events emitted by agent executors.

use tokio::sync::mpsc;

use crate::agent::AgentError;
use crate::model::{Message, ModelRef, TokenUsage, ToolCall};

/// Execution-level events emitted during one agent turn.
///
/// These events are intentionally independent of sessions, persistence, and
/// transport protocols. Higher layers translate them into durable session
/// events and ephemeral live stream deltas.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    /// Incremental assistant text produced during a step.
    TextDelta {
        /// 1-based step index.
        step: usize,
        /// Text delta chunk.
        delta: String,
    },
    /// Incremental reasoning text produced during a step.
    ReasoningDelta {
        /// 1-based step index.
        step: usize,
        /// Reasoning delta chunk.
        delta: String,
    },
    /// Incremental tool-call data produced during a step.
    ///
    /// The call is the provider's current snapshot for that call identifier
    /// and may still be partial while arguments are streaming.
    ToolCallDelta {
        /// 1-based step index.
        step: usize,
        /// Tool call snapshot as reported by the provider.
        call: ToolCall,
    },
    /// A tool call is about to execute.
    ToolCallStarted {
        /// 1-based step index.
        step: usize,
        /// Tool call descriptor.
        call: ToolCall,
    },
    /// A tool call finished executing.
    ToolCallFinished {
        /// 1-based step index.
        step: usize,
        /// Tool call identifier.
        call_id: String,
        /// Tool output text.
        content: String,
        /// Whether the tool reported an error.
        is_error: bool,
    },
    /// A finalized message (assistant or tool result) was produced.
    ///
    /// Callers must persist this before treating the turn as committed.
    MessageProduced {
        /// Finalized message.
        message: Message,
    },
    /// Token usage was observed for a completed model call.
    ModelUsageRecorded {
        /// 1-based step index.
        step: usize,
        /// Provider and model identity that produced the usage.
        model: ModelRef,
        /// Single-call token usage reported by the provider.
        usage: TokenUsage,
    },
}

/// Thin sender wrapper over `mpsc::Sender<AgentEvent>`.
#[derive(Debug, Clone)]
pub struct AgentEventSender {
    tx: mpsc::Sender<AgentEvent>,
}

impl AgentEventSender {
    /// Wraps an `mpsc::Sender<AgentEvent>`.
    #[must_use]
    pub const fn new(tx: mpsc::Sender<AgentEvent>) -> Self {
        Self { tx }
    }

    /// Sends one event, failing with [`AgentError::Cancelled`] if the receiver
    /// has been closed.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError::Cancelled`] when the consumer dropped the channel.
    pub async fn send(&self, event: AgentEvent) -> Result<(), AgentError> {
        self.tx.send(event).await.map_err(|_| AgentError::Cancelled)
    }
}
