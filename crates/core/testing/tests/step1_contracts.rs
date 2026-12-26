//! Step 1 integration contracts for `harness-testing`, wire projection, and cache prefix stability.

use std::sync::Arc;

use harness_context::ContextConfig;
use harness_protocol::{
    ChatMessage, ChatRequest, Clock, ContextAssembler, ContextSection, ContextSectionKind,
    FinishReason, MessageOrigin, ModelDelta, ModelProvider, ProtocolError, SessionId, TokenUsage,
    Tool, ToolCallId, ToolCallRequest, ToolInvocation, ToolMutability, ToolOutput, ToolRegistry,
    ToolStatus,
};
use harness_provider::project_wire_request_json;
use harness_testing::{
    FakeTool, FakeToolBehavior, ManualClock, ScriptedProvider, ScriptedTurn, TestKernelHarness,
    TestTempDir, test_exec_context,
};
use tokio::sync::Notify;
use tokio_stream::StreamExt;
use tokio_util::sync::CancellationToken;

#[test]
fn manual_clock_advances_deterministically() {
    let clock = ManualClock::new(1_700_000_000_000);
    assert_eq!(clock.now_unix_ms(), 1_700_000_000_000);
    assert_eq!(clock.advance_ms(250), 1_700_000_000_250);
    assert_eq!(clock.advance_secs(5), 1_700_000_005_250);
    clock.set(42);
    assert_eq!(clock.now_unix_ms(), 42);
}

#[tokio::test]
async fn scripted_provider_replays_turns_records_requests_and_supports_cancel() {
    let usage = TokenUsage {
        prompt_tokens: 120,
        cached_prompt_tokens: 80,
        completion_tokens: 15,
        reasoning_tokens: 0,
    };
    let provider = ScriptedProvider::new([
        ScriptedTurn::text_with_usage("hello", usage),
        ScriptedTurn::tool_calls(vec![ToolCallRequest {
            id: ToolCallId::new("call_1"),
            name: "probe".into(),
            arguments: serde_json::json!({ "k": "v" }),
        }]),
        ScriptedTurn::block_until_cancelled(),
    ]);

    let req = ChatRequest {
        model: None,
        messages: vec![ChatMessage::user("ping")],
        tools: Vec::new(),
        tool_choice: None,
        max_tokens: None,
        temperature: None,
    };

    let mut stream = provider
        .stream_chat(req.clone(), CancellationToken::new())
        .await
        .expect("turn 1");
    let mut deltas = Vec::new();
    while let Some(item) = stream.next().await {
        deltas.push(item.expect("delta"));
    }
    assert!(matches!(deltas[0], ModelDelta::ContentText { ref text } if text == "hello"));
    assert!(matches!(deltas[1], ModelDelta::Usage(u) if u == usage));
    assert!(matches!(
        deltas[2],
        ModelDelta::Finish {
            reason: FinishReason::Stop
        }
    ));

    let mut tool_stream = provider
        .stream_chat(req.clone(), CancellationToken::new())
        .await
        .expect("turn 2");
    let mut saw_tool_start = false;
    while let Some(item) = tool_stream.next().await {
        if let ModelDelta::ToolCallStart { name, .. } = item.expect("tool delta") {
            assert_eq!(name, "probe");
            saw_tool_start = true;
        }
    }
    assert!(saw_tool_start);

    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::task::yield_now().await;
        cancel_trigger.cancel();
    });
    let err = provider
        .stream_chat(req, cancel)
        .await
        .err()
        .expect("turn 3 cancelled");
    assert!(matches!(err, ProtocolError::Cancelled));
    assert_eq!(provider.request_count(), 3);
    assert_eq!(provider.remaining_turns(), 0);
}

#[tokio::test]
async fn fake_tool_records_calls_honors_gate_and_cancellation() {
    let temp = TestTempDir::new("fake-tool");
    let gate = Arc::new(Notify::new());
    let tool = FakeTool::new("echo_test").with_behaviors([
        FakeToolBehavior::Ok("first".into()),
        FakeToolBehavior::WaitGate {
            gate: Arc::clone(&gate),
            output: ToolOutput::ok("released"),
        },
        FakeToolBehavior::BlockUntilCancelled,
    ]);

    let ctx = test_exec_context(temp.path(), CancellationToken::new());
    let call_1 = ToolInvocation {
        call_id: ToolCallId::new("c1"),
        tool: "echo_test".into(),
        arguments: serde_json::json!({ "step": 1 }),
        session_id: ctx.session_id,
        agent_id: ctx.agent_id,
        mutability: ToolMutability::ReadOnly,
    };
    let out_1 = tool.execute(call_1, ctx.clone()).await.expect("call 1");
    assert_eq!(out_1.status, ToolStatus::Success);
    assert_eq!(out_1.content, "first");

    let gate_trigger = Arc::clone(&gate);
    tokio::spawn(async move {
        tokio::task::yield_now().await;
        gate_trigger.notify_one();
    });
    let call_2 = ToolInvocation {
        call_id: ToolCallId::new("c2"),
        tool: "echo_test".into(),
        arguments: serde_json::json!({ "step": 2 }),
        session_id: ctx.session_id,
        agent_id: ctx.agent_id,
        mutability: ToolMutability::ReadOnly,
    };
    let out_2 = tool.execute(call_2, ctx.clone()).await.expect("call 2");
    assert_eq!(out_2.content, "released");

    let cancel = CancellationToken::new();
    let cancel_ctx = test_exec_context(temp.path(), cancel.clone());
    tokio::spawn(async move {
        tokio::task::yield_now().await;
        cancel.cancel();
    });
    let call_3 = ToolInvocation {
        call_id: ToolCallId::new("c3"),
        tool: "echo_test".into(),
        arguments: serde_json::json!({ "step": 3 }),
        session_id: cancel_ctx.session_id,
        agent_id: cancel_ctx.agent_id,
        mutability: ToolMutability::ReadOnly,
    };
    let err = tool
        .execute(call_3, cancel_ctx)
        .await
        .expect_err("call 3 cancelled");
    assert!(matches!(err, ProtocolError::Cancelled));
    assert_eq!(tool.call_count(), 3);
    assert_eq!(tool.recorded_calls()[1].arguments["step"], 2);
}

