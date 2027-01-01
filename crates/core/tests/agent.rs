use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::stream;
use harness_core::{
    Agent, AgentContext, AgentError, AgentEvent, AgentEventSender, AgentInput, ChatModel,
    ContentPart, CurrentTimeTool, FinishReason, Message, ModelError, ModelId, ModelOptions,
    ModelRef, ModelRequest, ModelResponse, ModelStream, ModelStreamEvent, ProviderId,
    ReActExecutor, Role, TokenUsage, Tool, ToolCall, ToolContext, ToolOutput, ToolRegistry,
    ToolSpec, TurnOutcome, TurnScope, TurnSummary,
};
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

struct SequenceModel {
    responses: Mutex<VecDeque<ModelResponse>>,
    requests: Mutex<Vec<ModelRequest>>,
}

#[async_trait]
impl ChatModel for SequenceModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        self.requests.lock().expect("requests lock").push(request);
        let response = self
            .responses
            .lock()
            .expect("responses lock")
            .pop_front()
            .expect("mock response");
        Ok(Box::pin(stream::once(async move {
            Ok(ModelStreamEvent::End(response))
        })))
    }
}

struct PendingModel;

#[async_trait]
impl ChatModel for PendingModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        Ok(Box::pin(stream::pending::<
            Result<ModelStreamEvent, ModelError>,
        >()))
    }
}

struct StreamEventsModel {
    events: Mutex<Vec<ModelStreamEvent>>,
}

#[async_trait]
impl ChatModel for StreamEventsModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        let events = std::mem::take(&mut *self.events.lock().expect("events lock"));
        Ok(Box::pin(stream::iter(events.into_iter().map(Ok))))
    }
}

fn test_agent(model: Arc<dyn ChatModel>, tools: ToolRegistry, max_steps: usize) -> Agent {
    let context = Arc::new(AgentContext {
        model,
        tools: Arc::new(tools),
        system_prompt: Some(Arc::from("system prompt")),
        model_options: ModelOptions::default(),
    });
    let steps = NonZeroUsize::new(max_steps).expect("max steps must be non-zero");
    Agent::new(context, Arc::new(ReActExecutor::new(steps)))
}

fn test_model() -> ModelRef {
    ModelRef::new(
        ProviderId::new("test-provider").expect("provider id"),
        ModelId::new("test-model").expect("model id"),
    )
}

#[tokio::test]
async fn agent_executes_tool_and_accumulates_usage() {
    let backend = Arc::new(SequenceModel {
        responses: Mutex::new(VecDeque::from([
            ModelResponse {
                message: Message::assistant(vec![ContentPart::ToolCall(ToolCall {
                    call_id: "call-1".to_owned(),
                    name: "current_time".to_owned(),
                    arguments: Value::Object(Map::new()),
                })]),
                usage: Some(TokenUsage {
                    prompt_tokens: 10,
                    completion_tokens: 2,
                    total_tokens: 12,
                    cached_tokens: 0,
                    cache_creation_tokens: 0,
                    reasoning_tokens: 0,
                }),
                finish_reason: Some(FinishReason::ToolCall),
            },
            ModelResponse {
                message: Message::assistant(vec![ContentPart::Text("done".to_owned())]),
                usage: Some(TokenUsage {
                    prompt_tokens: 20,
                    completion_tokens: 5,
                    total_tokens: 25,
                    cached_tokens: 0,
                    cache_creation_tokens: 0,
                    reasoning_tokens: 0,
                }),
                finish_reason: Some(FinishReason::Completed),
            },
        ])),
        requests: Mutex::new(Vec::new()),
    });
    let model: Arc<dyn ChatModel> = backend.clone();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(CurrentTimeTool));
    let agent = test_agent(model, tools, 2);

    let outcome = agent
        .run(
            TurnScope::default(),
            AgentInput::user("what time is it?", test_model()),
        )
        .await
        .expect("turn");
    assert_eq!(
        outcome,
        TurnOutcome::Completed(TurnSummary {
            final_text: "done".to_owned(),
            steps_executed: 2,
            usage: TokenUsage {
                prompt_tokens: 30,
                completion_tokens: 7,
                total_tokens: 37,
                cached_tokens: 0,
                cache_creation_tokens: 0,
                reasoning_tokens: 0,
            },
        })
    );

    let requests = backend.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].model, test_model());
    assert_eq!(requests[0].system.as_deref(), Some("system prompt"));
    assert_eq!(requests[0].messages.len(), 1);
    assert_eq!(requests[0].messages[0].role, Role::User);
    assert_eq!(requests[0].tools.len(), 1);
    assert_eq!(requests[1].messages.len(), 3);
    assert_eq!(requests[1].messages[1].role, Role::Assistant);
    assert_eq!(requests[1].messages[2].role, Role::Tool);
    assert!(matches!(
        requests[1].messages[2].parts.first(),
        Some(ContentPart::ToolResult { call_id, .. }) if call_id == "call-1"
    ));
}

