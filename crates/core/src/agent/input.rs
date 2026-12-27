//! Per-turn business input.

use crate::model::{Message, ModelRef};

/// Input passed to an agent executor for one turn.
#[derive(Debug, Clone)]
pub struct AgentInput {
    /// Conversation messages to execute against.
    pub messages: Vec<Message>,
    /// Model selected for this turn.
    pub model: ModelRef,
}

impl AgentInput {
    /// Creates an input from an existing message history.
    #[must_use]
    pub const fn new(messages: Vec<Message>, model: ModelRef) -> Self {
        Self { messages, model }
    }

    /// Creates an input containing a single user message.
    #[must_use]
    pub fn user(content: impl Into<String>, model: ModelRef) -> Self {
        Self {
            messages: vec![Message::user(content)],
            model,
        }
    }
}
