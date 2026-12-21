//! Pluggable policy gate, approval memory, custom policy hooks, and suspend/resume decisions.

use serde::{Deserialize, Serialize};

/// Verdict produced by a rule, memory entry, or [`PolicyHook`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum PolicyVerdict {
    /// Permit the operation to proceed without prompting.
    Allow,
    /// Block the operation with an explanatory reason returned to the model.
    Deny {
        /// Human-readable denial explanation.
        reason: String,
    },
    /// Suspend execution and request interactive approval (e.g. via Web UI).
    Ask {
        /// Prompt hint or suggested rule summary for the reviewer.
        hint: String,
    },
}
