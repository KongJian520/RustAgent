//! Dispatcher state-machine tests driven by a deterministic scripted executor.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::Notify;

use harness_goal::{
    AcceptanceCriterion, BoundedContinuationPolicy, GoalSpec, GoalTracker, VerificationLevel,
};
use harness_kernel::BoxFuture;
use harness_orch_blackboard::{
    Board, CompletionGuard, CompletionVerdict, DispatcherConfig, ExternalFact, IntentStatus,
    StopReason, TaskExecutor, TaskKind, TaskRequest, load_board, run, save_board,
};
use harness_protocol::{GoalId, ProtocolError, SessionInbox};

struct ScriptedExecutor {
    steps: Mutex<VecDeque<(TaskKind, String)>>,
    prompts: Mutex<Vec<TaskRequest>>,
}

impl ScriptedExecutor {
    fn new(steps: Vec<(TaskKind, &str)>) -> Self {
        Self {
            steps: Mutex::new(
                steps
                    .into_iter()
                    .map(|(kind, text)| (kind, text.to_owned()))
                    .collect(),
            ),
            prompts: Mutex::new(Vec::new()),
        }
    }
}

impl TaskExecutor for ScriptedExecutor {
    fn execute(&self, request: TaskRequest) -> BoxFuture<'_, Result<String, ProtocolError>> {
        Box::pin(async move {
            self.prompts.lock().expect("prompts").push(request.clone());
            let (kind, text) = self
                .steps
                .lock()
                .expect("steps")
                .pop_front()
                .expect("scripted executor ran out of steps");
            assert_eq!(kind, request.kind, "task kind sequence mismatch");
            Ok(text)
        })
    }
}

fn config() -> DispatcherConfig {
    DispatcherConfig {
        bootstrap_enabled: true,
        max_iterations: 16,
        max_intents_per_reason: 3,
        time_budget_secs: None,
        time_budget_extension_secs: None,
        hint_provider: None,
        bootstrap_timeout_secs: Some(120),
        bootstrap_conclude_timeout_secs: Some(30),
        reason_timeout_secs: Some(120),
        explore_timeout_secs: Some(600),
        explore_conclude_timeout_secs: Some(120),
        max_parallel_explores: 1,
        initial_parallel_explores: 1,
        escalate_after_futile_rounds: 2,
        bootstrap_provider: None,
        reason_provider: None,
        explore_provider: None,
        intent_lease_ms: 60_000,
        max_in_progress_per_lane: 1,
        worker_name: "test-worker".into(),
        status_file: None,
        workspace_root: None,
        completion_guard: None,
        goal_tracker: None,
        inbox: None,
        board_observer: None,
    }
}

