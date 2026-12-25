//! Blackboard orchestration domain model: Facts, Intents, Hints, and completion state.
//!
//! The board is the single source of truth shared by dispatcher and workers. It is a pure
//! data structure; persistence and scheduling live in higher layers.

use std::cmp::Reverse;

use serde::{Deserialize, Serialize};

use harness_protocol::now_unix_ms;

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

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires fn(&T) -> bool"
)]
fn is_active_fact(status: &FactStatus) -> bool {
    *status == FactStatus::Active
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
    #[serde(default, skip_serializing_if = "is_active_fact")]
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

/// Complete blackboard state for one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Board {
    /// Project identifier.
    pub project_id: String,
    /// Starting point / known information.
    pub origin: String,
    /// Success condition.
    pub goal: String,
    /// Confirmed findings (initially contains only `f1` = origin).
    pub facts: Vec<Fact>,
    /// Declared exploration directions.
    pub intents: Vec<Intent>,
    /// Human or operator hints.
    pub hints: Vec<Hint>,
    /// Completion record once the goal is satisfied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<Completion>,
    /// Monotonic revision bumped on every mutation.
    pub revision: u64,
    next_fact: u64,
    next_intent: u64,
    next_hint: u64,
}

fn fact_numeric_id(id: &str) -> u64 {
    id.strip_prefix('f')
        .and_then(|rest| rest.parse::<u64>().ok())
        .unwrap_or(0)
}

fn fact_priority_tier(fact: &Fact) -> u8 {
    if fact.status != FactStatus::Active {
        return 0;
    }
    if fact
        .tags
        .iter()
        .any(|tag| matches!(tag.as_str(), "hint" | "clue"))
    {
        return 3;
    }
    if fact.creator == "system"
        || fact
            .tags
            .iter()
            .any(|tag| matches!(tag.as_str(), "cred" | "flag" | "vuln"))
    {
        return 2;
    }
    1
}

impl Board {
    /// Creates a board seeded with the origin fact `f1`.
    #[must_use]
    pub fn new(
        project_id: impl Into<String>,
        origin: impl Into<String>,
        goal: impl Into<String>,
    ) -> Self {
        let now = now_unix_ms();
        Self {
            project_id: project_id.into(),
            origin: origin.into(),
            goal: goal.into(),
            facts: vec![Fact {
                id: "f1".into(),
                description: "Origin: the starting point is given by the project origin and goal."
                    .into(),
                evidence: Vec::new(),
                from_intent: None,
                from_facts: Vec::new(),
                creator: "origin".into(),
                created_at_ms: now,
                status: FactStatus::Active,
                retired_reason: None,
                superseded_by: None,
                tags: Vec::new(),
            }],
            intents: Vec::new(),
            hints: Vec::new(),
            completion: None,
            revision: 1,
            next_fact: 2,
            next_intent: 1,
            next_hint: 1,
        }
    }

    fn touch(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }

    /// Returns the fact with `id`, if present.
    #[must_use]
    pub fn fact(&self, id: &str) -> Option<&Fact> {
        self.facts.iter().find(|fact| fact.id == id)
    }

    /// Returns active (non-retired) facts in creation order.
    #[must_use]
    pub fn active_facts(&self) -> Vec<&Fact> {
        self.facts
            .iter()
            .filter(|fact| fact.status == FactStatus::Active)
            .collect()
    }

    /// Returns retired/disproven facts in creation order.
    #[must_use]
    pub fn retired_facts(&self) -> Vec<&Fact> {
        self.facts
            .iter()
            .filter(|fact| fact.status == FactStatus::Retired)
            .collect()
    }

    /// Returns the intent with `id`, if present.
    #[must_use]
    pub fn intent(&self, id: &str) -> Option<&Intent> {
        self.intents.iter().find(|intent| intent.id == id)
    }

    /// Returns unclaimed intents in creation order.
    #[must_use]
    pub fn open_intents(&self) -> Vec<&Intent> {
        self.intents
            .iter()
            .filter(|intent| intent.status == IntentStatus::Open)
            .collect()
    }

