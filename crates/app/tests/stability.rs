//! Regression tests for turn ID uniqueness, actor start-failure resilience,
//! and repair of incomplete tool-call groups.

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::stream;
use harness_core::sessions::{EventHub, MemorySessionStore, SessionRuntime};
use harness_core::{
    Agent, AgentContext, ChatModel, ContentPart, EventEnvelope, EventPage, FinishReason, Message,
    ModelError, ModelId, ModelOptions, ModelRef, ModelRequest, ModelResponse, ModelStream,
    ModelStreamEvent, PresetId, ProviderId, ReActExecutor, Role, SessionEvent, SessionId,
    SessionRecord, SessionStatus, SessionStore, SessionStoreError, SessionSummary, TokenUsage,
    Tool, ToolOutput, ToolRegistry, ToolSpec, TurnId, TurnStatus, validate_sequence,
};
use jiff::Timestamp;
use serde_json::Value;
use tokio::sync::Notify;

const SYNTHETIC_TOOL_RESULT: &str =
    "Tool execution did not complete because the turn was cancelled or failed.";

fn model_ref() -> ModelRef {
    ModelRef::new(
        ProviderId::new("openai").expect("provider id"),
        ModelId::new("gpt-test").expect("model id"),
    )
}

fn summary(id: &str) -> SessionSummary {
    let now = Timestamp::now();
    SessionSummary {
        id: SessionId::new(id).expect("session id"),
        preset_id: PresetId::default(),
        workspace_root: std::path::PathBuf::from("."),
        extra_roots: Vec::new(),
        system_prompt_override: None,
        title: Some(format!("Session {id}")),
        status: SessionStatus::Active,
        turn_status: TurnStatus::Idle,
        model: model_ref(),
        created_at: now,
        updated_at: now,
    }
}

fn simple_stream(text: &str) -> ModelStream {
    let text = text.to_owned();
    let response = ModelResponse {
        message: Message::assistant(vec![ContentPart::Text(text.clone())]),
        usage: Some(TokenUsage {
            prompt_tokens: 1,
            completion_tokens: 1,
            total_tokens: 2,
            ..TokenUsage::default()
        }),
        finish_reason: Some(FinishReason::Completed),
    };
    Box::pin(stream::iter(vec![
        Ok(ModelStreamEvent::TextDelta(text)),
        Ok(ModelStreamEvent::End(response)),
    ]))
}

fn make_agent_with_tools(model: Arc<dyn ChatModel>, tools: ToolRegistry) -> Agent {
    let context = Arc::new(AgentContext {
        model,
        tools: Arc::new(tools),
        system_prompt: None,
        model_options: ModelOptions::default(),
    });
    Agent::new(context, Arc::new(ReActExecutor::default()))
}

fn make_agent(model: Arc<dyn ChatModel>) -> Agent {
    make_agent_with_tools(model, ToolRegistry::new())
}

