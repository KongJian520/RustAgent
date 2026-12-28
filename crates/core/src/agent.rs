//! Agent execution abstractions and the built-in `ReAct` executor.

mod context;
mod error;
mod event;
mod executor;
mod executors;
mod input;
mod outcome;
mod scope;

use std::sync::Arc;

pub use context::AgentContext;
pub use error::AgentError;
pub use event::{AgentEvent, AgentEventSender};
pub use executor::AgentExecutor;
pub use executors::{DEFAULT_MAX_STEPS, ReActExecutor};
pub use input::AgentInput;
pub use outcome::{TurnOutcome, TurnSummary};
pub use scope::TurnScope;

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
}
