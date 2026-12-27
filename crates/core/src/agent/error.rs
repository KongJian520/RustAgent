//! Errors produced by agent execution strategies.

use thiserror::Error;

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
    /// The turn was cancelled.
    #[error("agent execution cancelled")]
    Cancelled,
    /// The turn exceeded its execution deadline.
    #[error("agent execution deadline exceeded")]
    DeadlineExceeded,
}