#[tokio::test]
async fn full_loop_bootstraps_reasons_explores_and_completes() {
    let mut board = Board::new("proj-1", "10.0.0.1 is in scope", "get the admin flag");
    let executor = ScriptedExecutor::new(vec![
        (
            TaskKind::Bootstrap,
            r#"{"fact":{"description":"port 80 is open on 10.0.0.1","evidence":["nmap -p-"]}}"#,
        ),
        (
            TaskKind::Reason,
            r#"{"intents":[{"from":["f2"],"description":"probe the web app on port 80"}]}"#,
        ),
        (
            TaskKind::Explore,
            r#"{"fact":{"description":"/admin exposes a login form","evidence":["curl -i /admin"]}}"#,
        ),
        (
            TaskKind::Reason,
            r#"{"complete":{"from":["f2","f3"],"description":"the facts show the admin surface and its login"}}"#,
        ),
    ]);

    let report = run(&executor, &config(), &mut board).await.expect("run");

    assert_eq!(report.stop_reason, StopReason::Completed);
    assert_eq!(
        report
            .tasks
            .iter()
            .map(|task| task.kind)
            .collect::<Vec<_>>(),
        vec![
            TaskKind::Bootstrap,
            TaskKind::Reason,
            TaskKind::Explore,
            TaskKind::Reason
        ]
    );
    assert!(
        report.tasks.iter().all(|task| task.ok),
        "{:?}",
        report.tasks
    );

    let final_board = &report.board;
    assert!(final_board.completion.is_some());
    assert_eq!(final_board.facts.len(), 3);
    let fact3 = final_board.fact("f3").expect("f3");
    assert_eq!(fact3.from_intent.as_deref(), Some("i1"));
    assert_eq!(fact3.from_facts, vec!["f2".to_owned()]);
    let intent = final_board.intent("i1").expect("i1");
    assert_eq!(intent.status, IntentStatus::Concluded);
    assert_eq!(intent.conclusion_fact.as_deref(), Some("f3"));
    assert_eq!(intent.worker.as_deref(), Some("test-worker"));

    let prompts = executor.prompts.lock().expect("prompts");
    assert!(prompts[0].prompt.contains("Task: BOOTSTRAP"));
    assert!(prompts[0].prompt.contains("10.0.0.1 is in scope"));
    assert!(prompts[1].prompt.contains("Task: REASON"));
    assert!(prompts[1].prompt.contains("[f2] port 80 is open"));
    assert!(prompts[2].prompt.contains("Task: EXPLORE"));
    assert!(prompts[2].prompt.contains("id: i1"));
    assert!(prompts[2].prompt.contains("from facts: f2"));
    assert!(
        prompts[3]
            .prompt
            .contains("[f3] /admin exposes a login form")
    );
}

#[tokio::test]
async fn reason_caps_intents_and_abandoned_directions_do_not_stall_the_board() {
    let mut board = Board::new("proj-2", "origin", "goal");
    let cfg = DispatcherConfig {
        bootstrap_enabled: false,
        max_intents_per_reason: 2,
        ..config()
    };
    let executor = ScriptedExecutor::new(vec![
        (
            TaskKind::Reason,
            r#"{"intents":[
                {"from":["f1"],"description":"direction one"},
                {"from":["f1"],"description":"direction two"},
                {"from":["f1"],"description":"direction three"}
            ]}"#,
        ),
        (
            TaskKind::Explore,
            r#"{"abandon":true,"reason":"dead end after testing"}"#,
        ),
        (TaskKind::Reason, "{}"),
        (
            TaskKind::Explore,
            r#"{"fact":{"description":"direction two yielded a credential leak","evidence":["curl"]}}"#,
        ),
        (
            TaskKind::Reason,
            r#"{"complete":{"from":["f2"],"description":"the leaked credential satisfies the goal"}}"#,
        ),
    ]);

    let report = run(&executor, &cfg, &mut board).await.expect("run");

    assert_eq!(report.stop_reason, StopReason::Completed);
    assert_eq!(
        report
            .tasks
            .iter()
            .map(|task| task.kind)
            .collect::<Vec<_>>(),
        vec![
            TaskKind::Reason,
            TaskKind::Explore,
            TaskKind::Reason,
            TaskKind::Explore,
            TaskKind::Reason
        ]
    );
    // Only max_intents_per_reason directions were accepted.
    assert_eq!(report.board.intents.len(), 2);
    let first = report.board.intent("i1").expect("i1");
    assert_eq!(first.status, IntentStatus::Abandoned);
    assert_eq!(
        first.conclusion_note.as_deref(),
        Some("dead end after testing")
    );
    let second = report.board.intent("i2").expect("i2");
    assert_eq!(second.status, IntentStatus::Concluded);
    assert!(report.board.completion.is_some());
    assert!(
        report.tasks.iter().all(|task| task.ok),
        "{:?}",
        report.tasks
    );
}

#[tokio::test]
async fn unparseable_reason_output_is_recorded_and_run_stops_without_progress() {
    let mut board = Board::new("proj-3", "origin", "goal");
    let cfg = DispatcherConfig {
        bootstrap_enabled: false,
        ..config()
    };
    let executor = ScriptedExecutor::new(vec![(TaskKind::Reason, "I am not sure what to do.")]);

    let report = run(&executor, &cfg, &mut board).await.expect("run");
    assert_eq!(report.stop_reason, StopReason::NoProgress);
    assert_eq!(report.tasks.len(), 1);
    assert!(!report.tasks[0].ok);
    assert!(
        report.tasks[0]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("parse error"))
    );
    assert_eq!(report.board.revision, 1, "no mutation on failed parse");
}

