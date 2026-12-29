//! Unit, invariant, and executor tests for D5 context budget & trimming.

use std::borrow::Cow;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::stream;
use harness_core::agent::compute_usable_input_budget;
use harness_core::{
    Agent, AgentContext, AgentError, AgentInput, BudgetExceededScope, ChatModel, ContentPart,
    ContextBudget, FinishReason, Message, ModelError, ModelId, ModelOptions, ModelRef,
    ModelRequest, ModelResponse, ModelStream, ModelStreamEvent, ProviderId, ReActExecutor, Role,
    TokenCalibrator, TokenUsage, Tool, ToolCall, ToolContext, ToolOutput, ToolRegistry, ToolSpec,
    TurnOutcome, TurnScope, trim_messages_for_budget, validate_sequence,
};
use serde_json::{Value, json};

fn sample_model_ref() -> ModelRef {
    ModelRef::new(
        ProviderId::new("openai").expect("valid provider id"),
        ModelId::new("gpt-test").expect("valid model id"),
    )
}

fn system_msg(text: &str) -> Message {
    Message {
        role: Role::System,
        parts: vec![ContentPart::Text(text.to_owned())],
        provider_meta: None,
        usage: None,
        turn_id: None,
    }
}

fn assistant_text(text: &str) -> Message {
    Message::assistant(vec![ContentPart::Text(text.to_owned())])
}

fn tool_call_msg(call_id: &str, name: &str, args: Value, reasoning: Option<&str>) -> Message {
    let mut parts = Vec::new();
    if let Some(thought) = reasoning {
        parts.push(ContentPart::Reasoning(thought.to_owned()));
    }
    parts.push(ContentPart::ToolCall(ToolCall {
        call_id: call_id.to_owned(),
        name: name.to_owned(),
        arguments: args,
    }));
    Message::assistant(parts)
}

fn tool_result_msg(call_id: &str, name: &str, content: &str) -> Message {
    Message {
        role: Role::Tool,
        parts: vec![ContentPart::ToolResult {
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            content: content.to_owned(),
            is_error: false,
        }],
        provider_meta: None,
        usage: None,
        turn_id: None,
    }
}

#[test]
fn no_budget_returns_borrowed_slice_untouched() {
    let messages = vec![Message::user("hello"), assistant_text("world")];
    let (kept, outcome) = trim_messages_for_budget(
        &messages,
        Some("system prompt"),
        &[],
        &ModelOptions::default(),
        None,
        1.0,
    )
    .expect("trim without budget should succeed");

    assert!(!outcome.trimmed);
    assert_eq!(outcome.dropped_turns, 0);
    assert!(matches!(kept, Cow::Borrowed(_)));
    assert!(std::ptr::eq(kept.as_ref().as_ptr(), messages.as_ptr()));
}

#[test]
fn no_budget_still_rejects_invalid_message_sequence() {
    let messages = vec![
        Message::user("cancelled turn"),
        tool_call_msg("orphan-call", "search", json!({}), None),
    ];
    let error = trim_messages_for_budget(&messages, None, &[], &ModelOptions::default(), None, 1.0)
        .expect_err("invalid sequence must be rejected even without a context budget");
    assert!(
        matches!(error, AgentError::InvalidMessageSequence(_)),
        "unexpected error: {error:?}"
    );
}

#[test]
fn exact_budget_boundary_does_not_trim() {
    let messages = vec![
        Message::user("first question"),
        assistant_text("first answer"),
        Message::user("second question"),
    ];
    let (_, probe) =
        trim_messages_for_budget(&messages, None, &[], &ModelOptions::default(), None, 1.0)
            .expect("probe estimate should succeed");

    // Pick context_window so usable_input_budget equals probe.raw_estimated_input_tokens exactly.
    // With max_tokens = 0, safety_margin = max(512, cw / 20) = 512 for cw <= 10240.
    let target_usable = probe.raw_estimated_input_tokens;
    let context_window = target_usable + 512;
    let options = ModelOptions {
        max_tokens: Some(0),
        ..ModelOptions::default()
    };
    let budget = ContextBudget::new(context_window, None);
    assert_eq!(
        compute_usable_input_budget(&budget, &options),
        target_usable
    );

    let (kept, outcome) =
        trim_messages_for_budget(&messages, None, &[], &options, Some(&budget), 1.0)
            .expect("exact boundary should pass without trimming");
    assert!(!outcome.trimmed);
    assert_eq!(outcome.dropped_turns, 0);
    assert!(matches!(kept, Cow::Borrowed(_)));
}

