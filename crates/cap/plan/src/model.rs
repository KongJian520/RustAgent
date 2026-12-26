//! Core plan data model, dependency validation, ready-set scheduling, and bounded future work.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use harness_protocol::{AgentId, GoalId, JobId, PlanItemId, ProtocolError, WaitSignalId};
use serde::{Deserialize, Serialize};

/// Active lifecycle state of a [`PlanItem`].
///
/// Cancellation removes an item from active items into [`CancelledPlanItem`] history rather
/// than introducing a cancelled active state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanItemStatus {
    /// Waiting to be claimed once dependencies, wait conditions, and WIP allow.
    #[default]
    Pending,
    /// Actively leased by an owner agent.
    InProgress,
    /// Finished and satisfies downstream `after` dependencies.
    Completed,
}

/// External condition blocking an incomplete [`PlanItem`] (a condition, not a status).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum WaitCondition {
    /// Waiting for an explicit background job to reach a terminal state.
    Job(JobId),
    /// Waiting for a child agent task to complete.
    ChildTask(AgentId),
    /// Waiting for an explicit named wait signal.
    Signal(WaitSignalId),
}

/// A single schedulable work item inside a plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanItem {
    /// Stable item identifier.
    pub id: PlanItemId,
    /// Unique semantic key within the plan (prevents duplicate items and unstable ID churn).
    pub key: String,
    /// Concise title.
    pub title: String,
    /// Detailed scope or acceptance description.
    #[serde(default)]
    pub description: String,
    /// Optional logical phase label (informational; dependencies use `after`, not whole phases).
    #[serde(default)]
    pub phase: String,
    /// Execution lane for per-lane WIP limiting and independent parallel tracks.
    #[serde(default = "default_lane")]
    pub lane: String,
    /// Active lifecycle state.
    #[serde(default)]
    pub status: PlanItemStatus,
    /// Scheduling priority (higher value scheduled first).
    #[serde(default)]
    pub priority: i32,
    /// Upstream prerequisite item IDs that must be [`PlanItemStatus::Completed`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<PlanItemId>,
    /// Optional external wait condition; clearing it automatically makes the item eligible again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<WaitCondition>,
    /// Current lease owner when [`PlanItemStatus::InProgress`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<AgentId>,
    /// Lease expiry timestamp in Unix epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expires_at_ms: Option<i64>,
}

fn default_lane() -> String {
    "default".into()
}

/// Archived record of a cancelled plan item kept separately from active items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelledPlanItem {
    /// Original plan item snapshot at cancellation time.
    pub item: PlanItem,
    /// Human-readable cancellation reason.
    pub reason: String,
    /// Cancellation timestamp in Unix epoch milliseconds.
    pub cancelled_at_ms: i64,
    /// Operator or agent label that cancelled the item.
    pub cancelled_by: String,
}

/// Category of a proposed future-work gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FutureWorkKind {
    /// Explicitly requested by the user or goal spec.
    Requested,
    /// Necessary to satisfy acceptance criteria.
    Necessary,
    /// Closely related follow-up eligible for bounded auto-expansion.
    Related,
    /// Optional nice-to-have: recorded only as a note, never promoted to active todo.
    Optional,
}

/// Proposed gap discovered during execution or verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FutureWorkGap {
    /// Unique key for deduplication against existing and cancelled items.
    pub key: String,
    /// Concise title.
    pub title: String,
    /// Detailed description.
    pub description: String,
    /// Target lane.
    #[serde(default = "default_lane")]
    pub lane: String,
    /// Gap classification governing auto-promotion vs note-only storage.
    pub kind: FutureWorkKind,
}

/// Note recorded for `Optional` gaps or gaps deferred after reaching the expansion round cap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FutureWorkNote {
    /// Associated goal identifier.
    pub goal_id: GoalId,
    /// Gap key.
    pub key: String,
    /// Concise note text.
    pub note: String,
    /// Classification that caused note-only recording.
    pub kind: FutureWorkKind,
}

/// Configuration governing WIP caps, lease duration, and bounded future-work expansion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanConfig {
    /// Maximum concurrent `InProgress` items across all lanes.
    pub max_global_wip: usize,
    /// Maximum concurrent `InProgress` items within any single lane.
    pub max_lane_wip: usize,
    /// Default lease duration in milliseconds when claiming an item.
    pub default_lease_ms: i64,
    /// Hard cap on automatic future-work expansion rounds per goal (default `2`).
    pub max_future_work_rounds: u32,
}

impl Default for PlanConfig {
    fn default() -> Self {
        Self {
            max_global_wip: 4,
            max_lane_wip: 1,
            default_lease_ms: 120_000,
            max_future_work_rounds: 2,
        }
    }
}

