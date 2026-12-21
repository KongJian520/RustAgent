//! Dispatcher state-machine tests driven by a deterministic scripted executor.

use std::collections::VecDeque;
use std::sync::Mutex;

use harness_kernel::BoxFuture;
use harness_orch_blackboard::{
    DispatcherConfig, StopReason, TaskExecutor, TaskRequest, load_board, run, save_board,
};
use harness_protocol::{Board, IntentStatus, ProtocolError, TaskKind};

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
        task_time_budget_secs: None,
        max_parallel_explores: 1,
        bootstrap_provider: None,
        reason_provider: None,
        explore_provider: None,
        intent_lease_ms: 60_000,
        worker_name: "test-worker".into(),
        status_file: None,
        workspace_root: None,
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
            r#"{"fact":{"description":"the service is reachable"}}"#,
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
    let executor = ScriptedExecutor::new(vec![
        (
            TaskKind::Explore,
            r#"{"fact":{"description":"direction A produced result A"}}"#,
        ),
        (
            TaskKind::Explore,
            r#"{"fact":{"description":"direction B produced result B"}}"#,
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
            r#"{"fact":{"description":"explore result"}}"#,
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