#[tokio::test]
async fn unknown_fact_reference_surfaces_as_board_error() {
    let mut board = Board::new("proj-4", "origin", "goal");
    let executor = ScriptedExecutor::new(vec![(
        TaskKind::Bootstrap,
        r#"{"complete":{"from":["f99"],"description":"invented a fact"}}"#,
    )]);
    let err = run(&executor, &config(), &mut board)
        .await
        .expect_err("must reject unknown fact");
    assert!(err.to_string().contains("f99"), "{err}");
}

#[tokio::test]
async fn board_snapshot_roundtrips_through_disk() {
    let mut board = Board::new("proj-5", "origin", "goal");
    board
        .add_hint("try the default password", "operator")
        .expect("hint");
    let dir = std::env::temp_dir().join(format!(
        "harness-board-{}",
        harness_protocol::SessionId::new()
    ));
    let path = dir.join("board.json");
    save_board(&path, &board).expect("save");
    let loaded = load_board(&path).expect("load");
    assert_eq!(loaded, board);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn writes_a_live_status_snapshot_at_task_boundaries() {
    let mut board = Board::new("proj-status", "origin", "goal");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let status_path = std::env::temp_dir().join(format!("harness-status-{nanos}.json"));
    let mut cfg = config();
    cfg.status_file = Some(status_path.clone());
    let executor = ScriptedExecutor::new(vec![
        (
            TaskKind::Bootstrap,
            r#"{"fact":{"description":"the service is reachable","evidence":["ping"]}}"#,
        ),
        (
            TaskKind::Reason,
            r#"{"complete":{"from":["f2"],"description":"reachable is enough for this test"}}"#,
        ),
    ]);

    let report = run(&executor, &cfg, &mut board).await.expect("run");
    assert_eq!(report.stop_reason, StopReason::Completed);
    let text = std::fs::read_to_string(&status_path).expect("status snapshot");
    let value: serde_json::Value = serde_json::from_str(&text).expect("valid status json");
    assert_eq!(value["project_id"], "proj-status");
    assert_eq!(value["state"], "completed");
    assert_eq!(value["completed"], true);
    assert_eq!(value["facts"], 2);
    assert_eq!(value["tasks_done"], 2);
    assert!(value["elapsed_ms"].is_u64());
    assert_eq!(value["task_kind"], serde_json::Value::Null);
    let _ = std::fs::remove_file(&status_path);
}

#[tokio::test]
async fn explores_multiple_open_intents_in_one_parallel_batch() {
    let mut board = Board::new("proj-parallel", "origin", "goal");
    board
        .add_fact("a confirmed lead", Vec::new(), Vec::new(), "tester")
        .expect("fact");
    board
        .add_intent(vec!["f2".into()], "investigate direction A", "tester")
        .expect("intent A");
    board
        .add_intent(vec!["f2".into()], "investigate direction B", "tester")
        .expect("intent B");

    let mut cfg = config();
    cfg.bootstrap_enabled = false;
    cfg.max_parallel_explores = 2;
    cfg.initial_parallel_explores = 2;
    let executor = ScriptedExecutor::new(vec![
        (
            TaskKind::Explore,
            r#"{"fact":{"description":"direction A produced result A","evidence":["probe A"]}}"#,
        ),
        (
            TaskKind::Explore,
            r#"{"fact":{"description":"direction B produced result B","evidence":["probe B"]}}"#,
        ),
        (
            TaskKind::Reason,
            r#"{"complete":{"from":["f2","f3","f4"],"description":"both branches closed the goal"}}"#,
        ),
    ]);

    let report = run(&executor, &cfg, &mut board).await.expect("run");
    assert_eq!(report.stop_reason, StopReason::Completed);
    assert_eq!(
        report
            .tasks
            .iter()
            .map(|task| task.kind)
            .collect::<Vec<_>>(),
        vec![TaskKind::Explore, TaskKind::Explore, TaskKind::Reason],
        "both open intents must be dispatched in the same parallel batch"
    );
    assert!(
        report.tasks.iter().all(|task| task.ok),
        "{:?}",
        report.tasks
    );
    assert_eq!(
        report.board.intent("i1").expect("i1").status,
        IntentStatus::Concluded
    );
    assert_eq!(
        report.board.intent("i2").expect("i2").status,
        IntentStatus::Concluded
    );
    assert_eq!(report.board.facts.len(), 4);
    assert!(report.board.completion.is_some());
    let prompts = executor.prompts.lock().expect("prompts");
    assert!(prompts[0].prompt.contains("id: i1"));
    assert!(prompts[1].prompt.contains("id: i2"));
}

#[tokio::test]
async fn task_provider_routing_is_passed_to_task_requests() {
    let mut board = Board::new("proj-routing", "origin", "goal");
    let mut cfg = config();
    cfg.bootstrap_provider = Some("flash".into());
    cfg.reason_provider = Some("pro".into());
    cfg.explore_provider = Some("mid".into());
    let executor = ScriptedExecutor::new(vec![
        (
            TaskKind::Bootstrap,
            r#"{"fact":{"description":"lead found","evidence":["probe"]}}"#,
        ),
        (
            TaskKind::Reason,
            r#"{"intents":[{"from":["f2"],"description":"follow up"}]}"#,
        ),
        (
            TaskKind::Explore,
            r#"{"fact":{"description":"explore result","evidence":["probe"]}}"#,
        ),
        (
            TaskKind::Reason,
            r#"{"complete":{"from":["f2","f3"],"description":"done"}}"#,
        ),
    ]);
    let report = run(&executor, &cfg, &mut board).await.expect("run");
    assert_eq!(report.stop_reason, StopReason::Completed);
    let prompts = executor.prompts.lock().expect("prompts");
    let providers: Vec<Option<&str>> = prompts
        .iter()
        .map(|request| request.provider.as_deref())
        .collect();
    assert_eq!(
        providers,
        vec![Some("flash"), Some("pro"), Some("mid"), Some("pro")]
    );
}

struct GatedStreamingExecutor {
    release_i2: Arc<Notify>,
    started: Mutex<Vec<String>>,
}

impl TaskExecutor for GatedStreamingExecutor {
    fn execute(&self, request: TaskRequest) -> BoxFuture<'_, Result<String, ProtocolError>> {
        Box::pin(async move {
            if request.kind == TaskKind::Reason {
                self.started.lock().expect("started").push("reason".into());
                return Ok(
                    r#"{"complete":{"from":["f3","f4"],"description":"all branches finished"}}"#
                        .into(),
                );
            }
            assert_eq!(request.kind, TaskKind::Explore);
            let intent = ["i1", "i2", "i3"]
                .into_iter()
                .find(|id| request.prompt.contains(&format!("id: {id}")))
                .expect("explore prompt contains intent id")
                .to_owned();
            self.started.lock().expect("started").push(intent.clone());
            match intent.as_str() {
                "i1" => Ok(
                    r#"{"fact":{"description":"fast branch i1","evidence":["probe i1"]}}"#.into(),
                ),
                "i2" => {
                    self.release_i2.notified().await;
                    Ok(
                        r#"{"fact":{"description":"slow branch i2","evidence":["probe i2"]}}"#
                            .into(),
                    )
                }
                "i3" => Ok(
                    r#"{"fact":{"description":"refill branch i3","evidence":["probe i3"]}}"#.into(),
                ),
                other => panic!("unexpected intent {other}"),
            }
        })
    }
}