#[test]
fn trims_oldest_turns_atomically_preserving_tool_groups_and_system_messages() {
    let messages = vec![
        system_msg("pinned system instruction"),
        // Turn 1 with tool group (~250 tokens)
        Message::user("a".repeat(400)),
        tool_call_msg("c1", "lookup", json!({"q": "x".repeat(200)}), None),
        tool_result_msg("c1", "lookup", &"r".repeat(400)),
        assistant_text(&"b".repeat(200)),
        // Turn 2 (~120 tokens)
        Message::user("c".repeat(240)),
        assistant_text(&"d".repeat(240)),
        // Turn 3 (current turn, ~60 tokens)
        Message::user("e".repeat(200)),
    ];

    let options = ModelOptions {
        max_tokens: Some(0),
        ..ModelOptions::default()
    };
    // Usable budget ~ 300 tokens (cw 812 - 512 margin = 300): fits system + Turn 2 + Turn 3, not Turn 1.
    let budget = ContextBudget::new(812, None).with_trim_target_percent(100);
    let (kept, outcome) =
        trim_messages_for_budget(&messages, None, &[], &options, Some(&budget), 1.0)
            .expect("trim should succeed");

    assert!(outcome.trimmed);
    assert_eq!(outcome.dropped_turns, 1);
    assert_eq!(outcome.dropped_messages, 4);
    assert_eq!(kept[0].role, Role::System);
    assert_eq!(kept[1].text(), "c".repeat(240));
    assert_eq!(
        kept.last().expect("has current turn").text(),
        "e".repeat(200)
    );
    assert!(validate_sequence(&kept).is_ok());
}

#[test]
fn anthropic_style_user_tool_result_does_not_split_turn() {
    let user_wrapped_tool_result = Message {
        role: Role::User,
        parts: vec![ContentPart::ToolResult {
            call_id: "call-1".to_owned(),
            name: "read".to_owned(),
            content: "x".repeat(400),
            is_error: false,
        }],
        provider_meta: None,
        usage: None,
        turn_id: None,
    };
    let messages = vec![
        // Turn 1 (old)
        Message::user("old ".repeat(100)),
        assistant_text("old reply"),
        // Turn 2 (current turn with Anthropic-style user-wrapped tool result)
        Message::user("current question"),
        tool_call_msg("call-1", "read", json!({}), None),
        user_wrapped_tool_result,
    ];

    assert!(validate_sequence(&messages).is_ok());

    let options = ModelOptions {
        max_tokens: Some(0),
        ..ModelOptions::default()
    };
    // Usable budget = 220 tokens: forces dropping Turn 1 while keeping entire Turn 2 intact.
    let budget = ContextBudget::new(732, None).with_trim_target_percent(100);
    let (kept, outcome) =
        trim_messages_for_budget(&messages, None, &[], &options, Some(&budget), 1.0)
            .expect("should keep entire current turn including user-wrapped tool result");

    assert_eq!(outcome.dropped_turns, 1);
    assert_eq!(kept.len(), 3);
    assert_eq!(kept[0].text(), "current question");
    assert!(validate_sequence(&kept).is_ok());
}

#[test]
fn hysteresis_trims_to_target_watermark_and_is_idempotent() {
    // 5 equal-sized turns (~100 tokens each = ~500 tokens total).
    let mut messages = Vec::new();
    for i in 0..5 {
        messages.push(Message::user(format!("turn-{i}: {}", "x".repeat(180))));
        messages.push(assistant_text(&"y".repeat(180)));
    }
    messages.push(Message::user("current"));

    let options = ModelOptions {
        max_tokens: Some(0),
        ..ModelOptions::default()
    };
    // Usable budget = 450 tokens; 75% target = 337 tokens.
    let budget = ContextBudget::new(962, None).with_trim_target_percent(75);
    let (kept, first) =
        trim_messages_for_budget(&messages, None, &[], &options, Some(&budget), 1.0)
            .expect("first trim should succeed");

    assert!(first.trimmed);
    assert!(first.dropped_turns >= 2);
    assert!(first.estimated_input_tokens <= 337);
    assert!(validate_sequence(&kept).is_ok());

    // Idempotency: re-running trim on the already-trimmed slice must not drop anything.
    let (kept_again, second) =
        trim_messages_for_budget(&kept, None, &[], &options, Some(&budget), 1.0)
            .expect("second trim should be idempotent");
    assert!(!second.trimmed);
    assert_eq!(second.dropped_turns, 0);
    assert!(matches!(kept_again, Cow::Borrowed(_)));
    assert_eq!(kept_again.as_ref(), kept.as_ref());
}

