//! Stateful goal tracker and [`GoalMonitor`] implementation.

use std::sync::{Arc, PoisonError, RwLock};

use harness_kernel::BoxFuture;
use harness_protocol::{
    Clock, CorrelationIds, GoalContinuationDecision, GoalId, GoalMonitor, ProtocolError, SessionId,
    SystemClock, ToolProgressKind, ToolProgressSignal, TurnId, event_kind, record_audit,
};

use crate::model::{
    AcceptanceStatus, GoalSpec, GoalVerifier, ProgressKind, ProgressSnapshot, ProgressUpdate,
};
use crate::policy::{ContinuationDecision, ContinuationPolicy};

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