#[tokio::test]
async fn streaming_explore_pauses_refill_after_new_fact_until_inflight_drains() {
    let mut board = Board::new("proj-streaming", "origin", "goal");
    board
        .add_fact("a confirmed lead", Vec::new(), Vec::new(), "tester")
        .expect("fact");
    for (from, description) in [
        (vec!["f2".into()], "fast branch i1"),
        (vec!["f2".into()], "gated branch i2"),
        (vec!["f2".into()], "refill branch i3"),
    ] {
        board
            .add_intent(from, description, "tester")
            .expect("intent");
    }

    let release_i2 = Arc::new(Notify::new());
    let executor = Arc::new(GatedStreamingExecutor {
        release_i2: Arc::clone(&release_i2),
        started: Mutex::new(Vec::new()),
    });
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("ai-harness-stream-{stamp}"));
    std::fs::create_dir_all(&dir).expect("status dir");
    let status_path = dir.join("status.json");
    let mut cfg = config();
    cfg.bootstrap_enabled = false;
    cfg.max_parallel_explores = 2;
    cfg.initial_parallel_explores = 2;
    cfg.status_file = Some(status_path.clone());

    let task_executor = Arc::clone(&executor);
    let handle = tokio::spawn(async move { run(task_executor.as_ref(), &cfg, &mut board).await });

    // Wait until both initial explores have started, then let the fast one finish.
    for _ in 0..300 {
        if executor.started.lock().expect("started").len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    // i1 produced a new fact (board revision bumped). The dispatcher must stop refilling
    // slots while i2 is still in flight, then Reason instead of starting stale intent i3.
    assert_eq!(
        executor.started.lock().expect("started").clone(),
        vec!["i1", "i2"],
        "stale intent i3 must not be started after a new fact bumped the revision"
    );

    release_i2.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(3), handle)
        .await
        .expect("dispatcher finishes after gated worker is released")
        .expect("join")
        .expect("run");
    assert_eq!(result.stop_reason, StopReason::Completed);
    assert_eq!(
        executor.started.lock().expect("started").clone(),
        vec!["i1", "i2", "reason"]
    );
    assert_eq!(
        result.tasks.len(),
        3,
        "two explores + one replanning reason"
    );
    assert_eq!(result.board.facts.len(), 4);
    assert_eq!(
        result.board.intent("i2").expect("i2").status,
        IntentStatus::Concluded
    );
    assert_eq!(
        result.board.intent("i3").expect("i3").status,
        IntentStatus::Open,
        "stale intent remains open for the replanned graph"
    );
    let _ = std::fs::remove_dir_all(dir);
}

