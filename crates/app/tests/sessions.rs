use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use futures::{StreamExt as _, stream};
use harness_core::sessions::{
    EventHub, HubEvent, MemorySessionStore, SessionRuntime, SessionRuntimeError, SessionUpdate,
    SqliteSessionStore,
};
use harness_core::title::{TitleError, TitleGenerator};
use harness_core::{
    Agent, AgentContext, ChatModel, ContentPart, FinishReason, ImagePart, Message, ModelError,
    ModelId, ModelOptions, ModelRef, ModelRequest, ModelResponse, ModelStream, ModelStreamEvent,
    PresetId, ProviderId, ReActExecutor, Role, SessionEvent, SessionId, SessionRecord,
    SessionStatus, SessionStore, SessionStoreError, SessionSummary, StreamDelta, StreamDeltaKind,
    TokenUsage, ToolRegistry, TurnId, TurnOutcome, TurnStatus, TurnSummary,
};
use jiff::Timestamp;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Barrier, Notify};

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

#[test]
fn session_and_turn_ids_validate_safe_syntax() {
    assert!(SessionId::new("sess_1-abc").is_ok());
    assert!(TurnId::new("turn-01_A").is_ok());

    for bad in ["", " bad", "bad ", "a/b", "a\\b", "../etc", "a.b"] {
        assert!(SessionId::new(bad).is_err(), "expected {bad:?} to fail");
        assert!(TurnId::new(bad).is_err(), "expected {bad:?} to fail");
    }
    let too_long = "a".repeat(65);
    assert!(SessionId::new(too_long.as_str()).is_err());
    assert!(TurnId::new(too_long).is_err());
}

#[tokio::test]
async fn memory_store_allocates_per_session_seq_and_projects_state() {
    let store = MemorySessionStore::new();
    let s1 = SessionId::new("sess-1").expect("s1");
    let s2 = SessionId::new("sess-2").expect("s2");
    let t1 = TurnId::new("turn-1").expect("t1");

    let e1 = store
        .create_session(summary("sess-1"))
        .await
        .expect("create s1");
    let e2 = store
        .create_session(summary("sess-2"))
        .await
        .expect("create s2");
    assert_eq!(e1.seq, 1);
    assert_eq!(e2.seq, 1);

    assert!(matches!(
        store.create_session(summary("sess-1")).await,
        Err(SessionStoreError::AlreadyExists(_))
    ));

    let e3 = store
        .append_event(
            &s1,
            SessionEvent::TurnStarted {
                turn_id: t1.clone(),
                user_message: Message::user("hello"),
            },
        )
        .await
        .expect("turn started");
    let e4 = store
        .append_event(
            &s1,
            SessionEvent::MessageAdded {
                turn_id: t1.clone(),
                message: Message::assistant(vec![harness_core::ContentPart::Text("hi".to_owned())]),
            },
        )
        .await
        .expect("message added");
    let e5 = store
        .append_event(
            &s1,
            SessionEvent::TurnCompleted {
                turn_id: t1,
                outcome: TurnOutcome::Completed(TurnSummary {
                    final_text: "hi".to_owned(),
                    steps_executed: 1,
                    usage: TokenUsage::default(),
                }),
            },
        )
        .await
        .expect("turn completed");
    assert_eq!((e3.seq, e4.seq, e5.seq), (2, 3, 4));

    let record = store
        .load_session(&s1)
        .await
        .expect("load s1")
        .expect("s1 exists");
    assert_eq!(record.last_seq, 4);
    assert_eq!(record.summary.turn_status, TurnStatus::Completed);
    assert_eq!(record.messages.len(), 2);
    assert_eq!(record.messages[0].text(), "hello");
    assert_eq!(record.messages[1].text(), "hi");

    let e6 = store.delete_session(&s2).await.expect("delete s2");
    assert_eq!(e6.seq, 2);
    assert!(
        store
            .load_session(&s2)
            .await
            .expect("load deleted")
            .is_none()
    );
    assert!(matches!(
        store.delete_session(&s2).await,
        Err(SessionStoreError::NotFound(_))
    ));
}

#[tokio::test]
async fn memory_store_paginates_per_session_events() {
    let store = MemorySessionStore::new();
    let s1 = SessionId::new("sess-1").expect("s1");
    let s2 = SessionId::new("sess-2").expect("s2");
    let t1 = TurnId::new("turn-1").expect("t1");

    store
        .create_session(summary("sess-1"))
        .await
        .expect("create s1");
    store
        .create_session(summary("sess-2"))
        .await
        .expect("create s2");
    store
        .append_event(
            &s1,
            SessionEvent::TurnStarted {
                turn_id: t1.clone(),
                user_message: Message::user("one"),
            },
        )
        .await
        .expect("append s1");
    store
        .append_event(
            &s2,
            SessionEvent::TurnStarted {
                turn_id: t1,
                user_message: Message::user("two"),
            },
        )
        .await
        .expect("append s2");

    let page1 = store.list_events(&s1, 0, 1).await.expect("page 1");
    assert_eq!(page1.high_water_seq, 2);
    assert!(page1.has_more);
    assert!(!page1.resync_required);
    assert_eq!(
        page1.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1]
    );

    let page2 = store.list_events(&s1, 1, 10).await.expect("page 2");
    assert_eq!(page2.high_water_seq, 2);
    assert!(!page2.has_more);
    assert_eq!(
        page2.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![2]
    );

    let scoped = store.list_events(&s2, 0, 10).await.expect("scoped");
    assert_eq!(
        scoped.events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(scoped.high_water_seq, 2);
}

#[tokio::test]
async fn event_hub_supports_subscribe_before_catchup_deltas_and_lag_detection() {
    let store = MemorySessionStore::new();
    let hub = EventHub::new(2);
    let s1 = SessionId::new("sess-1").expect("s1");
    let t1 = TurnId::new("turn-1").expect("t1");

    let created = store
        .create_session(summary("sess-1"))
        .await
        .expect("create s1");
    hub.publish_durable(created);

    // Subscribe BEFORE reading historical events so concurrent commits aren't missed.
    let mut rx = hub.subscribe();
    let committed = store
        .append_event(
            &s1,
            SessionEvent::TurnStarted {
                turn_id: t1.clone(),
                user_message: Message::user("hi"),
            },
        )
        .await
        .expect("append");
    hub.publish_durable(committed.clone());

    let page = store.list_events(&s1, 0, 10).await.expect("catchup");
    let last_replayed = page.events.last().map_or(0, |e| e.seq);
    assert_eq!(last_replayed, 2);

    // Live receiver sees seq=2, which the consumer skips because seq <= last_replayed.
    let live = rx.recv().await.expect("live event");
    assert!(matches!(live, HubEvent::Durable(env) if env.seq == last_replayed));

    // Ephemeral deltas carry turn_id + stream_index and do not consume durable seq.
    hub.publish_delta(StreamDelta {
        session_id: s1.clone(),
        turn_id: t1.clone(),
        stream_index: 0,
        step: 1,
        kind: StreamDeltaKind::Text("hel".to_owned()),
    });
    let delta = rx.recv().await.expect("delta event");
    assert!(matches!(delta, HubEvent::Delta(d) if d.stream_index == 0));

    // Overflowing the bounded broadcast channel surfaces Lagged.
    for index in 1..=4 {
        hub.publish_delta(StreamDelta {
            session_id: s1.clone(),
            turn_id: t1.clone(),
            stream_index: index,
            step: 1,
            kind: StreamDeltaKind::Text("x".to_owned()),
        });
    }
    assert!(matches!(rx.recv().await, Err(RecvError::Lagged(_))));
}

struct BarrierModel {
    barrier: Arc<Barrier>,
}

#[async_trait]
impl ChatModel for BarrierModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        self.barrier.wait().await;
        Ok(simple_response_stream("parallel-ok"))
    }
}

struct SerialCheckModel {
    in_flight: Arc<AtomicUsize>,
    max_in_flight: Arc<AtomicUsize>,
    order: Arc<tokio::sync::Mutex<Vec<String>>>,
}

#[async_trait]
impl ChatModel for SerialCheckModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(current, Ordering::SeqCst);
        let text = request.messages.last().map_or_default(Message::text);
        self.order.lock().await.push(text.clone());
        tokio::time::sleep(Duration::from_millis(30)).await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(simple_response_stream(&format!("reply:{text}")))
    }
}

struct ControllableModel {
    started: Arc<Notify>,
    hold_first: Arc<AtomicBool>,
}