    fn intent_priority_key(&self, index: usize, intent: &Intent) -> (u8, u64, Reverse<usize>) {
        let mut max_tier = 0u8;
        let mut max_fact_num = 0u64;
        for fact_id in &intent.from {
            if let Some(fact) = self.fact(fact_id) {
                let tier = fact_priority_tier(fact);
                max_tier = max_tier.max(tier);
                if fact.status == FactStatus::Active {
                    max_fact_num = max_fact_num.max(fact_numeric_id(&fact.id));
                }
            }
        }
        (max_tier, max_fact_num, Reverse(index))
    }

    /// Returns the highest-priority unclaimed intent, if any.
    ///
    /// Ordering prefers intents derived from active `hint`/`clue` facts (tier 3),
    /// then `system`-created or `cred`/`flag`/`vuln`-tagged facts (tier 2),
    /// then regular active facts (tier 1), and finally retired/missing facts (tier 0).
    /// Ties break by the newest referenced active fact id (`fN`), then earliest creation order.
    #[must_use]
    pub fn next_open_intent(&self) -> Option<&Intent> {
        self.intents
            .iter()
            .enumerate()
            .filter(|(_, intent)| intent.status == IntentStatus::Open)
            .max_by_key(|(index, intent)| self.intent_priority_key(*index, intent))
            .map(|(_, intent)| intent)
    }

    /// Returns whether a dependency refers to a concluded intent or linked plan item.
    #[must_use]
    pub fn dependency_concluded(&self, dependency: &str) -> bool {
        self.intents.iter().any(|intent| {
            (intent.id == dependency || intent.plan_item_id.as_deref() == Some(dependency))
                && intent.status == IntentStatus::Concluded
        })
    }

    /// Returns whether all dependencies of `after` have concluded successfully.
    #[must_use]
    pub fn dependencies_satisfied(&self, after: &[String]) -> bool {
        after
            .iter()
            .all(|dependency| self.dependency_concluded(dependency))
    }

    fn lane_wip_full(&self, lane: Option<&str>, max_per_lane: usize) -> bool {
        let Some(lane) = lane else {
            return false;
        };
        max_per_lane > 0
            && self
                .intents
                .iter()
                .filter(|intent| {
                    intent.status == IntentStatus::Claimed && intent.lane.as_deref() == Some(lane)
                })
                .count()
                >= max_per_lane
    }

    /// Returns whether an intent is currently claimable under dependency, wait, and lane limits.
    #[must_use]
    pub fn intent_claimable(&self, intent: &Intent, max_per_lane: usize) -> bool {
        intent.status == IntentStatus::Open
            && intent.waiting_on.is_none()
            && self.dependencies_satisfied(&intent.after)
            && !self.lane_wip_full(intent.lane.as_deref(), max_per_lane)
    }

    /// Returns the highest-priority open intent that is claimable right now.
    ///
    /// Intents with an unmet `after` dependency, an active `waiting_on` condition, or a
    /// saturated lane WIP count are skipped. `max_per_lane == 0` disables the lane limit.
    #[must_use]
    pub fn next_claimable_intent(&self, max_per_lane: usize) -> Option<&Intent> {
        self.intents
            .iter()
            .enumerate()
            .filter(|(_, intent)| self.intent_claimable(intent, max_per_lane))
            .max_by_key(|(index, intent)| self.intent_priority_key(*index, intent))
            .map(|(_, intent)| intent)
    }

    /// Adds a confirmed fact, returning the created record.
    ///
    /// # Errors
    ///
    /// Returns a message when the description is empty or an origin fact does not exist.
    pub fn add_fact(
        &mut self,
        description: impl Into<String>,
        evidence: Vec<String>,
        from_facts: Vec<String>,
        creator: &str,
    ) -> Result<Fact, String> {
        let description = description.into().trim().to_owned();
        if description.is_empty() {
            return Err("fact description must not be empty".into());
        }
        for id in &from_facts {
            if self.fact(id).is_none() {
                return Err(format!("fact `{id}` does not exist"));
            }
        }
        let fact = Fact {
            id: format!("f{}", self.next_fact),
            description,
            evidence,
            from_intent: None,
            from_facts,
            creator: creator.to_owned(),
            created_at_ms: now_unix_ms(),
            status: FactStatus::Active,
            retired_reason: None,
            superseded_by: None,
            tags: Vec::new(),
        };
        self.next_fact += 1;
        self.facts.push(fact.clone());
        self.touch();
        Ok(fact)
    }

