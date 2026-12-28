//! Per-turn business input.

use crate::agent::{AgentEventSender, ContextBudget};
use crate::model::{Message, ModelRef};

/// Input passed to an agent executor for one turn.
#[derive(Debug, Clone)]
pub struct AgentInput {
    /// Conversation messages to execute against.
    pub messages: Vec<Message>,
    /// Model selected for this turn.
    pub model: ModelRef,
    /// Optional model context window budget for pre-send history trimming.
    pub context_budget: Option<ContextBudget>,
    /// Optional execution event channel for live streaming and projection.
    pub events: Option<AgentEventSender>,
}

impl AgentInput {
    /// Creates an input from an existing message history.
    #[must_use]
    pub const fn new(messages: Vec<Message>, model: ModelRef) -> Self {
        Self {
            messages,
            model,
            context_budget: None,
            events: None,
        }
    }

    /// Creates an input containing a single user message.
    #[must_use]
    pub fn user(content: impl Into<String>, model: ModelRef) -> Self {
        Self {
            messages: vec![Message::user(content)],
            model,
            context_budget: None,
            events: None,
        }
    }

    /// Attaches a context budget to this input.
    #[must_use]
    pub const fn with_context_budget(mut self, budget: ContextBudget) -> Self {
        self.context_budget = Some(budget);
        self
    }

    /// Attaches an execution event sender to this input.
    #[must_use]
    pub fn with_events(mut self, events: AgentEventSender) -> Self {
        self.events = Some(events);
        self
    }
}