/// Pure in-memory plan state machine enforcing dependency acyclicity, WIP caps, leases,
/// wait promotion, cancellation history, and bounded future-work expansion.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlanState {
    /// Configuration limits.
    pub config: PlanConfig,
    /// Active plan items keyed by [`PlanItemId`].
    pub items: BTreeMap<PlanItemId, PlanItem>,
    /// Separate history of cancelled items (never satisfy `after` dependencies).
    pub cancelled: Vec<CancelledPlanItem>,
    /// Per-goal count of automatic future-work expansion rounds already executed.
    pub future_work_rounds: BTreeMap<GoalId, u32>,
    /// Notes recorded for `Optional` gaps or overflow past `max_future_work_rounds`.
    pub future_work_notes: Vec<FutureWorkNote>,
}

impl PlanState {
    /// Creates an empty plan state with `config`.
    #[must_use]
    pub fn new(config: PlanConfig) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    /// Adds a new [`PlanItem`], rejecting duplicate keys, dangling dependencies, or cycles.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Context`] if validation fails.
    pub fn add_item(&mut self, item: PlanItem) -> Result<(), ProtocolError> {
        if self.has_key(&item.key) {
            return Err(ProtocolError::Context {
                message: format!("duplicate plan item key `{}`", item.key),
            });
        }
        for dep in &item.after {
            if *dep == item.id || !self.items.contains_key(dep) {
                return Err(ProtocolError::Context {
                    message: format!(
                        "plan item `{}` references unknown or non-active dependency `{dep}`",
                        item.key
                    ),
                });
            }
        }
        let id = item.id;
        self.items.insert(id, item);
        if self.has_cycle() {
            self.items.remove(&id);
            return Err(ProtocolError::Context {
                message: "plan dependency graph contains a cycle".into(),
            });
        }
        Ok(())
    }

    /// Updates an existing item's metadata or dependencies without regenerating its ID.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Context`] if the item does not exist, introduces a cycle,
    /// or references a missing dependency.
    pub fn update_dependencies(
        &mut self,
        id: PlanItemId,
        after: Vec<PlanItemId>,
    ) -> Result<(), ProtocolError> {
        for dep in &after {
            if *dep == id || !self.items.contains_key(dep) {
                return Err(ProtocolError::Context {
                    message: format!("invalid dependency `{dep}` for plan item `{id}`"),
                });
            }
        }
        let previous = self
            .items
            .get(&id)
            .ok_or_else(|| ProtocolError::Context {
                message: format!("plan item `{id}` not found"),
            })?
            .after
            .clone();
        if let Some(item) = self.items.get_mut(&id) {
            item.after = after;
        }
        if self.has_cycle() {
            if let Some(item) = self.items.get_mut(&id) {
                item.after = previous;
            }
            return Err(ProtocolError::Context {
                message: "updating dependencies would introduce a cycle".into(),
            });
        }
        Ok(())
    }

    /// Sets or clears a [`WaitCondition`] on an incomplete item.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Context`] if the item is missing or already completed.
    pub fn set_waiting_on(
        &mut self,
        id: PlanItemId,
        condition: Option<WaitCondition>,
    ) -> Result<(), ProtocolError> {
        let item = self
            .items
            .get_mut(&id)
            .ok_or_else(|| ProtocolError::Context {
                message: format!("plan item `{id}` not found"),
            })?;
        if item.status == PlanItemStatus::Completed {
            return Err(ProtocolError::Context {
                message: format!("cannot set wait condition on completed plan item `{id}`"),
            });
        }
        item.waiting_on = condition;
        if item.waiting_on.is_some() && item.status == PlanItemStatus::InProgress {
            item.status = PlanItemStatus::Pending;
            item.owner = None;
            item.lease_expires_at_ms = None;
        }
        Ok(())
    }

    /// Resolves `condition` across all waiting items, returning the IDs of promoted items.
    pub fn resolve_wait(&mut self, condition: &WaitCondition) -> Vec<PlanItemId> {
        let mut promoted = Vec::new();
        for item in self.items.values_mut() {
            if item.waiting_on.as_ref() == Some(condition) {
                item.waiting_on = None;
                promoted.push(item.id);
            }
        }
        promoted
    }

    /// Reclaims any `InProgress` items whose lease has expired at `now_ms`.
    pub fn reclaim_expired_leases(&mut self, now_ms: i64) -> Vec<PlanItemId> {
        let mut reclaimed = Vec::new();
        for item in self.items.values_mut() {
            if item.status == PlanItemStatus::InProgress
                && item.lease_expires_at_ms.is_some_and(|exp| now_ms >= exp)
            {
                item.status = PlanItemStatus::Pending;
                item.owner = None;
                item.lease_expires_at_ms = None;
                reclaimed.push(item.id);
            }
        }
        reclaimed
    }