struct GatedAbandonExecutor {
    release_i2: Arc<Notify>,
    started: Mutex<Vec<String>>,
}

impl TaskExecutor for GatedAbandonExecutor {
    fn execute(&self, request: TaskRequest) -> BoxFuture<'_, Result<String, ProtocolError>> {
        Box::pin(async move {
            if request.kind == TaskKind::Reason {
                self.started.lock().expect("started").push("reason".into());
                return Ok(
                    r#"{"complete":{"from":["f3","f4"],"description":"all branches finished"}}"#
                        .into(),
                );
            }
            assert_eq!(request.kind, TaskKind::Explore);
            let intent = ["i1", "i2", "i3"]
                .into_iter()
                .find(|id| request.prompt.contains(&format!("id: {id}")))
                .expect("explore prompt contains intent id")
                .to_owned();
            self.started.lock().expect("started").push(intent.clone());
            match intent.as_str() {
                "i1" => Ok(r#"{"abandon":true,"reason":"dead end"}"#.into()),
                "i2" => {
                    self.release_i2.notified().await;
                    Ok(
                        r#"{"fact":{"description":"slow branch i2","evidence":["probe i2"]}}"#
                            .into(),
                    )
                }
                "i3" => Ok(
                    r#"{"fact":{"description":"refill branch i3","evidence":["probe i3"]}}"#.into(),
                ),
                other => panic!("unexpected intent {other}"),
            }
        })
    }
}

