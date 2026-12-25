//! Core goal domain types, progress snapshots, and verifier trait.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use harness_kernel::BoxFuture;
use harness_protocol::{GoalId, ProtocolError, ToolProgressKind};
use serde::{Deserialize, Serialize};

/// Whether an acceptance criterion is mandatory for goal completion.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationLevel {
    /// Must be satisfied (or explicitly waived by policy/caller) before completion.
    #[default]
    Required,
    /// Advisory criterion; does not block completion.
    Optional,
}

/// One measurable acceptance criterion belonging to a [`GoalSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptanceCriterion {
    /// Stable criterion identifier within the goal.
    pub id: String,
    /// Human-readable description of what must hold.
    pub description: String,
    /// Whether this criterion is required or optional.
    #[serde(default)]
    pub verification: VerificationLevel,
}

/// Top-level goal specification tracked by [`GoalTracker`](crate::GoalTracker).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalSpec {
    /// Unique goal identifier.
    pub id: GoalId,
    /// Clear statement of the desired outcome.
    pub statement: String,
    /// Acceptance criteria governing completion.
    #[serde(default)]
    pub acceptance: Vec<AcceptanceCriterion>,
}

/// Current verification status of a single [`AcceptanceCriterion`].
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AcceptanceStatus {
    /// No verified observation yet.
    #[default]
    Unknown,
    /// Work is underway but not yet satisfied.
    InProgress,
    /// Verified as satisfied with supporting evidence.
    Satisfied {
        /// Compact evidence reference or verification note.
        evidence: String,
    },
    /// Verification explicitly failed.
    Failed {
        /// Failure diagnostic.
        reason: String,
    },
    /// Explicitly waived by caller or policy (never model-authored).
    Waived {
        /// Policy or operator waiver reason.
        reason: String,
    },
}

impl AcceptanceStatus {
    /// Returns `true` when this criterion is satisfied or explicitly waived.
    #[must_use]
    pub const fn is_met(&self) -> bool {
        matches!(self, Self::Satisfied { .. } | Self::Waived { .. })
    }
}

/// Kind of domain progress observation.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProgressKind {
    /// Verified or observed forward progress toward the goal.
    Advanced,
    /// Action ran without advancing the goal.
    Stalled,
    /// Progress is paused on an external wait condition.
    Waiting,
}

impl From<ToolProgressKind> for ProgressKind {
    fn from(value: ToolProgressKind) -> Self {
        match value {
            ToolProgressKind::Advanced => Self::Advanced,
            ToolProgressKind::Waiting => Self::Waiting,
            _ => Self::Stalled,
        }
    }
}

/// Structured progress event feeding [`GoalTracker`](crate::GoalTracker).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressUpdate {
    /// Target goal identifier.
    pub goal_id: GoalId,
    /// Optional target acceptance criterion identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub criterion_id: Option<String>,
    /// Observed progress kind.
    pub kind: ProgressKind,
    /// Compact evidence or wait reason.
    pub evidence: String,
}

/// Point-in-time snapshot of goal progress rendered into `ContextSectionKind::DynamicState`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressSnapshot {
    /// Tracked goal identifier.
    pub goal_id: GoalId,
    /// Per-criterion acceptance status map.
    pub criteria: BTreeMap<String, AcceptanceStatus>,
    /// Timestamp (Unix ms) of the most recent confirmed `Advanced` observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_advanced_at_ms: Option<i64>,
    /// Consecutive turns where tools ran (or model responded) without confirmed `Advanced`.
    #[serde(default)]
    pub consecutive_no_progress_turns: u32,
    /// Consecutive automatic continuations where the model emitted zero tool calls.
    #[serde(default)]
    pub consecutive_no_tool_continuations: u32,
    /// Active external wait reason, if currently waiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_reason: Option<String>,
    /// Whether an external [`GoalVerifier`] confirmed completion.
    #[serde(default)]
    pub externally_verified: bool,
    /// `true` when completed without an external verifier (explicitly self-reported).
    #[serde(default)]
    pub self_reported_unverified: bool,
}

impl ProgressSnapshot {
    /// Returns `true` when every `Required` criterion in `goal` is satisfied or waived.
    #[must_use]
    pub fn all_required_met(&self, goal: &GoalSpec) -> bool {
        goal.acceptance
            .iter()
            .filter(|c| c.verification == VerificationLevel::Required)
            .all(|c| {
                self.criteria
                    .get(&c.id)
                    .is_some_and(AcceptanceStatus::is_met)
            })
    }

    /// Renders a compact, deterministic summary suitable for `ContextSectionKind::DynamicState`.
    #[must_use]
    pub fn render_dynamic_state(&self, goal: &GoalSpec) -> String {
        let mut out = format!("Goal [{}]: {}\n", goal.id, goal.statement);
        if !goal.acceptance.is_empty() {
            out.push_str("Acceptance criteria:\n");
            for criterion in &goal.acceptance {
                let status = self
                    .criteria
                    .get(&criterion.id)
                    .cloned()
                    .unwrap_or_default();
                let tag = match status {
                    AcceptanceStatus::Unknown => "unknown",
                    AcceptanceStatus::InProgress => "in_progress",
                    AcceptanceStatus::Satisfied { .. } => "satisfied",
                    AcceptanceStatus::Failed { .. } => "failed",
                    AcceptanceStatus::Waived { .. } => "waived",
                };
                let _ = writeln!(
                    out,
                    "- [{}] {}: {}",
                    tag, criterion.id, criterion.description
                );
            }
        }
        if let Some(wait) = &self.waiting_reason {
            let _ = writeln!(out, "Waiting on: {wait}");
        }
        let _ = write!(
            out,
            "Progress counters: no_progress_turns={}, no_tool_continuations={}, externally_verified={}",
            self.consecutive_no_progress_turns,
            self.consecutive_no_tool_continuations,
            self.externally_verified
        );
        out
    }
}

/// Result returned by an external [`GoalVerifier`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationOutcome {
    /// Whether the verifier accepts the goal as completed.
    pub accepted: bool,
    /// Criterion status updates established by the verifier.
    #[serde(default)]
    pub criterion_updates: Vec<(String, AcceptanceStatus)>,
    /// Concise diagnostic explaining acceptance or rejection.
    pub summary: String,
    /// Whether this verification observed forward state progress even if not yet complete.
    #[serde(default)]
    pub observed_progress: bool,
}

/// External verifier hook implemented by domain adapters (never model self-declaration).
pub trait GoalVerifier: Send + Sync + 'static {
    /// Verifies whether `goal` is satisfied given `snapshot` and the model's candidate reply.
    fn verify<'a>(
        &'a self,
        goal: &'a GoalSpec,
        snapshot: &'a ProgressSnapshot,
        candidate_response: &'a str,
    ) -> BoxFuture<'a, Result<VerificationOutcome, ProtocolError>>;
}
