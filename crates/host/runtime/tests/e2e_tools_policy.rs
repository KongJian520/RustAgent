//! End-to-end proof that the harness can act: a scripted model emits real tool calls,
//! the local tool plugin executes them in the workspace, and the policy plugin blocks a
//! destructive call before it reaches the shell.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use harness_kernel::{
    BoxFuture, Kernel, KernelError, Plugin, PluginCatalog, PluginId, PluginManifest, ReloadMode,
    Scope,
};
use harness_protocol::{
    capability, AgentContext, AgentId, AgentRunner, ChatMessage, ChatRequest, FinishReason,
    HarnessEvent, MessageRole, ModelDelta, ModelEventStream, ModelProvider, ProtocolError,
    SessionId, TokenUsage, ToolCallId, TurnId, TurnInput, TurnOutcome,
};
use harness_provider::DemoModelPlugin;
use tokio_util::sync::CancellationToken;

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

fn toml_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[derive(Clone, Debug)]
enum ScriptStep {
    Call {
        name: String,
        arguments: serde_json::Value,
    },
    Finish(String),
}

#[derive(Clone)]
struct ScriptedModel {
    steps: Arc<Mutex<VecDeque<ScriptStep>>>,
    requests: Arc<Mutex<Vec<ChatRequest>>>,
}

impl ScriptedModel {
    fn new(steps: Vec<ScriptStep>) -> Self {
        Self {
            steps: Arc::new(Mutex::new(steps.into())),
            requests: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl ModelProvider for ScriptedModel {
    fn id(&self) -> &'static str {
        "scripted"
    }

    fn default_model(&self) -> &'static str {
        "scripted-model"
    }

    fn stream_chat(
        &self,
        request: ChatRequest,
        _cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ModelEventStream, ProtocolError>> {
        Box::pin(async move {
            self.requests.lock().expect("requests lock").push(request);
            let step = self
                .steps
                .lock()
                .expect("steps lock")
                .pop_front()
                .unwrap_or_else(|| ScriptStep::Finish("script exhausted".into()));
            let events: Vec<Result<ModelDelta, ProtocolError>> = match step {
                ScriptStep::Call { name, arguments } => {
                    let id = ToolCallId::new(format!("call_{}", uuid_like()));
                    vec![
                        Ok(ModelDelta::ToolCallStart {
                            id: id.clone(),
                            name,
                        }),
                        Ok(ModelDelta::ToolCallArgsDelta {
                            id,
                            delta: arguments.to_string(),
                        }),
                        Ok(ModelDelta::Usage(TokenUsage {
                            prompt_tokens: 10,
                            cached_prompt_tokens: 0,
                            completion_tokens: 5,
                            reasoning_tokens: 0,
                        })),
                        Ok(ModelDelta::Finish {
                            reason: FinishReason::ToolCalls,
                        }),
                    ]
                }
                ScriptStep::Finish(text) => vec![
                    Ok(ModelDelta::ContentText { text }),
                    Ok(ModelDelta::Finish {
                        reason: FinishReason::Stop,
                    }),
                ],
            };
            let stream: ModelEventStream = Box::pin(tokio_stream::iter(events));
            Ok(stream)
        })
    }
}

struct ScriptedModelPlugin {
    model: ScriptedModel,
}

impl Plugin for ScriptedModelPlugin {
    fn manifest(&self, _config: &toml::Table) -> Result<PluginManifest, KernelError> {
        Ok(PluginManifest::new(PluginId::from_static("model.scripted"))
            .provides(capability::key(capability::MODEL_PROVIDER)))
    }

    fn mount<'a>(
        &'a self,
        scope: &'a Scope,
        _config: &'a toml::Table,
    ) -> BoxFuture<'a, Result<(), KernelError>> {
        let model = self.model.clone();
        Box::pin(async move {
            scope.provide::<dyn ModelProvider>(Arc::new(model))?;
            Ok(())
        })
    }
}

fn uuid_like() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos()
}

struct TestEnv {
    root: PathBuf,
    workspace: PathBuf,
}