#[async_trait]
impl ChatModel for ControllableModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        if self.hold_first.swap(false, Ordering::SeqCst) {
            self.started.notify_one();
            Ok(Box::pin(stream::pending()))
        } else {
            Ok(simple_response_stream("recovered"))
        }
    }
}

fn simple_response_stream(text: &str) -> ModelStream {
    let text = text.to_owned();
    let response = ModelResponse {
        message: Message {
            role: Role::Assistant,
            parts: vec![ContentPart::Text(text.clone())],
            provider_meta: None,
            usage: None,
            turn_id: None,
        },
        usage: Some(TokenUsage {
            prompt_tokens: 2,
            completion_tokens: 1,
            total_tokens: 3,
            ..TokenUsage::default()
        }),
        finish_reason: Some(FinishReason::Completed),
    };
    Box::pin(stream::iter(vec![
        Ok(ModelStreamEvent::TextDelta(text)),
        Ok(ModelStreamEvent::End(response)),
    ]))
}

fn make_agent(model: Arc<dyn ChatModel>) -> Agent {
    let context = Arc::new(AgentContext {
        model,
        tools: Arc::new(ToolRegistry::new()),
        system_prompt: None,
        model_options: ModelOptions::default(),
    });
    Agent::new(context, Arc::new(ReActExecutor::default()))
}