#[tokio::test]
async fn agent_returns_unknown_tool_error_to_model_and_recovers() {
    let backend = Arc::new(SequenceModel {
        responses: Mutex::new(VecDeque::from([
            ModelResponse {
                message: Message::assistant(vec![ContentPart::ToolCall(ToolCall {
                    call_id: "call-1".to_owned(),
                    name: "missing_tool".to_owned(),
                    arguments: Value::Object(Map::new()),
                })]),
                usage: None,
                finish_reason: Some(FinishReason::ToolCall),
            },
            ModelResponse {
                message: Message::assistant(vec![ContentPart::Text("recovered".to_owned())]),
                usage: None,
                finish_reason: Some(FinishReason::Completed),
            },
        ])),
        requests: Mutex::new(Vec::new()),
    });
    let model: Arc<dyn ChatModel> = backend;
    let agent = test_agent(model, ToolRegistry::new(), 2);

    let outcome = agent
        .run(
            TurnScope::default(),
            AgentInput::user("call a missing tool", test_model()),
        )
        .await
        .expect("unknown tool must be reported back to the model");
    assert_eq!(
        outcome,
        TurnOutcome::Completed(TurnSummary {
            final_text: "recovered".to_owned(),
            steps_executed: 2,
            usage: TokenUsage::default(),
        })
    );
}

#[tokio::test]
async fn agent_fails_on_truncated_finish_reason() {
    let backend = Arc::new(SequenceModel {
        responses: Mutex::new(VecDeque::from([ModelResponse {
            message: Message::assistant(vec![ContentPart::Text("partial".to_owned())]),
            usage: None,
            finish_reason: Some(FinishReason::MaxTokens),
        }])),
        requests: Mutex::new(Vec::new()),
    });
    let agent = test_agent(backend, ToolRegistry::new(), 1);

    let error = agent
        .run(
            TurnScope::default(),
            AgentInput::user("hello", test_model()),
        )
        .await
        .expect_err("truncated response must not be treated as completed");
    assert!(
        matches!(error, AgentError::IncompleteResponse(ref reason) if reason == "max_tokens"),
        "unexpected error: {error:?}"
    );
}

struct CountingTool {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl Tool for CountingTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "count".to_owned(),
            description: "Counts calls.".to_owned(),
            schema: Value::Object(Map::new()),
        }
    }

    async fn call(&self, _context: &ToolContext, _arguments: Value) -> ToolOutput {
        self.calls.fetch_add(1, Ordering::SeqCst);
        ToolOutput::success("counted")
    }
}

#[tokio::test]
async fn agent_reports_max_steps_without_executing_tools_on_last_step() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(CountingTool {
        calls: Arc::clone(&calls),
    }));
    let backend = Arc::new(SequenceModel {
        responses: Mutex::new(VecDeque::from([ModelResponse {
            message: Message::assistant(vec![ContentPart::ToolCall(ToolCall {
                call_id: "call-1".to_owned(),
                name: "count".to_owned(),
                arguments: Value::Object(Map::new()),
            })]),
            usage: Some(TokenUsage {
                prompt_tokens: 3,
                completion_tokens: 1,
                total_tokens: 4,
                cached_tokens: 0,
                cache_creation_tokens: 0,
                reasoning_tokens: 0,
            }),
            finish_reason: Some(FinishReason::ToolCall),
        }])),
        requests: Mutex::new(Vec::new()),
    });
    let agent = test_agent(backend, tools, 1);

    let outcome = agent
        .run(
            TurnScope::default(),
            AgentInput::user("hello", test_model()),
        )
        .await
        .expect("turn");
    assert!(matches!(outcome, TurnOutcome::MaxStepsReached { .. }));
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "tools must not run after the step budget is exhausted"
    );
}

