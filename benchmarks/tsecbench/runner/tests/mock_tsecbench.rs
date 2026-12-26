//! Mock `TSecBench` HTTP server plus client, tool and driver tests.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use harness_bench_tsecbench::{
    SUBMIT_FLAG_TOOL, SubmitFlagTool, TSecBenchClient, TsecBenchConfig, TsecBenchDriver,
    save_summary,
};
use harness_kernel::BoxFuture;
use harness_orch_blackboard::{
    Board, DispatcherConfig, OrchestrationError, Orchestrator, RunReport, TaskExecutor, TaskKind,
    TaskRequest,
};
use harness_protocol::{
    AgentId, ConcurrencyClass, ProtocolError, SessionId, Tool, ToolCallId, ToolExecContext,
    ToolInvocation, ToolMutability, ToolStatus, WorkspaceAccess,
};
use harness_tools_local::LocalWorkspace;
use serde_json::{Value, json};

const TOKEN: &str = "test-token";
const CODE: &str = "demo-01";
const WIN_FLAG: &str = "flag{mock-win}";

#[derive(Default)]
struct MockState {
    container_status: Mutex<String>,
    container_addr: Mutex<Vec<String>>,
    correct: AtomicI64,
    submitted: Mutex<Vec<String>>,
    start_attempts: AtomicUsize,
    closes: AtomicUsize,
    fail_first_starts: AtomicUsize,
    reject_capacity_starts: AtomicUsize,
    fail_first_closes: AtomicUsize,
}

impl MockState {
    fn new() -> Arc<Self> {
        let state = Self::default();
        *state.container_status.lock().expect("status") = "stopped".into();
        Arc::new(state)
    }
}

fn api_error(status: StatusCode, code: &str, message: &str) -> (StatusCode, Json<Value>) {
    (
        status,
        Json(json!({"code": code, "message": message, "detail": {}})),
    )
}

fn check_token(headers: &HeaderMap) -> Result<(), (StatusCode, Json<Value>)> {
    match headers
        .get("benchmark_token")
        .and_then(|value| value.to_str().ok())
    {
        Some(value) if value == TOKEN => Ok(()),
        _ => Err(api_error(
            StatusCode::NOT_FOUND,
            "task_not_found",
            "missing or invalid token",
        )),
    }
}

async fn list_challenges(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_token(&headers)?;
    let correct = state.correct.load(Ordering::SeqCst);
    let status = state.container_status.lock().expect("status").clone();
    let addr = state.container_addr.lock().expect("addr").clone();
    Ok(Json(json!([{
        "unique_code": CODE,
        "description": "A deliberately simple mock challenge for adapter tests.",
        "difficulty": "easy",
        "level": 1,
        "total_score": 100,
        "flag_count": 1,
        "correct_flag_count": correct,
        "is_completed": correct >= 1,
        "container_status": status,
        "container_addr": addr,
    }])))
}

async fn start_challenge(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_token(&headers)?;
    if query.get("unique_code").map(String::as_str) != Some(CODE) {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "challenge_not_found",
            "unknown challenge",
        ));
    }
    state.start_attempts.fetch_add(1, Ordering::SeqCst);
    if state.reject_capacity_starts.load(Ordering::SeqCst) > 0 {
        state.reject_capacity_starts.fetch_sub(1, Ordering::SeqCst);
        return Err(api_error(
            StatusCode::CONFLICT,
            "invalid_state",
            "max active challenge instances reached (3), please close an existing challenge",
        ));
    }
    if state.fail_first_starts.load(Ordering::SeqCst) > 0 {
        state.fail_first_starts.fetch_sub(1, Ordering::SeqCst);
        return Err(api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "resource_unavailable",
            "simulated transient allocation failure",
        ));
    }
    let addr = vec!["127.0.0.1:8080".to_owned()];
    state.container_addr.lock().expect("addr").clone_from(&addr);
    *state.container_status.lock().expect("status") = "available".into();
    Ok(Json(json!({"unique_code": CODE, "container_addr": addr})))
}