async fn wait_for_turn_status(
    runtime: &SessionRuntime,
    id: &SessionId,
    expected: TurnStatus,
) -> SessionRecord {
    tokio::time::timeout(Duration::from_secs(2), async {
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

#[tokio::test]
async fn runtime_runs_distinct_sessions_concurrently() {
    let barrier = Arc::new(Barrier::new(2));
    let agent = make_agent(Arc::new(BarrierModel { barrier }));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(agent, store, EventHub::default());

    let s1 = SessionId::new("concurrent-1").expect("s1");
    let s2 = SessionId::new("concurrent-2").expect("s2");
    runtime
        .create_session(summary("concurrent-1"))
        .await
        .expect("create s1");
    runtime
        .create_session(summary("concurrent-2"))
        .await
        .expect("create s2");

    runtime
        .submit(&s1, Message::user("a"), None)
        .await
        .expect("submit s1");
    runtime
        .submit(&s2, Message::user("b"), None)
        .await
        .expect("submit s2");

    let r1 = wait_for_turn_status(&runtime, &s1, TurnStatus::Completed).await;
    let r2 = wait_for_turn_status(&runtime, &s2, TurnStatus::Completed).await;
    assert_eq!(r1.messages.len(), 2);
    assert_eq!(r2.messages.len(), 2);
    assert_eq!(r1.messages[1].text(), "parallel-ok");
    assert_eq!(r2.messages[1].text(), "parallel-ok");
}

#[tokio::test]
async fn runtime_serializes_same_session_turns_in_fifo_order() {
    let in_flight = Arc::new(AtomicUsize::new(0));
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let order = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let agent = make_agent(Arc::new(SerialCheckModel {
        in_flight,
        max_in_flight: Arc::clone(&max_in_flight),
        order: Arc::clone(&order),
    }));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(agent, store, EventHub::default());

    let s1 = SessionId::new("serial-1").expect("s1");
    runtime
        .create_session(summary("serial-1"))
        .await
        .expect("create s1");

    runtime
        .submit(&s1, Message::user("first"), None)
        .await
        .expect("submit first");
    runtime
        .submit(&s1, Message::user("second"), None)
        .await
        .expect("submit second");
    runtime
        .submit(&s1, Message::user("third"), None)
        .await
        .expect("submit third");

    let record = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(record) = runtime.load_session(&s1).await.expect("load")
                && record.messages.len() == 6
                && record.summary.turn_status == TurnStatus::Completed
            {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("all three turns should finish");

    assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
    assert_eq!(*order.lock().await, vec!["first", "second", "third"]);
    assert_eq!(
        record
            .messages
            .iter()
            .filter(|m| m.role == Role::Assistant)
            .count(),
        3
    );
}

#[tokio::test]
async fn runtime_stop_cancels_active_turn_and_allows_subsequent_turn() {
    let started = Arc::new(Notify::new());
    let agent = make_agent(Arc::new(ControllableModel {
        started: Arc::clone(&started),
        hold_first: Arc::new(AtomicBool::new(true)),
    }));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(agent, store, EventHub::default());

    let s1 = SessionId::new("stop-1").expect("s1");
    runtime
        .create_session(summary("stop-1"))
        .await
        .expect("create s1");

    runtime
        .submit(&s1, Message::user("hang"), None)
        .await
        .expect("submit hang");
    started.notified().await;

    runtime.stop(&s1).await.expect("stop");
    let cancelled = wait_for_turn_status(&runtime, &s1, TurnStatus::Cancelled).await;
    assert_eq!(cancelled.messages.len(), 1);

    runtime
        .submit(&s1, Message::user("after-stop"), None)
        .await
        .expect("submit after stop");
    let completed = wait_for_turn_status(&runtime, &s1, TurnStatus::Completed).await;
    assert_eq!(completed.messages.len(), 3);
    assert_eq!(completed.messages[2].text(), "recovered");
}

#[tokio::test]
async fn runtime_stop_drains_queued_turns_without_running_them() {
    let started = Arc::new(Notify::new());
    let agent = make_agent(Arc::new(ControllableModel {
        started: Arc::clone(&started),
        hold_first: Arc::new(AtomicBool::new(true)),
    }));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(agent, store, EventHub::default());

    let s1 = SessionId::new("stop-drain-1").expect("s1");
    runtime
        .create_session(summary("stop-drain-1"))
        .await
        .expect("create s1");

    runtime
        .submit(&s1, Message::user("hang"), None)
        .await
        .expect("submit hang");
    started.notified().await;

    let q1 = runtime
        .submit(&s1, Message::user("queued-1"), None)
        .await
        .expect("queue 1");
    let q2 = runtime
        .submit(&s1, Message::user("queued-2"), None)
        .await
        .expect("queue 2");

    let withdrawn = runtime.stop(&s1).await.expect("stop");
    assert_eq!(withdrawn, vec![q1, q2]);

    let cancelled = wait_for_turn_status(&runtime, &s1, TurnStatus::Cancelled).await;
    // Give the actor a brief tick to verify drained queued turns never start.
    tokio::time::sleep(Duration::from_millis(40)).await;
    let reloaded = runtime
        .load_session(&s1)
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(cancelled.messages.len(), 1);
    assert_eq!(reloaded.summary.turn_status, TurnStatus::Cancelled);
    assert_eq!(reloaded.messages.len(), 1);
}

#[tokio::test]
async fn runtime_withdraw_queued_removes_single_pending_turn_only() {
    let started = Arc::new(Notify::new());
    let agent = make_agent(Arc::new(ControllableModel {
        started: Arc::clone(&started),
        hold_first: Arc::new(AtomicBool::new(true)),
    }));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(agent, store, EventHub::default());

    let s1 = SessionId::new("withdraw-one-1").expect("s1");
    runtime
        .create_session(summary("withdraw-one-1"))
        .await
        .expect("create s1");

    let active_turn = runtime
        .submit(&s1, Message::user("hang"), None)
        .await
        .expect("submit hang");
    started.notified().await;

    let q1 = runtime
        .submit(&s1, Message::user("queued-1"), None)
        .await
        .expect("queue 1");
    let q2 = runtime
        .submit(&s1, Message::user("queued-2"), None)
        .await
        .expect("queue 2");

    // Cannot withdraw an already-running turn.
    assert!(
        !runtime
            .withdraw_queued(&s1, &active_turn)
            .await
            .expect("withdraw active")
    );
    // Withdraw q1 leaves q2 in the inbox.
    assert!(
        runtime
            .withdraw_queued(&s1, &q1)
            .await
            .expect("withdraw q1")
    );
    // Withdrawing q1 a second time returns false.
    assert!(
        !runtime
            .withdraw_queued(&s1, &q1)
            .await
            .expect("withdraw q1 again")
    );

    let withdrawn = runtime.stop(&s1).await.expect("stop");
    assert_eq!(withdrawn, vec![q2]);
}

#[tokio::test]
async fn runtime_regenerate_discards_cancelled_half_output_branch() {
    let started = Arc::new(Notify::new());
    let agent = make_agent(Arc::new(ControllableModel {
        started: Arc::clone(&started),
        hold_first: Arc::new(AtomicBool::new(true)),
    }));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(agent, store, EventHub::default());

    let s1 = SessionId::new("regen-discard-cancelled").expect("s1");
    runtime
        .create_session(summary("regen-discard-cancelled"))
        .await
        .expect("create s1");

    let cancelled_turn_id = runtime
        .submit(&s1, Message::user("first try"), None)
        .await
        .expect("submit first");
    started.notified().await;

    runtime.stop(&s1).await.expect("stop");
    let cancelled = wait_for_turn_status(&runtime, &s1, TurnStatus::Cancelled).await;
    assert_eq!(cancelled.messages.len(), 1);

    // Regenerating the cancelled leaf turn should prune the half-finished branch
    // instead of keeping a dead 1/2 sibling branch in the conversation tree.
    let regenerated_turn_id = runtime
        .regenerate(&s1, Some(&cancelled_turn_id))
        .await
        .expect("regenerate cancelled turn");
    let completed = wait_for_turn_status(&runtime, &s1, TurnStatus::Completed).await;
    assert_eq!(completed.messages.len(), 2);
    assert_eq!(completed.messages[1].text(), "recovered");
    assert!(
        !completed.tree.contains(cancelled_turn_id.as_str()),
        "cancelled branch should have been discarded on regenerate"
    );
    assert!(completed.tree.contains(regenerated_turn_id.as_str()));
    assert!(
        completed.tree.active_branch_points().is_empty(),
        "no sibling branch point should remain after discarding cancelled turn"
    );
}

#[tokio::test]
async fn runtime_rejects_archived_session_and_deletes_active_session() {
    let started = Arc::new(Notify::new());
    let agent = make_agent(Arc::new(ControllableModel {
        started: Arc::clone(&started),
        hold_first: Arc::new(AtomicBool::new(true)),
    }));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(agent, store, EventHub::default());

    let mut archived = summary("archived-1");
    archived.status = SessionStatus::Archived;
    runtime
        .create_session(archived)
        .await
        .expect("create archived");
    assert!(matches!(
        runtime
            .submit(
                &SessionId::new("archived-1").expect("id"),
                Message::user("nope"),
                None,
            )
            .await,
        Err(SessionRuntimeError::Archived(_))
    ));

    let active = SessionId::new("delete-me").expect("id");
    runtime
        .create_session(summary("delete-me"))
        .await
        .expect("create active");
    runtime
        .submit(&active, Message::user("hang"), None)
        .await
        .expect("submit");
    started.notified().await;

    runtime.delete_session(&active).await.expect("delete");
    assert!(
        runtime
            .load_session(&active)
            .await
            .expect("load deleted")
            .is_none()
    );
}

struct ScriptedUsageModel {
    responses: std::sync::Mutex<std::collections::VecDeque<Result<ModelResponse, ModelError>>>,
}

#[async_trait]
impl ChatModel for ScriptedUsageModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        let next = self
            .responses
            .lock()
            .expect("lock")
            .pop_front()
            .expect("scripted response");
        match next {
            Ok(response) => Ok(Box::pin(stream::iter(vec![Ok(ModelStreamEvent::End(
                response,
            ))]))),
            Err(error) => Err(error),
        }
    }
}

fn tool_call_response(call_id: &str, prompt: u64, completion: u64) -> ModelResponse {
    ModelResponse {
        message: Message::assistant(vec![ContentPart::ToolCall(harness_core::ToolCall {
            call_id: call_id.to_owned(),
            name: "current_time".to_owned(),
            arguments: serde_json::Value::Object(serde_json::Map::new()),
        })]),
        usage: Some(TokenUsage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: prompt + completion,
            ..TokenUsage::default()
        }),
        finish_reason: Some(FinishReason::ToolCall),
    }
}

#[tokio::test]
async fn runtime_separates_last_context_from_cumulative_usage_and_preserves_on_failure() {
    let model = Arc::new(ScriptedUsageModel {
        responses: std::sync::Mutex::new(std::collections::VecDeque::from([
            Ok(tool_call_response("c1", 2_000, 300)),
            Ok(ModelResponse {
                message: Message::assistant(vec![ContentPart::Text("done".to_owned())]),
                usage: Some(TokenUsage {
                    prompt_tokens: 8_000,
                    completion_tokens: 400,
                    total_tokens: 8_400,
                    ..TokenUsage::default()
                }),
                finish_reason: Some(FinishReason::Completed),
            }),
            Ok(ModelResponse {
                message: Message::assistant(vec![ContentPart::Text("no usage".to_owned())]),
                usage: None,
                finish_reason: Some(FinishReason::Completed),
            }),
            Ok(tool_call_response("c2", 10_000, 500)),
            Err(ModelError::Upstream),
        ])),
    });

    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(harness_core::CurrentTimeTool));
    let context = Arc::new(AgentContext {
        model,
        tools: Arc::new(tools),
        system_prompt: None,
        model_options: ModelOptions::default(),
    });
    let agent = Agent::new(context, Arc::new(ReActExecutor::default()));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let hub = EventHub::default();
    let mut rx = hub.subscribe();
    let runtime = SessionRuntime::new(agent, store, hub);

    let session_id = SessionId::new("usage-sep").expect("id");
    runtime
        .create_session(summary("usage-sep"))
        .await
        .expect("create");

    // Turn 1: two model calls -> total = 10_700, last_context = 8_400
    runtime
        .submit(&session_id, Message::user("first"), None)
        .await
        .expect("turn 1");
    wait_for_turn_event(&mut rx, |e| matches!(e, SessionEvent::TurnCompleted { .. })).await;
    let r1 = runtime
        .load_session(&session_id)
        .await
        .expect("load 1")
        .expect("exists");
    assert_eq!(r1.usage.total.total_tokens, 10_700);
    assert_eq!(
        r1.usage.last_context.as_ref().map(|c| c.usage.total_tokens),
        Some(8_400)
    );

    // Turn 2: provider omits usage (None) -> last_context stays 8_400, never overwritten with 0
    runtime
        .submit(&session_id, Message::user("second"), None)
        .await
        .expect("turn 2");
    wait_for_turn_event(&mut rx, |e| matches!(e, SessionEvent::TurnCompleted { .. })).await;
    let r2 = runtime
        .load_session(&session_id)
        .await
        .expect("load 2")
        .expect("exists");
    assert_eq!(r2.usage.total.total_tokens, 10_700);
    assert_eq!(
        r2.usage.last_context.as_ref().map(|c| c.usage.total_tokens),
        Some(8_400)
    );

    // Turn 3: step 1 succeeds (10_500), step 2 fails -> step 1's usage is preserved
    runtime
        .submit(&session_id, Message::user("third"), None)
        .await
        .expect("turn 3");
    wait_for_turn_event(&mut rx, |e| matches!(e, SessionEvent::TurnFailed { .. })).await;
    let r3 = runtime
        .load_session(&session_id)
        .await
        .expect("load 3")
        .expect("exists");
    assert_eq!(r3.summary.turn_status, TurnStatus::Failed);
    assert_eq!(r3.usage.total.total_tokens, 21_200);
    assert_eq!(
        r3.usage.last_context.as_ref().map(|c| c.usage.total_tokens),
        Some(10_500)
    );
}

