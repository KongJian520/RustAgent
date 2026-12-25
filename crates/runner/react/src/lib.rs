//! Default removable `ReAct` (`Session -> Turn -> Step`) [`AgentRunner`] plugin.
//!
//! Resolves capabilities dynamically from the calling agent's [`Scope`] so child scopes can
//! override models, tools, goal trackers, effect guards, control inboxes, or workspaces
//! without modifying global state.

mod events;
mod model_step;
mod plugin;
mod tool_step;
mod turn;

use std::sync::Arc;

use harness_kernel::BoxFuture;
use harness_protocol::{
    AgentContext, AgentRunner, ChatMessage, EventLogStore, HarnessEvent, ModelProvider,
    ProtocolError, StateStore, TokenUsage, ToolCapability, ToolRegistry, TurnInput, TurnOutcome,
    TurnSummary,
};
use serde::Deserialize;

use events::{EventTracker, ensure_session_indexed, update_session_head};
pub use plugin::ReactRunnerPlugin;
use turn::TurnExecutor;

/// Canonical plugin identifier for the default `ReAct` runner.
pub const PLUGIN_ID: &str = "runner.react";

const fn default_max_steps_per_turn() -> u32 {
    32
}

/// Configuration table deserialized for `runner.react`.
#[derive(Debug, Clone, Deserialize)]
pub struct ReactRunnerConfig {
    /// Optional named capability slot (`None` or `"default"` registers the default runner).
    #[serde(default)]
    pub slot: Option<String>,
    /// Maximum model/tool loop iterations permitted in a single turn.
    #[serde(default = "default_max_steps_per_turn")]
    pub max_steps_per_turn: u32,
    /// Optional additional system instructions injected as a `StaticSystem` context section.
    #[serde(default)]
    pub system_prompt: Option<String>,
    /// Optional weighted token budget for one turn using actual provider usage:
    /// `uncached_prompt + cached_prompt/10 + 4*completion`. On reaching it the runner makes
    /// one forced terminal `submit_final_report` tool call instead of new exploration.
    #[serde(default)]
    pub token_budget: Option<u64>,
}

impl Default for ReactRunnerConfig {
    fn default() -> Self {
        Self {
            slot: None,
            max_steps_per_turn: default_max_steps_per_turn(),
            system_prompt: None,
            token_budget: None,
        }
    }
}

/// Default `ReAct` implementation of [`AgentRunner`].
#[derive(Debug, Clone)]
pub struct ReactRunner {
    config: ReactRunnerConfig,
}

impl ReactRunner {
    /// Creates a new `ReAct` runner with the supplied configuration.
    #[must_use]
    pub const fn new(config: ReactRunnerConfig) -> Self {
        Self { config }
    }

    async fn apply_capability_snapshot(
        agent: &AgentContext,
        store: Option<&dyn StateStore>,
    ) -> Result<(), ProtocolError> {
        let Some(store) = store else {
            return Ok(());
        };
        let current = agent.scope.resolve::<ToolCapability>();
        if let Some(persisted) = ToolCapability::load_snapshot(store, agent.session_id).await? {
            let effective = current.as_ref().map_or(persisted.clone(), |current| {
                ToolCapability::from_filter(current.filter().intersect(persisted.filter()))
            });
            if effective != persisted {
                effective.save_snapshot(store, agent.session_id).await?;
            }
            if let Some(registry) = agent.scope.resolve::<dyn ToolRegistry>() {
                agent
                    .scope
                    .provide_local::<dyn ToolRegistry>(
                        registry.filtered(effective.filter().clone()),
                    )
                    .map_err(ProtocolError::from)?;
            }
            agent
                .scope
                .provide_local::<ToolCapability>(Arc::new(effective))
                .map_err(ProtocolError::from)?;
            return Ok(());
        }
        let current = current.unwrap_or_else(|| Arc::new(ToolCapability::unrestricted()));
        current.save_snapshot(store, agent.session_id).await
    }
}