struct ContextRecordingTool {
    seen_root: Arc<Mutex<Option<std::path::PathBuf>>>,
}

#[async_trait]
impl Tool for ContextRecordingTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "record_context".to_owned(),
            description: "Records the workspace root from the tool context.".to_owned(),
            schema: Value::Object(Map::new()),
        }
    }

    async fn call(&self, context: &ToolContext, _arguments: Value) -> ToolOutput {
        *self.seen_root.lock().expect("seen root lock") = Some(context.workspace_root.clone());
        ToolOutput::success("recorded")
    }
}

#[tokio::test]
async fn agent_passes_input_tool_context_to_tool_calls() {
    let seen_root = Arc::new(Mutex::new(None));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(ContextRecordingTool {
        seen_root: Arc::clone(&seen_root),
    }));
    let backend = Arc::new(SequenceModel {
        responses: Mutex::new(VecDeque::from([
            ModelResponse {
                message: Message::assistant(vec![ContentPart::ToolCall(ToolCall {
                    call_id: "call-1".to_owned(),
                    name: "record_context".to_owned(),
                    arguments: Value::Object(Map::new()),
                })]),
                usage: None,
                finish_reason: Some(FinishReason::ToolCall),
            },
            ModelResponse {
                message: Message::assistant(vec![ContentPart::Text("done".to_owned())]),
                usage: None,
                finish_reason: Some(FinishReason::Completed),
            },
        ])),
        requests: Mutex::new(Vec::new()),
    });
    let agent = test_agent(backend, tools, 2);
    let workspace = std::path::PathBuf::from("/tmp/agent-context-root");

    let outcome = agent
        .run(
            TurnScope::default(),
            AgentInput::user("record", test_model()).with_workspace_root(workspace.as_path()),
        )
        .await
        .expect("turn");

    assert!(matches!(outcome, TurnOutcome::Completed(_)));
    assert_eq!(
        seen_root.lock().expect("seen root lock").as_deref(),
        Some(workspace.as_path())
    );
}

#[test]
fn agent_input_builders_set_tool_context() {
    let default_input = AgentInput::user("hello", test_model());
    assert_eq!(default_input.tool_context, ToolContext::new("."));
    assert_eq!(
        AgentInput::new(Vec::new(), test_model()).tool_context,
        ToolContext::new(".")
    );

    let context = ToolContext::new("/tmp/custom-root");
    let input = AgentInput::new(Vec::new(), test_model()).with_tool_context(context.clone());
    assert_eq!(input.tool_context, context);
}

struct FlakyModel {
    attempts: AtomicUsize,
}

#[async_trait]
impl ChatModel for FlakyModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        if self.attempts.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(ModelError::RateLimited);
        }
        Ok(Box::pin(stream::iter(vec![Ok(ModelStreamEvent::End(
            ModelResponse {
                message: Message::assistant(vec![ContentPart::Text("retried".to_owned())]),
                usage: None,
                finish_reason: Some(FinishReason::Completed),
            },
        ))])))
    }
}

