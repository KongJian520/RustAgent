//! Blackboard domain data types: facts, intents, hints, completions, and task kinds.

use serde::{Deserialize, Serialize};

/// Lifecycle of a [`Fact`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactStatus {
    /// Active confirmed finding.
    #[default]
    Active,
    /// Retracted or disproven finding kept for auditability and to prevent re-exploration.
    Retired,
}

/// A confirmed, objective finding written to the board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    /// Short identifier such as `f1`.
    pub id: String,
    /// What was confirmed.
    pub description: String,
    /// Supporting evidence (commands, URLs, output references) kept out of the description.
    #[serde(default)]
    pub evidence: Vec<String>,
    /// Identifier of the intent that produced this fact, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_intent: Option<String>,
    /// Facts this one was derived from.
    #[serde(default)]
    pub from_facts: Vec<String>,
    /// Creator label (worker name or `origin`).
    pub creator: String,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_ms: i64,
    /// Current validity state (defaults to [`FactStatus::Active`] for legacy snapshots).
    #[serde(default)]
    pub status: FactStatus,
    /// Reason this fact was retired, if retracted or disproven.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_reason: Option<String>,
    /// Fact identifier that superseded this one, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    /// Optional lightweight semantic tags (e.g. `cred`, `asset`, `vuln`, `flag`, `hint`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

impl Fact {
    pub(super) fn numeric_id(&self) -> u64 {
        self.id
            .strip_prefix('f')
            .and_then(|rest| rest.parse::<u64>().ok())
            .unwrap_or(0)
    }

    pub(super) fn priority_tier(&self) -> u8 {
        if self.status != FactStatus::Active {
            return 0;
        }
        if self
            .tags
            .iter()
            .any(|tag| matches!(tag.as_str(), "hint" | "clue"))
        {
            return 3;
        }
        if self.creator == "system"
            || self
                .tags
                .iter()
                .any(|tag| matches!(tag.as_str(), "priority" | "critical" | "milestone"))
        {
            return 2;
        }
        1
    }
}

/// Declared exploration direction, not yet a confirmed result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intent {
    /// Short identifier such as `i1`.
    pub id: String,
    /// Facts this direction starts from.
    pub from: Vec<String>,
    /// Description of the exploration direction.
    pub description: String,
    /// Creator label.
    pub creator: String,
    /// Current lifecycle state.
    pub status: IntentStatus,
    /// Worker currently holding the lease.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_ms: i64,
    /// Timestamp when the intent was claimed, if ever.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_at_ms: Option<i64>,
    /// Lease expiry timestamp in Unix epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expires_at_ms: Option<i64>,
    /// Timestamp when the intent concluded or was abandoned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concluded_at_ms: Option<i64>,
    /// Fact produced by this intent, if concluded successfully.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion_fact: Option<String>,
    /// Free-form note (e.g. abandonment reason).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion_note: Option<String>,
    /// Optional execution lane (WP2 plan metadata; defaults to `None` for legacy boards).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    /// Optional upstream intent/plan dependencies that must finish before claiming.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
    /// Optional active wait condition description (not a blocked status).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    /// Optional linked generic `PlanItemId` string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_item_id: Option<String>,
}

/// Optional plan scheduling metadata attached when an intent is created.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntentPlanSpec {
    /// Execution lane; intents without a lane are not subject to per-lane WIP limits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    /// Intent ids or plan item ids that must be concluded before this intent is claimable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
    /// Opaque active wait condition. The intent is not claimable while this is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    /// Optional linked generic plan item identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_item_id: Option<String>,
}

/// Lifecycle of an [`Intent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentStatus {
    /// Declared and waiting for a worker.
    Open,
    /// Leased by a worker.
    Claimed,
    /// Finished and produced a fact.
    Concluded,
    /// Given up without a fact.
    Abandoned,
}

/// Human or operator guidance injected into the graph at any time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hint {
    /// Short identifier such as `h1`.
    pub id: String,
    /// Guidance text.
    pub content: String,
    /// Who or what supplied the hint.
    pub creator: String,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_ms: i64,
}

/// Recorded proof that the goal was reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completion {
    /// Facts that together satisfy the goal.
    pub from: Vec<String>,
    /// Why those facts satisfy the goal.
    pub description: String,
    /// Who declared completion.
    pub by: String,
    /// Completion timestamp in Unix epoch milliseconds.
    pub completed_at_ms: i64,
}

/// Kind of task the dispatcher asks a worker to perform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    /// Initial direct attempt at solving the problem.
    Bootstrap,
    /// Read the whole graph and decide what to explore next.
    Reason,
    /// Execute one claimed intent and report findings.
    Explore,
}

impl std::fmt::Display for TaskKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Bootstrap => "bootstrap",
            Self::Reason => "reason",
            Self::Explore => "explore",
        })
    }
}