    /// Returns all currently ready items ordered by descending priority then key.
    #[must_use]
    pub fn ready_items(&self, now_ms: i64) -> Vec<&PlanItem> {
        let mut global_wip = 0usize;
        let mut lane_wip: BTreeMap<&str, usize> = BTreeMap::new();

        for item in self.items.values() {
            if is_actively_leased(item, now_ms) {
                global_wip += 1;
                *lane_wip.entry(item.lane.as_str()).or_insert(0) += 1;
            }
        }
        if global_wip >= self.config.max_global_wip.max(1) {
            return Vec::new();
        }

        let mut ready: Vec<&PlanItem> = self
            .items
            .values()
            .filter(|item| {
                if item.status == PlanItemStatus::Completed || is_actively_leased(item, now_ms) {
                    return false;
                }
                if item.waiting_on.is_some() {
                    return false;
                }
                if lane_wip.get(item.lane.as_str()).copied().unwrap_or(0)
                    >= self.config.max_lane_wip.max(1)
                {
                    return false;
                }
                item.after.iter().all(|dep_id| {
                    self.items
                        .get(dep_id)
                        .is_some_and(|dep| dep.status == PlanItemStatus::Completed)
                })
            })
            .collect();

        ready.sort_by(|a, b| b.priority.cmp(&a.priority).then_with(|| a.key.cmp(&b.key)));
        ready
    }

    /// Atomically claims the highest-priority ready item for `agent_id`.
    pub fn claim_next(&mut self, agent_id: AgentId, now_ms: i64) -> Option<PlanItem> {
        self.reclaim_expired_leases(now_ms);
        let next_id = self.ready_items(now_ms).first().map(|item| item.id)?;
        self.claim_item(next_id, agent_id, now_ms).ok()
    }

    /// Atomically claims a specific ready item `id` for `agent_id`.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Context`] if the item is not ready or WIP is full.
    pub fn claim_item(
        &mut self,
        id: PlanItemId,
        agent_id: AgentId,
        now_ms: i64,
    ) -> Result<PlanItem, ProtocolError> {
        self.reclaim_expired_leases(now_ms);
        let is_ready = self.ready_items(now_ms).iter().any(|item| item.id == id);
        if !is_ready {
            return Err(ProtocolError::Context {
                message: format!("plan item `{id}` is not ready to claim"),
            });
        }
        let lease_until = now_ms.saturating_add(self.config.default_lease_ms.max(1_000));
        let item = self
            .items
            .get_mut(&id)
            .ok_or_else(|| ProtocolError::Context {
                message: format!("plan item `{id}` not found"),
            })?;
        item.status = PlanItemStatus::InProgress;
        item.owner = Some(agent_id);
        item.lease_expires_at_ms = Some(lease_until);
        Ok(item.clone())
    }

    /// Marks `id` as completed, requiring `agent_id` to match the active lease owner.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::PolicyDenied`] if another owner holds the lease, or
    /// [`ProtocolError::Context`] if the item is missing or waiting.
    pub fn complete_item(
        &mut self,
        id: PlanItemId,
        agent_id: AgentId,
    ) -> Result<PlanItem, ProtocolError> {
        let item = self
            .items
            .get_mut(&id)
            .ok_or_else(|| ProtocolError::Context {
                message: format!("plan item `{id}` not found"),
            })?;
        if item.waiting_on.is_some() {
            return Err(ProtocolError::Context {
                message: format!("plan item `{id}` still has an unresolved wait condition"),
            });
        }
        if let Some(owner) = item.owner
            && owner != agent_id
        {
            return Err(ProtocolError::PolicyDenied {
                operation: format!("plan.complete:{id}"),
                reason: format!("item is owned by `{owner}`, not `{agent_id}`"),
            });
        }
        item.status = PlanItemStatus::Completed;
        item.lease_expires_at_ms = None;
        Ok(item.clone())
    }

    /// Cancels `id`, removing it from active items and appending to [`Self::cancelled`].
    ///
    /// Cancelled items never satisfy downstream `after` dependencies.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::Context`] if `id` is not an active item.
    pub fn cancel_item(
        &mut self,
        id: PlanItemId,
        reason: impl Into<String>,
        cancelled_by: impl Into<String>,
        now_ms: i64,
    ) -> Result<CancelledPlanItem, ProtocolError> {
        let item = self
            .items
            .remove(&id)
            .ok_or_else(|| ProtocolError::Context {
                message: format!("plan item `{id}` not found"),
            })?;
        let record = CancelledPlanItem {
            item,
            reason: reason.into(),
            cancelled_at_ms: now_ms,
            cancelled_by: cancelled_by.into(),
        };
        self.cancelled.push(record.clone());
        Ok(record)
    }

