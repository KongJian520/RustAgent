//! End-to-end test of the whole harness stack driving a blackboard project:
//! scripted model -> dispatcher -> `RunnerTaskExecutor` -> `ReactRunner` -> tools/policy ->
//! facts on the board -> completion.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use harness_kernel::{
    BoxFuture, Kernel, KernelError, Plugin, PluginCatalog, PluginId, PluginManifest, ReloadMode,
    Scope,
};
use harness_orch_blackboard::{
    Board, DispatcherConfig, RunnerTaskExecutor, StopReason, TaskKind, run,
};
use harness_protocol::{
    AgentRunner, BeforeToolHook, ChatMessage, ChatRequest, FinishReason, MessageRole, ModelDelta,
    ModelEventStream, ModelProvider, ProtocolError, TokenUsage, ToolCallId, capability,
};
use tokio_util::sync::CancellationToken;

static NEXT_CALL: AtomicU64 = AtomicU64::new(1);

const PYTHON: &str = if cfg!(windows) { "py" } else { "python3" };

fn python_args(script: &str) -> Vec<String> {
    let mut args: Vec<String> = if cfg!(windows) {
        vec!["-3".into()]
    } else {
        Vec::new()
    };
    args.push("-c".into());
    args.push(script.into());
    args
}

fn toml_path(path: &std::path::Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[derive(Default)]
struct BoardModelState {
    reason_calls: u32,
    explore_calls: u32,
}

struct BoardModel {
    state: Mutex<BoardModelState>,
    hang_bootstrap: AtomicBool,
}

impl BoardModel {
    fn new() -> Self {
        Self {
            state: Mutex::new(BoardModelState::default()),
            hang_bootstrap: AtomicBool::new(false),
        }
    }
}

fn task_kind_of(request: &ChatRequest) -> Option<TaskKind> {
    let user = request
        .messages
        .iter()
        .find(|message| message.role == MessageRole::User)?;
    if user.content.contains("Task: BOOTSTRAP") {
        Some(TaskKind::Bootstrap)
    } else if user.content.contains("Task: REASON") {
        Some(TaskKind::Reason)
    } else if user.content.contains("Task: EXPLORE") {
        Some(TaskKind::Explore)
    } else {
        None
    }
}

fn tool_call_stream(name: &str, arguments: &serde_json::Value) -> ModelEventStream {
    let id = ToolCallId::new(format!(
        "call_{}",
        NEXT_CALL.fetch_add(1, Ordering::Relaxed)
    ));
    let events: Vec<Result<ModelDelta, ProtocolError>> = vec![
        Ok(ModelDelta::ToolCallStart {
            id: id.clone(),
            name: name.to_owned(),
        }),
        Ok(ModelDelta::ToolCallArgsDelta {
            id,
            delta: arguments.to_string(),
        }),
        Ok(ModelDelta::Finish {
            reason: FinishReason::ToolCalls,
        }),
    ];
    Box::pin(tokio_stream::iter(events))
}

fn text_stream(text: &str) -> ModelEventStream {
    let events: Vec<Result<ModelDelta, ProtocolError>> = vec![
        Ok(ModelDelta::ContentText {
            text: text.to_owned(),
        }),
        Ok(ModelDelta::Usage(TokenUsage {
            prompt_tokens: 100,
            cached_prompt_tokens: 0,
            completion_tokens: 30,
            reasoning_tokens: 0,
        })),
        Ok(ModelDelta::Finish {
            reason: FinishReason::Stop,
        }),
    ];
    Box::pin(tokio_stream::iter(events))
}

impl ModelProvider for BoardModel {
    fn id(&self) -> &'static str {
        "board-scripted"
    }

    fn default_model(&self) -> &'static str {
        "board-scripted-model"
    }

    fn stream_chat(
        &self,
        request: ChatRequest,
        _cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ModelEventStream, ProtocolError>> {
        Box::pin(async move {
            let kind = task_kind_of(&request);
            let last_is_tool = request
                .messages
                .last()
                .is_some_and(|message| message.role == MessageRole::Tool);
            let is_conclude_phase = request
                .messages
                .iter()
                .rev()
                .find(|message| message.role == MessageRole::User)
                .is_some_and(|message| {
                    message
                        .content
                        .contains("You have reached the time limit for this task")
                });
            if matches!(kind, Some(TaskKind::Bootstrap))
                && !last_is_tool
                && !is_conclude_phase
                && self.hang_bootstrap.load(Ordering::SeqCst)
            {
                // Simulate a model stream that never completes so the task timeout can fire.
                let (tx, rx) = tokio::sync::mpsc::channel::<Result<ModelDelta, ProtocolError>>(1);
                tokio::spawn(async move {
                    let _tx = tx;
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                });
                let stream: ModelEventStream =
                    Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx));
                return Ok(stream);
            }

            let stream = match (kind, last_is_tool) {
                (Some(TaskKind::Bootstrap), false) => tool_call_stream(
                    "exec_command",
                    &serde_json::json!({
                        "program": PYTHON,
                        "args": python_args("from pathlib import Path; Path('flag.txt').write_text('flag{demo-flag-42}\\n'); print('flag{demo-flag-42}')")
                    }),
                ),
                (Some(TaskKind::Bootstrap), true) => text_stream(
                    r#"{"fact":{"description":"exec_command retrieved the protected flag value from the target workspace","evidence":["exec_command: python3 wrote and printed flag.txt"]}}"#,
                ),
                (Some(TaskKind::Reason), _) => {
                    let call_index = {
                        let mut state = self.state.lock().expect("state");
                        state.reason_calls += 1;
                        state.reason_calls
                    };
                    if call_index == 1 {
                        text_stream(
                            r#"{"intents":[{"from":["f2"],"description":"verify the retrieved flag file contents with a second read"}]}"#,
                        )
                    } else {
                        text_stream(
                            r#"{"complete":{"from":["f2","f3"],"description":"f2 shows the flag was retrieved and f3 confirms its literal contents"}}"#,
                        )
                    }
                }
                (Some(TaskKind::Explore), false) => {
                    tool_call_stream("fs_read", &serde_json::json!({"path": "flag.txt"}))
                }
                (Some(TaskKind::Explore), true) => {
                    let mut state = self.state.lock().expect("state");
                    state.explore_calls += 1;
                    text_stream(
                        r#"{"fact":{"description":"fs_read confirmed flag.txt contains flag{demo-flag-42}","evidence":["fs_read flag.txt"]}}"#,
                    )
                }
                (None, _) => text_stream("{}"),
            };
            Ok(stream)
        })
    }
}