#[tokio::test]
async fn agent_retries_transient_stream_open_errors() {
    let backend = Arc::new(FlakyModel {
        attempts: AtomicUsize::new(0),
    });
    let agent = test_agent(backend.clone(), ToolRegistry::new(), 1);

    let outcome = agent
        .run(
            TurnScope::default(),
            AgentInput::user("hello", test_model()),
        )
        .await
        .expect("transient error should be retried");
    assert_eq!(
        outcome,
        TurnOutcome::Completed(TurnSummary {
            final_text: "retried".to_owned(),
            steps_executed: 1,
            usage: TokenUsage::default(),
        })
    );
    assert_eq!(backend.attempts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn agent_handles_empty_stream_as_error() {
    struct EmptyModel;

    #[async_trait]
    impl ChatModel for EmptyModel {
        async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
            Ok(Box::pin(stream::empty::<
                Result<ModelStreamEvent, ModelError>,
            >()))
        }
    }

    let agent = test_agent(Arc::new(EmptyModel), ToolRegistry::new(), 1);
    let error = agent
        .run(
            TurnScope::default(),
            AgentInput::user("hello", test_model()),
        )
        .await
        .expect_err("empty stream must fail");
    assert!(matches!(error, AgentError::InvalidStream(_)));
}

#[tokio::test]
async fn agent_stops_at_max_steps() {
    let backend = Arc::new(SequenceModel {
        responses: Mutex::new(VecDeque::from([ModelResponse {
            message: Message::assistant(vec![ContentPart::ToolCall(ToolCall {
                call_id: "call-1".to_owned(),
                name: "current_time".to_owned(),
                arguments: Value::Object(Map::new()),
            })]),
            usage: Some(TokenUsage {
                prompt_tokens: 3,
                completion_tokens: 1,
                total_tokens: 4,
                cached_tokens: 0,
                cache_creation_tokens: 0,
                reasoning_tokens: 0,
            }),
            finish_reason: Some(FinishReason::ToolCall),
        }])),
        requests: Mutex::new(Vec::new()),
    });
    let model: Arc<dyn ChatModel> = backend;
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(CurrentTimeTool));
    let agent = test_agent(model, tools, 1);

    let outcome = agent
        .run(
            TurnScope::default(),
            AgentInput::user("hello", test_model()),
        )
        .await
        .expect("turn");
    assert_eq!(
        outcome,
        TurnOutcome::MaxStepsReached {
            partial: TurnSummary {
                final_text: String::new(),
                steps_executed: 1,
                usage: TokenUsage {
                    prompt_tokens: 3,
                    completion_tokens: 1,
                    total_tokens: 4,
                    cached_tokens: 0,
                    cache_creation_tokens: 0,
                    reasoning_tokens: 0,
                },
            },
        }
    );
}

#[tokio::test]
async fn agent_honours_pre_cancelled_scope() {
    let agent = test_agent(Arc::new(PendingModel), ToolRegistry::new(), 1);
    let scope = TurnScope::default();
    scope.cancel.cancel();

    let error = agent
        .run(scope, AgentInput::user("hello", test_model()))
        .await
        .expect_err("agent must be cancelled");
    assert!(matches!(error, AgentError::Cancelled));
}

#[tokio::test]
async fn agent_honours_cancellation_while_waiting_for_model() {
    let agent = test_agent(Arc::new(PendingModel), ToolRegistry::new(), 1);
    let scope = TurnScope::default();
    let cancel = scope.cancel.clone();
    let task = tokio::spawn(async move {
        agent
            .run(scope, AgentInput::user("hello", test_model()))
            .await
    });

    tokio::time::sleep(Duration::from_millis(10)).await;
    cancel.cancel();

    let error = task
        .await
        .expect("task join")
        .expect_err("agent must be cancelled");
    assert!(matches!(error, AgentError::Cancelled));
}

#[tokio::test]
async fn agent_honours_deadline() {
    let agent = test_agent(Arc::new(PendingModel), ToolRegistry::new(), 1);
    let scope = TurnScope {
        cancel: CancellationToken::new(),
        deadline: Some(Instant::now()),
    };

    let error = agent
        .run(scope, AgentInput::user("hello", test_model()))
        .await
        .expect_err("agent must hit deadline");
    assert!(matches!(error, AgentError::DeadlineExceeded));
}

