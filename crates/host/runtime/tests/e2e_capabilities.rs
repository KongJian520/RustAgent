//! End-to-end integration of the app catalog's opt-in capability mounts with the `ReAct` runner.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use harness_kernel::{
    BoxFuture, Kernel, KernelError, Plugin, PluginId, PluginManifest, ProfileDocument, Scope,
};
use harness_protocol::{
    AgentContext, AgentId, AgentRunner, ControlMessage, ControlPriority, ControlSource,
    MessageOrigin, MessageRole, ModelProvider, SessionId, SessionInbox, ToolCallId, ToolRegistry,
    TurnId, TurnInput, TurnOutcome, capability, now_unix_ms,
};
use harness_testing::{ScriptedProvider, ScriptedTurn, TestTempDir};

const OPT_IN_PROFILE: &str = include_str!("../../../../profiles/capabilities-optin.toml");

struct ScriptedModelPlugin {
    provider: ScriptedProvider,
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
        let provider = self.provider.clone();
        Box::pin(async move {
            scope.provide::<dyn ModelProvider>(Arc::new(provider))?;
            Ok(())
        })
    }
}

fn toml_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn test_profile(root: &Path, workspace: &Path, extra: &str) -> String {
    let root = toml_path(root);
    let workspace = toml_path(workspace);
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
max_inline_output_bytes = 4096

[plugins."policy.default"]
enabled = true
rules_file = "{root}/policy.toml"
unattended_ask_action = "allow"

[plugins."runner.react"]
enabled = true
max_steps_per_turn = 8

{extra}
"#
    )
}

async fn boot(provider: ScriptedProvider, profile: String) -> Result<Arc<Kernel>, KernelError> {
    let mut catalog = harness_runtime::default_catalog().expect("default catalog");
    catalog
        .register_fn(PluginId::from_static("model.scripted"), move || {
            Box::new(ScriptedModelPlugin {
                provider: provider.clone(),
            })
        })
        .expect("register scripted model");
    let profile = ProfileDocument::from_toml_str(&profile).expect("profile parse");
    harness_runtime::boot_kernel_with_catalog(catalog, profile).await
}

