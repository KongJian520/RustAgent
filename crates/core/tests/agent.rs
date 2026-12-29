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
