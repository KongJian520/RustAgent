//! Integration tests verifying `harness-protocol` domain contracts, trait-object DI on
//! `harness-kernel::Scope`, hook interception, tool attenuation, and serde round-trips.

use std::collections::BTreeMap;
use std::sync::Arc;

use harness_kernel::{fn_interceptor, BoxFuture, InterceptOutcome, Priority, Scope, ScopeId};
use harness_protocol::{
    AgentContext, AgentId, AgentRunner, BeforeToolHook, ConcurrencyClass, EventEnvelope, EventId,
    FinishReason, HarnessEvent, ModelDelta, ProtocolError, SessionId, StepId, TaskId, TokenUsage,
    ToolCallId, ToolFilter, ToolInvocation, ToolMutability, ToolOutput, ToolSpec, ToolStatus,
    TurnId, TurnInput, TurnOutcome, TurnSummary,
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
                images: Vec::new(),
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
                images: Vec::new(),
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
                images: Vec::new(),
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
    let task_id = TaskId::new();

    // Verify Display -> FromStr round-trips for UUIDv7 newtypes.
    assert_eq!(session_id.to_string().parse::<SessionId>(), Ok(session_id));
    assert_eq!(event_id.to_string().parse::<EventId>(), Ok(event_id));
    assert_eq!(agent_id.to_string().parse::<AgentId>(), Ok(agent_id));
    assert_eq!(turn_id.to_string().parse::<TurnId>(), Ok(turn_id));
    assert_eq!(step_id.to_string().parse::<StepId>(), Ok(step_id));
    assert_eq!(task_id.to_string().parse::<TaskId>(), Ok(task_id));

    let envelope = EventEnvelope {
        event_id,
        parent_id: Some(parent_id),
        seq: 7,
        timestamp_ms: 1_766_050_000_000,
        session_id: Some(session_id),
        parent_session_id: None,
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

    // Ensure ToolStatus serialization works cleanly.
    let out = ToolOutput::ok("done");
    assert_eq!(out.status, ToolStatus::Success);
}

#[test]
fn step1_ids_origin_correlation_and_clock_contracts() {
    use harness_protocol::{
        event_kind, ChatMessage, Clock, ControlMessageId, CorrelationIds, EffectId, GoalId, JobId,
        MessageOrigin, MessageRole, PlanItemId, SystemClock, WaitSignalId,
    };

    let goal_id = GoalId::new();
    let plan_item_id = PlanItemId::new();
    let job_id = JobId::new();
    let control_message_id = ControlMessageId::new();
    let effect_id = EffectId::new();
    let wait_signal_id = WaitSignalId::new();

    assert_eq!(goal_id.to_string().parse::<GoalId>(), Ok(goal_id));
    assert_eq!(
        plan_item_id.to_string().parse::<PlanItemId>(),
        Ok(plan_item_id)
    );
    assert_eq!(job_id.to_string().parse::<JobId>(), Ok(job_id));
    assert_eq!(
        control_message_id.to_string().parse::<ControlMessageId>(),
        Ok(control_message_id)
    );
    assert_eq!(effect_id.to_string().parse::<EffectId>(), Ok(effect_id));
    assert_eq!(
        wait_signal_id.to_string().parse::<WaitSignalId>(),
        Ok(wait_signal_id)
    );

    // Legacy message JSON without `origin` defaults to MessageOrigin::User.
    let legacy_json = r#"{"role":"user","content":"hello"}"#;
    let legacy: ChatMessage = serde_json::from_str(legacy_json).expect("deserialize legacy");
    assert_eq!(legacy.role, MessageRole::User);
    assert_eq!(legacy.origin, MessageOrigin::User);
    let legacy_reserialized = serde_json::to_value(&legacy).expect("serialize legacy");
    assert!(legacy_reserialized.get("origin").is_none());

    // Non-default origins persist cleanly and round-trip.
    for (msg, expected_origin) in [
        (
            ChatMessage::continuation("keep going"),
            MessageOrigin::Continuation,
        ),
        (ChatMessage::control("pivot"), MessageOrigin::Control),
        (
            ChatMessage::compaction_summary("summary"),
            MessageOrigin::CompactionSummary,
        ),
    ] {
        assert_eq!(msg.role, MessageRole::User);
        assert_eq!(msg.origin, expected_origin);
        let raw = serde_json::to_string(&msg).expect("serialize origin message");
        let decoded: ChatMessage = serde_json::from_str(&raw).expect("deserialize origin message");
        assert_eq!(decoded, msg);
    }

    let mut corr = CorrelationIds::default();
    assert!(corr.is_empty());
    corr.goal_id = Some(goal_id);
    corr.plan_item_id = Some(plan_item_id);
    corr.job_id = Some(job_id);
    corr.control_message_id = Some(control_message_id);
    corr.effect_id = Some(effect_id);
    assert!(!corr.is_empty());
    let corr_json = serde_json::to_string(&corr).expect("serialize correlation");
    let corr_decoded: CorrelationIds =
        serde_json::from_str(&corr_json).expect("deserialize correlation");
    assert_eq!(corr_decoded, corr);

    assert_eq!(event_kind::GOAL_PROGRESS, "goal.progress");
    assert_eq!(event_kind::CONTEXT_COMPACTED, "context.compacted");
    assert!(SystemClock.now_unix_ms() > 0);
}