#[tokio::test]
async fn agent_emits_live_tool_call_delta_and_ignores_start_and_heartbeat() {
    let delta_call = ToolCall {
        call_id: "call-live".to_owned(),
        name: "current_time".to_owned(),
        arguments: Value::Object(Map::new()),
    };
    let end = ModelResponse {
        message: Message::assistant(vec![ContentPart::Text("looked up".to_owned())]),
        usage: None,
        finish_reason: Some(FinishReason::Completed),
    };
    let model = Arc::new(StreamEventsModel {
        events: Mutex::new(vec![
            ModelStreamEvent::Start,
            ModelStreamEvent::ToolCallDelta(delta_call.clone()),
            ModelStreamEvent::Heartbeat,
            ModelStreamEvent::TextDelta("looked up".to_owned()),
            ModelStreamEvent::End(end),
        ]),
    });
    let agent = test_agent(model, ToolRegistry::new(), 1);
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let input =
        AgentInput::user("what time is it?", test_model()).with_events(AgentEventSender::new(tx));

    let outcome = agent
        .run(TurnScope::default(), input)
        .await
        .expect("turn should complete");
    assert!(matches!(outcome, TurnOutcome::Completed(_)));

    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    assert_eq!(events.len(), 3, "start and heartbeat must not be emitted");
    assert!(matches!(
        events.first(),
        Some(AgentEvent::ToolCallDelta { step: 1, call }) if *call == delta_call
    ));
    assert!(matches!(
        events.get(1),
        Some(AgentEvent::TextDelta { step: 1, delta }) if delta == "looked up"
    ));
    assert!(matches!(
        events.get(2),
        Some(AgentEvent::MessageProduced { .. })
    ));
}

#[derive(Debug)]
struct MemoryTodoSink {
    turn_id: String,
    config: harness_core::TodoConfig,
    todos: Mutex<harness_core::TodoList>,
}

impl MemoryTodoSink {
    fn new(turn_id: &str, config: harness_core::TodoConfig, todos: harness_core::TodoList) -> Self {
        Self {
            turn_id: turn_id.to_owned(),
            config,
            todos: Mutex::new(todos),
        }
    }
}

#[async_trait]
impl harness_core::TodoSink for MemoryTodoSink {
    fn turn_id(&self) -> &str {
        &self.turn_id
    }

    fn config(&self) -> &harness_core::TodoConfig {
        &self.config
    }

    async fn current_todos(&self) -> Option<harness_core::TodoList> {
        Some(self.todos.lock().expect("todos lock").clone())
    }

    async fn update_todos(
        &self,
        items: Vec<harness_core::TodoItem>,
        expected_revision: Option<u64>,
    ) -> Result<harness_core::TodoApplyOutcome, String> {
        let mut guard = self.todos.lock().expect("todos lock");
        let outcome = guard
            .validate_and_apply(
                items,
                Some(self.turn_id.clone()),
                expected_revision,
                &self.config,
            )
            .map_err(|err| err.to_string())?;
        *guard = outcome.list.clone();
        Ok(outcome)
    }
}

fn bound_unfinished_todo(turn_id: &str) -> harness_core::TodoList {
    harness_core::TodoList {
        revision: 1,
        bound_turn_id: Some(turn_id.to_owned()),
        items: vec![harness_core::TodoItem {
            id: "t1".to_owned(),
            content: "finish verification".to_owned(),
            status: harness_core::TodoStatus::InProgress,
        }],
    }
}