#[tokio::test]
async fn streaming_explore_still_refills_after_abandon_while_other_explore_is_inflight() {
    let mut board = Board::new("proj-streaming-abandon", "origin", "goal");
    board
        .add_fact("a confirmed lead", Vec::new(), Vec::new(), "tester")
        .expect("fact");
    for description in ["dead end i1", "gated branch i2", "refill branch i3"] {
        board
            .add_intent(vec!["f2".into()], description, "tester")
            .expect("intent");
    }
    let release_i2 = Arc::new(Notify::new());
    let executor = Arc::new(GatedAbandonExecutor {
        release_i2: Arc::clone(&release_i2),
        started: Mutex::new(Vec::new()),
    });
    let mut cfg = config();
    cfg.bootstrap_enabled = false;
    cfg.max_parallel_explores = 2;
    cfg.initial_parallel_explores = 2;
    let mut board_for_task = board.clone();
    let handle = {
        let executor = Arc::clone(&executor);
        let cfg = cfg.clone();
        tokio::spawn(async move { run(executor.as_ref(), &cfg, &mut board_for_task).await })
    };
    let mut saw_i3 = false;
    for _ in 0..300 {
        if executor
            .started
            .lock()
            .expect("started")
            .iter()
            .any(|id| id == "i3")
        {
            saw_i3 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        saw_i3,
        "abandon (no new fact) must allow refilling i3 while i2 is in flight"
    );
    assert!(
        executor
            .started
            .lock()
            .expect("started")
            .contains(&"i2".to_owned())
    );
    release_i2.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(3), handle)
        .await
        .expect("dispatcher finishes")
        .expect("join")
        .expect("run");
    assert_eq!(result.stop_reason, StopReason::Completed);
    assert_eq!(
        executor
            .started
            .lock()
            .expect("started")
            .split_last()
            .map(|(last, _)| last.clone()),
        Some("reason".to_owned())
    );
}

#[derive(Debug)]
struct QuotaGuard {
    hits: std::sync::atomic::AtomicUsize,
    external_facts: Mutex<Vec<ExternalFact>>,
}

impl CompletionGuard for QuotaGuard {
    fn drain_external_facts(&self) -> Vec<ExternalFact> {
        std::mem::take(&mut *self.external_facts.lock().expect("facts"))
    }

    fn short_circuit_completion(&self) -> Option<String> {
        (self.hits.load(std::sync::atomic::Ordering::SeqCst) >= 2)
            .then(|| "all 2/2 external goals verified".to_owned())
    }

    fn validate_completion(&self, _board: &Board) -> CompletionVerdict {
        let count = self.hits.load(std::sync::atomic::Ordering::SeqCst);
        if count < 2 {
            CompletionVerdict::Reject(format!("only {count}/2 goals verified so far"))
        } else {
            CompletionVerdict::Allow
        }
    }
}

#[tokio::test]
async fn completion_guard_rejects_premature_complete_and_short_circuits_when_quota_met() {
    let guard = Arc::new(QuotaGuard {
        hits: std::sync::atomic::AtomicUsize::new(1),
        external_facts: Mutex::new(vec![ExternalFact::new(
            "Verified goal 1/2",
            vec!["submit_flag".to_owned()],
            vec!["flag".to_owned()],
        )]),
    });
    let mut board = Board::new("proj-guard", "origin", "reach 2 goals");
    let cfg = DispatcherConfig {
        bootstrap_enabled: false,
        completion_guard: Some(Arc::clone(&guard) as Arc<dyn CompletionGuard>),
        ..config()
    };
    let executor = ScriptedExecutor::new(vec![
        (
            TaskKind::Reason,
            r#"{"complete":{"from":["f1"],"description":"premature claim"}}"#,
        ),
        (
            TaskKind::Reason,
            r#"{"intents":[{"from":["f2"],"description":"find second goal"}]}"#,
        ),
    ]);

    // Step 1: Reason tries to complete prematurely -> rejected and hint added.
    // Step 2: Reason opens an intent, then we simulate external quota completion before Explore.
    let mut partial_cfg = cfg.clone();
    partial_cfg.max_iterations = 2;
    let report = run(&executor, &partial_cfg, &mut board).await.expect("run");
    assert_eq!(report.stop_reason, StopReason::MaxIterations);
    assert!(board.completion.is_none());
    assert!(
        board
            .facts
            .iter()
            .any(|f| f.description == "Verified goal 1/2")
    );
    assert!(board.hints.iter().any(|h| h.content.contains("1/2")));

    // Now external state reaches 2/2 -> next run short-circuits immediately without calling executor.
    guard.hits.store(2, std::sync::atomic::Ordering::SeqCst);
    let empty_exec = ScriptedExecutor::new(Vec::new());
    let final_report = run(&empty_exec, &cfg, &mut board)
        .await
        .expect("short-circuit");
    assert_eq!(final_report.stop_reason, StopReason::Completed);
    assert!(final_report.tasks.is_empty());
    assert!(board.completion.is_some());
}