    /// Applies one bounded future-work gap batch for `goal_id`.
    ///
    /// - `Optional` gaps are recorded only in [`Self::future_work_notes`].
    /// - Duplicate keys (active or previously cancelled) are never reopened.
    /// - Automatic expansion is capped at `config.max_future_work_rounds` (default `2`);
    ///   further gaps are recorded as notes.
    pub fn apply_future_work(
        &mut self,
        goal_id: GoalId,
        gaps: Vec<FutureWorkGap>,
    ) -> (Vec<PlanItem>, Vec<FutureWorkNote>) {
        let rounds_used = self.future_work_rounds.get(&goal_id).copied().unwrap_or(0);
        let can_expand = rounds_used < self.config.max_future_work_rounds;
        let mut added_items = Vec::new();
        let mut added_notes = Vec::new();

        for gap in gaps {
            if self.has_key(&gap.key) {
                continue;
            }
            if gap.kind == FutureWorkKind::Optional || !can_expand {
                let note = FutureWorkNote {
                    goal_id,
                    key: gap.key,
                    note: format!("{} — {}", gap.title, gap.description),
                    kind: gap.kind,
                };
                self.future_work_notes.push(note.clone());
                added_notes.push(note);
                continue;
            }
            let item = PlanItem {
                id: PlanItemId::new(),
                key: gap.key,
                title: gap.title,
                description: gap.description,
                phase: format!("future_work_r{}", rounds_used + 1),
                lane: gap.lane,
                status: PlanItemStatus::Pending,
                priority: 0,
                after: Vec::new(),
                waiting_on: None,
                owner: None,
                lease_expires_at_ms: None,
            };
            self.items.insert(item.id, item.clone());
            added_items.push(item);
        }

        if !added_items.is_empty() {
            self.future_work_rounds
                .insert(goal_id, rounds_used.saturating_add(1));
        }

        (added_items, added_notes)
    }

    /// Renders a compact ready/in-progress/waiting summary suitable for `DynamicState` or `plan_read`.
    #[must_use]
    pub fn render_compact_summary(&self, now_ms: i64) -> String {
        let ready = self.ready_items(now_ms);
        let in_progress: Vec<&PlanItem> = self
            .items
            .values()
            .filter(|i| is_actively_leased(i, now_ms))
            .collect();
        let waiting: Vec<&PlanItem> = self
            .items
            .values()
            .filter(|i| i.status != PlanItemStatus::Completed && i.waiting_on.is_some())
            .collect();
        let completed_count = self
            .items
            .values()
            .filter(|i| i.status == PlanItemStatus::Completed)
            .count();

        let mut out = format!(
            "Plan summary: active={}, completed={}, cancelled={}, ready={}, in_progress={}, waiting={}\n",
            self.items.len(),
            completed_count,
            self.cancelled.len(),
            ready.len(),
            in_progress.len(),
            waiting.len()
        );
        for item in in_progress.iter().take(6) {
            let _ = writeln!(
                out,
                "- [in_progress][lane={}] {}: {}",
                item.lane, item.key, item.title
            );
        }
        for item in ready.iter().take(6) {
            let _ = writeln!(
                out,
                "- [ready][lane={}] {}: {}",
                item.lane, item.key, item.title
            );
        }
        for item in waiting.iter().take(6) {
            let _ = writeln!(
                out,
                "- [waiting][lane={}] {}: {} ({:?})",
                item.lane, item.key, item.title, item.waiting_on
            );
        }
        out
    }

    fn has_key(&self, key: &str) -> bool {
        self.items.values().any(|i| i.key == key)
            || self.cancelled.iter().any(|c| c.item.key == key)
    }

    fn has_cycle(&self) -> bool {
        let mut visiting = BTreeSet::new();
        let mut visited = BTreeSet::new();
        for &id in self.items.keys() {
            if self.dfs_cycle(id, &mut visiting, &mut visited) {
                return true;
            }
        }
        false
    }

    fn dfs_cycle(
        &self,
        id: PlanItemId,
        visiting: &mut BTreeSet<PlanItemId>,
        visited: &mut BTreeSet<PlanItemId>,
    ) -> bool {
        if visited.contains(&id) {
            return false;
        }
        if !visiting.insert(id) {
            return true;
        }
        if let Some(item) = self.items.get(&id) {
            for &dep in &item.after {
                if self.dfs_cycle(dep, visiting, visited) {
                    return true;
                }
            }
        }
        visiting.remove(&id);
        visited.insert(id);
        false
    }
}

fn is_actively_leased(item: &PlanItem, now_ms: i64) -> bool {
    item.status == PlanItemStatus::InProgress
        && item
            .lease_expires_at_ms
            .is_none_or(|expires| now_ms < expires)
}