#[tokio::test]
async fn react_todo_auto_continues_bound_unfinished_todos_without_user_bubbles_and_caps_budget() {
    let model = Arc::new(SequenceModel {
        responses: Mutex::new(VecDeque::from([
            ModelResponse {
                message: Message::assistant(vec![ContentPart::Text(
                    "Working on step 1.".to_owned(),
                )]),
                usage: None,
                finish_reason: Some(FinishReason::Completed),
            },
            ModelResponse {
                message: Message::assistant(vec![ContentPart::ToolCall(ToolCall {
                    call_id: "c1".to_owned(),
                    name: "current_time".to_owned(),
                    arguments: Value::Object(Map::new()),
                })]),
                usage: None,
                finish_reason: Some(FinishReason::ToolCall),
            },
            ModelResponse {
                message: Message::assistant(vec![ContentPart::Text("Still working.".to_owned())]),
                usage: None,
                finish_reason: Some(FinishReason::Completed),
            },
            ModelResponse {
                message: Message::assistant(vec![ContentPart::ToolCall(ToolCall {
                    call_id: "c2".to_owned(),
                    name: "current_time".to_owned(),
                    arguments: Value::Object(Map::new()),
                })]),
                usage: None,
                finish_reason: Some(FinishReason::ToolCall),
            },
            ModelResponse {
                message: Message::assistant(vec![ContentPart::Text(
                    "Stopped at budget.".to_owned(),
                )]),
                usage: None,
                finish_reason: Some(FinishReason::Completed),
            },
        ])),
        requests: Mutex::new(Vec::new()),
    });
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(CurrentTimeTool));
    let agent = test_agent(Arc::clone(&model) as Arc<dyn ChatModel>, tools, 10);
    let sink = Arc::new(MemoryTodoSink::new(
        "turn-1",
        harness_core::TodoConfig::default(),
        bound_unfinished_todo("turn-1"),
    ));
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let input = AgentInput::user("run plan", test_model())
        .with_tool_context(harness_core::ToolContext::deny_all().with_todo_sink(sink))
        .with_events(AgentEventSender::new(tx));

    let outcome = agent
        .run(TurnScope::default(), input)
        .await
        .expect("turn should complete at continuation budget");
    match outcome {
        TurnOutcome::Completed(summary) => {
            assert_eq!(summary.final_text, "Stopped at budget.");
            assert_eq!(summary.steps_executed, 5);
        }
        TurnOutcome::MaxStepsReached { .. } => panic!("expected Completed"),
    }

    // Internal continuation prompts must never be emitted as durable user messages.
    let mut user_messages_emitted = 0usize;
    while let Some(event) = rx.recv().await {
        if let AgentEvent::MessageProduced { message } = event
            && message.role == Role::User
        {
            user_messages_emitted += 1;
        }
    }
    assert_eq!(user_messages_emitted, 0);

    // Continuation prompt must appear in the subsequent transient model request.
    let requests = model.requests.lock().expect("requests lock");
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|msg| msg.text().contains("Internal Continuation"))
    );
}

#[tokio::test]
async fn react_todo_skips_auto_continue_for_unbound_turn_or_awaiting_user_question() {
    // 1. Unbound todo (belongs to a previous turn) must not trigger continuation.
    let unbound_model = Arc::new(SequenceModel {
        responses: Mutex::new(VecDeque::from([ModelResponse {
            message: Message::assistant(vec![ContentPart::Text("Simple answer.".to_owned())]),
            usage: None,
            finish_reason: Some(FinishReason::Completed),
        }])),
        requests: Mutex::new(Vec::new()),
    });
    let agent = test_agent(unbound_model, ToolRegistry::new(), 5);
    let old_sink = Arc::new(MemoryTodoSink::new(
        "turn-2",
        harness_core::TodoConfig::default(),
        bound_unfinished_todo("turn-old"),
    ));
    let input = AgentInput::user("explain this", test_model())
        .with_tool_context(harness_core::ToolContext::deny_all().with_todo_sink(old_sink));
    let outcome = agent.run(TurnScope::default(), input).await.expect("ok");
    assert!(matches!(
        outcome,
        TurnOutcome::Completed(TurnSummary {
            steps_executed: 1,
            ..
        })
    ));

    // 2. Bound todo must still stop when model asks the user a question.
    let asking_model = Arc::new(SequenceModel {
        responses: Mutex::new(VecDeque::from([ModelResponse {
            message: Message::assistant(vec![ContentPart::Text(
                "Should I delete the old file?".to_owned(),
            )]),
            usage: None,
            finish_reason: Some(FinishReason::Completed),
        }])),
        requests: Mutex::new(Vec::new()),
    });
    let agent = test_agent(asking_model, ToolRegistry::new(), 5);
    let sink = Arc::new(MemoryTodoSink::new(
        "turn-3",
        harness_core::TodoConfig::default(),
        bound_unfinished_todo("turn-3"),
    ));
    let input = AgentInput::user("cleanup", test_model())
        .with_tool_context(harness_core::ToolContext::deny_all().with_todo_sink(sink));
    let outcome = agent.run(TurnScope::default(), input).await.expect("ok");
    assert!(matches!(
        outcome,
        TurnOutcome::Completed(TurnSummary {
            steps_executed: 1,
            ..
        })
    ));
}

