//! Goal specification, acceptance criteria, outcome-aware progress tracking,
//! external verification, and bounded continuation policies (`WP1`).
//!
//! Pure domain/policy crate depending only on `harness-protocol` and `harness-kernel`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, PoisonError, RwLock};

use harness_kernel::BoxFuture;
use harness_protocol::{
    Clock, CorrelationIds, GoalContinuationDecision, GoalId, GoalMonitor, ProtocolError, SessionId,
    SystemClock, ToolProgressKind, ToolProgressSignal, TurnId, event_kind, record_audit,
};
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

/// Top-level goal specification tracked by [`GoalTracker`].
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

/// Structured progress event feeding [`GoalTracker`].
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

/// Stateful, thread-safe goal tracker mountable as a scope/session capability.
pub struct GoalTracker {
    goal: GoalSpec,
    state: RwLock<ProgressSnapshot>,
    verifier: Option<Arc<dyn GoalVerifier>>,
    policy: Arc<dyn ContinuationPolicy>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for GoalTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoalTracker")
            .field("goal", &self.goal)
            .field("snapshot", &self.snapshot())
            .field("has_verifier", &self.verifier.is_some())
            .finish_non_exhaustive()
    }
}

impl GoalTracker {
    /// Creates a new tracker for `goal` using `policy`, optional external `verifier`, and `clock`.
    #[must_use]
    pub fn new(
        goal: GoalSpec,
        policy: Arc<dyn ContinuationPolicy>,
        verifier: Option<Arc<dyn GoalVerifier>>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let criteria = goal
            .acceptance
            .iter()
            .map(|c| (c.id.clone(), AcceptanceStatus::Unknown))
            .collect();
        let snapshot = ProgressSnapshot {
            goal_id: goal.id,
            criteria,
            last_advanced_at_ms: None,
            consecutive_no_progress_turns: 0,
            consecutive_no_tool_continuations: 0,
            waiting_reason: None,
            externally_verified: false,
            self_reported_unverified: false,
        };
        Self {
            goal,
            state: RwLock::new(snapshot),
            verifier,
            policy,
            clock,
        }
    }

    /// Creates a tracker backed by [`SystemClock`].
    #[must_use]
    pub fn with_system_clock(
        goal: GoalSpec,
        policy: Arc<dyn ContinuationPolicy>,
        verifier: Option<Arc<dyn GoalVerifier>>,
    ) -> Self {
        Self::new(goal, policy, verifier, Arc::new(SystemClock))
    }

    /// Returns the tracked [`GoalSpec`].
    #[must_use]
    pub const fn goal(&self) -> &GoalSpec {
        &self.goal
    }