#[test]
fn malformed_historical_turn_is_excluded_without_repair_while_valid_suffix_kept() {
    let messages = vec![
        // Interrupted historical turn: assistant issued tool_call with no tool_result.
        Message::user("cancelled turn"),
        tool_call_msg("orphan-call", "search", json!({}), None),
        // Valid current turn.
        Message::user("new turn"),
    ];

    let options = ModelOptions {
        max_tokens: Some(0),
        ..ModelOptions::default()
    };
    let budget = ContextBudget::new(8_000, None);
    let (kept, outcome) =
        trim_messages_for_budget(&messages, None, &[], &options, Some(&budget), 1.0)
            .expect("malformed older turn should be excluded as a unit");

    assert!(outcome.trimmed);
    assert_eq!(outcome.dropped_turns, 1);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].text(), "new turn");
    assert!(validate_sequence(&kept).is_ok());
}

#[test]
fn current_turn_reasoning_and_tool_chain_are_protected() {
    let thought = "deep chain of thought that must stay intact during tool loop";
    let messages = vec![
        Message::user("old ".repeat(200)),
        assistant_text(&"old ".repeat(200)),
        Message::user("solve"),
        tool_call_msg("t1", "calc", json!({"n": 1}), Some(thought)),
        tool_result_msg("t1", "calc", "42"),
    ];

    let options = ModelOptions {
        max_tokens: Some(0),
        ..ModelOptions::default()
    };
    let budget = ContextBudget::new(720, None);
    let (kept, outcome) =
        trim_messages_for_budget(&messages, None, &[], &options, Some(&budget), 1.0)
            .expect("current turn with reasoning should be protected");

    assert_eq!(outcome.dropped_turns, 1);
    assert_eq!(kept.len(), 3);
    assert!(matches!(
        &kept[1].parts[0],
        ContentPart::Reasoning(text) if text == thought
    ));
    assert!(validate_sequence(&kept).is_ok());
}