#[tokio::test]
async fn runtime_accumulates_usage_detail_counters() {
    let model = Arc::new(ScriptedUsageModel {
        responses: std::sync::Mutex::new(std::collections::VecDeque::from([
            Ok(ModelResponse {
                message: Message::assistant(vec![ContentPart::ToolCall(harness_core::ToolCall {
                    call_id: "c1".to_owned(),
                    name: "current_time".to_owned(),
                    arguments: serde_json::Value::Object(serde_json::Map::new()),
                })]),
                usage: Some(TokenUsage {
                    prompt_tokens: 1_000,
                    completion_tokens: 200,
                    total_tokens: 1_200,
                    cached_tokens: 640,
                    cache_creation_tokens: 160,
                    reasoning_tokens: 80,
                }),
                finish_reason: Some(FinishReason::ToolCall),
            }),
            Ok(ModelResponse {
                message: Message::assistant(vec![ContentPart::Text("done".to_owned())]),
                usage: Some(TokenUsage {
                    prompt_tokens: 2_000,
                    completion_tokens: 300,
                    total_tokens: 2_300,
                    cached_tokens: 1_500,
                    cache_creation_tokens: 0,
                    reasoning_tokens: 120,
                }),
                finish_reason: Some(FinishReason::Completed),
            }),
        ])),
    });

    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(harness_core::CurrentTimeTool));
    let context = Arc::new(AgentContext {
        model,
        tools: Arc::new(tools),
        system_prompt: None,
        model_options: ModelOptions::default(),
    });
    let agent = Agent::new(context, Arc::new(ReActExecutor::default()));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let hub = EventHub::default();
    let mut rx = hub.subscribe();
    let runtime = SessionRuntime::new(agent, store, hub);

    let session_id = SessionId::new("usage-details").expect("id");
    runtime
        .create_session(summary("usage-details"))
        .await
        .expect("create");
    runtime
        .submit(&session_id, Message::user("go"), None)
        .await
        .expect("submit");
    wait_for_turn_event(&mut rx, |event| {
        matches!(event, SessionEvent::TurnCompleted { .. })
    })
    .await;

    let record = runtime
        .load_session(&session_id)
        .await
        .expect("load")
        .expect("exists");
    assert_eq!(
        record.usage.total,
        TokenUsage {
            prompt_tokens: 3_000,
            completion_tokens: 500,
            total_tokens: 3_500,
            cached_tokens: 2_140,
            cache_creation_tokens: 160,
            reasoning_tokens: 200,
        }
    );
    let last_context = record.usage.last_context.expect("last context");
    assert_eq!(
        last_context.usage,
        TokenUsage {
            prompt_tokens: 2_000,
            completion_tokens: 300,
            total_tokens: 2_300,
            cached_tokens: 1_500,
            cache_creation_tokens: 0,
            reasoning_tokens: 120,
        }
    );
}

/// Emits one live tool-call snapshot before the durable tool-call events, then
/// finishes with a plain text reply on the next step.
struct LiveToolDeltaModel {
    calls: AtomicUsize,
}

#[async_trait]
impl ChatModel for LiveToolDeltaModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        let step = self.calls.fetch_add(1, Ordering::SeqCst);
        let events = if step == 0 {
            let call = harness_core::ToolCall {
                call_id: "call-live".to_owned(),
                name: "current_time".to_owned(),
                arguments: serde_json::Value::Object(serde_json::Map::new()),
            };
            vec![
                Ok(ModelStreamEvent::ToolCallDelta(call)),
                Ok(ModelStreamEvent::End(tool_call_response(
                    "call-live",
                    10,
                    5,
                ))),
            ]
        } else {
            vec![Ok(ModelStreamEvent::End(ModelResponse {
                message: Message::assistant(vec![ContentPart::Text("done".to_owned())]),
                usage: Some(TokenUsage::default()),
                finish_reason: Some(FinishReason::Completed),
            }))]
        };
        Ok(Box::pin(stream::iter(events)))
    }
}

#[tokio::test]
async fn runtime_publishes_live_tool_call_delta_before_durable_tool_events() {
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(harness_core::CurrentTimeTool));
    let context = Arc::new(AgentContext {
        model: Arc::new(LiveToolDeltaModel {
            calls: AtomicUsize::new(0),
        }),
        tools: Arc::new(tools),
        system_prompt: None,
        model_options: ModelOptions::default(),
    });
    let agent = Agent::new(context, Arc::new(ReActExecutor::default()));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let hub = EventHub::default();
    let mut rx = hub.subscribe();
    let runtime = SessionRuntime::new(agent, store, hub);

    let session_id = SessionId::new("live-tool").expect("id");
    runtime
        .create_session(summary("live-tool"))
        .await
        .expect("create");
    runtime
        .submit(&session_id, Message::user("time"), None)
        .await
        .expect("submit");

    let mut saw_live_delta = false;
    let mut saw_durable_started = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await.expect("hub event") {
                HubEvent::Delta(delta) => {
                    if let StreamDeltaKind::ToolCall(call) = &delta.kind {
                        assert_eq!(delta.session_id, session_id);
                        assert_eq!(delta.step, 1);
                        assert_eq!(delta.stream_index, 0);
                        assert_eq!(call.call_id, "call-live");
                        assert_eq!(call.name, "current_time");
                        saw_live_delta = true;
                    }
                }
                HubEvent::Durable(envelope) => match envelope.event {
                    SessionEvent::ToolCallStarted { call, .. } if call.call_id == "call-live" => {
                        saw_durable_started = true;
                    }
                    SessionEvent::TurnCompleted { .. } => break,
                    _ => {}
                },
                HubEvent::ApprovalRequested(_) | HubEvent::ApprovalResolved { .. } => {}
            }
        }
    })
    .await
    .expect("turn should complete");

    assert!(saw_live_delta, "live tool-call delta must be published");
    assert!(
        saw_durable_started,
        "durable ToolCallStarted behavior must stay unchanged"
    );
}

async fn wait_for_turn_event(
    rx: &mut tokio::sync::broadcast::Receiver<harness_core::sessions::HubEvent>,
    predicate: impl Fn(&SessionEvent) -> bool,
) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(harness_core::sessions::HubEvent::Durable(envelope)) = rx.recv().await
                && predicate(&envelope.event)
            {
                return;
            }
        }
    })
    .await
    .expect("timed out waiting for expected session event");
}

async fn wait_for_title(runtime: &SessionRuntime, id: &SessionId, expected: &str) -> SessionRecord {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(record) = runtime.load_session(id).await.expect("load session")
                && record.summary.title.as_deref() == Some(expected)
            {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timed out waiting for generated title")
}

struct ScriptedTitleGenerator {
    title: String,
    calls: AtomicUsize,
}

#[async_trait]
impl TitleGenerator for ScriptedTitleGenerator {
    async fn generate(
        &self,
        _model: ModelRef,
        _user_message: &str,
        _assistant_reply: &str,
    ) -> Result<String, TitleError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.title.clone())
    }
}

fn plain_response(text: &str) -> ModelResponse {
    ModelResponse {
        message: Message::assistant(vec![ContentPart::Text(text.to_owned())]),
        usage: Some(TokenUsage::default()),
        finish_reason: Some(FinishReason::Completed),
    }
}

