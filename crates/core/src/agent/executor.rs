//! The object-safe agent execution strategy trait.

use std::sync::Arc;

use futures::future::BoxFuture;

use crate::agent::{AgentContext, AgentError, AgentInput, TurnOutcome, TurnScope};

/// A replaceable execution strategy for one agent turn.
pub trait AgentExecutor: Send + Sync + 'static {
    /// Executes one turn using shared resources, runtime controls, and input.
    fn execute(
        &self,
        context: Arc<AgentContext>,
        scope: TurnScope,
        input: AgentInput,
    ) -> BoxFuture<'_, Result<TurnOutcome, AgentError>>;
}
