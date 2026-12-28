use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures::stream;
use harness_core::{
    Agent, AgentContext, AgentError, AgentInput, ChatModel, ContentPart, CurrentTimeTool,
    FinishReason, Message, ModelError, ModelId, ModelOptions, ModelRef, ModelRequest,
    ModelResponse, ModelStream, ModelStreamEvent, ProviderId, ReActExecutor, Role, TokenUsage,
    ToolCall, ToolRegistry, TurnOutcome, TurnScope, TurnSummary,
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
                }),
                finish_reason: Some(FinishReason::ToolCall),
            },
            ModelResponse {
                message: Message::assistant(vec![ContentPart::Text("done".to_owned())]),
                usage: Some(TokenUsage {
                    prompt_tokens: 20,
                    completion_tokens: 5,
                    total_tokens: 25,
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
async fn agent_reports_unknown_tool() {
    let backend = Arc::new(SequenceModel {
        responses: Mutex::new(VecDeque::from([ModelResponse {
            message: Message::assistant(vec![ContentPart::ToolCall(ToolCall {
                call_id: "call-1".to_owned(),
                name: "missing_tool".to_owned(),
                arguments: Value::Object(Map::new()),
            })]),
            usage: None,
            finish_reason: Some(FinishReason::ToolCall),
        }])),
        requests: Mutex::new(Vec::new()),
    });
    let model: Arc<dyn ChatModel> = backend;
    let agent = test_agent(model, ToolRegistry::new(), 1);

    let error = agent
        .run(
            TurnScope::default(),
            AgentInput::user("call a missing tool", test_model()),
        )
        .await
        .expect_err("agent must fail");
    assert!(matches!(error, AgentError::UnknownTool { name } if name == "missing_tool"));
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