#[tokio::test]
async fn runtime_generates_title_after_first_completed_turn_once() {
    let model = Arc::new(ScriptedUsageModel {
        responses: std::sync::Mutex::new(std::collections::VecDeque::from([
            Ok(plain_response("first reply")),
            Ok(plain_response("second reply")),
        ])),
    });
    let agent = make_agent(model);
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let hub = EventHub::default();
    let mut rx = hub.subscribe();
    let generator = Arc::new(ScriptedTitleGenerator {
        title: "Generated title".to_owned(),
        calls: AtomicUsize::new(0),
    });
    let runtime = SessionRuntime::new(agent, store, hub).with_title_generator(generator.clone());

    let session_id = SessionId::new("title-auto").expect("id");
    let mut session = summary("title-auto");
    session.title = Some("hello".to_owned());
    runtime
        .create_session(session)
        .await
        .expect("create session");
    runtime
        .submit(&session_id, Message::user("hello"), None)
        .await
        .expect("submit first turn");

    wait_for_turn_event(&mut rx, |event| {
        matches!(
            event,
            SessionEvent::SessionUpdated { title: Some(title), .. }
                if title == "Generated title"
        )
    })
    .await;
    let record = wait_for_title(&runtime, &session_id, "Generated title").await;
    assert_eq!(record.summary.title.as_deref(), Some("Generated title"));
    assert_eq!(generator.calls.load(Ordering::SeqCst), 1);

    let second_turn = runtime
        .submit(&session_id, Message::user("follow up"), None)
        .await
        .expect("submit second turn");
    wait_for_turn_event(&mut rx, |event| {
        matches!(
            event,
            SessionEvent::TurnCompleted { turn_id, .. } if *turn_id == second_turn
        )
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let record = runtime
        .load_session(&session_id)
        .await
        .expect("load session")
        .expect("session exists");
    assert_eq!(record.summary.title.as_deref(), Some("Generated title"));
    assert_eq!(generator.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn runtime_generates_title_for_an_untitled_session() {
    let model = Arc::new(ScriptedUsageModel {
        responses: std::sync::Mutex::new(std::collections::VecDeque::from([Ok(plain_response(
            "reply",
        ))])),
    });
    let agent = make_agent(model);
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let generator = Arc::new(ScriptedTitleGenerator {
        title: "Untitled no more".to_owned(),
        calls: AtomicUsize::new(0),
    });
    let runtime = SessionRuntime::new(agent, store, EventHub::default())
        .with_title_generator(generator.clone());

    let session_id = SessionId::new("title-untitled").expect("id");
    let mut session = summary("title-untitled");
    session.title = None;
    runtime
        .create_session(session)
        .await
        .expect("create session");
    runtime
        .submit(&session_id, Message::user("hello"), None)
        .await
        .expect("submit");

    let record = wait_for_title(&runtime, &session_id, "Untitled no more").await;
    assert_eq!(record.summary.title.as_deref(), Some("Untitled no more"));
    assert_eq!(generator.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn runtime_preserves_manual_title_and_skips_title_generation() {
    let model = Arc::new(ScriptedUsageModel {
        responses: std::sync::Mutex::new(std::collections::VecDeque::from([Ok(plain_response(
            "reply",
        ))])),
    });
    let agent = make_agent(model);
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let generator = Arc::new(ScriptedTitleGenerator {
        title: "Generated title".to_owned(),
        calls: AtomicUsize::new(0),
    });
    let runtime = SessionRuntime::new(agent, store, EventHub::default())
        .with_title_generator(generator.clone());

    let session_id = SessionId::new("title-manual").expect("id");
    let mut session = summary("title-manual");
    session.title = Some("hello".to_owned());
    runtime
        .create_session(session)
        .await
        .expect("create session");
    runtime
        .update_session(
            &session_id,
            SessionUpdate {
                title: Some(Some("My manual title".to_owned())),
                ..SessionUpdate::default()
            },
        )
        .await
        .expect("rename session");
    runtime
        .submit(&session_id, Message::user("hello"), None)
        .await
        .expect("submit");
    let record = wait_for_turn_status(&runtime, &session_id, TurnStatus::Completed).await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    assert_eq!(record.summary.title.as_deref(), Some("My manual title"));
    assert_eq!(
        generator.calls.load(Ordering::SeqCst),
        0,
        "manual titles must not be regenerated"
    );
}

struct RecordingScriptedModel {
    responses: std::sync::Mutex<std::collections::VecDeque<ModelResponse>>,
    requests: std::sync::Mutex<Vec<ModelRequest>>,
}

impl RecordingScriptedModel {
    fn new(responses: Vec<ModelResponse>) -> Self {
        Self {
            responses: std::sync::Mutex::new(responses.into()),
            requests: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<ModelRequest> {
        self.requests.lock().expect("lock").clone()
    }
}

#[async_trait]
impl ChatModel for RecordingScriptedModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        self.requests.lock().expect("lock").push(request);
        let response = self
            .responses
            .lock()
            .expect("lock")
            .pop_front()
            .expect("scripted response");
        Ok(Box::pin(stream::iter(vec![Ok(ModelStreamEvent::End(
            response,
        ))])))
    }
}

struct PartialHangingModel {
    started: Arc<Notify>,
}

#[async_trait]
impl ChatModel for PartialHangingModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        self.started.notify_one();
        let prefix = stream::iter(vec![
            Ok(ModelStreamEvent::ReasoningDelta("leaked ".to_owned())),
            Ok(ModelStreamEvent::TextDelta("partial answer".to_owned())),
        ]);
        let tail = stream::pending::<Result<ModelStreamEvent, ModelError>>();
        Ok(Box::pin(prefix.chain(tail)))
    }
}

async fn wait_for_record(
    runtime: &SessionRuntime,
    id: &SessionId,
    predicate: impl Fn(&SessionRecord) -> bool,
) -> SessionRecord {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(record) = runtime.load_session(id).await.expect("load session")
                && predicate(&record)
            {
                return record;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timed out waiting for session state")
}

async fn wait_for_hub_text_delta(
    rx: &mut tokio::sync::broadcast::Receiver<HubEvent>,
    expected: &str,
) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await.expect("hub event") {
                HubEvent::Delta(delta) => {
                    if let StreamDeltaKind::Text(text) = &delta.kind
                        && text == expected
                    {
                        return;
                    }
                }
                HubEvent::Durable(_)
                | HubEvent::ApprovalRequested(_)
                | HubEvent::ApprovalResolved { .. } => {}
            }
        }
    })
    .await
    .expect("timed out waiting for text delta");
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end regenerate test verifies multi-turn rewind and re-tagging"
)]
async fn runtime_regenerate_latest_turn_rewinds_and_tags_messages_with_new_turn_id() {
    let model = Arc::new(RecordingScriptedModel::new(vec![
        plain_response("reply-1"),
        plain_response("reply-2"),
        plain_response("reply-2-new"),
    ]));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(
        make_agent(model.clone()),
        Arc::clone(&store),
        EventHub::default(),
    );
    let session_id = SessionId::new("regen-latest").expect("session id");
    runtime
        .create_session(summary("regen-latest"))
        .await
        .expect("create session");

    let turn1 = runtime
        .submit(&session_id, Message::user("first"), None)
        .await
        .expect("submit turn 1");
    let first = wait_for_record(&runtime, &session_id, |record| {
        record.summary.turn_status == TurnStatus::Completed
            && record
                .messages
                .last()
                .is_some_and(|message| message.turn_id.as_ref() == Some(&turn1))
    })
    .await;
    assert_eq!(first.messages.len(), 2);
    assert_eq!(first.messages[0].turn_id.as_ref(), Some(&turn1));
    assert_eq!(first.messages[1].turn_id.as_ref(), Some(&turn1));
    assert!(first.active_turn_id.is_none());

    let turn2 = runtime
        .submit(&session_id, Message::user("second"), None)
        .await
        .expect("submit turn 2");
    let second = wait_for_record(&runtime, &session_id, |record| {
        record.summary.turn_status == TurnStatus::Completed
            && record
                .messages
                .last()
                .is_some_and(|message| message.turn_id.as_ref() == Some(&turn2))
    })
    .await;
    assert_eq!(second.messages.len(), 4);
    assert_eq!(second.messages[2].turn_id.as_ref(), Some(&turn2));
    assert_eq!(second.messages[3].turn_id.as_ref(), Some(&turn2));

    let regenerated = runtime
        .regenerate(&session_id, None)
        .await
        .expect("regenerate latest turn");
    assert_ne!(regenerated, turn1);
    assert_ne!(regenerated, turn2);
    let after = wait_for_record(&runtime, &session_id, |record| {
        record.summary.turn_status == TurnStatus::Completed
            && record
                .messages
                .last()
                .is_some_and(|message| message.turn_id.as_ref() == Some(&regenerated))
    })
    .await;
    assert_eq!(
        after.messages.iter().map(Message::text).collect::<Vec<_>>(),
        vec!["first", "reply-1", "second", "reply-2-new"]
    );
    assert_eq!(after.messages[0].turn_id.as_ref(), Some(&turn1));
    assert_eq!(after.messages[1].turn_id.as_ref(), Some(&turn1));
    assert_eq!(after.messages[2].turn_id.as_ref(), Some(&regenerated));
    assert_eq!(after.messages[3].turn_id.as_ref(), Some(&regenerated));
    assert!(after.active_turn_id.is_none());

    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(
        requests[2]
            .messages
            .iter()
            .map(Message::text)
            .collect::<Vec<_>>(),
        vec!["first", "reply-1", "second"]
    );

    let events = store
        .list_events(&session_id, 0, 50)
        .await
        .expect("events")
        .events;
    let branch_prepared_index = events
        .iter()
        .position(|envelope| {
            matches!(
                &envelope.event,
                SessionEvent::BranchPrepared {
                    parent_turn_id: Some(parent),
                } if parent == &turn1
            )
        })
        .expect("branch_prepared event");
    let started_index = events
        .iter()
        .position(|envelope| {
            matches!(
                &envelope.event,
                SessionEvent::TurnStarted { turn_id, .. } if turn_id == &regenerated
            )
        })
        .expect("regenerated turn start");
    assert!(branch_prepared_index < started_index);
}