async fn wait_for_turn_status(
    runtime: &SessionRuntime,
    id: &SessionId,
    expected: TurnStatus,
) -> SessionRecord {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(record) = runtime.load_session(id).await.expect("load session")
                && record.summary.turn_status == expected
            {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timed out waiting for turn status")
}

async fn wait_for_completed_messages(
    runtime: &SessionRuntime,
    id: &SessionId,
    expected_messages: usize,
) -> SessionRecord {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(record) = runtime.load_session(id).await.expect("load session")
                && record.summary.turn_status == TurnStatus::Completed
                && record.messages.len() == expected_messages
            {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timed out waiting for completed turn messages")
}

async fn wait_for_message_count(
    runtime: &SessionRuntime,
    id: &SessionId,
    expected_messages: usize,
) -> SessionRecord {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(record) = runtime.load_session(id).await.expect("load session")
                && record.messages.len() >= expected_messages
            {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timed out waiting for durable messages")
}

fn event_index(events: &[EventEnvelope], predicate: impl Fn(&SessionEvent) -> bool) -> usize {
    events
        .iter()
        .position(|envelope| predicate(&envelope.event))
        .expect("expected session event")
}

fn has_synthetic_tool_result(message: &Message, call_id: &str, name: &str) -> bool {
    message.parts.iter().any(|part| {
        matches!(
            part,
            ContentPart::ToolResult {
                call_id: result_call_id,
                name: result_name,
                content,
                is_error: true,
            } if result_call_id == call_id
                && result_name == name
                && content == SYNTHETIC_TOOL_RESULT
        )
    })
}

fn assert_synthetic_tool_result(message: &Message, call_id: &str, name: &str) {
    assert_eq!(message.role, Role::Tool);
    assert_eq!(message.parts.len(), 1);
    match &message.parts[0] {
        ContentPart::ToolResult {
            call_id: result_call_id,
            name: result_name,
            content,
            is_error,
        } => {
            assert_eq!(result_call_id, call_id);
            assert_eq!(result_name, name);
            assert_eq!(content, SYNTHETIC_TOOL_RESULT);
            assert!(*is_error);
        }
        other => panic!("expected synthetic ToolResult, got {other:?}"),
    }
}

fn assert_turn_id_format(id: &TurnId) {
    let raw = id.as_str();
    assert!(raw.len() <= 64, "turn id too long: {raw}");
    let mut segments = raw.split('-');
    assert_eq!(segments.next(), Some("turn"));
    let nanos = segments.next().expect("timestamp segment");
    let suffix = segments.next().expect("suffix segment");
    assert!(segments.next().is_none(), "unexpected segment in {raw}");
    assert!(
        !nanos.is_empty() && nanos.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "nanos segment is not hex: {raw}"
    );
    assert!(
        !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "suffix segment is not hex: {raw}"
    );
    assert!(
        u128::from_str_radix(nanos, 16).is_ok(),
        "nanos not hex in {raw}"
    );
    assert!(
        u64::from_str_radix(suffix, 16).is_ok(),
        "suffix not hex in {raw}"
    );
}

struct EchoModel;

#[async_trait]
impl ChatModel for EchoModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        let text = request.messages.last().map_or_default(Message::text);
        Ok(simple_stream(&format!("echo:{text}")))
    }
}

enum ScriptedStep {
    ToolCall {
        call_id: &'static str,
        name: &'static str,
    },
    Text(&'static str),
}

/// Model that validates every incoming request sequence before answering from
/// a scripted queue, and records requests for assertions.
struct ScriptedModel {
    steps: Mutex<VecDeque<ScriptedStep>>,
    requests: Mutex<Vec<ModelRequest>>,
}

impl ScriptedModel {
    fn new(steps: Vec<ScriptedStep>) -> Self {
        Self {
            steps: Mutex::new(steps.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<ModelRequest> {
        self.requests.lock().expect("lock").clone()
    }
}

#[async_trait]
impl ChatModel for ScriptedModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        self.requests.lock().expect("lock").push(request.clone());
        if validate_sequence(&request.messages).is_err() {
            return Err(ModelError::Upstream);
        }
        let step = self
            .steps
            .lock()
            .expect("lock")
            .pop_front()
            .expect("scripted step");
        match step {
            ScriptedStep::Text(text) => Ok(simple_stream(text)),
            ScriptedStep::ToolCall { call_id, name } => {
                let response = ModelResponse {
                    message: Message::assistant(vec![ContentPart::ToolCall(
                        harness_core::ToolCall {
                            call_id: call_id.to_owned(),
                            name: name.to_owned(),
                            arguments: Value::Object(serde_json::Map::new()),
                        },
                    )]),
                    usage: Some(TokenUsage {
                        prompt_tokens: 1,
                        completion_tokens: 1,
                        total_tokens: 2,
                        ..TokenUsage::default()
                    }),
                    finish_reason: Some(FinishReason::ToolCall),
                };
                Ok(Box::pin(stream::iter(vec![Ok(ModelStreamEvent::End(
                    response,
                ))])))
            }
        }
    }
}

struct HangingTool {
    started: Arc<Notify>,
}

#[async_trait]
impl Tool for HangingTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "hang_tool".to_owned(),
            description: "Hangs until the turn is cancelled.".to_owned(),
            schema: Value::Object(serde_json::Map::new()),
        }
    }

    async fn call(&self, _context: &harness_core::ToolContext, _arguments: Value) -> ToolOutput {
        self.started.notify_one();
        std::future::pending().await
    }
}

struct PendingModel;

#[async_trait]
impl ChatModel for PendingModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        Ok(Box::pin(stream::pending()))
    }
}

/// Wraps a memory store and fails the first `TurnStarted` for one message.
struct FailTurnStartStore {
    inner: MemorySessionStore,
    fail_user_message: String,
    failed: AtomicBool,
}

impl FailTurnStartStore {
    fn new(fail_user_message: &str) -> Self {
        Self {
            inner: MemorySessionStore::new(),
            fail_user_message: fail_user_message.to_owned(),
            failed: AtomicBool::new(false),
        }
    }

