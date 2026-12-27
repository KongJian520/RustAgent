//! Turn outcome types shared by agent executors.

use crate::model::TokenUsage;

/// Summary produced by a completed or step-limited turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnSummary {
    /// Last non-empty assistant text observed in the loop.
    pub final_text: String,
    /// Number of model calls made.
    pub steps_executed: usize,
    /// Accumulated token usage.
    pub usage: TokenUsage,
}

/// Result of running one turn through an agent executor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnOutcome {
    /// The executor completed normally.
    Completed(TurnSummary),
    /// The executor stopped because its step limit was reached.
    MaxStepsReached {
        /// Best-effort summary of the partial turn.
        partial: TurnSummary,
    },
}
