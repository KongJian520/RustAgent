//! Integration tests verifying `harness-protocol` domain contracts, trait-object DI on
//! `harness-kernel::Scope`, hook interception, tool attenuation, and serde round-trips.

use std::collections::BTreeMap;
use std::sync::Arc;

use harness_kernel::{BoxFuture, InterceptOutcome, Priority, Scope, ScopeId, fn_interceptor};
use harness_protocol::{
    AgentContext, AgentId, AgentRunner, ApprovalDecision, ApprovalId, ApprovalScope,
    BeforeToolHook, ConcurrencyClass, EventEnvelope, EventId, FinishReason, HarnessEvent,
    ModelDelta, ProtocolError, SessionId, SpawnAgentRequest, StepId, TaskId, TokenUsage,
    ToolCallId, ToolFilter, ToolInvocation, ToolMutability, ToolOutput, ToolSpec, ToolStatus,
    TurnId, TurnInput, TurnOutcome, TurnSummary, WorkspaceMode,
};

struct EchoRunner;

impl AgentRunner for EchoRunner {
    fn runner_kind(&self) -> &'static str {
        "echo"
    }

    fn run_turn<'a>(
        &'a self,
        agent: &'a AgentContext,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<TurnOutcome, ProtocolError>> {
        let scope = agent.scope.clone();
        let session_id = agent.session_id;
        let agent_id = agent.agent_id;
        Box::pin(async move {
            let invocation = ToolInvocation {
                call_id: ToolCallId::generate(),
                tool: "shell_exec".into(),
                arguments: serde_json::json!({ "cmd": input.prompt }),
                session_id,
                agent_id,
                mutability: ToolMutability::ExecutesProcess,
            };

            let text = match scope
                .interceptors()
                .run::<BeforeToolHook>(invocation)
                .await?
            {
                InterceptOutcome::ShortCircuit(output) => {
                    format!("blocked:{}", output.content)
                }
                InterceptOutcome::Continue(inv) => {
                    format!("executed:{}", inv.arguments["cmd"].as_str().unwrap_or(""))
                }
            };

            Ok(TurnOutcome::Completed(TurnSummary {
                final_text: text,
                steps_executed: 1,
                usage: TokenUsage::default(),
            }))
        })
    }
}

#[tokio::test]
async fn removable_runner_and_policy_hook_compose_through_kernel_scope() {
    let root = Scope::root("kernel");

    // Mount removable AgentRunner trait object into kernel scope.
    let runner_scope = root.fork("plugin:runner.echo").expect("fork runner");
    runner_scope
        .provide::<dyn AgentRunner>(Arc::new(EchoRunner))
        .expect("provide runner");

    // Mount policy interceptor blocking `rm -rf`.
    let policy_scope = root.fork("plugin:policy").expect("fork policy");
    policy_scope
        .intercept_global::<BeforeToolHook>(
            Priority::HIGH,
            Arc::new(fn_interceptor::<BeforeToolHook, _>(|inv| {
                Box::pin(async move {
                    let cmd = inv.arguments["cmd"].as_str().unwrap_or("");
                    if cmd.contains("rm -rf") {
                        return Ok(InterceptOutcome::ShortCircuit(ToolOutput::denied(
                            "destructive command denied",
                        )));
                    }
                    Ok(InterceptOutcome::Continue(inv))
                })
            })),
        )
        .expect("intercept before_tool");

    let agent_scope = root.fork("agent:main").expect("fork agent");
    let ctx = AgentContext {
        session_id: SessionId::new(),
        agent_id: AgentId::new(),
        role: "coordinator".into(),
        scope: agent_scope.clone(),
    };

    let runner = agent_scope
        .require::<dyn AgentRunner>()
        .expect("resolve runner");
    assert_eq!(runner.runner_kind(), "echo");

    // Safe command passes through policy hook.
    let ok_outcome = runner
        .run_turn(
            &ctx,
            TurnInput {
                turn_id: TurnId::new(),
                prompt: "cargo test".into(),
                metadata: BTreeMap::new(),
            },
        )
        .await
        .expect("run safe turn");
    match ok_outcome {
        TurnOutcome::Completed(summary) => assert_eq!(summary.final_text, "executed:cargo test"),
        other => panic!("unexpected outcome: {other:?}"),
    }

    // Destructive command short-circuits cleanly.
    let denied_outcome = runner
        .run_turn(
            &ctx,
            TurnInput {
                turn_id: TurnId::new(),
                prompt: "rm -rf /".into(),
                metadata: BTreeMap::new(),
            },
        )
        .await
        .expect("run denied turn");
    match denied_outcome {
        TurnOutcome::Completed(summary) => {
            assert_eq!(summary.final_text, "blocked:destructive command denied");
        }
        other => panic!("unexpected outcome: {other:?}"),
    }

    // Disposing policy scope immediately removes the hook.
    policy_scope.dispose().await;
    let after_dispose = runner
        .run_turn(
            &ctx,
            TurnInput {
                turn_id: TurnId::new(),
                prompt: "rm -rf /".into(),
                metadata: BTreeMap::new(),
            },
        )
        .await
        .expect("run after policy removed");
    match after_dispose {
        TurnOutcome::Completed(summary) => assert_eq!(summary.final_text, "executed:rm -rf /"),
        other => panic!("unexpected outcome: {other:?}"),
    }
}