async fn run_turn(kernel: &Kernel, prompt: &str) -> TurnOutcome {
    let root = kernel.root_scope();
    let runner = root
        .require::<dyn AgentRunner>()
        .expect("resolve AgentRunner");
    let scope = root.fork("e2e-capabilities-agent").expect("fork scope");
    let context = AgentContext {
        session_id: SessionId::new(),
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
    outcome
}

#[tokio::test]
async fn opt_in_profile_mounts_tools_and_runner_uses_goal_and_inbox() {
    let temp = TestTempDir::new("app-capabilities-optin");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    std::fs::write(
        temp.path().join("policy.toml"),
        "default_action = \"allow\"\n",
    )
    .expect("policy");

    let provider = ScriptedProvider::new([
        ScriptedTurn::tool_calls(vec![
            harness_protocol::ToolCallRequest {
                id: ToolCallId::new("call-plan"),
                name: "plan_update".into(),
                arguments: serde_json::json!({
                    "action": "add",
                    "key": "step-one",
                    "title": "First plan step",
                }),
            },
            harness_protocol::ToolCallRequest {
                id: ToolCallId::new("call-write"),
                name: "fs_write".into(),
                arguments: serde_json::json!({
                    "path": "note.txt",
                    "content": "hello from app integration",
                }),
            },
        ]),
        ScriptedTurn::text("Integration turn finished."),
    ]);
    let recorded = provider.clone();
    let profile = test_profile(temp.path(), &workspace, OPT_IN_PROFILE);
    let kernel = boot(provider, profile).await.expect("boot kernel");
    let root = kernel.root_scope();

    assert!(
        root.resolve::<dyn harness_protocol::GoalMonitor>()
            .is_some()
    );
    assert!(root.resolve::<SessionInbox>().is_some());
    assert!(
        root.resolve::<dyn harness_protocol::GuardedToolExecutor>()
            .is_some()
    );
    let registry = root.require::<dyn ToolRegistry>().expect("tool registry");
    let names: Vec<String> = registry.specs().into_iter().map(|spec| spec.name).collect();
    for expected in [
        "plan_read",
        "plan_update",
        "job_start",
        "job_status",
        "job_list",
        "job_wait",
        "job_cancel",
        "workbench_run",
    ] {
        assert!(
            names.iter().any(|name| name == expected),
            "missing opt-in tool `{expected}` in {names:?}"
        );
    }

    let inbox = root.require::<SessionInbox>().expect("inbox");
    inbox.enqueue(ControlMessage::new(
        ControlSource::Orchestrator,
        ControlPriority::High,
        "inspect the control inbox path",
        now_unix_ms(),
    ));

    let outcome = run_turn(&kernel, "Use the plan and note tools.").await;
    assert!(matches!(outcome, TurnOutcome::Completed(_)));
    let requests = recorded.recorded_requests();
    assert_eq!(requests.len(), 2, "tool batch plus final answer");
    assert!(
        requests[0]
            .messages
            .iter()
            .any(|message| message.origin == MessageOrigin::Control
                && message.content.contains("inspect the control inbox path")),
        "control message was not injected at the first safe boundary"
    );
    assert!(
        requests[0].messages[0].content.contains("Goal [")
            && requests[0].messages[0].content.contains("task_completed"),
        "goal progress was not rendered in DynamicState"
    );
    assert!(requests[1].messages.iter().any(|message| {
        message.role == MessageRole::Tool && message.content.contains("Added plan item `step-one`")
    }));
    assert!(
        requests[1].messages[0].content.contains("Plan summary:")
            && requests[1].messages[0].content.contains("step-one"),
        "plan summary should be auto-injected into DynamicState"
    );
    assert!(workspace.join("note.txt").exists());
    assert!(inbox.is_empty());
    let monitor = root
        .require::<dyn harness_protocol::GoalMonitor>()
        .expect("goal tracker");
    assert!(monitor.consecutive_no_progress_turns() >= 1);
}

#[tokio::test]
async fn opt_in_feedback_rule_runs_globally_between_runner_steps() {
    let temp = TestTempDir::new("app-feedback-optin");
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace");
    std::fs::write(
        temp.path().join("policy.toml"),
        "default_action = \"allow\"\n",
    )
    .expect("policy");

    #[cfg(windows)]
    let rule = r#"
[plugins."feedback.default"]
enabled = true

[[plugins."feedback.default".rules]]
name = "check"
tools = ["fs_write"]
command = "cmd"
args = ["/C", "echo feedback-visible-in-next-step"]
timeout_ms = 5000
max_output_bytes = 1024
"#;
    #[cfg(not(windows))]
    let rule = r#"
[plugins."feedback.default"]
enabled = true

[[plugins."feedback.default".rules]]
name = "check"
tools = ["fs_write"]
command = "echo"
args = ["feedback-visible-in-next-step"]
timeout_ms = 5000
max_output_bytes = 1024
"#;

    let provider = ScriptedProvider::new([
        ScriptedTurn::tool_calls(vec![harness_protocol::ToolCallRequest {
            id: ToolCallId::new("call-write-feedback"),
            name: "fs_write".into(),
            arguments: serde_json::json!({
                "path": "feedback-note.txt",
                "content": "feedback check",
            }),
        }]),
        ScriptedTurn::text("Feedback turn finished."),
    ]);
    let recorded = provider.clone();
    let profile = test_profile(temp.path(), &workspace, rule);
    let kernel = boot(provider, profile).await.expect("boot kernel");
    let outcome = run_turn(&kernel, "Write the note.").await;
    assert!(matches!(outcome, TurnOutcome::Completed(_)));

    let requests = recorded.recorded_requests();
    assert_eq!(requests.len(), 2);
    let tool_result = requests[1]
        .messages
        .iter()
        .find(|message| message.role == MessageRole::Tool)
        .expect("tool result");
    assert!(
        tool_result.content.contains("[post_tool_feedback:check]")
            && tool_result
                .content
                .contains("feedback-visible-in-next-step"),
        "feedback hook output missing from next model request: {}",
        tool_result.content
    );
}

#[tokio::test]
async fn inbox_persists_through_sqlite_state_store_across_kernel_restart() {
    let temp = TestTempDir::new("app-inbox-persist");
    let db_path = temp.path().join("state.db");
    let profile = format!(
        r#"
[plugins."storage.sqlite"]
enabled = true
db_path = "{}"

[plugins."cap.inbox"]
enabled = true
"#,
        toml_path(&db_path)
    );

    let first =
        harness_runtime::boot_kernel(ProfileDocument::from_toml_str(&profile).expect("parse"))
            .await
            .expect("boot first kernel");
    let inbox = first
        .root_scope()
        .require::<SessionInbox>()
        .expect("first inbox");
    inbox.enqueue(ControlMessage::new(
        ControlSource::Orchestrator,
        ControlPriority::High,
        "survive the restart",
        now_unix_ms(),
    ));
    inbox.flush_persistence().await.expect("flush inbox");
    first.root_scope().dispose().await;

    let second =
        harness_runtime::boot_kernel(ProfileDocument::from_toml_str(&profile).expect("parse"))
            .await
            .expect("boot second kernel");
    let restored = second
        .root_scope()
        .require::<SessionInbox>()
        .expect("restored inbox");
    assert_eq!(restored.len(), 1);
    let drained = restored.drain_ready(now_unix_ms(), 8);
    assert_eq!(drained[0].content, "survive the restart");
    second.root_scope().dispose().await;
}

#[test]
fn default_profile_keeps_optional_plugins_disabled() {
    let profile = ProfileDocument::from_toml_str(include_str!("../../../../profiles/base.toml"))
        .expect("base profile parse");
    for (id, plugin_id) in [
        (
            "feedback.default",
            PluginId::from_static("feedback.default"),
        ),
        ("cap.inbox", PluginId::from_static("cap.inbox")),
        ("cap.effects", PluginId::from_static("cap.effects")),
        ("cap.goal", PluginId::from_static("cap.goal")),
        ("cap.plan", PluginId::from_static("cap.plan")),
        ("cap.jobs", PluginId::from_static("cap.jobs")),
        ("cap.workbench", PluginId::from_static("cap.workbench")),
        (
            "context.model_compactor",
            PluginId::from_static("context.model_compactor"),
        ),
    ] {
        let entry = profile
            .plugins
            .get(&plugin_id)
            .unwrap_or_else(|| panic!("missing default profile entry `{id}`"));
        assert!(!entry.enabled, "`{id}` must stay disabled in base.toml");
        assert!(entry.settings.is_empty());
    }
}
