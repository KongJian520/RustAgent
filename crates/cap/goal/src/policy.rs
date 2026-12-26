//! Continuation decisions and bounded continuation policy.

use serde::{Deserialize, Serialize};

use crate::model::{GoalSpec, ProgressSnapshot, VerificationOutcome};

/// Action chosen by [`ContinuationPolicy`] before a turn ends without tool calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ContinuationDecision {
    /// Stop the current turn normally.
    Stop,
    /// Continue the loop by injecting a `MessageOrigin::Continuation` reminder.
    Continue {
        /// Reminder text projected on the wire as `[continuation]`.
        reminder: String,
    },
    /// Yield cleanly while waiting on an external condition without counting as stalled.
    Wait {
        /// Human-readable wait reason.
        reason: String,
    },
}

/// Policy deciding whether a runner should stop, continue, or wait at turn completion.
pub trait ContinuationPolicy: Send + Sync + 'static {
    /// Computes the next decision from current goal state and optional verification outcome.
    fn decide(
        &self,
        goal: &GoalSpec,
        snapshot: &ProgressSnapshot,
        verification: Option<&VerificationOutcome>,
    ) -> ContinuationDecision;
}

/// Default bounded continuation policy enforcing hard stop limits.
///
/// Disabled (`enabled = false`) by default for backward compatibility.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundedContinuationPolicy {
    /// Explicit opt-in switch; when `false`, always returns [`ContinuationDecision::Stop`].
    #[serde(default)]
    pub enabled: bool,
    /// Hard cap on consecutive automatic continuations that emit zero tool calls (default `2`).
    #[serde(default = "default_max_no_tool_continuations")]
    pub max_no_tool_continuations: u32,
    /// Consecutive no-progress turns before stopping or forcing a pivot (default `3`).
    #[serde(default = "default_stall_threshold")]
    pub stall_threshold: u32,
}

const fn default_max_no_tool_continuations() -> u32 {
    2
}

const fn default_stall_threshold() -> u32 {
    3
}

impl Default for BoundedContinuationPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            max_no_tool_continuations: default_max_no_tool_continuations(),
            stall_threshold: default_stall_threshold(),
        }
    }
}

impl BoundedContinuationPolicy {
    /// Creates an enabled bounded continuation policy with explicit limits.
    #[must_use]
    pub const fn enabled(max_no_tool_continuations: u32, stall_threshold: u32) -> Self {
        Self {
            enabled: true,
            max_no_tool_continuations,
            stall_threshold,
        }
    }
}

impl ContinuationPolicy for BoundedContinuationPolicy {
    fn decide(
        &self,
        goal: &GoalSpec,
        snapshot: &ProgressSnapshot,
        verification: Option<&VerificationOutcome>,
    ) -> ContinuationDecision {
        if !self.enabled {
            return ContinuationDecision::Stop;
        }
        if let Some(reason) = &snapshot.waiting_reason {
            return ContinuationDecision::Wait {
                reason: reason.clone(),
            };
        }
        if snapshot.consecutive_no_tool_continuations >= self.max_no_tool_continuations.max(1) {
            return ContinuationDecision::Stop;
        }
        if let Some(outcome) = verification {
            if outcome.accepted && snapshot.all_required_met(goal) {
                return ContinuationDecision::Stop;
            }
            if snapshot.consecutive_no_progress_turns >= self.stall_threshold.max(1) {
                return ContinuationDecision::Stop;
            }
            return ContinuationDecision::Continue {
                reminder: format!(
                    "Verification did not pass ({}). Address the unmet acceptance criteria with concrete tool verification before finishing.",
                    outcome.summary
                ),
            };
        }
        if snapshot.all_required_met(goal) {
            return ContinuationDecision::Stop;
        }
        if snapshot.consecutive_no_progress_turns >= self.stall_threshold.max(1) {
            return ContinuationDecision::Stop;
        }
        let pivot_note = if snapshot.consecutive_no_progress_turns + 1 >= self.stall_threshold {
            " Previous attempts did not advance the goal; pivot to a different approach."
        } else {
            ""
        };
        ContinuationDecision::Continue {
            reminder: format!(
                "Required acceptance criteria for goal `{}` are still unmet.{pivot_note} Continue executing and verify remaining criteria.",
                goal.id
            ),
        }
    }
}