#[tokio::test]
async fn react_todo_injects_transient_stale_reminder_after_threshold() {
    let mut cfg = harness_core::TodoConfig::default();
    cfg.reminder.stale_tool_calls = 2;
    let model = Arc::new(SequenceModel {
        responses: Mutex::new(VecDeque::from([
            ModelResponse {
                message: Message::assistant(vec![ContentPart::ToolCall(ToolCall {
                    call_id: "c1".to_owned(),
                    name: "current_time".to_owned(),
                    arguments: Value::Object(Map::new()),
                })]),
                usage: None,
                finish_reason: Some(FinishReason::ToolCall),
            },
            ModelResponse {
                message: Message::assistant(vec![ContentPart::ToolCall(ToolCall {
                    call_id: "c2".to_owned(),
                    name: "current_time".to_owned(),
                    arguments: Value::Object(Map::new()),
                })]),
                usage: None,
                finish_reason: Some(FinishReason::ToolCall),
            },
            ModelResponse {
                message: Message::assistant(vec![ContentPart::Text("Done,请确认?".to_owned())]),
                usage: None,
                finish_reason: Some(FinishReason::Completed),
            },
        ])),
        requests: Mutex::new(Vec::new()),
    });
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(CurrentTimeTool));
    let agent = test_agent(Arc::clone(&model) as Arc<dyn ChatModel>, tools, 6);
    let sink = Arc::new(MemoryTodoSink::new(
        "turn-stale",
        cfg,
        bound_unfinished_todo("turn-stale"),
    ));
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    let input = AgentInput::user("work", test_model())
        .with_tool_context(harness_core::ToolContext::deny_all().with_todo_sink(sink))
        .with_events(AgentEventSender::new(tx));

    agent.run(TurnScope::default(), input).await.expect("ok");

    {
        let requests = model.requests.lock().expect("requests lock");
        assert_eq!(requests.len(), 3);
        assert!(
            !requests[1]
                .messages
                .iter()
                .any(|msg| msg.text().contains("Internal Task Reminder"))
        );
        assert!(
            requests[2]
                .messages
                .iter()
                .any(|msg| msg.text().contains("Internal Task Reminder"))
        );
    }

    let mut emitted_user = false;
    while let Some(event) = rx.recv().await {
        if let AgentEvent::MessageProduced { message } = event
            && message.role == Role::User
        {
            emitted_user = true;
        }
    }
    assert!(!emitted_user);
}

#[derive(Debug)]
struct ParallelBarrierSubagentRunner {
    barrier: Arc<tokio::sync::Barrier>,
    started: Arc<AtomicUsize>,
}

#[async_trait]
impl harness_core::SubagentRunner for ParallelBarrierSubagentRunner {
    async fn run(
        &self,
        request: harness_core::SubagentRequest,
        cancel: CancellationToken,
    ) -> Result<harness_core::SubagentResult, String> {
        self.started.fetch_add(1, Ordering::SeqCst);
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err("cancelled".to_owned()),
            _ = self.barrier.wait() => {}
        }
        Ok(harness_core::SubagentResult {
            label: request.label.clone(),
            mode: request.mode,
            preset_id: request.preset_id.unwrap_or_else(|| "standard".to_owned()),
            model: test_model(),
            summary: format!("summary for {}", request.label),
            steps_executed: 1,
            tool_calls_count: 2,
            usage: TokenUsage {
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                cached_tokens: 0,
                cache_creation_tokens: 0,
                reasoning_tokens: 0,
            },
            status: harness_core::SubagentStatus::Completed,
        })
    }
}

