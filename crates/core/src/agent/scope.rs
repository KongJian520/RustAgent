//! Per-turn runtime control.

use std::time::Instant;

use tokio_util::sync::CancellationToken;

use crate::agent::AgentError;

/// Runtime controls for one turn.
#[derive(Clone)]
pub struct TurnScope {
    /// Cooperative cancellation token.
    pub cancel: CancellationToken,
    /// Optional absolute deadline for the turn.
    pub deadline: Option<Instant>,
}

impl Default for TurnScope {
    fn default() -> Self {
        Self {
            cancel: CancellationToken::new(),
            deadline: None,
        }
    }
}

impl TurnScope {
    /// Resolves when this scope is cancelled or its deadline expires.
    pub async fn cancelled_or_expired(&self) -> AgentError {
        if let Some(deadline) = self.deadline {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => AgentError::Cancelled,
                () = tokio::time::sleep_until(deadline.into()) => AgentError::DeadlineExceeded,
            }
        } else {
            self.cancel.cancelled().await;
            AgentError::Cancelled
        }
    }
}