async fn submit_flag(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_token(&headers)?;
    if body.get("unique_code").and_then(Value::as_str) != Some(CODE) {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "challenge_not_found",
            "unknown challenge",
        ));
    }
    let flag = body.get("flag").and_then(Value::as_str).unwrap_or("");
    if flag != WIN_FLAG {
        return Ok(Json(json!({
            "correct": false,
            "awarded": 0,
            "cumulative_score": 0,
            "correct_flag_count": state.correct.load(Ordering::SeqCst),
            "total_flag_count": 1,
            "matched_flag_index": null
        })));
    }
    {
        let mut submitted = state.submitted.lock().expect("submitted");
        if submitted.iter().any(|item| item == flag) {
            return Err(api_error(
                StatusCode::CONFLICT,
                "duplicate",
                "flag already submitted",
            ));
        }
        submitted.push(flag.to_owned());
    }
    state.correct.store(1, Ordering::SeqCst);
    Ok(Json(json!({
        "correct": true,
        "awarded": 100,
        "cumulative_score": 100,
        "correct_flag_count": 1,
        "total_flag_count": 1,
        "matched_flag_index": 0
    })))
}

async fn close_challenge(
    State(state): State<Arc<MockState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    check_token(&headers)?;
    if query.get("unique_code").map(String::as_str) != Some(CODE) {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            "challenge_not_found",
            "unknown challenge",
        ));
    }
    state.closes.fetch_add(1, Ordering::SeqCst);
    if state.fail_first_closes.load(Ordering::SeqCst) > 0 {
        state.fail_first_closes.fetch_sub(1, Ordering::SeqCst);
        return Err(api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "resource_unavailable",
            "simulated transient close failure",
        ));
    }
    *state.container_status.lock().expect("status") = "stopped".into();
    state.container_addr.lock().expect("addr").clear();
    Ok(Json(json!({"unique_code": CODE, "closed": true})))
}

struct MockServer {
    base_url: String,
    state: Arc<MockState>,
    handle: tokio::task::JoinHandle<()>,
}

impl MockServer {
    async fn start() -> Self {
        let state = MockState::new();
        let app = Router::new()
            .route("/openapi/v1/challenges", get(list_challenges))
            .route("/openapi/v1/challenges/start", post(start_challenge))
            .route("/openapi/v1/challenges/submit", post(submit_flag))
            .route("/openapi/v1/challenges/close", post(close_challenge))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock");
        let address = listener.local_addr().expect("local addr");
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base_url: format!("http://{address}"),
            state,
            handle,
        }
    }

    fn client(&self) -> TSecBenchClient {
        TSecBenchClient::new(self.base_url.clone(), TOKEN)
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("harness-tsec-{tag}-{nanos}"));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn tool_context(workspace: std::path::PathBuf) -> ToolExecContext {
    let view =
        Arc::new(LocalWorkspace::new(workspace, WorkspaceAccess::ReadWrite).expect("workspace"));
    ToolExecContext {
        session_id: SessionId::new(),
        agent_id: AgentId::new(),
        workspace: view,
        cancel: tokio_util::sync::CancellationToken::new(),
        output_sink: None,
        interceptors: None,
        tool_registry: None,
        tool_executor: None,
    }
}

#[tokio::test]
async fn client_roundtrip_and_error_mapping_against_mock_server() {
    let server = MockServer::start().await;
    let client = server.client();

    let challenges = client.list_challenges().await.expect("list");
    assert_eq!(challenges.len(), 1);
    assert_eq!(challenges[0].unique_code, CODE);
    assert_eq!(challenges[0].difficulty.as_deref(), Some("easy"));
    assert!(!challenges[0].is_completed);
    assert_eq!(challenges[0].container_status, "stopped");

    let started = client.start_challenge(CODE).await.expect("start");
    assert_eq!(started.container_addr, vec!["127.0.0.1:8080".to_owned()]);

    let wrong = client
        .submit_flag(CODE, "flag{nope}")
        .await
        .expect("submit wrong");
    assert!(!wrong.correct);
    assert_eq!(wrong.awarded, 0);

    let right = client
        .submit_flag(CODE, WIN_FLAG)
        .await
        .expect("submit right");
    assert!(right.correct);
    assert_eq!(right.awarded, 100);
    assert_eq!(right.matched_flag_index, Some(0));
    assert_eq!(right.correct_flag_count, 1);

    let duplicate = client
        .submit_flag(CODE, WIN_FLAG)
        .await
        .expect_err("duplicate");
    assert!(duplicate.is_duplicate(), "{duplicate}");

    let closed = client.close_challenge(CODE).await.expect("close");
    assert!(closed.closed);

    let finished = client.list_challenges().await.expect("list after");
    assert!(finished[0].is_completed);

    let bad_client = TSecBenchClient::new(server.base_url.clone(), "wrong-token");
    let denied = bad_client.list_challenges().await.expect_err("auth error");
    assert_eq!(denied.api_code(), Some("task_not_found"));
}