#[tokio::test]
async fn wire_static_prefix_stays_byte_identical_when_only_dynamic_state_changes() {
    let harness = TestKernelHarness::boot(
        "prefix-cache",
        ContextConfig::default(),
        vec![Arc::new(FakeTool::new("inspect"))],
    );
    let assembler = harness
        .root
        .require::<dyn ContextAssembler>()
        .expect("context assembler");
    let session_id = SessionId::new();
    let tools = harness.tools.specs();
    let history = vec![ChatMessage::user("check status")];

    let static_prefix = "STATIC_SYSTEM_PROMPT_V1\n\nWORKSPACE_RULES_V1";
    let sections_a = vec![
        ContextSection {
            kind: ContextSectionKind::DynamicState,
            label: "progress".into(),
            content: "progress=10%".into(),
        },
        ContextSection {
            kind: ContextSectionKind::WorkspaceRules,
            label: "rules".into(),
            content: "WORKSPACE_RULES_V1".into(),
        },
        ContextSection {
            kind: ContextSectionKind::StaticSystem,
            label: "sys".into(),
            content: "STATIC_SYSTEM_PROMPT_V1".into(),
        },
    ];
    let sections_b = vec![
        ContextSection {
            kind: ContextSectionKind::DynamicState,
            label: "progress".into(),
            content: "progress=90%; active_plan=step_4".into(),
        },
        ContextSection {
            kind: ContextSectionKind::WorkspaceRules,
            label: "rules".into(),
            content: "WORKSPACE_RULES_V1".into(),
        },
        ContextSection {
            kind: ContextSectionKind::StaticSystem,
            label: "sys".into(),
            content: "STATIC_SYSTEM_PROMPT_V1".into(),
        },
    ];

    let (req_a, _) = assembler
        .assemble(session_id, sections_a, history.clone(), tools.clone())
        .await
        .expect("assemble a");
    let (req_b, _) = assembler
        .assemble(session_id, sections_b, history, tools)
        .await
        .expect("assemble b");

    let wire_a = project_wire_request_json(&req_a, "test-model").expect("wire a");
    let wire_b = project_wire_request_json(&req_b, "test-model").expect("wire b");

    let sys_a = wire_a["messages"][0]["content"]
        .as_str()
        .expect("sys a content");
    let sys_b = wire_b["messages"][0]["content"]
        .as_str()
        .expect("sys b content");

    assert!(sys_a.starts_with(static_prefix));
    assert!(sys_b.starts_with(static_prefix));
    assert_eq!(
        &sys_a.as_bytes()[..static_prefix.len()],
        &sys_b.as_bytes()[..static_prefix.len()]
    );
    assert_ne!(sys_a, sys_b);
    assert_eq!(wire_a["tools"], wire_b["tools"]);
}

#[tokio::test]
async fn compacted_history_projects_as_prefixed_user_without_origin_leak() {
    let config = ContextConfig {
        max_context_tokens: 120,
        compaction_threshold_ratio: 0.5,
        keep_recent_messages: 2,
        default_system_prompt: "Base system".into(),
        ..ContextConfig::default()
    };
    let harness = TestKernelHarness::boot("compaction-wire", config, Vec::new());
    let assembler = harness
        .root
        .require::<dyn ContextAssembler>()
        .expect("context assembler");

    let mut history = Vec::new();
    for idx in 0..8 {
        history.push(ChatMessage::user(format!(
            "turn {idx} detailed payload {}",
            "x".repeat(80)
        )));
    }

    let (req, budget) = assembler
        .assemble(SessionId::new(), Vec::new(), history, Vec::new())
        .await
        .expect("assemble compacted");
    assert!(budget.compacted);
    assert_eq!(req.messages[1].origin, MessageOrigin::CompactionSummary);

    let wire = project_wire_request_json(&req, "test-model").expect("wire json");
    let messages = wire["messages"].as_array().expect("messages array");
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[1]["role"], "user");
    assert!(
        messages[1]["content"]
            .as_str()
            .expect("summary content")
            .starts_with("[compaction summary]\n")
    );
    for (idx, msg) in messages.iter().enumerate() {
        assert!(msg.get("origin").is_none());
        if idx > 0 {
            assert_ne!(msg["role"], "system");
        }
    }
}