    /// Returns a cloned snapshot of current progress state.
    #[must_use]
    pub fn snapshot(&self) -> ProgressSnapshot {
        self.state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Renders the current progress snapshot for `ContextSectionKind::DynamicState`.
    #[must_use]
    pub fn render_dynamic_state(&self) -> String {
        self.snapshot().render_dynamic_state(&self.goal)
    }

    /// Creates an isolated tracker with the same goal, continuation policy, verifier, and clock
    /// but a fresh initial progress snapshot. Used to give concurrent challenges their own state.
    #[must_use]
    pub fn fork_fresh(&self) -> Self {
        let mut goal = self.goal.clone();
        goal.id = GoalId::new();
        Self::new(
            goal,
            Arc::clone(&self.policy),
            self.verifier.clone(),
            Arc::clone(&self.clock),
        )
    }

    /// Explicitly waives a criterion (caller/policy only; never exposed to model tools).
    pub fn waive_criterion(&self, criterion_id: &str, reason: impl Into<String>) {
        let mut guard = self.state.write().unwrap_or_else(PoisonError::into_inner);
        guard.criteria.insert(
            criterion_id.to_owned(),
            AcceptanceStatus::Waived {
                reason: reason.into(),
            },
        );
    }

    /// Clears any active wait condition (e.g., when an awaited job or signal completes).
    pub fn clear_waiting(&self) {
        let mut guard = self.state.write().unwrap_or_else(PoisonError::into_inner);
        guard.waiting_reason = None;
    }

    /// Records explicit [`ProgressUpdate`] observations from tools or external observers.
    ///
    /// Note: calling a tool that returns `ToolStatus::Success` without an `Advanced` signal
    /// does NOT count as goal progress.
    pub fn record_progress(
        &self,
        updates: &[ProgressUpdate],
        session_id: SessionId,
        turn_id: Option<TurnId>,
    ) {
        let now = self.clock.now_unix_ms();
        let mut guard = self.state.write().unwrap_or_else(PoisonError::into_inner);
        let mut saw_advance = false;
        let mut saw_waiting = false;

        for update in updates {
            if update.goal_id != self.goal.id {
                continue;
            }
            match update.kind {
                ProgressKind::Advanced => {
                    saw_advance = true;
                    guard.waiting_reason = None;
                    guard.last_advanced_at_ms = Some(now);
                    guard.consecutive_no_progress_turns = 0;
                    if let Some(cid) = &update.criterion_id {
                        guard
                            .criteria
                            .insert(cid.clone(), AcceptanceStatus::InProgress);
                    }
                }
                ProgressKind::Waiting => {
                    saw_waiting = true;
                    guard.waiting_reason = Some(update.evidence.clone());
                }
                ProgressKind::Stalled => {}
            }
            record_audit(
                event_kind::GOAL_PROGRESS,
                Some(session_id),
                None,
                None,
                serde_json::json!({
                    "correlation": CorrelationIds {
                        session_id: Some(session_id),
                        turn_id,
                        goal_id: Some(self.goal.id),
                        ..CorrelationIds::default()
                    },
                    "criterion_id": update.criterion_id,
                    "kind": update.kind,
                    "evidence": update.evidence,
                }),
            );
        }

        if !saw_advance && !saw_waiting && !updates.is_empty() {
            guard.consecutive_no_progress_turns =
                guard.consecutive_no_progress_turns.saturating_add(1);
        }
    }

    /// Converts protocol [`ToolProgressSignal`]s attached to tool outputs into [`ProgressUpdate`]s
    /// and applies them. Also resets `consecutive_no_tool_continuations` because tools were called.
    pub fn record_tool_step(
        &self,
        signals: &[ToolProgressSignal],
        session_id: SessionId,
        turn_id: Option<TurnId>,
    ) {
        {
            let mut guard = self.state.write().unwrap_or_else(PoisonError::into_inner);
            guard.consecutive_no_tool_continuations = 0;
        }
        if signals.is_empty() {
            // Tool calls without any progress signal do not count as confirmed progress.
            let mut guard = self.state.write().unwrap_or_else(PoisonError::into_inner);
            if guard.waiting_reason.is_none() {
                guard.consecutive_no_progress_turns =
                    guard.consecutive_no_progress_turns.saturating_add(1);
            }
            return;
        }
        let converted: Vec<ProgressUpdate> = signals
            .iter()
            .map(|sig| ProgressUpdate {
                goal_id: sig.goal_id.unwrap_or(self.goal.id),
                criterion_id: sig.criterion_id.clone(),
                kind: ProgressKind::from(sig.kind),
                evidence: sig.evidence.clone(),
            })
            .collect();
        self.record_progress(&converted, session_id, turn_id);
    }

    /// Evaluates whether the runner may finish when the model emits a reply with no tool calls.
    ///
    /// # Errors
    ///
    /// Propagates errors returned by an attached [`GoalVerifier`].
    pub async fn evaluate_completion(
        &self,
        session_id: SessionId,
        turn_id: TurnId,
        candidate_response: &str,
    ) -> Result<ContinuationDecision, ProtocolError> {
        let pre_snapshot = self.snapshot();
        let verification = if let Some(verifier) = &self.verifier {
            let outcome = verifier
                .verify(&self.goal, &pre_snapshot, candidate_response)
                .await?;
            let now = self.clock.now_unix_ms();
            let mut guard = self.state.write().unwrap_or_else(PoisonError::into_inner);
            for (cid, status) in &outcome.criterion_updates {
                guard.criteria.insert(cid.clone(), status.clone());
            }
            if outcome.observed_progress || outcome.accepted {
                guard.last_advanced_at_ms = Some(now);
                guard.consecutive_no_progress_turns = 0;
            } else if guard.waiting_reason.is_none() {
                guard.consecutive_no_progress_turns =
                    guard.consecutive_no_progress_turns.saturating_add(1);
            }
            if outcome.accepted && guard.all_required_met(&self.goal) {
                guard.externally_verified = true;
                guard.self_reported_unverified = false;
            }
            Some(outcome)
        } else {
            let mut guard = self.state.write().unwrap_or_else(PoisonError::into_inner);
            if guard.waiting_reason.is_none() {
                guard.self_reported_unverified = true;
            }
            None
        };

        let post_snapshot = self.snapshot();
        let decision = self
            .policy
            .decide(&self.goal, &post_snapshot, verification.as_ref());

        match &decision {
            ContinuationDecision::Continue { reminder } => {
                let mut guard = self.state.write().unwrap_or_else(PoisonError::into_inner);
                guard.consecutive_no_tool_continuations =
                    guard.consecutive_no_tool_continuations.saturating_add(1);
                record_audit(
                    event_kind::GOAL_CONTINUATION,
                    Some(session_id),
                    None,
                    None,
                    serde_json::json!({
                        "goal_id": self.goal.id,
                        "turn_id": turn_id,
                        "no_tool_continuations": guard.consecutive_no_tool_continuations,
                        "no_progress_turns": guard.consecutive_no_progress_turns,
                        "reminder_chars": reminder.len(),
                    }),
                );
            }
            ContinuationDecision::Stop => {
                let kind = if post_snapshot.externally_verified
                    || (self.verifier.is_none() && post_snapshot.all_required_met(&self.goal))
                {
                    event_kind::GOAL_COMPLETED
                } else {
                    event_kind::GOAL_REJECTED
                };
                record_audit(
                    kind,
                    Some(session_id),
                    None,
                    None,
                    serde_json::json!({
                        "goal_id": self.goal.id,
                        "turn_id": turn_id,
                        "externally_verified": post_snapshot.externally_verified,
                        "self_reported_unverified": post_snapshot.self_reported_unverified,
                    }),
                );
            }
            ContinuationDecision::Wait { reason } => {
                record_audit(
                    event_kind::GOAL_CONTINUATION,
                    Some(session_id),
                    None,
                    None,
                    serde_json::json!({
                        "goal_id": self.goal.id,
                        "turn_id": turn_id,
                        "decision": "wait",
                        "reason": reason,
                    }),
                );
            }
        }

        Ok(decision)
    }
}

impl GoalMonitor for GoalTracker {
    fn render_dynamic_state(&self) -> String {
        Self::render_dynamic_state(self)
    }

