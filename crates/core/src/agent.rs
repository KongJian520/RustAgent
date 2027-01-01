//! Agent execution abstractions and the built-in `ReAct` executor.

mod context;
mod context_budget;
mod error;
mod event;
mod executor;
mod executors;
mod input;
mod outcome;
mod scope;
pub mod subagent;
pub mod todo;

use std::num::NonZeroUsize;
use std::sync::Arc;

use crate::model::ModelOptions;
use crate::tools::ToolSpec;

pub use context::AgentContext;
pub use context_budget::{
    BudgetExceededScope, ContextBudget, DEFAULT_MAX_OUTPUT_RESERVE, DEFAULT_TRIM_TARGET_PERCENT,
    MIN_SAFETY_MARGIN_TOKENS, SequenceViolation, TokenCalibrator, TrimOutcome,
    compute_usable_input_budget, estimate_content_part_tokens, estimate_message_tokens,
    estimate_text_tokens, estimate_tool_spec_tokens, is_tool_result_message, is_user_turn_start,
    prepare_model_request, trim_messages_for_budget, validate_sequence,
};
pub use error::AgentError;
pub use event::{AgentEvent, AgentEventSender};
pub use executor::AgentExecutor;
pub use executors::{DEFAULT_MAX_STEPS, ReActExecutor};
pub use input::AgentInput;
pub use outcome::{TurnOutcome, TurnSummary};
pub use scope::TurnScope;
pub use subagent::{
    DEFAULT_SUBAGENT_CONCURRENCY, DEFAULT_SUBAGENT_MAX_STEPS, DEFAULT_SUBAGENT_TIMEOUT_SECS,
    SUBAGENT_SYSTEM_PROMPT_GUIDANCE, SubagentMode, SubagentRequest, SubagentResult, SubagentStatus,
    format_subagent_envelope, is_subagent_read_only_tool,
};
pub use todo::{
    InternalPrompt, RunExitReason, TODO_SYSTEM_PROMPT_GUIDANCE, TodoApplyOutcome, TodoConfig,
    TodoCounts, TodoExecutionPolicy, TodoItem, TodoList, TodoRuntimeState, TodoStatus,
    TodoValidationError, classify_exit, format_bounded_window,
};

/// A configured agent that delegates execution to a strategy.
#[derive(Clone)]
pub struct Agent {
    context: Arc<AgentContext>,
    executor: Arc<dyn AgentExecutor>,
}

impl Agent {
    /// Creates an agent from shared execution resources and an executor strategy.
    #[must_use]
    pub fn new(context: Arc<AgentContext>, executor: Arc<dyn AgentExecutor>) -> Self {
        Self { context, executor }
    }

    /// Runs one turn through the configured executor.
    ///
    /// # Errors
    ///
    /// Returns [`AgentError`] when the executor fails, is cancelled, or exceeds
    /// its execution deadline.
    pub async fn run(
        &self,
        scope: TurnScope,
        input: AgentInput,
    ) -> Result<TurnOutcome, AgentError> {
        self.executor
            .execute(Arc::clone(&self.context), scope, input)
            .await
    }

    /// Returns the model-facing specifications for this agent's tools.
    #[must_use]
    pub fn tool_specs(&self) -> Vec<ToolSpec> {
        self.context.tools.specs()
    }

    /// Returns the model request options configured for this agent.
    #[must_use]
    pub fn model_options(&self) -> &ModelOptions {
        &self.context.model_options
    }

    /// Returns a clone of this agent whose shared context uses `system_prompt`.
    ///
    /// The tools, model, model options, and executor are shared with the
    /// original agent; only the system prompt differs.
    #[must_use]
    pub fn with_system_prompt(&self, system_prompt: Option<Arc<str>>) -> Self {
        let mut context = (*self.context).clone();
        context.system_prompt = system_prompt;
        Self {
            context: Arc::new(context),
            executor: Arc::clone(&self.executor),
        }
    }

    /// Returns a clone of this agent whose tool registry includes `extra` tools.
    #[must_use]
    pub fn with_extra_tools(&self, extra: &[Arc<dyn crate::tools::Tool>]) -> Self {
        if extra.is_empty() {
            return self.clone();
        }
        let mut tools = (*self.context.tools).clone();
        for tool in extra {
            tools.register(Arc::clone(tool));
        }
        let mut context = (*self.context).clone();
        context.tools = Arc::new(tools);
        Self {
            context: Arc::new(context),
            executor: Arc::clone(&self.executor),
        }
    }

    /// Returns a clone of this agent containing only tools matching `predicate`.
    #[must_use]
    pub fn with_filtered_tools(&self, predicate: impl Fn(&str) -> bool) -> Self {
        let mut tools = (*self.context.tools).clone();
        tools.retain(predicate);
        let mut context = (*self.context).clone();
        context.tools = Arc::new(tools);
        Self {
            context: Arc::new(context),
            executor: Arc::clone(&self.executor),
        }
    }

    /// Returns a clone of this agent using a fresh [`ReActExecutor`] capped at
    /// `max_steps`.
    #[must_use]
    pub fn with_max_steps(&self, max_steps: NonZeroUsize) -> Self {
        Self {
            context: Arc::clone(&self.context),
            executor: Arc::new(ReActExecutor::new(max_steps)),
        }
    }

    /// Returns the system prompt configured for this agent, if any.
    #[must_use]
    pub fn system_prompt(&self) -> Option<&str> {
        self.context.system_prompt.as_deref()
    }
}
