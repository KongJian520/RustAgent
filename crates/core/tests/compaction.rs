//! Unit tests for compaction planning, effective messages, and summary requests.

use harness_core::agent::{estimate_message_tokens, is_user_turn_start};
use harness_core::compaction::{
    COMPACTION_SUMMARY_SCHEMA_NAME, COMPACTION_SYSTEM_PROMPT, SUMMARY_PREFIX,
    build_compaction_request, build_effective_messages, choose_compaction_cutoff,
    estimate_messages_tokens, summary_message,
};
use harness_core::{
    ContentPart, Message, ModelId, ModelRef, ProviderId, ResponseFormat, Role, ToolCall,
    validate_sequence,
};
use serde_json::{Value, json};

fn test_model() -> ModelRef {
    ModelRef::new(
        ProviderId::new("compaction-provider").expect("valid provider id"),
        ModelId::new("compaction-model").expect("valid model id"),
    )
}

fn system_message(text: &str) -> Message {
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

fn tool_call_part(call_id: &str, name: &str, arguments: Value) -> ContentPart {
    ContentPart::ToolCall(ToolCall {
        call_id: call_id.to_owned(),
        name: name.to_owned(),
        arguments,
    })
}

fn tool_call_message(call_id: &str, name: &str, arguments: Value) -> Message {
    Message::assistant(vec![tool_call_part(call_id, name, arguments)])
}

fn tool_result_message(call_id: &str, name: &str, content: &str, is_error: bool) -> Message {
    Message {
        role: Role::Tool,
        parts: vec![ContentPart::ToolResult {
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            content: content.to_owned(),
            is_error,
        }],
        provider_meta: None,
        usage: None,
        turn_id: None,
    }
}

fn anthropic_tool_result(call_id: &str, name: &str, content: &str, is_error: bool) -> Message {
    Message {
        role: Role::User,
        parts: vec![ContentPart::ToolResult {
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            content: content.to_owned(),
            is_error,
        }],
        provider_meta: None,
        usage: None,
        turn_id: None,
    }
}

/// Builds `turns` simple user/assistant pairs; turn `n` starts at index `2 * n`.
fn conversation(turns: usize) -> Vec<Message> {
    let mut messages = Vec::with_capacity(turns * 2);
    for turn in 0..turns {
        messages.push(Message::user(format!("user request {turn}")));
        messages.push(assistant_text(&format!("assistant reply {turn}")));
    }
    messages
}

#[test]
fn cutoff_lands_on_turn_starts_for_requested_keep_counts() {
    // Six turns; user-turn starts at indices 0, 2, 4, 6, 8, 10.
    let messages = conversation(6);

    assert_eq!(choose_compaction_cutoff(&messages, 0, 1), Some(10));
    assert_eq!(choose_compaction_cutoff(&messages, 0, 2), Some(8));
    assert_eq!(choose_compaction_cutoff(&messages, 0, 4), Some(4));
    assert_eq!(choose_compaction_cutoff(&messages, 0, 5), Some(2));

    let cutoff = choose_compaction_cutoff(&messages, 0, 2).expect("cutoff available");
    assert!(cutoff < messages.len());
    assert!(is_user_turn_start(&messages[cutoff]));
    assert_eq!(messages[cutoff].text(), "user request 4");
}

#[test]
fn cutoff_requires_more_turns_than_kept() {
    assert_eq!(choose_compaction_cutoff(&[], 0, 1), None);
    assert_eq!(choose_compaction_cutoff(&[], 0, 0), None);
    assert_eq!(choose_compaction_cutoff(&[], 1, 1), None);

    let one_turn = conversation(1);
    assert_eq!(choose_compaction_cutoff(&one_turn, 0, 1), None);
    assert_eq!(choose_compaction_cutoff(&one_turn, 0, 0), None);
    assert_eq!(choose_compaction_cutoff(&one_turn, 0, 9), None);

    let two_turns = conversation(2);
    assert_eq!(choose_compaction_cutoff(&two_turns, 0, 1), Some(2));
    assert_eq!(choose_compaction_cutoff(&two_turns, 0, 2), None);
    // A keep count of zero is treated as one: at least one live turn must remain.
    assert_eq!(choose_compaction_cutoff(&two_turns, 0, 0), Some(2));
}

#[test]
fn cutoff_rejects_out_of_range_existing_compaction() {
    let messages = conversation(3); // len 6, turn starts at 0, 2, 4

    assert_eq!(
        choose_compaction_cutoff(&messages, messages.len() + 1, 1),
        None
    );
    assert_eq!(choose_compaction_cutoff(&messages, messages.len(), 1), None);
    // At or inside the final turn there is nothing left to fold into a summary.
    assert_eq!(choose_compaction_cutoff(&messages, 4, 1), None);
    assert_eq!(choose_compaction_cutoff(&messages, 5, 1), None);
}

#[test]
fn cutoff_supports_repeated_compaction_from_previous_cutoff() {
    let messages = conversation(6); // turn starts at 0, 2, 4, 6, 8, 10
    let first = choose_compaction_cutoff(&messages, 0, 2).expect("first compaction");
    assert_eq!(first, 8);

    // With only the two kept turns remaining at/after the cutoff, nothing new can be compacted.
    assert_eq!(choose_compaction_cutoff(&messages, first, 2), None);

    // Once more turns arrive, the previously kept turns are folded into the updated summary.
    let mut extended = messages.clone();
    extended.push(Message::user("user request 6"));
    extended.push(assistant_text("assistant reply 6"));
    extended.push(Message::user("user request 7"));
    extended.push(assistant_text("assistant reply 7"));

    let second = choose_compaction_cutoff(&extended, first, 2).expect("second compaction");
    assert_eq!(second, 12);
    assert!(second > first);
    assert!(is_user_turn_start(&extended[second]));
    assert_eq!(extended[second].text(), "user request 6");
    // Newly summarized range is messages[first..second]: the old kept turns plus the new ones.
    assert_eq!(extended[first].text(), "user request 4");
    assert_eq!(extended[second - 1].text(), "assistant reply 5");

    // A previous cutoff that does not sit on a turn boundary still works.
    let mid_turn = choose_compaction_cutoff(&extended, first + 1, 1).expect("mid-turn compaction");
    assert_eq!(mid_turn, 14);
    assert!(mid_turn > first + 1);
    let effective = build_effective_messages(&extended, Some("updated summary"), mid_turn);
    assert_eq!(effective.len(), 3);
    assert_eq!(effective[1..], extended[mid_turn..]);
    assert!(validate_sequence(&effective).is_ok());
}

#[test]
fn cutoff_ignores_tool_result_messages_that_use_user_role() {
    let messages = vec![
        Message::user("turn one"),
        tool_call_message("c1", "read_file", json!({"path": "a.rs"})),
        anthropic_tool_result("c1", "read_file", "contents", false),
        assistant_text("turn one done"),
        Message::user("turn two"),
        assistant_text("turn two done"),
    ];

    // Only indices 0 and 4 are genuine user turn starts.
    assert_eq!(choose_compaction_cutoff(&messages, 0, 1), Some(4));
    assert_eq!(choose_compaction_cutoff(&messages, 0, 2), None);
    assert_eq!(choose_compaction_cutoff(&messages, 4, 1), None);
    let cutoff = choose_compaction_cutoff(&messages, 0, 1).expect("cutoff");
    assert!(is_user_turn_start(&messages[cutoff]));
}

#[test]
fn cutoff_is_safe_with_leading_non_user_messages() {
    let messages = vec![
        assistant_text("stray leading message"),
        Message::user("turn one"),
        assistant_text("reply one"),
        Message::user("turn two"),
        assistant_text("reply two"),
    ];

    let cutoff = choose_compaction_cutoff(&messages, 0, 1).expect("cutoff");
    assert_eq!(cutoff, 3);
    assert!(is_user_turn_start(&messages[cutoff]));

    let effective =
        build_effective_messages(&messages, Some("summary of stray + turn one"), cutoff);
    assert_eq!(effective.len(), 3);
    assert_eq!(effective[0].role, Role::System);
    assert_eq!(effective[1].text(), "turn two");
    assert!(validate_sequence(&effective).is_ok());
    // The malformed prefix is merged into the summarized region, not the verbatim suffix.
    assert!(
        effective
            .iter()
            .all(|m| m.text() != "stray leading message")
    );
}

#[test]
fn cutoff_keeps_tool_groups_atomic_and_effective_messages_validate() {
    let messages = vec![
        Message::user("turn one"),
        tool_call_message("c1", "read_file", json!({"path": "src/lib.rs"})),
        tool_result_message("c1", "read_file", "pub mod core;", false),
        assistant_text("turn one done"),
        Message::user("turn two"),
        assistant_text("turn two done"),
        Message::user("turn three"),
        assistant_text("turn three done"),
    ];

    let cutoff = choose_compaction_cutoff(&messages, 0, 1).expect("cutoff");
    assert_eq!(cutoff, 6);
    assert!(is_user_turn_start(&messages[cutoff]));
    let effective =
        build_effective_messages(&messages, Some("summary covers turns one and two"), cutoff);
    assert_eq!(effective.len(), 3);
    assert_eq!(effective[0].role, Role::System);
    assert_eq!(
        effective[0].text(),
        format!("{SUMMARY_PREFIX}\n\nsummary covers turns one and two")
    );
    assert_eq!(effective[1..], messages[6..]);
    assert!(validate_sequence(&effective).is_ok());

    // With keep = 2 the tool-call group at indices 1..=2 is still summarized as a whole.
    let cutoff = choose_compaction_cutoff(&messages, 0, 2).expect("cutoff");
    assert_eq!(cutoff, 4);
    let effective = build_effective_messages(&messages, Some("summary covers turn one"), cutoff);
    assert_eq!(effective[1..], messages[4..]);
    assert!(validate_sequence(&effective).is_ok());
}

#[test]
fn effective_messages_prefix_summary_and_keep_suffix() {
    let messages = conversation(4); // len 8, turn starts at 0, 2, 4, 6
    let snapshot = messages.clone();
    let cutoff = choose_compaction_cutoff(&messages, 0, 1).expect("cutoff");
    assert_eq!(cutoff, 6);

    let effective =
        build_effective_messages(&messages, Some("  decisions and open issues  "), cutoff);
    assert_eq!(effective.len(), 3);
    assert_eq!(effective[0].role, Role::System);
    assert!(effective[0].text().starts_with(SUMMARY_PREFIX));
    assert!(effective[0].text().contains("decisions and open issues"));
    assert_eq!(effective[1..], messages[cutoff..]);
    assert!(is_user_turn_start(&effective[1]));
    assert!(validate_sequence(&effective).is_ok());
    assert_eq!(messages, snapshot, "input messages must not be mutated");
}

#[test]
fn effective_messages_fall_back_to_full_clone_without_valid_compaction() {
    let messages = conversation(2);
    let cutoff = 2;

    assert_eq!(build_effective_messages(&messages, None, cutoff), messages);
    assert_eq!(
        build_effective_messages(&messages, Some("summary"), 0),
        messages
    );
    assert_eq!(
        build_effective_messages(&messages, Some(""), cutoff),
        messages
    );
    assert_eq!(
        build_effective_messages(&messages, Some("  \n\t "), cutoff),
        messages
    );
    assert_eq!(
        build_effective_messages(&messages, Some("summary"), cutoff + 3),
        messages
    );

    let empty: Vec<Message> = Vec::new();
    assert_eq!(build_effective_messages(&empty, None, 0), empty);
    assert_eq!(build_effective_messages(&empty, Some("summary"), 0), empty);
    assert_eq!(build_effective_messages(&empty, Some("summary"), 1), empty);

    // Explicitly allowed by the contract: cutoff == len collapses to the summary alone.
    let collapsed = build_effective_messages(&messages, Some("everything covered"), messages.len());
    assert_eq!(collapsed.len(), 1);
    assert_eq!(collapsed[0].role, Role::System);
    assert!(collapsed[0].text().contains("everything covered"));
    assert!(validate_sequence(&collapsed).is_ok());
}

#[test]
fn effective_messages_subsumes_leading_system_messages_into_summary() {
    let messages = vec![
        system_message("pinned system instruction"),
        Message::user("turn one"),
        assistant_text("reply one"),
        Message::user("turn two"),
        assistant_text("reply two"),
    ];

    let cutoff = choose_compaction_cutoff(&messages, 0, 1).expect("cutoff");
    assert_eq!(cutoff, 3);
    let effective = build_effective_messages(&messages, Some("summary"), cutoff);
    assert_eq!(effective.len(), 3);
    assert_eq!(
        effective.iter().filter(|m| m.role == Role::System).count(),
        1
    );
    assert_eq!(effective[1..], messages[3..]);
    assert!(validate_sequence(&effective).is_ok());
}

#[test]
fn compaction_request_includes_previous_summary_and_tool_outcomes() {
    let model = test_model();
    let transcript_messages = vec![
        Message::user("Fix the parser bug in src/parser.rs"),
        Message::assistant(vec![
            ContentPart::Reasoning("hidden chain of thought".to_owned()),
            ContentPart::Text("I will inspect the parser and run checks.".to_owned()),
            tool_call_part("call-1", "read_file", json!({"path": "src/parser.rs"})),
            tool_call_part("call-2", "run_checks", json!({"package": "harness-core"})),
        ]),
        tool_result_message("call-1", "read_file", "fn parse() { }", false),
        tool_result_message(
            "call-2",
            "run_checks",
            "error: test parse_cases failed",
            true,
        ),
        assistant_text("The failure comes from the lexer."),
    ];

    let request = build_compaction_request(
        model.clone(),
        Some("Earlier: the user asked for a parser review."),
        &transcript_messages,
        Some(2048),
    );

    assert_eq!(request.model, model);
    assert_eq!(request.system.as_deref(), Some(COMPACTION_SYSTEM_PROMPT));
    assert_eq!(request.tools.len(), 0);
    assert_eq!(request.options.max_tokens, Some(2048));
    assert!(request.options.temperature.is_none());
    assert_eq!(request.messages.len(), 2);
    assert!(request.messages.iter().all(|m| m.role == Role::User));
    assert!(validate_sequence(&request.messages).is_ok());
    let Some(ResponseFormat::JsonSpec(spec)) = &request.options.response_format else {
        panic!("compaction request must ask for a JSON summary schema");
    };
    assert_eq!(spec.name, COMPACTION_SUMMARY_SCHEMA_NAME);
    assert!(spec.description.is_some());
    assert_eq!(spec.schema["type"], json!("object"));
    assert_eq!(spec.schema["required"], json!(["summary"]));
    assert_eq!(
        spec.schema["properties"]["summary"]["type"],
        json!("string")
    );
    assert_eq!(spec.schema["additionalProperties"], json!(false));

    let previous = request.messages[0].text();
    assert!(previous.contains("Earlier: the user asked for a parser review."));
    assert!(!previous.contains("Fix the parser bug"));

    let prompt = request.messages[1].text();
    for needle in [
        "[user]",
        "Fix the parser bug in src/parser.rs",
        "[assistant]",
        "I will inspect the parser and run checks.",
        "[tool call] name=read_file call_id=call-1 arguments={\"path\":\"src/parser.rs\"}",
        "[tool call] name=run_checks call_id=call-2 arguments={\"package\":\"harness-core\"}",
        "[tool]",
        "[tool result] name=read_file call_id=call-1 status=ok",
        "fn parse() { }",
        "[tool result] name=run_checks call_id=call-2 status=error",
        "error: test parse_cases failed",
        "The failure comes from the lexer.",
        "updated, standalone summary",
    ] {
        assert!(
            prompt.contains(needle),
            "prompt missing {needle:?}:\n{prompt}"
        );
    }
    // Reasoning traces are deliberately omitted from the transcript.
    assert!(!prompt.contains("hidden chain of thought"));
}

#[test]
fn compaction_request_without_previous_summary_requests_standalone_summary() {
    let messages = vec![
        Message::user("Summarize my weekend plans"),
        assistant_text("You planned a hike."),
    ];
    let request = build_compaction_request(test_model(), None, &messages, None);

    assert_eq!(request.messages.len(), 1);
    assert_eq!(request.messages[0].role, Role::User);
    assert!(request.options.max_tokens.is_none());
    assert_eq!(request.system.as_deref(), Some(COMPACTION_SYSTEM_PROMPT));
    assert!(matches!(
        &request.options.response_format,
        Some(ResponseFormat::JsonSpec(spec)) if spec.name == COMPACTION_SUMMARY_SCHEMA_NAME
    ));
    let prompt = request.messages[0].text();
    assert!(prompt.contains("Summarize my weekend plans"));
    assert!(prompt.contains("You planned a hike."));
    assert!(prompt.contains("standalone summary"));
    assert!(prompt.contains("\"summary\""));
    assert!(!prompt.contains("Existing summary"));
    assert!(!prompt.contains("Merge the existing summary"));
    assert!(validate_sequence(&request.messages).is_ok());
}

#[test]
fn compaction_request_handles_blank_previous_summary_and_empty_transcript() {
    let request = build_compaction_request(test_model(), Some("   "), &[], Some(512));

    assert_eq!(request.messages.len(), 1);
    assert_eq!(request.messages[0].role, Role::User);
    assert_eq!(request.options.max_tokens, Some(512));
    let prompt = request.messages[0].text();
    assert!(prompt.contains("no conversation messages were provided"));
    assert!(prompt.contains("standalone summary"));
    assert!(!prompt.contains("Existing summary"));
    assert!(validate_sequence(&request.messages).is_ok());
}

#[test]
fn compaction_system_prompt_covers_required_guidance() {
    let lowered = COMPACTION_SYSTEM_PROMPT.to_lowercase();
    for needle in [
        "goals",
        "decisions",
        "file and directory paths",
        "tool calls",
        "errors",
        "open questions",
        "do not invent",
        "plain text",
        "json object",
        "\"summary\"",
        "standalone summary",
    ] {
        assert!(lowered.contains(needle), "system prompt missing {needle:?}");
    }
}

#[test]
fn estimate_messages_tokens_matches_per_message_estimates() {
    let messages = vec![
        Message::user("hello world"),
        tool_call_message("c1", "read_file", json!({"path": "src/lib.rs"})),
        tool_result_message("c1", "read_file", "pub mod core;", false),
        assistant_text("all done"),
    ];
    let expected = messages
        .iter()
        .map(estimate_message_tokens)
        .fold(0_u64, u64::saturating_add);

    assert_eq!(estimate_messages_tokens(&messages), expected);
    assert_eq!(estimate_messages_tokens(&[]), 0);
    assert!(estimate_messages_tokens(&messages) > 0);
    assert_eq!(
        estimate_messages_tokens(&messages[..1]),
        estimate_message_tokens(&messages[0])
    );
}

#[test]
fn summary_message_is_labelled_system_message() {
    let message = summary_message("  key facts  ");

    assert_eq!(message.role, Role::System);
    assert_eq!(message.parts.len(), 1);
    assert_eq!(message.text(), format!("{SUMMARY_PREFIX}\n\nkey facts"));
    assert!(message.text().contains("summary of earlier turns"));
    assert!(message.provider_meta.is_none());
    assert!(message.usage.is_none());
}

#[test]
fn cutoff_and_effective_messages_are_consistent_across_keep_counts() {
    let messages = conversation(6); // len 12, turn starts at 0, 2, 4, 6, 8, 10

    for keep in 0..=8_usize {
        let cutoff = choose_compaction_cutoff(&messages, 0, keep);
        if keep >= 6 {
            assert_eq!(cutoff, None, "keep={keep} leaves no turn to compact");
            continue;
        }
        let index = cutoff.expect("keep < 6 should yield a cutoff");
        assert!(
            index > 0 && index < messages.len(),
            "keep={keep}, cutoff={index}"
        );
        assert!(is_user_turn_start(&messages[index]));
        let kept_turns = messages[index..]
            .iter()
            .filter(|m| is_user_turn_start(m))
            .count();
        assert_eq!(kept_turns, keep.max(1), "keep={keep}, cutoff={index}");

        let effective = build_effective_messages(&messages, Some("summary"), index);
        assert_eq!(effective.len(), messages.len() - index + 1);
        assert_eq!(effective[0].role, Role::System);
        assert_eq!(effective[1..], messages[index..]);
        assert!(validate_sequence(&effective).is_ok());
    }

    // Starting from an existing cutoff keeps the same invariants for later turns.
    for existing in [0_usize, 1, 2, 3, 6] {
        for keep in 1..=4_usize {
            if let Some(index) = choose_compaction_cutoff(&messages, existing, keep) {
                assert!(
                    index > existing,
                    "existing={existing}, keep={keep}, cutoff={index}"
                );
                assert!(index < messages.len());
                assert!(is_user_turn_start(&messages[index]));
                let effective = build_effective_messages(&messages, Some("summary"), index);
                assert!(validate_sequence(&effective).is_ok());
            }
        }
    }
}