#[tokio::test]
async fn completion_guard_progress_and_rejections_bridge_to_goal_tracker_and_inbox() {
    let tracker = Arc::new(GoalTracker::with_system_clock(
        GoalSpec {
            id: GoalId::new(),
            statement: "bridge test".into(),
            acceptance: vec![AcceptanceCriterion {
                id: "done".into(),
                description: "completion verified".into(),
                verification: VerificationLevel::Required,
            }],
        },
        Arc::new(BoundedContinuationPolicy::default()),
        None,
    ));
    let inbox = Arc::new(SessionInbox::new(16));
    let guard = Arc::new(QuotaGuard {
        hits: std::sync::atomic::AtomicUsize::new(1),
        external_facts: Mutex::new(vec![ExternalFact::new(
            "Verified goal 1/2",
            vec!["submit_flag".to_owned()],
            vec!["flag".to_owned()],
        )]),
    });
    let mut board = Board::new("proj-guard-bridge", "origin", "reach 2 goals");
    let cfg = DispatcherConfig {
        bootstrap_enabled: false,
        max_iterations: 1,
        completion_guard: Some(Arc::clone(&guard) as Arc<dyn CompletionGuard>),
        goal_tracker: Some(Arc::clone(&tracker)),
        inbox: Some(Arc::clone(&inbox)),
        ..config()
    };
    let executor = ScriptedExecutor::new(vec![(
        TaskKind::Reason,
        r#"{"complete":{"from":["f1"],"description":"premature claim"}}"#,
    )]);
    let report = run(&executor, &cfg, &mut board).await.expect("run");
    assert_eq!(report.stop_reason, StopReason::MaxIterations);
    let snapshot = tracker.snapshot();
    assert!(
        snapshot.last_advanced_at_ms.is_some(),
        "external guard fact should count as goal progress"
    );
    assert!(
        snapshot.consecutive_no_progress_turns >= 1,
        "rejected completion should record stalled progress"
    );
    let notices = inbox.drain_ready(i64::MAX, 16);
    assert!(notices.iter().any(|notice| {
        notice.content.contains("Completion claim rejected")
            || notice.content.contains("externally verified fact")
    }));
}

struct TransientErrorExecutor;

impl TaskExecutor for TransientErrorExecutor {
    fn execute(&self, _request: TaskRequest) -> BoxFuture<'_, Result<String, ProtocolError>> {
        Box::pin(async {
            Err(ProtocolError::Tool {
                tool: "provider".into(),
                call_id: None,
                message: "HTTP 503 Service Unavailable: no_healthy_account".into(),
            })
        })
    }
}

#[tokio::test]
async fn transient_provider_errors_release_intent_and_stop_cleanly() {
    let mut board = Board::new("proj-503", "origin", "goal");
    board
        .add_intent(vec!["f1".into()], "keep me open on 503", "tester")
        .expect("intent");
    let mut cfg = config();
    cfg.bootstrap_enabled = false;
    let executor = TransientErrorExecutor;

    let report = run(&executor, &cfg, &mut board).await.expect("run");
    assert_eq!(report.stop_reason, StopReason::NoProgress);
    assert_eq!(report.tasks.len(), 3);
    assert_eq!(
        report.board.intent("i1").expect("i1").status,
        IntentStatus::Open,
        "transient upstream errors must not abandon open intents"
    );
}