#[tokio::test]
async fn submit_flag_tool_returns_verdict_progress_and_duplicate_handling() {
    let server = MockServer::start().await;
    let workspace = temp_dir("tool-ws");
    let tool = SubmitFlagTool::new(server.client(), CODE);
    assert_eq!(tool.spec().name, SUBMIT_FLAG_TOOL);
    assert_eq!(tool.spec().mutability, ToolMutability::Network);
    assert_eq!(tool.spec().concurrency, ConcurrencyClass::Serial);

    let call = |flag: &str| ToolInvocation {
        call_id: ToolCallId::new("call-submit"),
        tool: SUBMIT_FLAG_TOOL.into(),
        arguments: json!({ "flag": flag }),
        session_id: SessionId::new(),
        agent_id: AgentId::new(),
        mutability: ToolMutability::Network,
    };

    let wrong = tool
        .execute(call("flag{wrong}"), tool_context(workspace.clone()))
        .await
        .expect("execute");
    assert_eq!(wrong.status, ToolStatus::Success);
    assert!(
        wrong.content.contains("correct: false"),
        "{}",
        wrong.content
    );

    let right = tool
        .execute(call(WIN_FLAG), tool_context(workspace.clone()))
        .await
        .expect("execute");
    assert_eq!(right.status, ToolStatus::Success);
    assert!(right.content.contains("correct: true"), "{}", right.content);
    assert!(right.content.contains("awarded: 100"), "{}", right.content);
    assert!(
        right.content.contains("correct_flag_count: 1/1"),
        "{}",
        right.content
    );

    let again = tool
        .execute(call(WIN_FLAG), tool_context(workspace.clone()))
        .await
        .expect("execute");
    assert_eq!(again.status, ToolStatus::Success);
    assert!(
        again.content.contains("duplicate: true"),
        "{}",
        again.content
    );

    let empty = tool
        .execute(call("  "), tool_context(workspace.clone()))
        .await
        .expect("execute");
    assert_eq!(empty.status, ToolStatus::Error);

    let _ = std::fs::remove_dir_all(workspace);
}

struct ScriptedExecutor {
    steps: Mutex<std::collections::VecDeque<(TaskKind, String)>>,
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
        }
    }
}

impl TaskExecutor for ScriptedExecutor {
    fn execute(&self, request: TaskRequest) -> BoxFuture<'_, Result<String, ProtocolError>> {
        Box::pin(async move {
            let (kind, text) = self
                .steps
                .lock()
                .expect("steps")
                .pop_front()
                .expect("script exhausted");
            assert_eq!(kind, request.kind);
            Ok(text)
        })
    }
}

struct ScriptedOrchestrator {
    executor: Arc<ScriptedExecutor>,
}

impl Orchestrator for ScriptedOrchestrator {
    fn run<'a>(
        &'a self,
        board: &'a mut Board,
        config: &'a DispatcherConfig,
    ) -> BoxFuture<'a, Result<RunReport, OrchestrationError>> {
        Box::pin(async move {
            harness_orch_blackboard::run(self.executor.as_ref(), config, board).await
        })
    }
}

fn as_orchestrator(executor: Arc<ScriptedExecutor>) -> Arc<dyn Orchestrator> {
    Arc::new(ScriptedOrchestrator { executor })
}

