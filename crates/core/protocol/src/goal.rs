//! Goal tracking and bounded continuation contracts for runner and orchestrator plugins.
//!
//! Concrete goal policies live in `harness-goal`; runners and orchestrators interact
//! exclusively through [`GoalMonitor`] resolved from `Scope`.

use std::sync::Arc;

use harness_kernel::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::error::ProtocolError;
use crate::id::{SessionId, TurnId};
use crate::tool::{ToolProgressKind, ToolProgressSignal};

/// Decision returned by a [`GoalMonitor`] when the model produces a response without tool calls.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GoalContinuationDecision {
    /// Allow the turn to complete normally.
    Stop,
    /// Inject a system/user continuation reminder and continue executing steps.
    Continue {
        /// Structured reminder injected into the conversation history.
        reminder: String,
    },
    /// Pause execution on an external wait condition.
    Wait {
        /// Human-readable wait reason.
        reason: String,
    },
}

/// Abstract goal-tracking service injected into `Scope` under [`crate::capability::GOAL_MONITOR`].
pub trait GoalMonitor: std::fmt::Debug + Send + Sync + 'static {
    /// Renders the current goal and progress state for `ContextSectionKind::DynamicState`.
    fn render_dynamic_state(&self) -> String;

    /// Records a single domain progress observation (used by orchestrators and external guards).
    fn record_progress_event(&self, kind: ToolProgressKind, evidence: String);

    /// Records tool-emitted progress signals after a runner tool step completes.
    fn record_tool_step(
        &self,
        signals: &[ToolProgressSignal],
        session_id: SessionId,
        turn_id: Option<TurnId>,
    );

    /// Evaluates whether a no-tool assistant response satisfies the goal or should continue.
    fn evaluate_completion<'a>(
        &'a self,
        session_id: SessionId,
        turn_id: TurnId,
        assistant_text: &'a str,
    ) -> BoxFuture<'a, Result<GoalContinuationDecision, ProtocolError>>;

    /// Forks a fresh, isolated monitor sharing the same goal specification and policy
    /// (used when orchestrators isolate concurrent sessions on a shared kernel).
    fn fork_isolated(&self) -> Arc<dyn GoalMonitor>;

    /// Returns consecutive turns without confirmed forward progress.
    fn consecutive_no_progress_turns(&self) -> u32 {
        0
    }
}