    fn record_progress_event(&self, kind: ToolProgressKind, evidence: String) {
        let update = ProgressUpdate {
            goal_id: self.goal.id,
            criterion_id: None,
            kind: ProgressKind::from(kind),
            evidence,
        };
        self.record_progress(&[update], SessionId::new(), None);
    }

    fn record_tool_step(
        &self,
        signals: &[ToolProgressSignal],
        session_id: SessionId,
        turn_id: Option<TurnId>,
    ) {
        Self::record_tool_step(self, signals, session_id, turn_id);
    }

    fn evaluate_completion<'a>(
        &'a self,
        session_id: SessionId,
        turn_id: TurnId,
        assistant_text: &'a str,
    ) -> BoxFuture<'a, Result<GoalContinuationDecision, ProtocolError>> {
        Box::pin(async move {
            match Self::evaluate_completion(self, session_id, turn_id, assistant_text).await? {
                ContinuationDecision::Stop => Ok(GoalContinuationDecision::Stop),
                ContinuationDecision::Continue { reminder } => {
                    Ok(GoalContinuationDecision::Continue { reminder })
                }
                ContinuationDecision::Wait { reason } => {
                    Ok(GoalContinuationDecision::Wait { reason })
                }
            }
        })
    }

    fn fork_isolated(&self) -> Arc<dyn GoalMonitor> {
        Arc::new(self.fork_fresh())
    }

    fn consecutive_no_progress_turns(&self) -> u32 {
        self.snapshot().consecutive_no_progress_turns
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use harness_protocol::{GoalId, SessionId, TurnId};

    use super::*;

    struct FixedClock(i64);
    impl Clock for FixedClock {
        fn now_unix_ms(&self) -> i64 {
            self.0
        }
    }

    struct ToggleVerifier {
        accept: Arc<AtomicBool>,
        observed_progress: Arc<AtomicBool>,
    }

    impl GoalVerifier for ToggleVerifier {
        fn verify<'a>(
            &'a self,
            _goal: &'a GoalSpec,
            _snapshot: &'a ProgressSnapshot,
            _candidate_response: &'a str,
        ) -> BoxFuture<'a, Result<VerificationOutcome, ProtocolError>> {
            let accept = self.accept.load(Ordering::SeqCst);
            let observed = self.observed_progress.load(Ordering::SeqCst);
            Box::pin(async move {
                Ok(VerificationOutcome {
                    accepted: accept,
                    criterion_updates: if accept {
                        vec![(
                            "c1".into(),
                            AcceptanceStatus::Satisfied {
                                evidence: "verifier ok".into(),
                            },
                        )]
                    } else {
                        vec![(
                            "c1".into(),
                            AcceptanceStatus::Failed {
                                reason: "tests still failing".into(),
                            },
                        )]
                    },
                    summary: if accept {
                        "all checks passed".into()
                    } else {
                        "tests still failing".into()
                    },
                    observed_progress: observed,
                })
            })
        }
    }

    fn sample_goal() -> GoalSpec {
        GoalSpec {
            id: GoalId::new(),
            statement: "Fix build and pass unit tests".into(),
            acceptance: vec![AcceptanceCriterion {
                id: "c1".into(),
                description: "cargo test passes".into(),
                verification: VerificationLevel::Required,
            }],
        }
    }

    #[tokio::test]
    async fn verifier_rejection_triggers_bounded_continuation_and_stops_after_two_no_tool_turns() {
        let accept = Arc::new(AtomicBool::new(false));
        let observed = Arc::new(AtomicBool::new(false));
        let tracker = GoalTracker::new(
            sample_goal(),
            Arc::new(BoundedContinuationPolicy::enabled(2, 5)),
            Some(Arc::new(ToggleVerifier {
                accept: Arc::clone(&accept),
                observed_progress: Arc::clone(&observed),
            })),
            Arc::new(FixedClock(1_000)),
        );

        let sid = SessionId::new();
        let tid = TurnId::new();

        // First no-tool completion attempt rejected -> Continue (count = 1).
        let d1 = tracker
            .evaluate_completion(sid, tid, "done")
            .await
            .expect("d1");
        assert!(matches!(d1, ContinuationDecision::Continue { .. }));

        // Second no-tool completion attempt rejected -> Continue (count = 2).
        let d2 = tracker
            .evaluate_completion(sid, tid, "still done")
            .await
            .expect("d2");
        assert!(matches!(d2, ContinuationDecision::Continue { .. }));

        // Third consecutive no-tool attempt hits hard cap (2) -> Stop.
        let d3 = tracker
            .evaluate_completion(sid, tid, "really done")
            .await
            .expect("d3");
        assert_eq!(d3, ContinuationDecision::Stop);
        assert!(!tracker.snapshot().externally_verified);
    }

    #[tokio::test]
    async fn waiting_does_not_increment_stall_and_advance_resets_stall_counter() {
        let tracker = GoalTracker::new(
            sample_goal(),
            Arc::new(BoundedContinuationPolicy::enabled(2, 2)),
            None,
            Arc::new(FixedClock(2_000)),
        );
        let sid = SessionId::new();
        let tid = TurnId::new();

        // Tool success without progress signal increments stall.
        tracker.record_tool_step(&[], sid, Some(tid));
        assert_eq!(tracker.snapshot().consecutive_no_progress_turns, 1);

        // Explicit Waiting does not increment stall and yields Wait decision.
        tracker.record_tool_step(
            &[ToolProgressSignal {
                goal_id: None,
                criterion_id: None,
                kind: ToolProgressKind::Waiting,
                evidence: "job_123 running".into(),
            }],
            sid,
            Some(tid),
        );
        assert_eq!(tracker.snapshot().consecutive_no_progress_turns, 1);
        let d = tracker
            .evaluate_completion(sid, tid, "waiting")
            .await
            .expect("wait");
        assert_eq!(
            d,
            ContinuationDecision::Wait {
                reason: "job_123 running".into()
            }
        );

        // Confirmed Advanced clears waiting and resets stall to 0.
        tracker.record_tool_step(
            &[ToolProgressSignal {
                goal_id: None,
                criterion_id: Some("c1".into()),
                kind: ToolProgressKind::Advanced,
                evidence: "compiled cleanly".into(),
            }],
            sid,
            Some(tid),
        );
        let snap = tracker.snapshot();
        assert_eq!(snap.consecutive_no_progress_turns, 0);
        assert!(snap.waiting_reason.is_none());
        assert_eq!(snap.last_advanced_at_ms, Some(2_000));
    }

    #[tokio::test]
    async fn default_disabled_policy_stops_immediately_and_marks_unverified_without_verifier() {
        let tracker = GoalTracker::new(
            sample_goal(),
            Arc::new(BoundedContinuationPolicy::default()),
            None,
            Arc::new(FixedClock(3_000)),
        );
        let d = tracker
            .evaluate_completion(SessionId::new(), TurnId::new(), "finished")
            .await
            .expect("stop");
        assert_eq!(d, ContinuationDecision::Stop);
        let snap = tracker.snapshot();
        assert!(!snap.externally_verified);
        assert!(snap.self_reported_unverified);
    }
}
