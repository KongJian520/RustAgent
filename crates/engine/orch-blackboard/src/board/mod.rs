//! Blackboard orchestration domain model: Facts, Intents, Hints, and completion state.
//!
//! The board is the single source of truth shared by dispatcher and workers. It is a pure
//! data structure; persistence and scheduling live in higher layers.

mod types;

#[cfg(test)]
mod tests;

use std::cmp::Reverse;

use harness_protocol::now_unix_ms;
use serde::{Deserialize, Serialize};

pub use types::{
    Completion, Fact, FactStatus, Hint, Intent, IntentPlanSpec, IntentStatus, TaskKind,
};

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
                max_tier = max_tier.max(fact.priority_tier());
                if fact.status == FactStatus::Active {
                    max_fact_num = max_fact_num.max(fact.numeric_id());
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
