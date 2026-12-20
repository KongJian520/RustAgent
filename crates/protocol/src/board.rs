//! Blackboard orchestration domain model: Facts, Intents, Hints, and completion state.
//!
//! The board is the single source of truth shared by dispatcher and workers. It is a pure
//! data structure; persistence and scheduling live in higher layers.

use serde::{Deserialize, Serialize};

use crate::event::now_unix_ms;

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

    /// Returns the first unclaimed intent, if any.
    #[must_use]
    pub fn next_open_intent(&self) -> Option<&Intent> {
        self.intents
            .iter()
            .find(|intent| intent.status == IntentStatus::Open)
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
        };
        self.next_fact += 1;
        self.facts.push(fact.clone());
        self.touch();
        Ok(fact)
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
        let Some(intent) = self
            .intents
            .iter_mut()
            .find(|intent| intent.id == intent_id)
        else {
            return Err(format!("intent `{intent_id}` does not exist"));
        };
        if intent.status != IntentStatus::Open {
            return Err(format!(
                "intent `{intent_id}` is not open (status: {:?})",
                intent.status
            ));
        }
        #[expect(
            clippy::cast_possible_wrap,
            reason = "lease durations are small relative to i64 milliseconds"
        )]
        let lease_expires_at_ms = now_ms.saturating_add(lease_ms as i64);
        intent.status = IntentStatus::Claimed;
        intent.worker = Some(worker.to_owned());
        intent.claimed_at_ms = Some(now_ms);
        intent.lease_expires_at_ms = Some(lease_expires_at_ms);
        let claimed = intent.clone();
        self.touch();
        Ok(claimed)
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