    /// Attaches normalized, deduplicated semantic tags (e.g. `cred`, `asset`, `vuln`) to an
    /// existing fact so prompt renderers can pin high-value state.
    pub fn tag_fact(&mut self, fact_id: &str, tags: Vec<String>) {
        let mut normalized = Vec::new();
        for raw in tags {
            let tag = raw.trim().to_ascii_lowercase();
            if !tag.is_empty() && !normalized.contains(&tag) {
                normalized.push(tag);
            }
        }
        if normalized.is_empty() {
            return;
        }
        if let Some(fact) = self.facts.iter_mut().find(|fact| fact.id == fact_id) {
            for tag in normalized {
                if !fact.tags.contains(&tag) {
                    fact.tags.push(tag);
                }
            }
            self.touch();
        }
    }

    /// Marks an existing fact as retired/disproven while preserving it for auditability.
    ///
    /// The origin fact (`f1`) cannot be retired. Retiring an already-retired fact is a no-op
    /// and returns `Ok(false)`.
    ///
    /// # Errors
    ///
    /// Returns a message when `fact_id` is `"f1"`, does not exist, `reason` is empty, or
    /// `superseded_by` references a nonexistent fact.
    pub fn retire_fact(
        &mut self,
        fact_id: &str,
        reason: impl Into<String>,
        superseded_by: Option<String>,
    ) -> Result<bool, String> {
        if fact_id == "f1" {
            return Err("origin fact `f1` cannot be retired".into());
        }
        let reason = reason.into().trim().to_owned();
        if reason.is_empty() {
            return Err("retire reason must not be empty".into());
        }
        if let Some(ref sup) = superseded_by
            && self.fact(sup).is_none()
        {
            return Err(format!("superseding fact `{sup}` does not exist"));
        }
        let Some(fact) = self.facts.iter_mut().find(|fact| fact.id == fact_id) else {
            return Err(format!("fact `{fact_id}` does not exist"));
        };
        if fact.status == FactStatus::Retired {
            return Ok(false);
        }
        fact.status = FactStatus::Retired;
        fact.retired_reason = Some(reason);
        fact.superseded_by = superseded_by;
        self.touch();
        Ok(true)
    }

    /// Declares a new exploration intent over one or more existing facts.
    ///
    /// # Errors
    ///
    /// Returns a message for empty/unknown `from` facts or empty/duplicate descriptions.
    pub fn add_intent(
        &mut self,
        from: Vec<String>,
        description: impl Into<String>,
        creator: &str,
    ) -> Result<Intent, String> {
        self.add_intent_with_plan(from, description, creator, IntentPlanSpec::default())
    }