#[tokio::test]
async fn runtime_regenerate_historical_turn_truncates_later_turns_and_clears_compaction() {
    let model = Arc::new(RecordingScriptedModel::new(vec![
        plain_response("reply-1"),
        plain_response("reply-2"),
        plain_response("reply-1-new"),
    ]));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(make_agent(model), Arc::clone(&store), EventHub::default());
    let session_id = SessionId::new("regen-history").expect("session id");
    runtime
        .create_session(summary("regen-history"))
        .await
        .expect("create session");

    let turn1 = runtime
        .submit(&session_id, Message::user("first"), None)
        .await
        .expect("submit turn 1");
    wait_for_record(&runtime, &session_id, |record| {
        record.summary.turn_status == TurnStatus::Completed
            && record
                .messages
                .last()
                .is_some_and(|message| message.turn_id.as_ref() == Some(&turn1))
    })
    .await;
    let turn2 = runtime
        .submit(&session_id, Message::user("second"), None)
        .await
        .expect("submit turn 2");
    wait_for_record(&runtime, &session_id, |record| {
        record.summary.turn_status == TurnStatus::Completed
            && record
                .messages
                .last()
                .is_some_and(|message| message.turn_id.as_ref() == Some(&turn2))
    })
    .await;

    store
        .append_event(
            &session_id,
            SessionEvent::ContextCompacted {
                summary: "old summary".to_owned(),
                compacted_messages: 3,
                tokens_before: 600,
                tokens_after: 100,
            },
        )
        .await
        .expect("compact");
    let before = runtime
        .load_session(&session_id)
        .await
        .expect("load")
        .expect("exists");
    assert_eq!(
        before.compaction.as_ref().map(|c| c.compacted_messages),
        Some(3)
    );

    let regenerated = runtime
        .regenerate(&session_id, Some(&turn1))
        .await
        .expect("regenerate historical turn");
    let after = wait_for_record(&runtime, &session_id, |record| {
        record.summary.turn_status == TurnStatus::Completed
            && record
                .messages
                .last()
                .is_some_and(|message| message.turn_id.as_ref() == Some(&regenerated))
    })
    .await;
    assert_eq!(
        after.messages.iter().map(Message::text).collect::<Vec<_>>(),
        vec!["first", "reply-1-new"]
    );
    assert_eq!(after.messages[0].turn_id.as_ref(), Some(&regenerated));
    assert_eq!(after.messages[1].turn_id.as_ref(), Some(&regenerated));
    assert!(
        after.compaction.is_none(),
        "rewind below compacted prefix must clear compaction"
    );
    let events = store
        .list_events(&session_id, 0, 50)
        .await
        .expect("events")
        .events;
    assert!(events.iter().any(|envelope| matches!(
        &envelope.event,
        SessionEvent::BranchPrepared {
            parent_turn_id: None
        }
    )));
}

#[tokio::test]
async fn runtime_regenerate_legacy_messages_without_turn_ids_uses_last_user_message() {
    let model = Arc::new(RecordingScriptedModel::new(vec![plain_response(
        "legacy regenerated",
    )]));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(
        make_agent(model.clone()),
        Arc::clone(&store),
        EventHub::default(),
    );
    let session_id = SessionId::new("regen-legacy").expect("session id");
    runtime
        .create_session(summary("regen-legacy"))
        .await
        .expect("create session");

    let legacy_turn = TurnId::new("turn-legacy").expect("legacy turn id");
    store
        .append_event(
            &session_id,
            SessionEvent::TurnStarted {
                turn_id: legacy_turn.clone(),
                user_message: Message::user("legacy question"),
            },
        )
        .await
        .expect("legacy start");
    store
        .append_event(
            &session_id,
            SessionEvent::MessageAdded {
                turn_id: legacy_turn.clone(),
                message: Message::assistant(vec![ContentPart::Text("legacy reply".to_owned())]),
            },
        )
        .await
        .expect("legacy reply");
    store
        .append_event(
            &session_id,
            SessionEvent::TurnCompleted {
                turn_id: legacy_turn.clone(),
                outcome: TurnOutcome::Completed(TurnSummary {
                    final_text: "legacy reply".to_owned(),
                    steps_executed: 1,
                    usage: TokenUsage::default(),
                }),
            },
        )
        .await
        .expect("legacy completion");

    let legacy = runtime
        .load_session(&session_id)
        .await
        .expect("load")
        .expect("exists");
    assert!(
        legacy
            .messages
            .iter()
            .all(|message| message.turn_id.is_none())
    );
    assert!(matches!(
        runtime.regenerate(&session_id, Some(&legacy_turn)).await,
        Err(SessionRuntimeError::InvalidTurn(_))
    ));

    let regenerated = runtime
        .regenerate(&session_id, None)
        .await
        .expect("regenerate legacy session");
    let after = wait_for_record(&runtime, &session_id, |record| {
        record.summary.turn_status == TurnStatus::Completed
            && record
                .messages
                .last()
                .is_some_and(|message| message.turn_id.as_ref() == Some(&regenerated))
    })
    .await;
    assert_eq!(after.messages.len(), 2);
    assert_eq!(after.messages[0].text(), "legacy question");
    assert_eq!(after.messages[1].text(), "legacy regenerated");
    assert_eq!(after.messages[0].turn_id.as_ref(), Some(&regenerated));
    assert_eq!(after.messages[1].turn_id.as_ref(), Some(&regenerated));
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0]
            .messages
            .iter()
            .map(Message::text)
            .collect::<Vec<_>>(),
        vec!["legacy question"]
    );
}

#[tokio::test]
async fn runtime_regenerate_preserves_target_user_parts_including_images() {
    let model = Arc::new(RecordingScriptedModel::new(vec![
        plain_response("reply-1"),
        plain_response("reply-2"),
    ]));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(make_agent(model), Arc::clone(&store), EventHub::default());
    let session_id = SessionId::new("regen-image").expect("session id");
    runtime
        .create_session(summary("regen-image"))
        .await
        .expect("create session");

    let image =
        ImagePart::new("image/png", "aGVsbG8=", Some("pixel.png".to_owned())).expect("valid image");
    let original = Message::user_with_images(Some("describe this"), vec![image]);
    let original_parts = original.parts.clone();
    let turn1 = runtime
        .submit(&session_id, original, None)
        .await
        .expect("submit with image");
    wait_for_record(&runtime, &session_id, |record| {
        record.summary.turn_status == TurnStatus::Completed
            && record
                .messages
                .last()
                .is_some_and(|message| message.turn_id.as_ref() == Some(&turn1))
    })
    .await;

    let regenerated = runtime
        .regenerate(&session_id, None)
        .await
        .expect("regenerate image turn");
    let after = wait_for_record(&runtime, &session_id, |record| {
        record.summary.turn_status == TurnStatus::Completed
            && record
                .messages
                .last()
                .is_some_and(|message| message.turn_id.as_ref() == Some(&regenerated))
    })
    .await;
    assert_eq!(after.messages.len(), 2);
    assert_eq!(after.messages[0].role, Role::User);
    assert_eq!(after.messages[0].parts, original_parts);
    assert_eq!(after.messages[0].turn_id.as_ref(), Some(&regenerated));
    assert_eq!(after.messages[1].turn_id.as_ref(), Some(&regenerated));
}

#[tokio::test]
async fn runtime_regenerate_rejects_missing_archived_busy_and_invalid_targets() {
    let started = Arc::new(Notify::new());
    let model = Arc::new(ControllableModel {
        started: Arc::clone(&started),
        hold_first: Arc::new(AtomicBool::new(true)),
    });
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(make_agent(model), Arc::clone(&store), EventHub::default());

    let missing = SessionId::new("regen-missing").expect("session id");
    assert!(matches!(
        runtime.regenerate(&missing, None).await,
        Err(SessionRuntimeError::NotFound(_))
    ));

    let mut archived = summary("regen-archived");
    archived.status = SessionStatus::Archived;
    runtime
        .create_session(archived)
        .await
        .expect("create archived");
    let archived_id = SessionId::new("regen-archived").expect("session id");
    assert!(matches!(
        runtime.regenerate(&archived_id, None).await,
        Err(SessionRuntimeError::Archived(_))
    ));

    let empty = SessionId::new("regen-empty").expect("session id");
    runtime
        .create_session(summary("regen-empty"))
        .await
        .expect("create empty");
    assert!(matches!(
        runtime.regenerate(&empty, None).await,
        Err(SessionRuntimeError::InvalidTurn(_))
    ));
    let empty_events = store
        .list_events(&empty, 0, 10)
        .await
        .expect("events")
        .events;
    assert!(
        !empty_events
            .iter()
            .any(|envelope| matches!(envelope.event, SessionEvent::ConversationRewound { .. })),
        "invalid regenerate must not append a rewind event"
    );

    let running = SessionId::new("regen-busy").expect("session id");
    runtime
        .create_session(summary("regen-busy"))
        .await
        .expect("create busy session");
    let busy_turn = runtime
        .submit(&running, Message::user("hold"), None)
        .await
        .expect("submit busy turn");
    started.notified().await;
    let busy = wait_for_turn_status(&runtime, &running, TurnStatus::Running).await;
    assert_eq!(busy.active_turn_id.as_ref(), Some(&busy_turn));
    assert!(matches!(
        runtime.regenerate(&running, None).await,
        Err(SessionRuntimeError::Busy(_))
    ));
    assert!(matches!(
        runtime.regenerate(&running, Some(&busy_turn)).await,
        Err(SessionRuntimeError::Busy(_))
    ));
    runtime.stop(&running).await.expect("stop busy turn");
    wait_for_turn_status(&runtime, &running, TurnStatus::Cancelled).await;

    // The cancelled first turn emitted no partial output (1 user message), and
    // the second turn completes normally (+1 user, +1 assistant = 3 messages).
    runtime
        .submit(&running, Message::user("complete"), None)
        .await
        .expect("submit completing turn");
    wait_for_record(&runtime, &running, |record| {
        record.summary.turn_status == TurnStatus::Completed && record.messages.len() == 3
    })
    .await;
    let unknown_turn = TurnId::new("turn-unknown").expect("turn id");
    assert!(matches!(
        runtime.regenerate(&running, Some(&unknown_turn)).await,
        Err(SessionRuntimeError::InvalidTurn(_))
    ));
    let events = store
        .list_events(&running, 0, 50)
        .await
        .expect("events")
        .events;
    assert!(
        !events
            .iter()
            .any(|envelope| matches!(envelope.event, SessionEvent::ConversationRewound { .. })),
        "rejected regenerate must not rewind history"
    );
    let after = runtime
        .load_session(&running)
        .await
        .expect("load")
        .expect("exists");
    assert_eq!(after.messages.len(), 3);
}