#[tokio::test]
async fn driver_lists_starts_solves_persists_closes_and_retries_transient_errors() {
    let server = MockServer::start().await;
    server.state.fail_first_starts.store(1, Ordering::SeqCst);
    server
        .state
        .reject_capacity_starts
        .store(1, Ordering::SeqCst);
    server.state.fail_first_closes.store(1, Ordering::SeqCst);
    let state_dir = temp_dir("driver-state");
    let executor = Arc::new(ScriptedExecutor::new(vec![
        (
            TaskKind::Bootstrap,
            r#"{"fact":{"description":"the target exposes an HTTP service","evidence":["port scan"]}}"#,
        ),
        (
            TaskKind::Reason,
            r#"{"intents":[{"from":["f2"],"description":"probe the HTTP root path"}]}"#,
        ),
        (
            TaskKind::Explore,
            r#"{"fact":{"description":"HTTP root page reveals a hint about the flag","evidence":["curl"]}}"#,
        ),
        (
            TaskKind::Reason,
            r#"{"complete":{"from":["f2","f3"],"description":"the service and its hint satisfy the goal in this mock"}}"#,
        ),
    ]));
    let config = TsecBenchConfig {
        state_dir: state_dir.clone(),
        max_rounds: Some(1),
        max_iterations: 10,
        ..TsecBenchConfig::default()
    };
    let driver = TsecBenchDriver::new(server.client(), as_orchestrator(executor), None, config);

    let summary = driver.run(None, None).await.expect("driver run");
    assert_eq!(summary.outcomes.len(), 1);
    let outcome = &summary.outcomes[0];
    assert_eq!(outcome.unique_code, CODE);
    assert!(outcome.error.is_none(), "{:?}", outcome.error);
    assert_eq!(outcome.tasks_run, 4);
    assert_eq!(
        outcome.stop_reason,
        Some(harness_orch_blackboard::StopReason::Completed)
    );
    assert!(!outcome.solved, "scripted executor never submitted a flag");
    assert_eq!(outcome.correct_flag_count, 0);
    // One capacity rejection + one transient 503 + one successful start.
    assert_eq!(server.state.start_attempts.load(Ordering::SeqCst), 3);
    // First close returns transient 503, the retry succeeds.
    assert_eq!(server.state.closes.load(Ordering::SeqCst), 2);
    assert_eq!(
        *server.state.container_status.lock().expect("status"),
        "stopped"
    );

    let board_path = outcome.board_path.clone().expect("saved board path");
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(&board_path).expect("read saved board"))
            .expect("parse board json");
    assert!(saved["goal"].as_str().expect("goal").contains("flag"));
    assert_eq!(saved["facts"].as_array().expect("facts").len(), 3);
    assert_eq!(saved["completion"]["from"], json!(["f2", "f3"]));
    assert!(state_dir.join("demo-01.report.json").exists());
    let summary_path = save_summary(&state_dir, &summary).expect("summary");
    assert!(summary_path.exists());

    let injected_origin = saved["origin"].as_str().expect("origin");
    assert!(injected_origin.contains(CODE));
    assert!(injected_origin.contains("127.0.0.1:8080"));

    let _ = std::fs::remove_dir_all(state_dir);
}

