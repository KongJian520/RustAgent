//! Errors produced by agent execution strategies.

use thiserror::Error;

use crate::agent::BudgetExceededScope;
use crate::model::ModelError;

/// Errors that prevent an agent executor from completing a turn normally.
#[derive(Debug, Error)]
pub enum AgentError {
    /// The model backend failed.
    #[error(transparent)]
    Model(#[from] ModelError),
    /// The model requested a tool that is not registered.
    #[error("model requested unknown tool `{name}`")]
    UnknownTool {
        /// Name requested by the model.
        name: String,
    },
    /// The model stream violated the expected completion contract.
    #[error("invalid model stream: {0}")]
    InvalidStream(String),
    /// The model response ended without a completable finish reason.
    #[error("model response did not complete: {0}")]
    IncompleteResponse(String),
    /// The request could not fit inside the model's context budget.
    #[error(
        "context budget exceeded in {scope} (estimated {estimated_tokens} tokens, budget {budget_tokens}, dropped {dropped_turns} older turns)"
    )]
    ContextBudgetExceeded {
        /// Whether fixed overhead or the protected current turn exceeded budget.
        scope: BudgetExceededScope,
        /// Calibrated estimated input tokens.
        estimated_tokens: u64,
        /// Available usable input token budget.
        budget_tokens: u64,
        /// Number of older turns dropped before failing.
        dropped_turns: usize,
    },
    /// The conversation message sequence violated structural protocol invariants.
    #[error("invalid message sequence: {0}")]
    InvalidMessageSequence(String),
    /// The turn was cancelled.
    #[error("agent execution cancelled")]
    Cancelled,
    /// The turn exceeded its execution deadline.
    #[error("agent execution deadline exceeded")]
    DeadlineExceeded,
}
