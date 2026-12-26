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