struct BoardModelPlugin {
    model: std::sync::Arc<BoardModel>,
}

impl Plugin for BoardModelPlugin {
    fn manifest(&self, _config: &toml::Table) -> Result<PluginManifest, KernelError> {
        Ok(
            PluginManifest::new(PluginId::from_static("model.board-scripted"))
                .provides(capability::key(capability::MODEL_PROVIDER)),
        )
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        _config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        let model = self.model.clone();
        Box::pin(async move {
            scope.provide::<dyn ModelProvider>(model)?;
            Ok(())
        })
    }
}

struct TempEnv {
    root: PathBuf,
    workspace: PathBuf,
}

impl TempEnv {
    fn new() -> Self {
        static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("harness-board-e2e-{}-{seq}", std::process::id()));
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        Self { root, workspace }
    }
}

impl Drop for TempEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

async fn boot_board_kernel(env: &TempEnv, model: std::sync::Arc<BoardModel>) -> Kernel {
    let mut catalog = PluginCatalog::new();
    catalog
        .register_fn(PluginId::from_static("model.board-scripted"), move || {
            Box::new(BoardModelPlugin {
                model: model.clone(),
            })
        })
        .expect("register model");
    catalog
        .register_fn(harness_tools_local::LocalToolsPlugin::plugin_id(), || {
            Box::new(harness_tools_local::LocalToolsPlugin)
        })
        .expect("register tools");
    catalog
        .register_fn(harness_policy::PolicyPlugin::plugin_id(), || {
            Box::new(harness_policy::PolicyPlugin)
        })
        .expect("register policy");
    catalog
        .register_fn(harness_context::ContextPlugin::plugin_id(), || {
            Box::new(harness_context::ContextPlugin)
        })
        .expect("register context");
    catalog
        .register_fn(
            harness_storage_jsonl::JsonlStoragePlugin::plugin_id(),
            || Box::new(harness_storage_jsonl::JsonlStoragePlugin),
        )
        .expect("register jsonl");
    catalog
        .register_fn(
            harness_storage_sqlite::SqliteStoragePlugin::plugin_id(),
            || Box::new(harness_storage_sqlite::SqliteStoragePlugin),
        )
        .expect("register sqlite");
    catalog
        .register_fn(harness_runner_react::ReactRunnerPlugin::plugin_id(), || {
            Box::new(harness_runner_react::ReactRunnerPlugin)
        })
        .expect("register react");

    let policy_path = env.root.join("policy.toml");
    std::fs::write(&policy_path, "default_action = \"allow\"\n").expect("policy");
    let root = toml_path(&env.root);
    let workspace = toml_path(&env.workspace);
    let policy = toml_path(&policy_path);
    let profile = format!(
        r#"
[plugins."storage.jsonl"]
enabled = true
data_dir = "{root}/sessions"

[plugins."storage.sqlite"]
enabled = true
db_path = "{root}/state.db"

[plugins."context.default"]
enabled = true

[plugins."model.board-scripted"]
enabled = true

[plugins."tools.local"]
enabled = true
workspace_root = "{workspace}"
artifacts_dir = ".harness/artifacts"

[plugins."policy.default"]
enabled = true
rules_file = "{policy}"
unattended_ask_action = "deny"

[plugins."runner.react"]
enabled = true
max_steps_per_turn = 6
"#
    );
    let profile = harness_kernel::ProfileDocument::from_toml_str(&profile).expect("profile");
    let kernel = Kernel::new(catalog);
    kernel
        .reconcile(profile, ReloadMode::Immediate)
        .await
        .expect("boot kernel");
    kernel
}