#[test]
fn tool_filter_attenuates_mutating_tools_for_read_only_subagents() {
    let read_spec = ToolSpec {
        name: "fs_read".into(),
        description: "Read file contents".into(),
        input_schema: serde_json::json!({"type": "object"}),
        mutability: ToolMutability::ReadOnly,
        concurrency: ConcurrencyClass::Parallel,
    };
    let shell_spec = ToolSpec {
        name: "shell_exec".into(),
        description: "Execute shell command".into(),
        input_schema: serde_json::json!({"type": "object"}),
        mutability: ToolMutability::ExecutesProcess,
        concurrency: ConcurrencyClass::Serial,
    };

    let ro = ToolFilter::read_only();
    assert!(ro.allows(&read_spec));
    assert!(!ro.allows(&shell_spec));
}

#[test]
fn domain_ids_and_events_round_trip_cleanly() {
    let session_id = SessionId::new();
    let event_id = EventId::new();
    let parent_id = EventId::new();
    let agent_id = AgentId::new();
    let turn_id = TurnId::new();
    let step_id = StepId::new();
    let approval_id = ApprovalId::new();
    let task_id = TaskId::new();

    // Verify Display -> FromStr round-trips for UUIDv7 newtypes.
    assert_eq!(session_id.to_string().parse::<SessionId>(), Ok(session_id));
    assert_eq!(event_id.to_string().parse::<EventId>(), Ok(event_id));
    assert_eq!(agent_id.to_string().parse::<AgentId>(), Ok(agent_id));
    assert_eq!(turn_id.to_string().parse::<TurnId>(), Ok(turn_id));
    assert_eq!(step_id.to_string().parse::<StepId>(), Ok(step_id));
    assert_eq!(
        approval_id.to_string().parse::<ApprovalId>(),
        Ok(approval_id)
    );
    assert_eq!(task_id.to_string().parse::<TaskId>(), Ok(task_id));

    let envelope = EventEnvelope {
        event_id,
        parent_id: Some(parent_id),
        seq: 7,
        timestamp_ms: 1_766_050_000_000,
        session_id: Some(session_id),
        agent_id: Some(agent_id),
        scope_id: ScopeId::new(3),
        payload: HarnessEvent::ModelDelta {
            turn_id,
            step_id,
            delta: ModelDelta::Finish {
                reason: FinishReason::ToolCalls,
            },
        },
    };

    let json = serde_json::to_string(&envelope).expect("serialize envelope");
    let decoded: EventEnvelope = serde_json::from_str(&json).expect("deserialize envelope");
    assert_eq!(decoded, envelope);

    let approval_event = HarnessEvent::ApprovalResolved {
        approval_id,
        decision: ApprovalDecision::Allow {
            scope: ApprovalScope::Session,
            pattern: Some("cargo test*".into()),
        },
    };
    let approval_json = serde_json::to_string(&approval_event).expect("serialize approval");
    let decoded_approval: HarnessEvent =
        serde_json::from_str(&approval_json).expect("deserialize approval");
    assert_eq!(decoded_approval, approval_event);

    let spawn = SpawnAgentRequest {
        session_id,
        parent_agent: Some(agent_id),
        role: "researcher".into(),
        system_prompt: Some("Inspect codebase only".into()),
        runner_slot: None,
        model_slot: None,
        tool_filter: ToolFilter::read_only(),
        workspace_mode: WorkspaceMode::GitWorktree {
            branch_prefix: Some("agent/research".into()),
        },
    };
    let spawn_json = serde_json::to_string(&spawn).expect("serialize spawn");
    let decoded_spawn: SpawnAgentRequest =
        serde_json::from_str(&spawn_json).expect("deserialize spawn");
    assert_eq!(decoded_spawn, spawn);

    // Ensure ToolStatus serialization works cleanly.
    let out = ToolOutput::ok("done");
    assert_eq!(out.status, ToolStatus::Success);
}