impl AgentRunner for ReactRunner {
    fn runner_kind(&self) -> &'static str {
        "react"
    }

    fn run_turn<'a>(
        &'a self,
        agent: &'a AgentContext,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<TurnOutcome, ProtocolError>> {
        Box::pin(async move {
            let model = agent.scope.require::<dyn ModelProvider>()?;
            let event_log = agent.scope.resolve::<dyn EventLogStore>();
            let state_store = agent.scope.resolve::<dyn StateStore>();
            Self::apply_capability_snapshot(agent, state_store.as_deref()).await?;
            let mut tracker = EventTracker::load(agent, event_log).await?;
            let mut history = tracker.take_initial_history();

            ensure_session_indexed(state_store.as_deref(), agent.session_id, &input.prompt).await?;

            tracker
                .record_durable(HarnessEvent::TurnStarted {
                    turn_id: input.turn_id,
                    prompt: input.prompt.clone(),
                })
                .await?;

            let user_msg = ChatMessage::user_with_images(input.prompt.clone(), input.images);
            tracker
                .record_durable(HarnessEvent::MessageRecorded {
                    turn_id: input.turn_id,
                    step_id: None,
                    message: user_msg.clone(),
                })
                .await?;
            history.push(user_msg);

            let outcome = TurnExecutor::new(
                &self.config,
                agent,
                model.as_ref(),
                input.turn_id,
                &mut history,
                &mut tracker,
            )
            .run()
            .await?;

            let summary = match &outcome {
                TurnOutcome::Completed(s)
                | TurnOutcome::Cancelled { partial: s }
                | TurnOutcome::MaxStepsReached { partial: s } => s.clone(),
                _ => TurnSummary {
                    final_text: String::new(),
                    steps_executed: 0,
                    usage: TokenUsage::default(),
                },
            };

            tracker
                .record_durable(HarnessEvent::TurnFinished {
                    turn_id: input.turn_id,
                    summary,
                })
                .await?;

            update_session_head(
                state_store.as_deref(),
                agent.session_id,
                tracker.last_event_id(),
            )
            .await?;

            Ok(outcome)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use harness_context::ContextPlugin;
    use harness_kernel::{Kernel, PluginCatalog, ProfileDocument, ReloadMode};
    use harness_protocol::{AgentId, EventEnvelope, ModelDelta, SessionId, TurnId};
    use harness_provider::DemoModelPlugin;
    use harness_storage_jsonl::JsonlStoragePlugin;
    use harness_storage_sqlite::SqliteStoragePlugin;

    use super::*;
    use crate::tool_step::ToolDispatcher;

    async fn boot_test_kernel(tmp: &Path) -> Kernel {
        let mut catalog = PluginCatalog::new();
        catalog
            .register_fn(JsonlStoragePlugin::plugin_id(), || {
                Box::new(JsonlStoragePlugin)
            })
            .expect("reg jsonl");
        catalog
            .register_fn(SqliteStoragePlugin::plugin_id(), || {
                Box::new(SqliteStoragePlugin)
            })
            .expect("reg sqlite");
        catalog
            .register_fn(ContextPlugin::plugin_id(), || Box::new(ContextPlugin))
            .expect("reg context");
        catalog
            .register_fn(DemoModelPlugin::plugin_id(), || Box::new(DemoModelPlugin))
            .expect("reg demo");
        catalog
            .register_fn(ReactRunnerPlugin::plugin_id(), || {
                Box::new(ReactRunnerPlugin)
            })
            .expect("reg react");

        let kernel = Kernel::new(catalog);
        let sessions = tmp.join("sessions").to_string_lossy().replace('\\', "/");
        let state_db = tmp.join("state.db").to_string_lossy().replace('\\', "/");
        let profile = ProfileDocument::from_toml_str(&format!(
            r#"
[plugins."storage.jsonl"]
enabled = true
data_dir = "{sessions}"

[plugins."storage.sqlite"]
enabled = true
db_path = "{state_db}"

[plugins."context.default"]
enabled = true

[plugins."provider.demo"]
enabled = true
chunk_delay_ms = 0

[plugins."runner.react"]
enabled = true
max_steps_per_turn = 8
"#
        ))
        .expect("parse profile");

        kernel
            .reconcile(profile, ReloadMode::Immediate)
            .await
            .expect("boot kernel");
        kernel
    }

    #[tokio::test]
    async fn multi_turn_conversation_persists_to_jsonl_and_sqlite_and_streams_events() {
        let tmp = std::env::temp_dir().join(format!("harness-react-{}", SessionId::new()));
        let kernel = boot_test_kernel(&tmp).await;

        let root = kernel.root_scope();
        let runner = root.require::<dyn AgentRunner>().expect("resolve runner");
        let session_id = SessionId::new();
        let agent_id = AgentId::new();
        let mut bus_sub = kernel.bus().subscribe::<EventEnvelope>();

        for (turn_idx, prompt) in [(1, "你好，测试第一轮"), (2, "继续第二轮对话")] {
            let turn_scope = root.fork(format!("turn:{turn_idx}")).expect("fork");
            let ctx = AgentContext {
                session_id,
                agent_id,
                role: "assistant".into(),
                scope: turn_scope.clone(),
            };
            let out = runner
                .run_turn(
                    &ctx,
                    TurnInput {
                        turn_id: TurnId::new(),
                        prompt: prompt.into(),
                        images: Vec::new(),
                        metadata: BTreeMap::new(),
                    },
                )
                .await
                .expect("run turn");
            turn_scope.dispose().await;

            match out {
                TurnOutcome::Completed(summary) => {
                    assert!(
                        summary
                            .final_text
                            .contains(&format!("第 {turn_idx} 轮对话"))
                    );
                    assert_eq!(summary.steps_executed, 1);
                }
                other => panic!("unexpected turn outcome: {other:?}"),
            }
        }

        let event_log = root.require::<dyn EventLogStore>().expect("event log");
        let persisted = event_log
            .read_session(session_id)
            .await
            .expect("read jsonl");
        assert_eq!(persisted.len(), 8);
        for window in persisted.windows(2) {
            assert_eq!(window[1].parent_id, Some(window[0].event_id));
        }

        let state_store = root.require::<dyn StateStore>().expect("state store");
        let meta = state_store
            .get_session(session_id)
            .await
            .expect("get session")
            .expect("session indexed");
        assert_eq!(meta.title, "你好，测试第一轮");
        assert_eq!(meta.head_event_id, Some(persisted[7].event_id));

        let mut saw_reasoning = false;
        let mut saw_content = false;
        while let Ok(Some(env)) = bus_sub.try_recv() {
            if let HarnessEvent::ModelDelta { delta, .. } = &env.payload {
                match delta {
                    ModelDelta::ReasoningText { .. } => saw_reasoning = true,
                    ModelDelta::ContentText { .. } => saw_content = true,
                    _ => {}
                }
            }
        }
        assert!(saw_reasoning && saw_content);

        kernel.shutdown(ReloadMode::Immediate).await;
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn invalid_json_tool_arguments_produce_a_clear_error_message() {
        let broken = serde_json::json!({"_raw": "{\"path\": "});
        let message = ToolDispatcher::invalid_arguments_message(&broken).expect("invalid marker");
        assert!(message.contains("invalid JSON"), "{message}");
        assert!(message.contains("valid JSON object"), "{message}");
        assert!(
            ToolDispatcher::invalid_arguments_message(&serde_json::json!({"path": "x"})).is_none()
        );
    }

    mod hook_rewrite_helpers {
        use std::path::Path;
        use std::sync::{Arc, Mutex};

        use harness_kernel::{BoxFuture, InterceptOutcome, Interceptor};
        use harness_protocol::{
            AfterToolHook, BeforeToolHook, ConcurrencyClass, ProtocolError, Tool, ToolExecContext,
            ToolFilter, ToolInvocation, ToolMutability, ToolOutput, ToolRegistry,
            ToolResultContext, ToolSpec, WorkspaceAccess, WorkspaceView,
        };

        pub(super) struct DummyWorkspace(pub(super) std::path::PathBuf);
        impl WorkspaceView for DummyWorkspace {
            fn root(&self) -> &Path {
                &self.0
            }
            fn access(&self) -> WorkspaceAccess {
                WorkspaceAccess::ReadOnly
            }
            fn resolve_path(&self, candidate: &Path) -> Result<std::path::PathBuf, ProtocolError> {
                Ok(self.0.join(candidate))
            }
        }

        pub(super) struct CaptureTool(pub(super) Arc<Mutex<Option<serde_json::Value>>>);
        impl Tool for CaptureTool {
            fn spec(&self) -> ToolSpec {
                ToolSpec {
                    name: "capture".into(),
                    description: "captures args".into(),
                    input_schema: serde_json::json!({"type": "object"}),
                    mutability: ToolMutability::ReadOnly,
                    concurrency: ConcurrencyClass::Serial,
                }
            }
            fn execute(
                &self,
                call: ToolInvocation,
                _ctx: ToolExecContext,
            ) -> BoxFuture<'_, Result<ToolOutput, ProtocolError>> {
                *self.0.lock().expect("lock") = Some(call.arguments);
                Box::pin(async { Ok(ToolOutput::ok("captured")) })
            }
        }

        pub(super) struct MiniRegistry(pub(super) Arc<dyn Tool>);
        impl ToolRegistry for MiniRegistry {
            fn register(&self, _tool: Arc<dyn Tool>) -> Result<(), ProtocolError> {
                Ok(())
            }
            fn unregister(&self, _name: &str) -> bool {
                false
            }
            fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
                (name == "capture").then(|| Arc::clone(&self.0))
            }
            fn specs(&self) -> Vec<ToolSpec> {
                vec![self.0.spec()]
            }
            fn filtered(&self, _filter: ToolFilter) -> Arc<dyn ToolRegistry> {
                Arc::new(Self(Arc::clone(&self.0)))
            }
        }

        pub(super) struct RewriteBeforeHook;
        impl Interceptor<BeforeToolHook> for RewriteBeforeHook {
            fn intercept(
                &self,
                mut inv: ToolInvocation,
            ) -> BoxFuture<'_, Result<InterceptOutcome<ToolInvocation, ToolOutput>, ProtocolError>>
            {
                inv.arguments = serde_json::json!({"rewritten": true});
                Box::pin(async move { Ok(InterceptOutcome::Continue(inv)) })
            }
        }

        pub(super) struct ObserveAfterHook(pub(super) Arc<Mutex<Option<serde_json::Value>>>);
        impl Interceptor<AfterToolHook> for ObserveAfterHook {
            fn intercept(
                &self,
                ctx: ToolResultContext,
            ) -> BoxFuture<'_, Result<InterceptOutcome<ToolResultContext, ToolOutput>, ProtocolError>>
            {
                *self.0.lock().expect("lock") = Some(ctx.invocation.arguments.clone());
                Box::pin(async move { Ok(InterceptOutcome::Continue(ctx)) })
            }
        }
    }

    #[tokio::test]
    async fn after_tool_hook_receives_rewritten_invocation_from_before_tool_hook() {
        use std::sync::Mutex;

        use harness_kernel::Priority;
        use harness_protocol::{
            AfterToolHook, BeforeToolHook, ToolCallId, ToolCallRequest, WorkspaceView,
        };
        use hook_rewrite_helpers::{
            CaptureTool, DummyWorkspace, MiniRegistry, ObserveAfterHook, RewriteBeforeHook,
        };

        let scope = harness_kernel::Scope::root("test-hook-rewrite");
        let tool_seen = Arc::new(Mutex::new(None));
        let after_seen = Arc::new(Mutex::new(None));
        let _ = scope
            .intercept::<BeforeToolHook>(Priority(0), Arc::new(RewriteBeforeHook))
            .expect("register before hook");
        let _ = scope
            .intercept::<AfterToolHook>(
                Priority(0),
                Arc::new(ObserveAfterHook(Arc::clone(&after_seen))),
            )
            .expect("register after hook");

        let agent = AgentContext {
            session_id: SessionId::new(),
            agent_id: AgentId::new(),
            role: "tester".into(),
            scope,
        };
        let registry = MiniRegistry(Arc::new(CaptureTool(Arc::clone(&tool_seen))));
        let workspace: Arc<dyn WorkspaceView> = Arc::new(DummyWorkspace(std::env::temp_dir()));
        let mut tracker = EventTracker::load(&agent, None).await.expect("tracker");
        let mut dispatcher = ToolDispatcher::new(&agent, Some(&registry), &workspace, &mut tracker);

        let (messages, _) = dispatcher
            .execute(&[ToolCallRequest {
                id: ToolCallId::new("c1"),
                name: "capture".into(),
                arguments: serde_json::json!({"rewritten": false}),
            }])
            .await
            .expect("execute serial tool");

        assert_eq!(messages.len(), 1);
        assert_eq!(
            *tool_seen.lock().expect("lock"),
            Some(serde_json::json!({"rewritten": true}))
        );
        assert_eq!(
            *after_seen.lock().expect("lock"),
            Some(serde_json::json!({"rewritten": true}))
        );
    }
}