    fn failure_injected(&self) -> bool {
        self.failed.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl SessionStore for FailTurnStartStore {
    async fn list_sessions(&self) -> Result<Vec<SessionSummary>, SessionStoreError> {
        self.inner.list_sessions().await
    }

    async fn load_session(
        &self,
        id: &SessionId,
    ) -> Result<Option<SessionRecord>, SessionStoreError> {
        self.inner.load_session(id).await
    }

    async fn create_session(
        &self,
        session: SessionSummary,
    ) -> Result<EventEnvelope, SessionStoreError> {
        self.inner.create_session(session).await
    }

    async fn delete_session(&self, id: &SessionId) -> Result<EventEnvelope, SessionStoreError> {
        self.inner.delete_session(id).await
    }

    async fn append_event(
        &self,
        id: &SessionId,
        event: SessionEvent,
    ) -> Result<EventEnvelope, SessionStoreError> {
        if let SessionEvent::TurnStarted { user_message, .. } = &event
            && user_message.text() == self.fail_user_message
            && !self.failed.swap(true, Ordering::SeqCst)
        {
            return Err(SessionStoreError::Backend(
                "injected turn start failure".to_owned(),
            ));
        }
        self.inner.append_event(id, event).await
    }

    async fn list_events(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
    ) -> Result<EventPage, SessionStoreError> {
        self.inner.list_events(session_id, after_seq, limit).await
    }
}

/// Model whose first turn blocks until released, then echoes later requests.
struct FirstTurnHangsModel {
    started: Arc<Notify>,
    release: Arc<Notify>,
    first: AtomicBool,
}

#[async_trait]
impl ChatModel for FirstTurnHangsModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        if self.first.swap(false, Ordering::SeqCst) {
            self.started.notify_one();
            self.release.notified().await;
            return Ok(simple_stream("first-reply"));
        }
        let text = request.messages.last().map_or_default(Message::text);
        Ok(simple_stream(&format!("reply:{text}")))
    }
}

#[tokio::test]
async fn turn_ids_are_unique_across_fresh_runtime_on_same_store() {
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let session_id = SessionId::new("restart-ids").expect("session id");
    let runtime = SessionRuntime::new(
        make_agent(Arc::new(EchoModel)),
        Arc::clone(&store),
        EventHub::default(),
    );
    runtime
        .create_session(summary("restart-ids"))
        .await
        .expect("create session");

    let first = runtime
        .submit(&session_id, Message::user("one"), None)
        .await
        .expect("submit one");
    wait_for_completed_messages(&runtime, &session_id, 2).await;
    let second = runtime
        .submit(&session_id, Message::user("two"), None)
        .await
        .expect("submit two");
    wait_for_completed_messages(&runtime, &session_id, 4).await;

    // A fresh runtime sharing the durable store must not reuse old turn IDs.
    let restarted = SessionRuntime::new(
        make_agent(Arc::new(EchoModel)),
        Arc::clone(&store),
        EventHub::default(),
    );
    let third = restarted
        .submit(&session_id, Message::user("three"), None)
        .await
        .expect("submit three");
    wait_for_completed_messages(&restarted, &session_id, 6).await;

    for turn_id in [&first, &second, &third] {
        assert_turn_id_format(turn_id);
    }
    let unique = [first, second, third].into_iter().collect::<BTreeSet<_>>();
    assert_eq!(unique.len(), 3);
}

#[tokio::test]
async fn unknown_tool_returns_error_result_and_model_recovers_in_same_turn() {
    let model = Arc::new(ScriptedModel::new(vec![
        ScriptedStep::ToolCall {
            call_id: "unknown-1",
            name: "missing_tool",
        },
        ScriptedStep::Text("after-repair"),
        ScriptedStep::Text("next-reply"),
    ]));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(make_agent(model.clone()), store, EventHub::default());
    let session_id = SessionId::new("unknown-tool").expect("session id");
    runtime
        .create_session(summary("unknown-tool"))
        .await
        .expect("create session");

    runtime
        .submit(&session_id, Message::user("run unknown"), None)
        .await
        .expect("submit unknown-tool turn");
    let completed = wait_for_completed_messages(&runtime, &session_id, 4).await;
    assert_eq!(completed.messages[0].text(), "run unknown");
    assert_eq!(completed.messages[1].role, Role::Assistant);
    assert_eq!(completed.messages[1].tool_calls()[0].call_id, "unknown-1");
    assert_eq!(completed.messages[2].role, Role::Tool);
    assert!(completed.messages[2].parts.iter().any(|part| matches!(
        part,
        ContentPart::ToolResult {
            call_id,
            is_error: true,
            content,
            ..
        } if call_id == "unknown-1" && content == "unknown tool `missing_tool`"
    )));
    assert_eq!(completed.messages[3].text(), "after-repair");
    assert!(validate_sequence(&completed.messages).is_ok());

    runtime
        .submit(&session_id, Message::user("next"), None)
        .await
        .expect("submit next turn");
    let next_completed = wait_for_completed_messages(&runtime, &session_id, 6).await;
    assert_eq!(next_completed.messages[5].text(), "next-reply");
    assert!(validate_sequence(&next_completed.messages).is_ok());

    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    let next_request = &requests[2];
    assert!(validate_sequence(&next_request.messages).is_ok());
    assert_eq!(next_request.messages.len(), 5);
    assert_eq!(
        next_request.messages.last().map(Message::text),
        Some("next".to_owned())
    );
}