#[test]
fn single_oversized_user_message_errors_with_current_turn_scope() {
    let messages = vec![Message::user("x".repeat(4_000))];
    let options = ModelOptions {
        max_tokens: Some(0),
        ..ModelOptions::default()
    };
    let budget = ContextBudget::new(1_000, None);
    let err = trim_messages_for_budget(&messages, None, &[], &options, Some(&budget), 1.0)
        .expect_err("oversized single user message must fail");

    match err {
        AgentError::ContextBudgetExceeded {
            scope,
            dropped_turns,
            ..
        } => {
            assert_eq!(scope, BudgetExceededScope::CurrentTurn);
            assert_eq!(dropped_turns, 0);
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn oversized_fixed_overhead_errors_with_fixed_overhead_scope_and_clamps_output_reserve() {
    // Even if max_output_tokens exceeds context_window, reserve is clamped to context_window / 2.
    let budget = ContextBudget::new(2_000, Some(10_000));
    let usable = compute_usable_input_budget(&budget, &ModelOptions::default());
    // 2000 - 1000 (clamped reserve) - 512 (min safety margin) = 488
    assert_eq!(usable, 488);

    let huge_system = "s".repeat(4_000);
    let err = trim_messages_for_budget(
        &[Message::user("hi")],
        Some(&huge_system),
        &[],
        &ModelOptions::default(),
        Some(&budget),
        1.0,
    )
    .expect_err("oversized system prompt must fail with FixedOverhead");

    match err {
        AgentError::ContextBudgetExceeded {
            scope,
            dropped_turns,
            ..
        } => {
            assert_eq!(scope, BudgetExceededScope::FixedOverhead);
            assert_eq!(dropped_turns, 0);
        }
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
fn token_calibrator_clamps_lower_bound_and_scales_estimates() {
    let calibrator = TokenCalibrator::new();
    let model = sample_model_ref();
    assert!((calibrator.factor_for(&model) - 1.0).abs() <= f64::EPSILON);

    // Provider reports fewer tokens than estimated -> ratio must stay >= 1.0.
    calibrator.record(&model, 1_000, 500);
    assert!((calibrator.factor_for(&model) - 1.0).abs() <= f64::EPSILON);

    // Provider reports 2x more tokens than estimated -> ratio moves upward.
    calibrator.record(&model, 1_000, 2_000);
    assert!(calibrator.factor_for(&model) > 1.2);
}

#[test]
fn property_invariant_arbitrary_sequences_produce_valid_turn_suffix_within_budget() {
    // Deterministic PRNG (xorshift64) over 64 varied conversation topologies.
    let mut seed: u64 = 0x005E_EDD5_CAFE_BEEF;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for case in 0..64 {
        let mut messages = Vec::new();
        let system_count = usize::try_from(next_u64() % 3).expect("small");
        for s in 0..system_count {
            messages.push(system_msg(&format!("sys-{case}-{s}")));
        }

        let turn_count = 1 + usize::try_from(next_u64() % 7).expect("small");
        let mut turn_starts_non_system = Vec::new();
        let mut non_system_count = 0usize;

        for t in 0..turn_count {
            turn_starts_non_system.push(non_system_count);
            let len = 20 + usize::try_from(next_u64() % 180).expect("small");
            let user_text = if t % 2 == 0 {
                "中".repeat(len / 3 + 1)
            } else {
                "a".repeat(len)
            };
            messages.push(Message::user(user_text));
            non_system_count += 1;

            let is_last = t + 1 == turn_count;
            let kind = next_u64() % 4;
            if kind == 1 || kind == 2 {
                let cid = format!("c-{case}-{t}");
                messages.push(tool_call_msg(
                    &cid,
                    "echo",
                    json!({"v": "z".repeat(40)}),
                    Some("thinking"),
                ));
                non_system_count += 1;
                // Occasionally leave an older turn interrupted (no tool_result) to verify safety.
                let broken_old = !is_last && kind == 2 && (next_u64() % 3 == 0);
                if !broken_old {
                    messages.push(tool_result_msg(&cid, "echo", &"o".repeat(80)));
                    non_system_count += 1;
                    if !is_last {
                        messages.push(assistant_text("done"));
                        non_system_count += 1;
                    }
                }
            } else if !is_last {
                messages.push(assistant_text(&"r".repeat(60)));
                non_system_count += 1;
            }
        }

        let options = ModelOptions {
            max_tokens: Some(0),
            ..ModelOptions::default()
        };
        let window = 650 + (next_u64() % 1_200);
        let budget = ContextBudget::new(window, None);

        match trim_messages_for_budget(&messages, None, &[], &options, Some(&budget), 1.0) {
            Ok((kept, outcome)) => {
                // 1. Output sequence must satisfy structural protocol invariants.
                assert!(
                    validate_sequence(&kept).is_ok(),
                    "case {case}: trimmed sequence violated invariants"
                );
                // 2. Estimated tokens must be <= usable budget.
                assert!(
                    outcome.estimated_input_tokens <= outcome.usable_input_budget,
                    "case {case}: estimated {} > usable {}",
                    outcome.estimated_input_tokens,
                    outcome.usable_input_budget
                );
                // 3. System messages preserved verbatim in order at the front.
                let orig_sys: Vec<&Message> =
                    messages.iter().filter(|m| m.role == Role::System).collect();
                let kept_sys: Vec<&Message> =
                    kept.iter().filter(|m| m.role == Role::System).collect();
                assert_eq!(orig_sys, kept_sys, "case {case}: system messages changed");

                // 4. Non-system messages are an exact suffix aligned to an original turn start.
                let orig_non_sys: Vec<&Message> =
                    messages.iter().filter(|m| m.role != Role::System).collect();
                let kept_non_sys: Vec<&Message> =
                    kept.iter().filter(|m| m.role != Role::System).collect();
                let suffix_start = orig_non_sys.len() - kept_non_sys.len();
                assert!(
                    turn_starts_non_system.contains(&suffix_start),
                    "case {case}: kept non-system slice does not start on a turn boundary"
                );
                assert_eq!(&orig_non_sys[suffix_start..], kept_non_sys.as_slice());

                // 5. Idempotent on second pass.
                let (kept2, outcome2) =
                    trim_messages_for_budget(&kept, None, &[], &options, Some(&budget), 1.0)
                        .expect("idempotent second pass must succeed");
                assert!(
                    !outcome2.trimmed,
                    "case {case}: second pass was not idempotent"
                );
                assert_eq!(kept2.as_ref(), kept.as_ref());
            }
            Err(AgentError::ContextBudgetExceeded { .. }) => {
                // Allowed when the generated current turn alone exceeds the randomized small window.
            }
            Err(other) => panic!("case {case}: unexpected error {other:?}"),
        }
    }
}

struct BigPayloadTool;

#[async_trait]
impl Tool for BigPayloadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "big_read".to_owned(),
            description: "returns a large payload".to_owned(),
            schema: Value::Object(serde_json::Map::new()),
        }
    }

    async fn call(&self, _context: &ToolContext, _args: Value) -> ToolOutput {
        ToolOutput::success("payload ".repeat(200))
    }
}

struct RecordingModel {
    seen_requests: Arc<Mutex<Vec<ModelRequest>>>,
    responses: Mutex<Vec<ModelResponse>>,
}

#[async_trait]
impl ChatModel for RecordingModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        self.seen_requests.lock().expect("lock").push(request);
        let response = self.responses.lock().expect("lock").remove(0);
        Ok(Box::pin(stream::iter(vec![
            Ok(ModelStreamEvent::Start),
            Ok(ModelStreamEvent::End(response)),
        ])))
    }
}