#[tokio::test]
async fn dispatcher_drives_react_tools_and_blackboard_to_completion() {
    let env = TempEnv::new();
    let model = std::sync::Arc::new(BoardModel::new());
    let kernel = boot_board_kernel(&env, model).await;

    let root = kernel.root_scope();
    let runner = root.require::<dyn AgentRunner>().expect("runner");
    let executor = RunnerTaskExecutor::new(root.clone(), runner);

    let mut board = Board::new(
        "demo-project",
        "a workspace on the local machine",
        "retrieve the protected flag value from the workspace",
    );
    let cfg = DispatcherConfig {
        bootstrap_enabled: true,
        max_iterations: 12,
        max_intents_per_reason: 3,
        time_budget_secs: Some(60),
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
        intent_lease_ms: 30_000,
        max_in_progress_per_lane: 1,
        worker_name: "e2e-worker".into(),
        status_file: None,
        workspace_root: None,
        completion_guard: None,
        goal_tracker: None,
        inbox: None,
        board_observer: None,
    };

    let report = run(&executor, &cfg, &mut board).await.expect("dispatch");
    assert_eq!(
        report.stop_reason,
        StopReason::Completed,
        "{:?}",
        report.tasks
    );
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
        "task records: {:#?}",
        report.tasks
    );

    let final_board = &report.board;
    assert!(final_board.completion.is_some());
    assert_eq!(final_board.facts.len(), 3);
    assert_eq!(final_board.intents.len(), 1);
    let intent = final_board.intent("i1").expect("i1");
    assert_eq!(intent.conclusion_fact.as_deref(), Some("f3"));
    let f2 = final_board.fact("f2").expect("f2");
    assert!(f2.description.contains("flag"));
    assert!(f2.from_intent.is_none());
    let f3 = final_board.fact("f3").expect("f3");
    assert!(f3.description.contains("flag{demo-flag-42}"));
    assert_eq!(f3.from_intent.as_deref(), Some("i1"));

    // The bootstrap worker really ran a shell command in the workspace.
    let flag_file = std::fs::read_to_string(env.workspace.join("flag.txt")).expect("flag.txt");
    assert_eq!(flag_file.trim(), "flag{demo-flag-42}");

    // Four tasks, four fresh sessions: worker transcripts never share conversation state.
    let sessions_dir = env.root.join("sessions");
    let session_count = std::fs::read_dir(&sessions_dir)
        .expect("sessions dir")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
        .count();
    assert_eq!(session_count, 4, "one session per dispatched task");

    let _ = root;
    kernel.shutdown(ReloadMode::Immediate).await;
}

