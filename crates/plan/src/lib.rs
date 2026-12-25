//! Generic dependency-aware plan engine with lanes, wait conditions, WIP caps, leases,
//! cancellation history, and bounded future-work expansion (`WP2`).

mod context;
mod model;
mod plugin;
mod store;
mod tools;

pub use context::{PLAN_SUMMARY_LABEL, PlanContextInterceptor};
pub use model::{
    CancelledPlanItem, FutureWorkGap, FutureWorkKind, FutureWorkNote, PlanConfig, PlanItem,
    PlanItemStatus, PlanState, WaitCondition,
};
pub use plugin::{CAP_PLAN_PLUGIN_ID, PlanCapabilityPlugin};
pub use store::{InMemoryPlanStore, PlanStore, SessionPlanStore, SqlitePlanStore};
pub use tools::{PLAN_READ, PLAN_UPDATE, PlanReadTool, PlanUpdateTool};

#[cfg(test)]
mod tests {
    use harness_protocol::{AgentId, GoalId, JobId, PlanItemId, SessionId};

    use super::*;

    fn item(key: &str, lane: &str, after: Vec<PlanItemId>) -> PlanItem {
        PlanItem {
            id: PlanItemId::new(),
            key: key.into(),
            title: format!("Task {key}"),
            description: String::new(),
            phase: "p1".into(),
            lane: lane.into(),
            status: PlanItemStatus::Pending,
            priority: 0,
            after,
            waiting_on: None,
            owner: None,
            lease_expires_at_ms: None,
        }
    }

    #[test]
    fn lanes_run_in_parallel_while_after_enforces_serial_order_and_rejects_cycles_and_dupes() {
        let mut plan = PlanState::new(PlanConfig {
            max_global_wip: 2,
            max_lane_wip: 1,
            default_lease_ms: 10_000,
            max_future_work_rounds: 2,
        });
        let a1 = item("a1", "lane_a", vec![]);
        let a1_id = a1.id;
        let a2 = item("a2", "lane_a", vec![a1_id]);
        let b1 = item("b1", "lane_b", vec![]);
        let b1_id = b1.id;

        plan.add_item(a1).expect("a1");
        plan.add_item(a2).expect("a2");
        plan.add_item(b1).expect("b1");

        // Duplicate key rejected.
        assert!(plan.add_item(item("a1", "lane_a", vec![])).is_err());
        // Dangling dependency rejected.
        assert!(
            plan.add_item(item("bad", "lane_a", vec![PlanItemId::new()]))
                .is_err()
        );
        // Cycle rejected.
        assert!(plan.update_dependencies(a1_id, vec![a1_id]).is_err());

        let agent_1 = AgentId::new();
        let agent_2 = AgentId::new();
        let c1 = plan.claim_next(agent_1, 1_000).expect("claim 1");
        let c2 = plan.claim_next(agent_2, 1_000).expect("claim 2");
        assert_ne!(c1.lane, c2.lane);
        // Global WIP (2) is full -> ready is empty.
        assert!(
            plan.ready_items(1_000).is_empty(),
            "global WIP limit must block ready items"
        );

        // Wrong owner cannot complete.
        assert!(plan.complete_item(c1.id, agent_2).is_err());

        // Lease expiration reclaims item.
        assert_eq!(plan.reclaim_expired_leases(12_000).len(), 2);
        assert_eq!(plan.ready_items(12_000).len(), 2);

        // Completing b1 succeeds; cancelling a1 does NOT satisfy a2's dependency.
        plan.claim_item(b1_id, agent_1, 12_000).expect("claim b1");
        plan.complete_item(b1_id, agent_1).expect("complete b1");
        plan.cancel_item(a1_id, "obsolete", "operator", 12_500)
            .expect("cancel a1");
        assert_eq!(plan.cancelled.len(), 1);
        assert!(
            plan.ready_items(12_500).is_empty(),
            "cancelled dependencies must not count as satisfied"
        );
    }

    #[test]
    fn wait_condition_blocks_item_until_resolved_and_sqlite_persists_atomically() {
        let store = SqlitePlanStore::open_in_memory("s1", PlanConfig::default()).expect("sqlite");
        let sid = SessionId::new();
        let job_id = JobId::new();
        let i1 = item("build", "ci", vec![]);
        let i1_id = i1.id;
        let i2 = item("docs", "docs", vec![]);

        store
            .mutate(|state| {
                state.add_item(i1)?;
                state.add_item(i2)?;
                state.set_waiting_on(i1_id, Some(WaitCondition::Job(job_id)))
            })
            .expect("setup");

        // Waiting lane does not block unrelated lane.
        let claimed = store
            .claim_next(sid, AgentId::new(), 1_000)
            .expect("claim")
            .expect("docs claimed");
        assert_eq!(claimed.key, "docs");

        // Resolving job promotes waiting item back to ready.
        let promoted = store
            .resolve_wait(sid, &WaitCondition::Job(job_id))
            .expect("resolve");
        assert_eq!(promoted, vec![i1_id]);
        let next = store
            .claim_next(sid, AgentId::new(), 1_100)
            .expect("claim 2")
            .expect("build claimed");
        assert_eq!(next.key, "build");
    }

    #[test]
    fn bounded_future_work_caps_at_two_rounds_and_keeps_optional_as_notes() {
        let mut plan = PlanState::new(PlanConfig::default());
        let goal = GoalId::new();

        let (added1, notes1) = plan.apply_future_work(
            goal,
            vec![
                FutureWorkGap {
                    key: "fix_1".into(),
                    title: "Fix 1".into(),
                    description: "req".into(),
                    lane: "default".into(),
                    kind: FutureWorkKind::Requested,
                },
                FutureWorkGap {
                    key: "opt_1".into(),
                    title: "Opt 1".into(),
                    description: "nice to have".into(),
                    lane: "default".into(),
                    kind: FutureWorkKind::Optional,
                },
            ],
        );
        assert_eq!(added1.len(), 1);
        assert_eq!(notes1.len(), 1);

        let (added2, _) = plan.apply_future_work(
            goal,
            vec![FutureWorkGap {
                key: "fix_2".into(),
                title: "Fix 2".into(),
                description: "necessary".into(),
                lane: "default".into(),
                kind: FutureWorkKind::Necessary,
            }],
        );
        assert_eq!(added2.len(), 1);

        // Round 3 exceeds cap -> recorded only as note, never active todo.
        let (added3, notes3) = plan.apply_future_work(
            goal,
            vec![FutureWorkGap {
                key: "fix_3".into(),
                title: "Fix 3".into(),
                description: "overflow".into(),
                lane: "default".into(),
                kind: FutureWorkKind::Requested,
            }],
        );
        assert!(
            added3.is_empty(),
            "future-work expansion must stop at the round limit"
        );
        assert_eq!(notes3.len(), 1);
    }
}