#[tokio::test]
async fn react_executor_trims_across_tool_steps_and_calibrates_from_usage() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(RecordingModel {
        seen_requests: Arc::clone(&seen),
        responses: Mutex::new(vec![
            // Step 1: emit reasoning + tool call, reporting higher prompt tokens to test calibration.
            ModelResponse {
                message: tool_call_msg(
                    "call-big",
                    "big_read",
                    json!({}),
                    Some("let me read the payload"),
                ),
                usage: Some(TokenUsage {
                    prompt_tokens: 400,
                    completion_tokens: 20,
                    total_tokens: 420,
                    cached_tokens: 0,
                    cache_creation_tokens: 0,
                    reasoning_tokens: 0,
                }),
                finish_reason: Some(FinishReason::ToolCall),
            },
            // Step 2: final answer.
            ModelResponse {
                message: assistant_text("all done"),
                usage: Some(TokenUsage {
                    prompt_tokens: 450,
                    completion_tokens: 10,
                    total_tokens: 460,
                    cached_tokens: 0,
                    cache_creation_tokens: 0,
                    reasoning_tokens: 0,
                }),
                finish_reason: Some(FinishReason::Completed),
            },
        ]),
    });

    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(BigPayloadTool));

    let executor = Arc::new(ReActExecutor::new(NonZeroUsize::new(4).expect("non-zero")));
    let agent = Agent::new(
        Arc::new(AgentContext {
            model,
            tools: Arc::new(tools),
            system_prompt: Some(Arc::from("be helpful")),
            model_options: ModelOptions {
                max_tokens: Some(0),
                ..ModelOptions::default()
            },
        }),
        Arc::clone(&executor) as Arc<dyn harness_core::AgentExecutor>,
    );

    let history = vec![
        // Old turn (~160 tokens)
        Message::user("old ".repeat(150)),
        assistant_text("old answer"),
        // Current turn
        Message::user("read the big payload"),
    ];
    // Usable budget = 1250 - 512 = 738 tokens.
    // Step 1 (~250 tokens) fits with old turn; after step 1 calibration + big_read payload,
    // Step 2 exceeds 738 tokens with the old turn (~840) and drops it (~636 <= 738).
    let budget = ContextBudget::new(1_250, None).with_trim_target_percent(80);
    let model_ref = sample_model_ref();
    let input = AgentInput::new(history, model_ref.clone()).with_context_budget(budget);

    let outcome = agent
        .run(TurnScope::default(), input)
        .await
        .expect("turn should complete after step 2 trims older turn");

    match outcome {
        TurnOutcome::Completed(summary) => {
            assert_eq!(summary.final_text, "all done");
            assert_eq!(summary.steps_executed, 2);
        }
        TurnOutcome::MaxStepsReached { .. } => panic!("expected Completed"),
    }

    let recorded = seen.lock().expect("lock");
    assert_eq!(recorded.len(), 2);
    // Step 1 kept old turn (3 messages).
    assert_eq!(recorded[0].messages.len(), 3);
    // Step 2 dropped old turn (2 messages), keeping [current user, assistant(reasoning+tool_call), tool_result].
    assert_eq!(recorded[1].messages.len(), 3);
    assert_eq!(recorded[1].messages[0].text(), "read the big payload");
    assert!(validate_sequence(&recorded[1].messages).is_ok());

    // Calibrator was updated from observed prompt_tokens > raw_estimated.
    assert!(executor.calibrator().factor_for(&model_ref) > 1.0);
}
