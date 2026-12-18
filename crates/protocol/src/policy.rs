//! Pluggable policy gate, approval memory, custom policy hooks, and suspend/resume decisions.

use harness_kernel::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::error::ProtocolError;
use crate::id::{AgentId, ApprovalId, SessionId};
use crate::tool::ToolInvocation;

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

/// Retention scope chosen by a reviewer when approving or denying an operation.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalScope {
    /// Apply only to this single invocation.
    Once,
    /// Remember for the remainder of the current turn.
    Turn,
    /// Remember for the active session (persisted in SQLite).
    Session,
    /// Persist across sessions for this workspace.
    Workspace,
}

/// Human or automated decision resolving a suspended [`ApprovalRequest`].
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ApprovalDecision {
    /// Allow the pending invocation, optionally persisting the decision at `scope`.
    Allow {
        /// Retention scope for this approval.
        scope: ApprovalScope,
        /// Optional pattern key saved into approval memory.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pattern: Option<String>,
    },
    /// Deny the pending invocation with optional guidance fed back to the agent.
    Deny {
        /// Explanation or alternative instruction from the user.
        reason: String,
        /// Retention scope for this denial.
        scope: ApprovalScope,
    },
}

/// Pending approval item surfaced to Web UI or external clients.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    /// Unique approval identifier used to resolve the pending gate.
    pub approval_id: ApprovalId,
    /// Session owning this request.
    pub session_id: SessionId,
    /// Agent requesting the operation.
    pub agent_id: AgentId,
    /// Target tool name.
    pub tool: String,
    /// Tool invocation arguments JSON.
    pub arguments: serde_json::Value,
    /// Human-readable reason or suggested rule pattern.
    pub hint: String,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_ms: i64,
}

/// Persisted approval memory record stored in SQLite or workspace config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalMemoryEntry {
    /// Retention scope (`Session` or `Workspace`).
    pub scope: ApprovalScope,
    /// Associated session identifier when `scope == ApprovalScope::Session`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Tool name this rule applies to.
    pub tool: String,
    /// Matcher pattern (e.g. command prefix or path glob).
    pub pattern: String,
    /// Stored verdict (`Allow` or `Deny`).
    pub verdict: PolicyVerdict,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_ms: i64,
}

/// Additional context evaluated by [`PolicyHook`] implementations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyContext {
    /// Logical role of the invoking agent (e.g. `"coordinator"`, `"researcher"`).
    pub agent_role: String,
    /// Tool invocation being evaluated.
    pub invocation: ToolInvocation,
}

/// Extension hook allowing any plugin to participate in policy decisions.
///
/// Multiple hooks are combined with deny-overrides semantics:
/// any `Deny` wins over `Ask`, which wins over `Allow`.
pub trait PolicyHook: Send + Sync + 'static {
    /// Stable hook name for audit logging.
    fn name(&self) -> &str;

    /// Evaluates `ctx` and returns an optional verdict (`None` abstains).
    fn evaluate<'a>(
        &'a self,
        ctx: &'a PolicyContext,
    ) -> BoxFuture<'a, Result<Option<PolicyVerdict>, ProtocolError>>;
}

/// Service interface exposed by `harness-policy` for inspection and resolving pending approvals.
pub trait PolicyGate: Send + Sync + 'static {
    /// Lists all currently suspended approval requests awaiting human resolution.
    fn pending_approvals(&self) -> Vec<ApprovalRequest>;

    /// Resolves a suspended approval request, resuming or rejecting the waiting coroutine.
    fn resolve_approval(
        &self,
        approval_id: ApprovalId,
        decision: ApprovalDecision,
    ) -> BoxFuture<'_, Result<(), ProtocolError>>;
}