#[tokio::test]
async fn cancelled_turn_with_hanging_tool_repairs_history_before_next_turn() {
    let started = Arc::new(Notify::new());
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(HangingTool {
        started: Arc::clone(&started),
    }));
    let model = Arc::new(ScriptedModel::new(vec![
        ScriptedStep::ToolCall {
            call_id: "hang-1",
            name: "hang_tool",
        },
        ScriptedStep::Text("recovered"),
    ]));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(
        make_agent_with_tools(model.clone(), tools),
        store,
        EventHub::default(),
    );
    let session_id = SessionId::new("cancel-tool").expect("session id");
    runtime
        .create_session(summary("cancel-tool"))
        .await
        .expect("create session");

    runtime
        .submit(&session_id, Message::user("hang"), None)
        .await
        .expect("submit hanging tool turn");
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("hanging tool should start");
    let running = wait_for_message_count(&runtime, &session_id, 2).await;
    assert_eq!(running.summary.turn_status, TurnStatus::Running);
    assert_eq!(running.messages[1].role, Role::Assistant);
    assert_eq!(running.messages[1].tool_calls()[0].call_id, "hang-1");

    runtime.stop(&session_id).await.expect("stop session");
    let cancelled = wait_for_turn_status(&runtime, &session_id, TurnStatus::Cancelled).await;
    assert_eq!(cancelled.messages.len(), 3);
    assert_synthetic_tool_result(&cancelled.messages[2], "hang-1", "hang_tool");
    assert!(validate_sequence(&cancelled.messages).is_ok());

    let events = runtime
        .store()
        .list_events(&session_id, 0, 100)
        .await
        .expect("list events")
        .events;
    let synthetic_index = event_index(&events, |event| {
        matches!(
            event,
            SessionEvent::MessageAdded { message, .. }
                if has_synthetic_tool_result(message, "hang-1", "hang_tool")
        )
    });
    let cancelled_index = event_index(&events, |event| {
        matches!(event, SessionEvent::TurnCancelled { .. })
    });
    assert!(
        synthetic_index < cancelled_index,
        "synthetic tool result must precede TurnCancelled"
    );

    runtime
        .submit(&session_id, Message::user("after-cancel"), None)
        .await
        .expect("submit next turn");
    let completed = wait_for_completed_messages(&runtime, &session_id, 5).await;
    assert_eq!(completed.messages[4].text(), "recovered");
    assert!(validate_sequence(&completed.messages).is_ok());

    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let next_request = &requests[1];
    assert!(validate_sequence(&next_request.messages).is_ok());
    assert_eq!(next_request.messages.len(), 4);
    assert!(
        next_request
            .messages
            .iter()
            .any(|message| has_synthetic_tool_result(message, "hang-1", "hang_tool"))
    );
    assert_eq!(
        next_request.messages.last().map(Message::text),
        Some("after-cancel".to_owned())
    );
}