#[tokio::test]
async fn runtime_partial_cancel_persists_assistant_deltas_before_terminal_event() {
    let started = Arc::new(Notify::new());
    let model = Arc::new(PartialHangingModel {
        started: Arc::clone(&started),
    });
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let hub = EventHub::default();
    let mut rx = hub.subscribe();
    let runtime = SessionRuntime::new(make_agent(model), Arc::clone(&store), hub);
    let session_id = SessionId::new("partial-cancel").expect("session id");
    runtime
        .create_session(summary("partial-cancel"))
        .await
        .expect("create session");

    let turn_id = runtime
        .submit(&session_id, Message::user("go"), None)
        .await
        .expect("submit");
    started.notified().await;
    wait_for_hub_text_delta(&mut rx, "partial answer").await;
    runtime.stop(&session_id).await.expect("stop");
    let cancelled = wait_for_turn_status(&runtime, &session_id, TurnStatus::Cancelled).await;

    assert!(cancelled.active_turn_id.is_none());
    assert_eq!(cancelled.messages.len(), 2);
    assert_eq!(cancelled.messages[0].role, Role::User);
    assert_eq!(cancelled.messages[0].text(), "go");
    assert_eq!(cancelled.messages[0].turn_id.as_ref(), Some(&turn_id));
    let partial = &cancelled.messages[1];
    assert_eq!(partial.role, Role::Assistant);
    assert_eq!(partial.turn_id.as_ref(), Some(&turn_id));
    assert!(partial.usage.is_none());
    assert_eq!(
        partial.parts,
        vec![
            ContentPart::Reasoning("leaked ".to_owned()),
            ContentPart::Text("partial answer".to_owned()),
        ]
    );
    assert!(harness_core::validate_sequence(&cancelled.messages).is_ok());

    let events = store
        .list_events(&session_id, 0, 50)
        .await
        .expect("events")
        .events;
    let partial_index = events
        .iter()
        .position(|envelope| {
            matches!(
                &envelope.event,
                SessionEvent::MessageAdded { turn_id: event_turn, message }
                    if event_turn == &turn_id && message.role == Role::Assistant
            )
        })
        .expect("partial assistant message event");
    let cancelled_index = events
        .iter()
        .position(|envelope| {
            matches!(
                &envelope.event,
                SessionEvent::TurnCancelled { turn_id: event_turn } if event_turn == &turn_id
            )
        })
        .expect("turn cancelled event");
    assert!(partial_index < cancelled_index);
    assert_eq!(
        cancelled_index,
        events.len() - 1,
        "terminal event must be the last durable event"
    );
    let SessionEvent::MessageAdded { message, .. } = &events[partial_index].event else {
        panic!("expected partial message event");
    };
    assert_eq!(message.turn_id.as_ref(), Some(&turn_id));
}

#[tokio::test]
async fn runtime_partial_cancel_persists_to_sqlite_and_reloads() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("partial-cancel.db");
    let session_id = SessionId::new("partial-sqlite").expect("session id");
    let turn_id = {
        let started = Arc::new(Notify::new());
        let model = Arc::new(PartialHangingModel {
            started: Arc::clone(&started),
        });
        let store: Arc<dyn SessionStore> = Arc::new(
            SqliteSessionStore::open(&path)
                .await
                .expect("open sqlite store"),
        );
        let hub = EventHub::default();
        let mut rx = hub.subscribe();
        let runtime = SessionRuntime::new(make_agent(model), Arc::clone(&store), hub);
        runtime
            .create_session(summary("partial-sqlite"))
            .await
            .expect("create session");
        let turn_id = runtime
            .submit(&session_id, Message::user("go"), None)
            .await
            .expect("submit");
        started.notified().await;
        wait_for_hub_text_delta(&mut rx, "partial answer").await;
        runtime.stop(&session_id).await.expect("stop");
        let cancelled = wait_for_turn_status(&runtime, &session_id, TurnStatus::Cancelled).await;
        assert_eq!(cancelled.messages.len(), 2);
        assert!(cancelled.active_turn_id.is_none());
        runtime.shutdown().await;
        turn_id
    };

    let reopened = SqliteSessionStore::open(&path)
        .await
        .expect("reopen sqlite");
    let record = reopened
        .load_session(&session_id)
        .await
        .expect("load")
        .expect("exists");
    assert_eq!(record.summary.turn_status, TurnStatus::Cancelled);
    assert!(record.active_turn_id.is_none());
    assert_eq!(record.messages.len(), 2);
    assert_eq!(record.messages[0].turn_id.as_ref(), Some(&turn_id));
    assert_eq!(record.messages[1].role, Role::Assistant);
    assert_eq!(record.messages[1].turn_id.as_ref(), Some(&turn_id));
    assert_eq!(
        record.messages[1].parts,
        vec![
            ContentPart::Reasoning("leaked ".to_owned()),
            ContentPart::Text("partial answer".to_owned()),
        ]
    );
    let events = reopened
        .list_events(&session_id, 0, 50)
        .await
        .expect("events")
        .events;
    assert!(matches!(
        events.last().map(|envelope| &envelope.event),
        Some(SessionEvent::TurnCancelled { .. })
    ));
    assert!(events.iter().any(|envelope| matches!(
        &envelope.event,
        SessionEvent::MessageAdded { message, .. }
            if message.turn_id.as_ref() == Some(&turn_id)
    )));
}

#[tokio::test]
async fn runtime_normal_completion_does_not_duplicate_streamed_assistant_message() {
    let model = Arc::new(ControllableModel {
        started: Arc::new(Notify::new()),
        hold_first: Arc::new(AtomicBool::new(false)),
    });
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(make_agent(model), Arc::clone(&store), EventHub::default());
    let session_id = SessionId::new("no-duplicate").expect("session id");
    runtime
        .create_session(summary("no-duplicate"))
        .await
        .expect("create session");

    let turn_id = runtime
        .submit(&session_id, Message::user("hi"), None)
        .await
        .expect("submit");
    let completed = wait_for_record(&runtime, &session_id, |record| {
        record.summary.turn_status == TurnStatus::Completed
            && record
                .messages
                .last()
                .is_some_and(|message| message.turn_id.as_ref() == Some(&turn_id))
    })
    .await;
    assert_eq!(completed.messages.len(), 2);
    assert!(completed.active_turn_id.is_none());
    assert_eq!(completed.messages[0].turn_id.as_ref(), Some(&turn_id));
    assert_eq!(completed.messages[1].turn_id.as_ref(), Some(&turn_id));
    assert_eq!(
        completed.messages[1].parts,
        vec![ContentPart::Text("recovered".to_owned())]
    );
}