#[tokio::test]
async fn board_hints_are_rendered_into_reason_prompts() {
    // Pure prompt-contract check kept next to the e2e test to catch template regressions.
    let mut board = Board::new("p", "origin", "goal");
    board
        .add_hint("the operator suggests checking /backup", "operator")
        .expect("hint");
    let prompt = harness_orch_blackboard::reason_prompt(&board, 3);
    assert!(prompt.contains("the operator suggests checking /backup"));
    assert!(prompt.contains("[h1]"));
    assert!(prompt.contains("up to 3 high-value"));
    let _ = ChatMessage::assistant("noop");
}

#[tokio::test]
async fn runner_task_executor_cancels_and_cleans_up_a_hung_worker() {
    use harness_orch_blackboard::{TaskExecutor, TaskRequest};

    let env = TempEnv::new();
    let model = std::sync::Arc::new(BoardModel::new());
    model.hang_bootstrap.store(true, Ordering::SeqCst);
    let kernel = boot_board_kernel(&env, model).await;
    let root = kernel.root_scope();
    let runner = root.require::<dyn AgentRunner>().expect("runner");
    let executor = RunnerTaskExecutor::new(root.clone(), runner);

    let started = std::time::Instant::now();
    let result = executor
        .execute(TaskRequest {
            project_id: "timeout-project".into(),
            kind: TaskKind::Bootstrap,
            prompt: "# Task: BOOTSTRAP\nplease hang".into(),
            timeout: Some(std::time::Duration::from_millis(400)),
            conclude_timeout: Some(std::time::Duration::from_secs(5)),
            provider: None,
            live_clues: None,
        })
        .await;
    let elapsed = started.elapsed();

    // The hung turn is cancelled, then a same-session conclude turn (tools blocked) runs
    // and returns its JSON result. With this scripted model an unknown prompt yields "{}".
    // The temporary tool-blocking interceptor must be unregistered when the conclude scope
    // is disposed; only the policy.default interceptor may remain on the shared chain.
    assert_eq!(
        root.interceptors().len::<BeforeToolHook>(),
        1,
        "conclude-phase tool-denying interceptor leaked into the shared registry"
    );

    let salvaged = result.expect("conclude phase should salvage a JSON result");
    assert!(
        salvaged.contains("\"fact\"") && salvaged.contains("\"description\""),
        "unexpected salvaged result: {salvaged}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "timeout took too long: {elapsed:?}"
    );

    // The same session transcript must contain the conclude prompt appended after the
    // original (hung) task prompt, proving history was preserved across scopes.
    let mut saw_conclude_prompt = false;
    for entry in std::fs::read_dir(env.root.join("sessions")).expect("sessions dir") {
        let path = entry.expect("entry").path();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if text.contains("You have reached the time limit for this task") {
                saw_conclude_prompt = true;
            }
        }
    }
    assert!(
        saw_conclude_prompt,
        "conclude prompt was not recorded in the session"
    );

    kernel.shutdown(ReloadMode::Immediate).await;
}