impl TestEnv {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("harness-e2e-{tag}-{}", uuid_like()));
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        Self { root, workspace }
    }

    fn write_policy(&self, text: &str) -> PathBuf {
        let path = self.root.join("policy.toml");
        std::fs::write(&path, text).expect("write policy");
        path
    }

    fn profile(&self, policy_path: &Path) -> String {
        let root = toml_path(&self.root);
        let workspace = toml_path(&self.workspace);
        let policy = toml_path(policy_path);
        format!(
            r#"
[plugins."storage.jsonl"]
enabled = true
data_dir = "{root}/sessions"

[plugins."storage.sqlite"]
enabled = true
db_path = "{root}/state.db"

[plugins."context.default"]
enabled = true

[plugins."model.scripted"]
enabled = true

[plugins."tools.local"]
enabled = true
workspace_root = "{workspace}"
artifacts_dir = ".harness/artifacts"
max_inline_output_bytes = 512

[plugins."policy.default"]
enabled = true
rules_file = "{policy}"
unattended_ask_action = "deny"

[plugins."runner.react"]
enabled = true
max_steps_per_turn = 8
"#
        )
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

async fn boot(model: ScriptedModel, env: &TestEnv, policy_text: &str) -> Kernel {
    let mut catalog = PluginCatalog::new();
    catalog
        .register_fn(PluginId::from_static("model.scripted"), move || {
            Box::new(ScriptedModelPlugin {
                model: model.clone(),
            })
        })
        .expect("register scripted model");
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
    // Keep the demo provider registered so profile parsing stays close to the real app.
    catalog
        .register_fn(DemoModelPlugin::plugin_id(), || Box::new(DemoModelPlugin))
        .expect("register demo");

    let policy_path = env.write_policy(policy_text);
    let profile = harness_kernel::ProfileDocument::from_toml_str(&env.profile(&policy_path))
        .expect("profile parse");
    let kernel = Kernel::new(catalog);
    kernel
        .reconcile(profile, ReloadMode::Immediate)
        .await
        .expect("boot kernel");
    kernel
}

async fn run_scripted_turn(kernel: &Kernel, prompt: &str) -> (TurnOutcome, SessionId) {
    let root = kernel.root_scope();
    let runner = root
        .require::<dyn AgentRunner>()
        .expect("resolve AgentRunner");
    let session_id = SessionId::new();
    let scope = root.fork("e2e-agent").expect("fork scope");
    let context = AgentContext {
        session_id,
        agent_id: AgentId::new(),
        role: "solver".into(),
        scope: scope.clone(),
    };
    let outcome = runner
        .run_turn(
            &context,
            TurnInput {
                turn_id: TurnId::new(),
                prompt: prompt.into(),
                images: Vec::new(),
                metadata: BTreeMap::new(),
            },
        )
        .await
        .expect("run turn");
    scope.dispose().await;
    (outcome, session_id)
}

#[tokio::test]
async fn scripted_model_executes_real_shell_tool_and_returns_observation() {
    let env = TestEnv::new("shell");
    let model = ScriptedModel::new(vec![
        ScriptStep::Call {
            name: "exec_command".into(),
            arguments: serde_json::json!({
                "program": PYTHON,
                "args": python_args("from pathlib import Path; Path('proof.txt').write_text('hello-from-tool\\n'); print('hello-from-tool')")
            }),
        },
        ScriptStep::Finish("The tool ran successfully.".into()),
    ]);
    let requests = model.requests.clone();
    let kernel = boot(model, &env, "default_action = \"allow\"\n").await;

    let (outcome, session_id) = run_scripted_turn(&kernel, "create proof.txt and report").await;
    match &outcome {
        TurnOutcome::Completed(summary) => {
            assert_eq!(summary.steps_executed, 2, "tool call + final answer");
            assert!(summary.final_text.contains("ran successfully"));
            assert!(
                summary.usage.prompt_tokens + summary.usage.completion_tokens > 0,
                "usage should be accumulated"
            );
        }
        other => panic!("unexpected outcome: {other:?}"),
    }
    let proof = std::fs::read_to_string(env.workspace.join("proof.txt")).expect("proof file");
    assert_eq!(proof.trim(), "hello-from-tool");

    {
        let captured = requests.lock().expect("requests lock");
        assert_eq!(captured.len(), 2);
        let tool_names: Vec<String> = captured[0].tools.iter().map(|t| t.name.clone()).collect();
        for expected in [
            "fs_read",
            "fs_write",
            "fs_edit",
            "fs_list",
            "fs_search",
            "exec_command",
        ] {
            assert!(
                tool_names.iter().any(|name| name == expected),
                "missing tool `{expected}` in {tool_names:?}"
            );
        }
        let tool_messages: Vec<&ChatMessage> = captured[1]
            .messages
            .iter()
            .filter(|message| message.role == MessageRole::Tool)
            .collect();
        assert_eq!(tool_messages.len(), 1);
        assert!(tool_messages[0].content.contains("hello-from-tool"));
        assert!(tool_messages[0].content.contains("exit_code: 0"));
    }

    let event_log = kernel
        .root_scope()
        .require::<dyn harness_protocol::EventLogStore>()
        .expect("event log");
    let events = event_log.read_session(session_id).await.expect("events");
    assert!(events.iter().any(|event| matches!(
        &event.payload,
        HarnessEvent::ToolCallFinished {
            status: harness_protocol::ToolStatus::Success,
            ..
        }
    )));

    kernel.shutdown(ReloadMode::Immediate).await;
}

#[tokio::test]
async fn policy_blocks_destructive_shell_before_execution_but_allows_safe_commands() {
    let env = TestEnv::new("policy");
    std::fs::write(env.workspace.join("guard.txt"), "must survive").expect("guard");
    let policy = r#"
default_action = "ask"

[[rules]]
id = "allow-readonly-tools"
mutability = ["read_only"]
action = "allow"

[[rules]]
id = "deny-destructive-shell"
tool = "exec_command"
command_regex = "(rm\\s+-rf|git\\s+push\\s+--force|sudo\\s+)"
action = "deny"
reason = "destructive shell command blocked by policy"

[[rules]]
id = "allow-safe-dev-commands"
tool = "exec_command"
command_prefix = ["cargo --version"]
action = "allow"
"#;
    let model = ScriptedModel::new(vec![
        ScriptStep::Call {
            name: "exec_command".into(),
            arguments: serde_json::json!({"program": "rm", "args": ["-rf", "guard.txt"]}),
        },
        ScriptStep::Call {
            name: "exec_command".into(),
            arguments: serde_json::json!({"program": "cargo", "args": ["--version"]}),
        },
        ScriptStep::Call {
            name: "exec_command".into(),
            arguments: serde_json::json!({"program": "echo", "args": ["not-allowlisted"]}),
        },
        ScriptStep::Finish("done".into()),
    ]);
    let requests = model.requests.clone();
    let kernel = boot(model, &env, policy).await;

    let (outcome, _session) = run_scripted_turn(&kernel, "clean up and verify").await;
    match &outcome {
        TurnOutcome::Completed(summary) => assert_eq!(summary.steps_executed, 4),
        other => panic!("unexpected outcome: {other:?}"),
    }

    // The destructive command was stopped by BeforeToolHook: neither file changed.
    assert_eq!(
        std::fs::read_to_string(env.workspace.join("guard.txt")).expect("guard still exists"),
        "must survive"
    );
    assert!(!env.workspace.join("proof-of-pwn.txt").exists());

    {
        let captured = requests.lock().expect("requests lock");
        let last_messages = &captured.last().expect("final request").messages;
        let tool_messages: Vec<&ChatMessage> = last_messages
            .iter()
            .filter(|message| message.role == MessageRole::Tool)
            .collect();
        assert_eq!(tool_messages.len(), 3);
        assert!(
            tool_messages[0].content.contains("deny-destructive-shell")
                && tool_messages[0].content.contains("denied"),
            "expected policy denial, got: {}",
            tool_messages[0].content
        );
        assert!(tool_messages[1].content.contains("cargo"));
        assert!(tool_messages[1].content.contains("exit_code: 0"));
        // Unmatched command hits default_action = ask -> denied because unattended.
        assert!(tool_messages[2].content.contains("approval required"));
    }

    kernel.shutdown(ReloadMode::Immediate).await;
}

#[tokio::test]
async fn builtin_audit_records_model_tool_and_policy_block_events() {
    let env = TestEnv::new("audit");
    let audit_path = env.root.join("audit.jsonl");
    harness_runtime::init_builtin_audit(&audit_path).expect("init builtin audit");

    let model = ScriptedModel::new(vec![
        ScriptStep::Call {
            name: "exec_command".into(),
            arguments: serde_json::json!({"program": PYTHON, "args": python_args("print('audited')")}),
        },
        ScriptStep::Finish("audit turn done".into()),
    ]);
    let kernel = boot(model, &env, "default_action = \"allow\"\n").await;
    let (outcome, _) = run_scripted_turn(&kernel, "run an audited tool").await;
    assert!(matches!(outcome, TurnOutcome::Completed(_)));
    kernel.shutdown(ReloadMode::Immediate).await;

    let blocked_env = TestEnv::new("audit-blocked");
    let blocked_model = ScriptedModel::new(vec![
        ScriptStep::Call {
            name: "exec_command".into(),
            arguments: serde_json::json!({"program": "echo", "args": ["nope"]}),
        },
        ScriptStep::Finish("blocked".into()),
    ]);
    let blocked_kernel = boot(blocked_model, &blocked_env, "default_action = \"deny\"\n").await;
    let (blocked_outcome, _) = run_scripted_turn(&blocked_kernel, "blocked by policy").await;
    assert!(matches!(blocked_outcome, TurnOutcome::Completed(_)));
    blocked_kernel.shutdown(ReloadMode::Immediate).await;

    let text = std::fs::read_to_string(&audit_path).expect("read audit log");
    let records: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("audit line json"))
        .collect();
    let kinds: Vec<&str> = records
        .iter()
        .filter_map(|record| record["kind"].as_str())
        .collect();
    for expected in [
        "model.call.started",
        "model.call.finished",
        "harness.turn_started",
        "harness.tool_call_started",
        "harness.tool_call_finished",
        "tool.blocked",
    ] {
        assert!(
            kinds.contains(&expected),
            "missing audit kind `{expected}`: {kinds:?}"
        );
    }
    assert!(
        records
            .iter()
            .any(|record| record["kind"] == "tool.blocked"
                && record["data"]["tool"] == "exec_command"),
        "blocked tool must be recorded with its tool name"
    );
}
