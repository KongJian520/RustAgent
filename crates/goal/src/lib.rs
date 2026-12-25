//! Goal specification, acceptance criteria, outcome-aware progress tracking,
//! external verification, and bounded continuation policies (`WP1`).
//!
//! Pure domain/policy crate depending only on `harness-protocol` and `harness-kernel`.

mod model;
mod plugin;
mod policy;
mod tracker;

pub use model::{
    AcceptanceCriterion, AcceptanceStatus, GoalSpec, GoalVerifier, ProgressKind, ProgressSnapshot,
    ProgressUpdate, VerificationLevel, VerificationOutcome,
};
pub use plugin::{CAP_GOAL_PLUGIN_ID, GoalCapabilityPlugin};
pub use policy::{BoundedContinuationPolicy, ContinuationDecision, ContinuationPolicy};
pub use tracker::GoalTracker;

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use harness_kernel::BoxFuture;
    use harness_protocol::{
        Clock, GoalId, ProtocolError, SessionId, ToolProgressKind, ToolProgressSignal, TurnId,
    };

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