    /// Declares a new exploration intent with optional plan/lane metadata.
    ///
    /// # Errors
    ///
    /// Returns a message for invalid facts/descriptions, duplicate intents, unknown
    /// dependencies, or duplicate plan item identifiers.
    pub fn add_intent_with_plan(
        &mut self,
        from: Vec<String>,
        description: impl Into<String>,
        creator: &str,
        mut plan: IntentPlanSpec,
    ) -> Result<Intent, String> {
        let description = description.into().trim().to_owned();
        if description.is_empty() {
            return Err("intent description must not be empty".into());
        }
        if from.is_empty() {
            return Err("intent must originate from at least one fact".into());
        }
        for id in &from {
            if self.fact(id).is_none() {
                return Err(format!("fact `{id}` does not exist"));
            }
        }
        if self
            .intents
            .iter()
            .any(|intent| intent.description == description && intent.from == from)
        {
            return Err("duplicate intent ignored".into());
        }
        plan.lane = plan
            .lane
            .map(|lane| lane.trim().to_owned())
            .filter(|lane| !lane.is_empty());
        plan.waiting_on = plan
            .waiting_on
            .map(|wait| wait.trim().to_owned())
            .filter(|wait| !wait.is_empty());
        plan.plan_item_id = plan
            .plan_item_id
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty());
        if let Some(plan_item_id) = &plan.plan_item_id
            && self
                .intents
                .iter()
                .any(|intent| intent.plan_item_id.as_deref() == Some(plan_item_id.as_str()))
        {
            return Err(format!("duplicate plan item identifier `{plan_item_id}`"));
        }
        for dependency in &plan.after {
            if !self.intents.iter().any(|intent| {
                intent.id == *dependency || intent.plan_item_id.as_deref() == Some(dependency)
            }) {
                return Err(format!("dependency `{dependency}` does not exist"));
            }
        }
        let intent = Intent {
            id: format!("i{}", self.next_intent),
            from,
            description,
            creator: creator.to_owned(),
            status: IntentStatus::Open,
            worker: None,
            created_at_ms: now_unix_ms(),
            claimed_at_ms: None,
            lease_expires_at_ms: None,
            concluded_at_ms: None,
            conclusion_fact: None,
            conclusion_note: None,
            lane: plan.lane,
            after: plan.after,
            waiting_on: plan.waiting_on,
            plan_item_id: plan.plan_item_id,
        };
        self.next_intent += 1;
        self.intents.push(intent.clone());
        self.touch();
        Ok(intent)
    }

    /// Atomically leases an open intent to `worker` until `now_ms + lease_ms`.
    ///
    /// # Errors
    ///
    /// Returns a message when the intent is missing or not claimable.
    pub fn claim_intent(
        &mut self,
        intent_id: &str,
        worker: &str,
        now_ms: i64,
        lease_ms: u64,
    ) -> Result<Intent, String> {
        self.claim_intent_with_limit(intent_id, worker, now_ms, lease_ms, 0)
    }

    /// Like [`Self::claim_intent`], additionally enforcing a per-lane in-progress
    /// (`Claimed`) limit. `max_per_lane == 0` disables the lane limit for legacy callers.
    ///
    /// # Errors
    ///
    /// Returns a message when the intent is missing, not open, waiting, dependent on an
    /// inconclusive intent, or its lane is already saturated.
    pub fn claim_intent_with_limit(
        &mut self,
        intent_id: &str,
        worker: &str,
        now_ms: i64,
        lease_ms: u64,
        max_per_lane: usize,
    ) -> Result<Intent, String> {
        let index = self
            .intents
            .iter()
            .position(|intent| intent.id == intent_id)
            .ok_or_else(|| format!("intent `{intent_id}` does not exist"))?;
        let intent = &self.intents[index];
        if intent.status != IntentStatus::Open {
            return Err(format!(
                "intent `{intent_id}` is not open (status: {:?})",
                intent.status
            ));
        }
        if let Some(waiting) = intent.waiting_on.as_deref() {
            return Err(format!("intent `{intent_id}` is waiting on: {waiting}"));
        }
        if !self.dependencies_satisfied(&intent.after) {
            return Err(format!(
                "intent `{intent_id}` has unmet dependencies: {:?}",
                intent.after
            ));
        }
        if self.lane_wip_full(intent.lane.as_deref(), max_per_lane) {
            return Err(format!(
                "intent `{intent_id}` blocked by lane WIP limit {} for lane `{}`",
                max_per_lane,
                intent.lane.as_deref().unwrap_or_default()
            ));
        }
        let intent = &mut self.intents[index];
        let lease_ms = i64::try_from(lease_ms).unwrap_or(i64::MAX);
        let lease_expires_at_ms = now_ms.saturating_add(lease_ms);
        intent.status = IntentStatus::Claimed;
        intent.worker = Some(worker.to_owned());
        intent.claimed_at_ms = Some(now_ms);
        intent.lease_expires_at_ms = Some(lease_expires_at_ms);
        let claimed = intent.clone();
        self.touch();
        Ok(claimed)
    }

    /// Clears an active wait condition, making the intent claimable again if dependencies hold.
    ///
    /// # Errors
    ///
    /// Returns a message when the intent does not exist.
    pub fn clear_intent_waiting(&mut self, intent_id: &str) -> Result<bool, String> {
        let Some(intent) = self
            .intents
            .iter_mut()
            .find(|intent| intent.id == intent_id)
        else {
            return Err(format!("intent `{intent_id}` does not exist"));
        };
        let changed = intent.waiting_on.take().is_some();
        if changed {
            self.touch();
        }
        Ok(changed)
    }

    /// Releases a claimed intent back to [`IntentStatus::Open`] without abandoning it.
    ///
    /// Used when a worker hits a transient upstream failure (e.g. HTTP 503/429) so the
    /// direction stays intact for retry or resume. Returns `Ok(false)` if the intent is
    /// not currently claimed.
    ///
    /// # Errors
    ///
    /// Returns a message when the intent does not exist or is leased by another worker.
    pub fn release_intent(&mut self, intent_id: &str, worker: &str) -> Result<bool, String> {
        let Some(intent) = self
            .intents
            .iter_mut()
            .find(|intent| intent.id == intent_id)
        else {
            return Err(format!("intent `{intent_id}` does not exist"));
        };
        if intent.status != IntentStatus::Claimed {
            return Ok(false);
        }
        if intent.worker.as_deref() != Some(worker) {
            return Err(format!("intent `{intent_id}` is leased by another worker"));
        }
        intent.status = IntentStatus::Open;
        intent.worker = None;
        intent.claimed_at_ms = None;
        intent.lease_expires_at_ms = None;
        self.touch();
        Ok(true)
    }

    /// Returns expired claimed intents to the open pool. Returns released intent ids.
    pub fn reclaim_expired(&mut self, now_ms: i64) -> Vec<String> {
        let mut released = Vec::new();
        for intent in &mut self.intents {
            if intent.status == IntentStatus::Claimed
                && intent
                    .lease_expires_at_ms
                    .is_some_and(|expiry| expiry <= now_ms)
            {
                intent.status = IntentStatus::Open;
                intent.worker = None;
                intent.claimed_at_ms = None;
                intent.lease_expires_at_ms = None;
                released.push(intent.id.clone());
            }
        }
        if !released.is_empty() {
            self.touch();
        }
        released
    }

    /// Releases all claimed intents back to [`IntentStatus::Open`].
    ///
    /// Used when resuming or re-dispatching a paused/stopped single-session orchestrator
    /// where no previous workers remain alive to hold leases.
    pub fn release_all_claimed(&mut self) -> Vec<String> {
        let mut released = Vec::new();
        for intent in &mut self.intents {
            if intent.status == IntentStatus::Claimed {
                intent.status = IntentStatus::Open;
                intent.worker = None;
                intent.claimed_at_ms = None;
                intent.lease_expires_at_ms = None;
                released.push(intent.id.clone());
            }
        }
        if !released.is_empty() {
            self.touch();
        }
        released
    }

    /// Concludes a claimed intent with a new fact derived from the intent's source facts.
    ///
    /// # Errors
    ///
    /// Returns a message when the intent is not claimed by `worker` or the fact is invalid.
    pub fn conclude_intent(
        &mut self,
        intent_id: &str,
        worker: &str,
        description: impl Into<String>,
        evidence: Vec<String>,
    ) -> Result<Fact, String> {
        let Some(index) = self
            .intents
            .iter()
            .position(|intent| intent.id == intent_id)
        else {
            return Err(format!("intent `{intent_id}` does not exist"));
        };
        let intent = &self.intents[index];
        if intent.status != IntentStatus::Claimed {
            return Err(format!("intent `{intent_id}` is not claimed"));
        }
        if intent.worker.as_deref() != Some(worker) {
            return Err(format!("intent `{intent_id}` is leased by another worker"));
        }
        let from = intent.from.clone();
        let mut fact = self.add_fact(description, evidence, from, worker)?;
        fact.from_intent = Some(intent_id.to_owned());
        let fact_id = fact.id.clone();
        if let Some(stored) = self.facts.iter_mut().find(|item| item.id == fact_id) {
            stored.from_intent = Some(intent_id.to_owned());
        }
        let Some(intent) = self.intents.get_mut(index) else {
            return Err(format!("intent `{intent_id}` disappeared"));
        };
        intent.status = IntentStatus::Concluded;
        intent.concluded_at_ms = Some(now_unix_ms());
        intent.conclusion_fact = Some(fact_id);
        intent.lease_expires_at_ms = None;
        self.touch();
        Ok(fact)
    }

    /// Marks a claimed intent as abandoned without producing a fact.
    ///
    /// # Errors
    ///
    /// Returns a message when the intent is not claimed by `worker`.
    pub fn abandon_intent(
        &mut self,
        intent_id: &str,
        worker: &str,
        reason: &str,
    ) -> Result<(), String> {
        let Some(intent) = self
            .intents
            .iter_mut()
            .find(|intent| intent.id == intent_id)
        else {
            return Err(format!("intent `{intent_id}` does not exist"));
        };
        if intent.status != IntentStatus::Claimed {
            return Err(format!("intent `{intent_id}` is not claimed"));
        }
        if intent.worker.as_deref() != Some(worker) {
            return Err(format!("intent `{intent_id}` is leased by another worker"));
        }
        intent.status = IntentStatus::Abandoned;
        intent.concluded_at_ms = Some(now_unix_ms());
        intent.conclusion_note = Some(reason.to_owned());
        intent.lease_expires_at_ms = None;
        self.touch();
        Ok(())
    }

    /// Records goal completion backed by existing facts.
    ///
    /// # Errors
    ///
    /// Returns a message when `from` is empty/unknown or `description` is empty.
    pub fn complete(
        &mut self,
        from: Vec<String>,
        description: impl Into<String>,
        worker: &str,
    ) -> Result<(), String> {
        let description = description.into().trim().to_owned();
        if description.is_empty() {
            return Err("completion description must not be empty".into());
        }
        if from.is_empty() {
            return Err("completion must cite at least one fact".into());
        }
        for id in &from {
            if self.fact(id).is_none() {
                return Err(format!("fact `{id}` does not exist"));
            }
        }
        self.completion = Some(Completion {
            from,
            description,
            by: worker.to_owned(),
            completed_at_ms: now_unix_ms(),
        });
        self.touch();
        Ok(())
    }

    /// Adds a hint to the board.
    ///
    /// # Errors
    ///
    /// Returns a message when the content is empty.
    pub fn add_hint(&mut self, content: impl Into<String>, creator: &str) -> Result<Hint, String> {
        let content = content.into().trim().to_owned();
        if content.is_empty() {
            return Err("hint content must not be empty".into());
        }
        let hint = Hint {
            id: format!("h{}", self.next_hint),
            content,
            creator: creator.to_owned(),
            created_at_ms: now_unix_ms(),
        };
        self.next_hint += 1;
        self.hints.push(hint.clone());
        self.touch();
        Ok(hint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retire_fact_marks_fact_retired_and_protects_origin() {
        let mut board = Board::new("p1", "origin", "goal");
        let f2 = board
            .add_fact(
                "suspected sqli on /login",
                vec!["curl".into()],
                vec!["f1".into()],
                "w",
            )
            .expect("f2");
        let f3 = board
            .add_fact(
                "login uses parameterized queries",
                vec!["src".into()],
                vec!["f1".into()],
                "w",
            )
            .expect("f3");
        let rev_before = board.revision;

        assert!(
            board
                .retire_fact("f1", "cannot retire origin", None)
                .is_err()
        );
        assert!(board.retire_fact("f99", "missing", None).is_err());
        assert!(board.retire_fact(&f2.id, "   ", None).is_err());
        assert!(
            board
                .retire_fact(&f2.id, "bad sup", Some("f99".into()))
                .is_err()
        );

        let changed = board
            .retire_fact(
                &f2.id,
                "disproven by source inspection",
                Some(f3.id.clone()),
            )
            .expect("retire");
        assert!(changed);
        assert!(board.revision > rev_before);
        assert_eq!(board.active_facts().len(), 2);
        assert_eq!(board.retired_facts().len(), 1);
        let retired = board.fact(&f2.id).expect("f2 still present");
        assert_eq!(retired.status, FactStatus::Retired);
        assert_eq!(
            retired.retired_reason.as_deref(),
            Some("disproven by source inspection")
        );
        assert_eq!(retired.superseded_by.as_deref(), Some(f3.id.as_str()));

        let second = board
            .retire_fact(&f2.id, "already retired", None)
            .expect("idempotent");
        assert!(!second);
    }

    #[test]
    fn legacy_fact_json_defaults_to_active() {
        let raw = r#"{
            "id": "f2",
            "description": "port 80 open",
            "evidence": ["nmap"],
            "from_facts": ["f1"],
            "creator": "worker",
            "created_at_ms": 12345
        }"#;
        let fact: Fact = serde_json::from_str(raw).expect("deserialize legacy fact");
        assert_eq!(fact.status, FactStatus::Active);
        assert!(fact.retired_reason.is_none());
        assert!(fact.superseded_by.is_none());
    }

    #[test]
    fn release_intent_returns_claimed_intent_to_open() {
        let mut board = Board::new("p1", "origin", "goal");
        let i1 = board
            .add_intent(vec!["f1".into()], "check endpoint", "w")
            .expect("i1");
        board
            .claim_intent(&i1.id, "worker-a", 100, 60_000)
            .expect("claim");
        let rev_after_claim = board.revision;

        assert!(board.release_intent(&i1.id, "worker-b").is_err());
        assert!(board.release_intent("i99", "worker-a").is_err());

        let released = board.release_intent(&i1.id, "worker-a").expect("release");
        assert!(released);
        assert!(board.revision > rev_after_claim);
        let intent = board.intent(&i1.id).expect("intent still present");
        assert_eq!(intent.status, IntentStatus::Open);
        assert!(intent.worker.is_none());
        assert!(intent.claimed_at_ms.is_none());
        assert!(intent.lease_expires_at_ms.is_none());

        assert!(!board.release_intent(&i1.id, "worker-a").expect("noop"));
    }

    #[test]
    fn next_open_intent_prefers_hint_then_system_or_tagged_then_newer_facts() {
        let mut board = Board::new("p1", "origin", "goal");
        let f2 = board
            .add_fact("regular finding", vec!["e".into()], vec!["f1".into()], "w")
            .expect("f2");
        let f3 = board
            .add_fact("newer regular", vec!["e".into()], vec!["f2".into()], "w")
            .expect("f3");
        let f4 = board
            .add_fact(
                "flag milestone",
                vec!["e".into()],
                vec!["f1".into()],
                "system",
            )
            .expect("f4");
        let f5 = board
            .add_fact(
                "official hint",
                vec!["e".into()],
                vec!["f1".into()],
                "system",
            )
            .expect("f5");
        board.tag_fact(&f5.id, vec!["hint".into()]);

        let i1 = board
            .add_intent(vec!["f1".into()], "old origin intent", "w")
            .expect("i1");
        let i2 = board
            .add_intent(vec![f2.id.clone()], "older regular intent", "w")
            .expect("i2");
        let i3 = board
            .add_intent(vec![f3.id.clone()], "newer regular intent", "w")
            .expect("i3");
        let i4 = board
            .add_intent(vec![f4.id.clone()], "system milestone intent", "w")
            .expect("i4");
        let i5 = board
            .add_intent(vec![f5.id.clone()], "hint intent", "w")
            .expect("i5");

        assert_eq!(
            board.next_open_intent().map(|i| i.id.as_str()),
            Some(i5.id.as_str())
        );
        board.claim_intent(&i5.id, "w", 1, 1000).expect("claim i5");
        assert_eq!(
            board.next_open_intent().map(|i| i.id.as_str()),
            Some(i4.id.as_str())
        );
        board.claim_intent(&i4.id, "w", 1, 1000).expect("claim i4");
        assert_eq!(
            board.next_open_intent().map(|i| i.id.as_str()),
            Some(i3.id.as_str())
        );
        board.claim_intent(&i3.id, "w", 1, 1000).expect("claim i3");
        assert_eq!(
            board.next_open_intent().map(|i| i.id.as_str()),
            Some(i2.id.as_str())
        );
        board.claim_intent(&i2.id, "w", 1, 1000).expect("claim i2");
        assert_eq!(
            board.next_open_intent().map(|i| i.id.as_str()),
            Some(i1.id.as_str())
        );
    }

    #[test]
    fn legacy_intent_json_without_plan_metadata_deserializes_cleanly() {
        let raw = r#"{
            "id": "i1",
            "from": ["f1"],
            "description": "legacy intent",
            "creator": "worker",
            "status": "open",
            "created_at_ms": 100
        }"#;
        let intent: Intent = serde_json::from_str(raw).expect("deserialize legacy intent");
        assert_eq!(intent.lane, None);
        assert!(intent.after.is_empty(), "legacy intent has no dependencies");
        assert_eq!(intent.waiting_on, None);
        assert_eq!(intent.plan_item_id, None);
    }

    #[test]
    fn plan_metadata_gates_claiming_by_dependencies_wait_and_lane_wip() {
        let mut board = Board::new("p", "origin", "goal");
        let from = vec!["f1".to_owned()];
        let a1 = board
            .add_intent_with_plan(
                from.clone(),
                "lane-a first",
                "w",
                IntentPlanSpec {
                    lane: Some("a".into()),
                    ..IntentPlanSpec::default()
                },
            )
            .expect("a1");
        let a2 = board
            .add_intent_with_plan(
                from.clone(),
                "lane-a second",
                "w",
                IntentPlanSpec {
                    lane: Some("a".into()),
                    ..IntentPlanSpec::default()
                },
            )
            .expect("a2");
        let b1 = board
            .add_intent_with_plan(
                from.clone(),
                "lane-b first",
                "w",
                IntentPlanSpec {
                    lane: Some("b".into()),
                    ..IntentPlanSpec::default()
                },
            )
            .expect("b1");
        let dependent = board
            .add_intent_with_plan(
                from.clone(),
                "dependent",
                "w",
                IntentPlanSpec {
                    after: vec![a1.id.clone()],
                    ..IntentPlanSpec::default()
                },
            )
            .expect("dependent");
        let waiting = board
            .add_intent_with_plan(
                from,
                "waiting",
                "w",
                IntentPlanSpec {
                    waiting_on: Some("job:job_123".into()),
                    ..IntentPlanSpec::default()
                },
            )
            .expect("waiting");

        assert!(board.next_claimable_intent(1).is_some());
        assert!(board.claim_intent(&dependent.id, "w", 1, 100).is_err());
        assert!(board.claim_intent(&waiting.id, "w", 1, 100).is_err());
        assert!(board.clear_intent_waiting(&waiting.id).expect("clear wait"));
        assert_eq!(
            board
                .claim_intent(&waiting.id, "w", 1, 100)
                .expect("claim waiting")
                .id,
            waiting.id
        );

        board
            .claim_intent_with_limit(&a1.id, "w", 1, 1_000, 1)
            .expect("claim a1");
        assert!(!board.intent_claimable(&a2, 1));
        assert!(board.intent_claimable(&b1, 1));
        assert_eq!(
            board
                .next_claimable_intent(1)
                .map(|intent| intent.id.clone()),
            Some(b1.id.clone())
        );
        assert!(
            board.claim_intent(&dependent.id, "w", 2, 100).is_err(),
            "a claimed dependency is not concluded"
        );
        board
            .conclude_intent(&a1.id, "w", "confirmed", vec!["probe".into()])
            .expect("conclude a1");
        assert!(board.dependencies_satisfied(std::slice::from_ref(&a1.id)));
        assert!(board.claim_intent(&dependent.id, "w", 3, 100).is_ok());
    }
}