#[tokio::test]
async fn runtime_subagent_enforces_read_only_anti_recursion_and_reuses_custom_preset() {
    let model = Arc::new(RecordingScriptedModel::new(vec![
        // 1. Parent turn calls subagent with custom preset `researcher` in read_only mode.
        ModelResponse {
            message: Message::assistant(vec![ContentPart::ToolCall(harness_core::ToolCall {
                call_id: "sub-call-1".to_owned(),
                name: harness_core::SUBAGENT_TOOL_NAME.to_owned(),
                arguments: serde_json::json!({
                    "label": "audit",
                    "prompt": "check the code",
                    "mode": "read_only",
                    "preset_id": "researcher"
                }),
            })]),
            usage: None,
            finish_reason: Some(FinishReason::ToolCall),
        },
        // 2. Child subagent completes immediately; we inspect the tool specs it received.
        plain_response("child audit summary"),
        // 3. Parent completes with merged summary.
        plain_response("parent done"),
    ]));
    let presets = Arc::new(harness_core::presets::PresetRegistry::new(
        model.clone(),
        ModelOptions::default(),
        Some("parent system prompt".to_owned()),
        std::num::NonZeroUsize::new(8).expect("steps"),
    ));
    presets
        .create_custom(&harness_core::presets::PresetDraft {
            id: "researcher".to_owned(),
            name: "Researcher".to_owned(),
            description: "Custom role preset".to_owned(),
            tools: vec![
                "read".to_owned(),
                "write".to_owned(),
                "exec".to_owned(),
                "subagent".to_owned(),
                "todo_write".to_owned(),
            ],
            system_prompt: Some("You are a custom researcher.".to_owned()),
        })
        .expect("create custom preset");

    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::with_presets(presets, Arc::clone(&store), EventHub::default());
    let session_id = SessionId::new("subagent-e2e").expect("session id");
    runtime
        .create_session(summary("subagent-e2e"))
        .await
        .expect("create session");

    let turn_id = runtime
        .submit(&session_id, Message::user("run audit"), None)
        .await
        .expect("submit");
    let completed = wait_for_record(&runtime, &session_id, |record| {
        record.summary.turn_status == TurnStatus::Completed
            && record
                .messages
                .last()
                .is_some_and(|message| message.turn_id.as_ref() == Some(&turn_id))
    })
    .await;
    assert_eq!(
        completed.messages.last().map(Message::text).as_deref(),
        Some("parent done")
    );

    let requests = model.requests();
    assert_eq!(requests.len(), 3);
    // Request 1 is the child subagent call using custom preset prompt and filtered tools.
    assert_eq!(
        requests[1].system.as_deref(),
        Some("You are a custom researcher.")
    );
    let child_tools: Vec<&str> = requests[1].tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(child_tools, vec!["read"]);
    assert!(!child_tools.contains(&"write"));
    assert!(!child_tools.contains(&"exec"));
    assert!(!child_tools.contains(&"subagent"));
    assert!(!child_tools.contains(&"todo_write"));

    // Request 2 (parent follow-up) receives the formatted subagent envelope.
    let tool_reply = requests[2]
        .messages
        .iter()
        .flat_map(|msg| &msg.parts)
        .find_map(|part| match part {
            ContentPart::ToolResult { content, .. } => Some(content.as_str()),
            _ => None,
        })
        .expect("parent tool result");
    assert!(tool_reply.contains("label=\"audit\""));
    assert!(tool_reply.contains("mode=\"read_only\""));
    assert!(tool_reply.contains("preset=\"researcher\""));
    assert!(tool_reply.contains("child audit summary"));
}

#[tokio::test]
async fn runtime_subagent_rolls_up_usage_into_total_without_overwriting_last_context() {
    let model = Arc::new(RecordingScriptedModel::new(vec![
        ModelResponse {
            message: Message::assistant(vec![ContentPart::ToolCall(harness_core::ToolCall {
                call_id: "sub-usage-1".to_owned(),
                name: harness_core::SUBAGENT_TOOL_NAME.to_owned(),
                arguments: serde_json::json!({
                    "label": "check",
                    "prompt": "inspect"
                }),
            })]),
            usage: Some(TokenUsage {
                prompt_tokens: 100,
                completion_tokens: 20,
                total_tokens: 120,
                cached_tokens: 0,
                cache_creation_tokens: 0,
                reasoning_tokens: 0,
            }),
            finish_reason: Some(FinishReason::ToolCall),
        },
        ModelResponse {
            message: Message::assistant(vec![ContentPart::Text("child ok".to_owned())]),
            usage: Some(TokenUsage {
                prompt_tokens: 300,
                completion_tokens: 50,
                total_tokens: 350,
                cached_tokens: 0,
                cache_creation_tokens: 0,
                reasoning_tokens: 0,
            }),
            finish_reason: Some(FinishReason::Completed),
        },
        ModelResponse {
            message: Message::assistant(vec![ContentPart::Text("parent ok".to_owned())]),
            usage: Some(TokenUsage {
                prompt_tokens: 140,
                completion_tokens: 30,
                total_tokens: 170,
                cached_tokens: 0,
                cache_creation_tokens: 0,
                reasoning_tokens: 0,
            }),
            finish_reason: Some(FinishReason::Completed),
        },
    ]));
    let presets = Arc::new(harness_core::presets::PresetRegistry::new(
        model,
        ModelOptions::default(),
        Some("sys".to_owned()),
        std::num::NonZeroUsize::new(8).expect("steps"),
    ));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::with_presets(presets, store, EventHub::default());
    let session_id = SessionId::new("subagent-usage").expect("session id");
    runtime
        .create_session(summary("subagent-usage"))
        .await
        .expect("create session");

    let turn_id = runtime
        .submit(&session_id, Message::user("go"), None)
        .await
        .expect("submit");
    let completed = wait_for_record(&runtime, &session_id, |record| {
        record.summary.turn_status == TurnStatus::Completed
            && record
                .messages
                .last()
                .is_some_and(|message| message.turn_id.as_ref() == Some(&turn_id))
    })
    .await;

    assert_eq!(completed.usage.total.total_tokens, 640);
    assert_eq!(
        completed
            .usage
            .last_context
            .as_ref()
            .map(|ctx| ctx.usage.total_tokens),
        Some(170)
    );
}

#[tokio::test]
async fn runtime_compacted_turn_injects_live_unfinished_todo_without_mutating_compaction() {
    let model = Arc::new(RecordingScriptedModel::new(vec![plain_response(
        "continued cleanly",
    )]));
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(
        make_agent(model.clone()),
        Arc::clone(&store),
        EventHub::default(),
    );
    let session_id = SessionId::new("compact-todo").expect("session id");
    runtime
        .create_session(summary("compact-todo"))
        .await
        .expect("create session");

    let old_turn = TurnId::new("turn-old").expect("turn id");
    store
        .append_event(
            &session_id,
            SessionEvent::TurnStarted {
                turn_id: old_turn.clone(),
                user_message: Message::user("older question"),
            },
        )
        .await
        .expect("start old turn");
    store
        .append_event(
            &session_id,
            SessionEvent::MessageAdded {
                turn_id: old_turn.clone(),
                message: Message::assistant(vec![ContentPart::Text("older answer".to_owned())]),
            },
        )
        .await
        .expect("add old answer");
    store
        .append_event(
            &session_id,
            SessionEvent::ContextCompacted {
                summary: "Summary of earlier work.".to_owned(),
                compacted_messages: 2,
                tokens_before: 500,
                tokens_after: 100,
            },
        )
        .await
        .expect("compact");
    store
        .append_event(
            &session_id,
            SessionEvent::TodoUpdated {
                todos: harness_core::TodoList {
                    revision: 1,
                    bound_turn_id: Some("turn-old".to_owned()),
                    items: vec![harness_core::TodoItem {
                        id: "t1".to_owned(),
                        content: "finish docs update".to_owned(),
                        status: harness_core::TodoStatus::InProgress,
                    }],
                },
            },
        )
        .await
        .expect("todo updated");

    let new_turn = runtime
        .submit(&session_id, Message::user("what next?"), None)
        .await
        .expect("submit");
    let completed = wait_for_record(&runtime, &session_id, |record| {
        record.summary.turn_status == TurnStatus::Completed
            && record
                .messages
                .last()
                .is_some_and(|message| message.turn_id.as_ref() == Some(&new_turn))
    })
    .await;

    let requests = model.requests();
    assert!(
        requests[0]
            .messages
            .iter()
            .any(|msg| msg.text().contains("finish docs update")
                && msg.text().contains("[Active Session Task List]"))
    );
    assert_eq!(
        completed.compaction.as_ref().map(|c| c.summary.as_str()),
        Some("Summary of earlier work.")
    );
}