#[tokio::test]
async fn actor_survives_recoverable_start_failure_and_processes_queued_turns() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let model = Arc::new(FirstTurnHangsModel {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        first: AtomicBool::new(true),
    });
    let store = Arc::new(FailTurnStartStore::new("drop-me"));
    let store_dyn: Arc<dyn SessionStore> = store.clone();
    let runtime = SessionRuntime::new(make_agent(model), store_dyn, EventHub::default());
    let session_id = SessionId::new("actor-survives").expect("session id");
    runtime
        .create_session(summary("actor-survives"))
        .await
        .expect("create session");

    runtime
        .submit(&session_id, Message::user("first"), None)
        .await
        .expect("submit first turn");
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("first turn should start");
    runtime
        .submit(&session_id, Message::user("drop-me"), None)
        .await
        .expect("second turn is accepted");
    runtime
        .submit(&session_id, Message::user("keep-me"), None)
        .await
        .expect("third turn is accepted");

    release.notify_one();
    let record = wait_for_completed_messages(&runtime, &session_id, 4).await;
    let texts = record
        .messages
        .iter()
        .map(Message::text)
        .collect::<Vec<_>>();
    assert_eq!(
        texts.iter().map(String::as_str).collect::<Vec<_>>(),
        vec!["first", "first-reply", "keep-me", "reply:keep-me"]
    );
    assert!(
        store.failure_injected(),
        "store should have failed second turn"
    );

    let events = runtime
        .store()
        .list_events(&session_id, 0, 100)
        .await
        .expect("list events")
        .events;
    let started_messages = events
        .iter()
        .filter_map(|envelope| match &envelope.event {
            SessionEvent::TurnStarted { user_message, .. } => Some(user_message.text()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        started_messages
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["first", "keep-me"]
    );
    assert!(
        events.iter().any(|envelope| matches!(
            &envelope.event,
            SessionEvent::TurnFailed { error, .. }
                if error.contains("injected turn start failure")
        )),
        "accepted turn with a failed start must still get a durable failure event"
    );
}

#[tokio::test]
async fn turn_timeout_records_failed_turn() {
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(
        make_agent(Arc::new(PendingModel)),
        store,
        EventHub::default(),
    )
    .with_turn_timeout(Some(Duration::from_millis(50)));
    let session_id = SessionId::new("timeout-1").expect("session id");
    runtime
        .create_session(summary("timeout-1"))
        .await
        .expect("create session");
    runtime
        .submit(&session_id, Message::user("slow"), None)
        .await
        .expect("submit turn");

    let record = wait_for_turn_status(&runtime, &session_id, TurnStatus::Failed).await;
    assert_eq!(record.messages.len(), 1);
    let events = runtime
        .store()
        .list_events(&session_id, 0, 20)
        .await
        .expect("list events")
        .events;
    assert!(
        matches!(
            &events.last().expect("terminal event").event,
            SessionEvent::TurnFailed { error, .. } if error.contains("deadline exceeded")
        ),
        "unexpected events: {events:?}"
    );
}

#[tokio::test]
async fn shutdown_cancels_active_turn_and_fails_queued_turns() {
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(
        make_agent(Arc::new(PendingModel)),
        store,
        EventHub::default(),
    );
    let session_id = SessionId::new("shutdown-1").expect("session id");
    runtime
        .create_session(summary("shutdown-1"))
        .await
        .expect("create session");
    runtime
        .submit(&session_id, Message::user("first"), None)
        .await
        .expect("submit first turn");
    wait_for_turn_status(&runtime, &session_id, TurnStatus::Running).await;
    runtime
        .submit(&session_id, Message::user("second"), None)
        .await
        .expect("submit second turn");

    tokio::time::timeout(Duration::from_secs(2), runtime.shutdown())
        .await
        .expect("shutdown must not hang");
    let record = runtime
        .load_session(&session_id)
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(
        record.messages.len(),
        1,
        "queued turn must not run after shutdown"
    );

    let events = runtime
        .store()
        .list_events(&session_id, 0, 20)
        .await
        .expect("list events")
        .events;
    assert!(
        events
            .iter()
            .any(|envelope| matches!(&envelope.event, SessionEvent::TurnCancelled { .. })),
        "active turn must be cancelled"
    );
    assert!(
        events.iter().any(|envelope| matches!(
            &envelope.event,
            SessionEvent::TurnFailed { error, .. } if error == "runtime shutting down"
        )),
        "queued turn must be failed"
    );
}

#[tokio::test]
async fn model_override_persists_model_changed_event_and_updates_summary() {
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(make_agent(Arc::new(EchoModel)), store, EventHub::default());
    let session_id = SessionId::new("model-change").expect("session id");
    runtime
        .create_session(summary("model-change"))
        .await
        .expect("create session");
    let new_model = ModelRef::new(
        ProviderId::new("openai").expect("provider id"),
        ModelId::new("gpt-other").expect("model id"),
    );
    runtime
        .submit(&session_id, Message::user("hi"), Some(new_model.clone()))
        .await
        .expect("submit turn");

    let completed = wait_for_completed_messages(&runtime, &session_id, 2).await;
    assert_eq!(completed.summary.model, new_model);
    let events = runtime
        .store()
        .list_events(&session_id, 0, 20)
        .await
        .expect("list events")
        .events;
    let changed = events.iter().position(|envelope| {
        matches!(&envelope.event, SessionEvent::ModelChanged { model } if model == &new_model)
    });
    let started = events
        .iter()
        .position(|envelope| matches!(&envelope.event, SessionEvent::TurnStarted { .. }));
    assert!(changed.is_some(), "model_changed event must be persisted");
    assert!(changed < started, "model_changed must precede turn_started");
}