#[derive(Debug)]
struct HangingSubagentRunner {
    started: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl harness_core::SubagentRunner for HangingSubagentRunner {
    async fn run(
        &self,
        _request: harness_core::SubagentRequest,
        cancel: CancellationToken,
    ) -> Result<harness_core::SubagentResult, String> {
        self.started.notify_one();
        cancel.cancelled().await;
        Err("cancelled".to_owned())
    }
}

#[tokio::test]
async fn react_runs_multiple_subagent_calls_in_parallel_and_preserves_order() {
    let model = Arc::new(SequenceModel {
        responses: Mutex::new(VecDeque::from([
            ModelResponse {
                message: Message::assistant(vec![
                    ContentPart::ToolCall(ToolCall {
                        call_id: "sub-1".to_owned(),
                        name: harness_core::SUBAGENT_TOOL_NAME.to_owned(),
                        arguments: serde_json::json!({
                            "label": "first",
                            "prompt": "inspect A"
                        }),
                    }),
                    ContentPart::ToolCall(ToolCall {
                        call_id: "sub-2".to_owned(),
                        name: harness_core::SUBAGENT_TOOL_NAME.to_owned(),
                        arguments: serde_json::json!({
                            "label": "second",
                            "prompt": "inspect B"
                        }),
                    }),
                ]),
                usage: None,
                finish_reason: Some(FinishReason::ToolCall),
            },
            ModelResponse {
                message: Message::assistant(vec![ContentPart::Text("merged".to_owned())]),
                usage: None,
                finish_reason: Some(FinishReason::Completed),
            },
        ])),
        requests: Mutex::new(Vec::new()),
    });
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(harness_core::SubagentTool));
    let agent = test_agent(Arc::clone(&model) as Arc<dyn ChatModel>, tools, 4);

    // Barrier of 2 proves both subagent calls run concurrently (serial would deadlock).
    let runner = Arc::new(ParallelBarrierSubagentRunner {
        barrier: Arc::new(tokio::sync::Barrier::new(2)),
        started: Arc::new(AtomicUsize::new(0)),
    });
    let input = AgentInput::user("delegate", test_model()).with_tool_context(
        harness_core::ToolContext::deny_all().with_subagent_runner(runner.clone()),
    );

    let outcome = tokio::time::timeout(
        Duration::from_secs(2),
        agent.run(TurnScope::default(), input),
    )
    .await
    .expect("parallel subagents must not deadlock")
    .expect("turn should complete");
    assert!(matches!(outcome, TurnOutcome::Completed(_)));
    assert_eq!(runner.started.load(Ordering::SeqCst), 2);

    let requests = model.requests.lock().expect("requests lock");
    let tool_results: Vec<&str> = requests[1]
        .messages
        .iter()
        .flat_map(|msg| &msg.parts)
        .filter_map(|part| match part {
            ContentPart::ToolResult { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(tool_results.len(), 2);
    assert!(tool_results[0].contains("label=\"first\""));
    assert!(tool_results[0].contains("summary for first"));
    assert!(tool_results[1].contains("label=\"second\""));
    assert!(tool_results[1].contains("summary for second"));
}

#[tokio::test]
async fn react_cascades_cancellation_to_hanging_subagent() {
    let model = Arc::new(SequenceModel {
        responses: Mutex::new(VecDeque::from([ModelResponse {
            message: Message::assistant(vec![ContentPart::ToolCall(ToolCall {
                call_id: "sub-hang".to_owned(),
                name: harness_core::SUBAGENT_TOOL_NAME.to_owned(),
                arguments: serde_json::json!({
                    "label": "slow",
                    "prompt": "wait forever"
                }),
            })]),
            usage: None,
            finish_reason: Some(FinishReason::ToolCall),
        }])),
        requests: Mutex::new(Vec::new()),
    });
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(harness_core::SubagentTool));
    let agent = test_agent(model, tools, 3);
    let started = Arc::new(tokio::sync::Notify::new());
    let runner = Arc::new(HangingSubagentRunner {
        started: Arc::clone(&started),
    });
    let scope = TurnScope::default();
    let cancel = scope.cancel.clone();
    let input = AgentInput::user("delegate", test_model())
        .with_tool_context(harness_core::ToolContext::deny_all().with_subagent_runner(runner));

    let task = tokio::spawn(async move { agent.run(scope, input).await });
    started.notified().await;
    cancel.cancel();

    let err = tokio::time::timeout(Duration::from_secs(2), task)
        .await
        .expect("cancel must return promptly")
        .expect("join")
        .expect_err("must fail with Cancelled");
    assert!(matches!(err, AgentError::Cancelled));
}
