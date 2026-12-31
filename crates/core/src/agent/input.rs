//! Per-turn business input.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use crate::agent::{AgentEventSender, ContextBudget};
use crate::model::{Message, ModelRef, ReasoningEffort};
use crate::session::{SessionId, TurnId};
use crate::tool_policy::ToolAuthorizer;
use crate::tools::ToolContext;

/// Optional per-turn tool authorization and audit hook.
#[derive(Clone)]
pub struct ToolExecutionAuth {
    /// Owning session identifier.
    pub session_id: SessionId,
    /// Owning turn identifier.
    pub turn_id: TurnId,
    /// Authorization and audit broker.
    pub authorizer: Arc<dyn ToolAuthorizer>,
}

impl fmt::Debug for ToolExecutionAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolExecutionAuth")
            .field("session_id", &self.session_id)
            .field("turn_id", &self.turn_id)
            .finish_non_exhaustive()
    }
}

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
    /// Per-turn execution context passed to every tool call.
    pub tool_context: ToolContext,
    /// Optional authorization and audit hook applied around every tool call.
    pub tool_auth: Option<ToolExecutionAuth>,
    /// Optional per-turn reasoning effort override.
    pub reasoning_effort: Option<ReasoningEffort>,
}

impl AgentInput {
    /// Creates an input from an existing message history with the default
    /// workspace root `"."`.
    #[must_use]
    pub fn new(messages: Vec<Message>, model: ModelRef) -> Self {
        Self {
            messages,
            model,
            context_budget: None,
            events: None,
            tool_context: ToolContext::new("."),
            tool_auth: None,
            reasoning_effort: None,
        }
    }

    /// Creates an input containing a single user message with the default
    /// workspace root `"."`.
    #[must_use]
    pub fn user(content: impl Into<String>, model: ModelRef) -> Self {
        Self {
            messages: vec![Message::user(content)],
            model,
            context_budget: None,
            events: None,
            tool_context: ToolContext::new("."),
            tool_auth: None,
            reasoning_effort: None,
        }
    }

    /// Overrides the model's reasoning effort for this turn.
    #[must_use]
    pub const fn with_reasoning_effort(mut self, effort: ReasoningEffort) -> Self {
        self.reasoning_effort = Some(effort);
        self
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

    /// Attaches a per-turn tool execution context to this input.
    #[must_use]
    pub fn with_tool_context(mut self, tool_context: ToolContext) -> Self {
        self.tool_context = tool_context;
        self
    }

    /// Sets the workspace root used by file tools for this turn.
    #[must_use]
    pub fn with_workspace_root(mut self, workspace_root: impl Into<PathBuf>) -> Self {
        self.tool_context = ToolContext::new(workspace_root);
        self
    }

    /// Attaches a per-turn tool authorization and audit hook.
    #[must_use]
    pub fn with_tool_auth(
        mut self,
        session_id: SessionId,
        turn_id: TurnId,
        authorizer: Arc<dyn ToolAuthorizer>,
    ) -> Self {
        self.tool_auth = Some(ToolExecutionAuth {
            session_id,
            turn_id,
            authorizer,
        });
        self
    }
}