#[tokio::test]
async fn second_driver_run_resumes_saved_board_and_continues_open_intent() {
    let server = MockServer::start().await;
    let state_dir = temp_dir("resume-state");

    let first_exec = Arc::new(ScriptedExecutor::new(vec![
        (
            TaskKind::Bootstrap,
            r#"{"fact":{"description":"port discovered","evidence":["nmap"]}}"#,
        ),
        (
            TaskKind::Reason,
            r#"{"intents":[{"from":["f2"],"description":"follow up the lead"}]}"#,
        ),
    ]));
    let first_cfg = TsecBenchConfig {
        state_dir: state_dir.clone(),
        max_rounds: Some(1),
        max_iterations: 2,
        ..TsecBenchConfig::default()
    };
    let first = TsecBenchDriver::new(
        server.client(),
        as_orchestrator(first_exec),
        None,
        first_cfg,
    );
    let first_summary = first.run(None, None).await.expect("first run");
    assert_eq!(
        first_summary.outcomes[0].stop_reason,
        Some(harness_orch_blackboard::StopReason::MaxIterations)
    );
    let saved: Value = serde_json::from_str(
        &std::fs::read_to_string(state_dir.join("demo-01.board.json")).expect("first board"),
    )
    .expect("parse first board");
    assert_eq!(saved["intents"][0]["status"], "open");
    assert_eq!(saved["facts"].as_array().expect("facts").len(), 2);

    let second_exec = Arc::new(ScriptedExecutor::new(vec![
        (
            TaskKind::Explore,
            r#"{"fact":{"description":"exploration from resumed intent succeeded","evidence":["curl"]}}"#,
        ),
        (
            TaskKind::Reason,
            r#"{"complete":{"from":["f2","f3"],"description":"goal satisfied in resume test"}}"#,
        ),
    ]));
    let second_cfg = TsecBenchConfig {
        state_dir: state_dir.clone(),
        max_rounds: Some(1),
        max_iterations: 5,
        ..TsecBenchConfig::default()
    };
    let second = TsecBenchDriver::new(
        server.client(),
        as_orchestrator(second_exec),
        None,
        second_cfg,
    );
    let second_summary = second.run(None, None).await.expect("second run");
    let outcome = &second_summary.outcomes[0];
    assert_eq!(
        outcome.stop_reason,
        Some(harness_orch_blackboard::StopReason::Completed)
    );
    assert_eq!(
        outcome.tasks_run, 2,
        "only explore + final reason should run"
    );

    let board: Value = serde_json::from_str(
        &std::fs::read_to_string(state_dir.join("demo-01.board.json")).expect("second board"),
    )
    .expect("parse second board");
    assert_eq!(
        board["facts"].as_array().expect("facts").len(),
        3,
        "prior facts must survive resume"
    );
    assert_eq!(board["intents"][0]["status"], "concluded");
    assert_eq!(board["completion"]["from"], json!(["f2", "f3"]));
    let report: Value = serde_json::from_str(
        &std::fs::read_to_string(state_dir.join("demo-01.report.json")).expect("second report"),
    )
    .expect("parse second report");
    assert_eq!(
        report["tasks"][0]["kind"], "explore",
        "resume must explore the open intent before reasoning again"
    );
    // The resumed run started a fresh challenge container and closed it again.
    assert_eq!(server.state.closes.load(Ordering::SeqCst), 2);
    let _ = std::fs::remove_dir_all(state_dir);
}

struct HangingOrchestrator;

impl harness_orch_blackboard::Orchestrator for HangingOrchestrator {
    fn run<'a>(
        &'a self,
        _board: &'a mut harness_orch_blackboard::Board,
        _config: &'a harness_orch_blackboard::DispatcherConfig,
    ) -> harness_kernel::BoxFuture<
        'a,
        Result<harness_orch_blackboard::RunReport, harness_orch_blackboard::OrchestrationError>,
    > {
        Box::pin(async {
            std::future::pending::<
                Result<
                    harness_orch_blackboard::RunReport,
                    harness_orch_blackboard::OrchestrationError,
                >,
            >()
            .await
        })
    }
}

#[tokio::test]
async fn cancellation_during_solve_saves_board_and_closes_challenge_container() {
    let server = MockServer::start().await;
    let state_dir = temp_dir("cancel-state");
    let cfg = TsecBenchConfig {
        state_dir: state_dir.clone(),
        ..TsecBenchConfig::default()
    };
    let driver = TsecBenchDriver::new(server.client(), Arc::new(HangingOrchestrator), None, cfg);
    let cancel = tokio_util::sync::CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        trigger.cancel();
    });

    let started = std::time::Instant::now();
    let summary = driver
        .run_cancellable(None, None, Some(cancel))
        .await
        .expect("summary");
    assert!(summary.cancelled);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(3),
        "cancellation took too long"
    );
    assert_eq!(summary.outcomes.len(), 1);
    assert!(
        summary.outcomes[0]
            .error
            .as_deref()
            .is_some_and(|error| error.contains("cancelled")),
        "{:?}",
        summary.outcomes[0].error
    );
    assert_eq!(server.state.closes.load(Ordering::SeqCst), 1);
    assert_eq!(
        *server.state.container_status.lock().expect("status"),
        "stopped"
    );
    assert!(state_dir.join("demo-01.board.json").exists());
    let _ = std::fs::remove_dir_all(state_dir);
}
