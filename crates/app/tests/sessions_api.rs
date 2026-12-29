use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, BodyDataStream, to_bytes};
use axum::http::{Method, Request, StatusCode, header::CONTENT_TYPE};
use futures::{StreamExt as _, stream};
use harness_app::api::router;
use harness_app::state::AppState;
use harness_core::presets::PresetRegistry;
use harness_core::provider::ProviderConfigStore;
use harness_core::sessions::{EventHub, MemorySessionStore, SessionRuntime};
use harness_core::{
    ChatModel, ContentPart, CredentialStore, FinishReason, MemoryCredentialStore, Message,
    ModelError, ModelId, ModelOptions, ModelRef, ModelRequest, ModelResponse, ModelStream,
    ModelStreamEvent, PresetId, ProviderId, Role, SessionEvent, SessionId, SessionStatus,
    SessionStore, SessionSummary, StreamDelta, StreamDeltaKind, TokenUsage, TurnId, TurnStatus,
};
use jiff::Timestamp;
use serde_json::Value;
use tempfile::TempDir;
use tokio::sync::Notify;
use tower::ServiceExt as _;

struct TestApp {
    router: Router,
    runtime: Arc<SessionRuntime>,
    hub: EventHub,
    _providers_dir: TempDir,
    _workspace: TempDir,
}

fn make_app(model: Arc<dyn ChatModel>, hub_capacity: usize) -> TestApp {
    let dir = tempfile::tempdir().expect("tempdir");
    let providers = Arc::new(ProviderConfigStore::new(dir.path()));
    let credentials: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let workspace = tempfile::tempdir().expect("workspace");
    let presets = Arc::new(PresetRegistry::new(
        model,
        ModelOptions::default(),
        Some("test system prompt".to_owned()),
        NonZeroUsize::new(4).expect("max steps"),
    ));
    let agent = presets
        .agent_for(&PresetId::default())
        .expect("standard agent");
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let hub = EventHub::new(hub_capacity);
    let runtime = Arc::new(SessionRuntime::with_presets(
        Arc::clone(&presets),
        store,
        hub.clone(),
    ));
    let state =
        AppState::with_presets(agent, presets, providers, credentials, Arc::clone(&runtime));
    TestApp {
        router: router(state),
        runtime,
        hub,
        _providers_dir: dir,
        _workspace: workspace,
    }
}

fn simple_stream(text: &str) -> ModelStream {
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

struct EchoModel;

#[async_trait]
impl ChatModel for EchoModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        let text = request.messages.last().map_or_default(Message::text);
        Ok(simple_stream(&format!("echo:{text}")))
    }
}

struct DetailedUsageModel;

#[async_trait]
impl ChatModel for DetailedUsageModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        let response = ModelResponse {
            message: Message::assistant(vec![ContentPart::Text("detailed".to_owned())]),
            usage: Some(TokenUsage {
                prompt_tokens: 1_000,
                completion_tokens: 200,
                total_tokens: 1_200,
                cached_tokens: 640,
                cache_creation_tokens: 160,
                reasoning_tokens: 120,
            }),
            finish_reason: Some(FinishReason::Completed),
        };
        Ok(Box::pin(stream::iter(vec![Ok(ModelStreamEvent::End(
            response,
        ))])))
    }
}

struct HangingModel {
    started: Arc<Notify>,
}

#[async_trait]
impl ChatModel for HangingModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        self.started.notify_one();
        Ok(Box::pin(stream::pending()))
    }
}

struct CountingModel {
    in_flight: Arc<AtomicUsize>,
    max_in_flight: Arc<AtomicUsize>,
}

#[async_trait]
impl ChatModel for CountingModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(current, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(25)).await;
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(simple_stream("ok"))
    }
}

struct DelayedFinishModel {
    started: Arc<Notify>,
    release: Arc<Notify>,
}

#[async_trait]
impl ChatModel for DelayedFinishModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        self.started.notify_one();
        self.release.notified().await;
        Ok(simple_stream("finished"))
    }
}

async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let request_body = if let Some(json) = body {
        builder = builder.header(CONTENT_TYPE, "application/json");
        Body::from(json.to_owned())
    } else {
        Body::empty()
    };
    let response = router
        .clone()
        .oneshot(builder.body(request_body).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json body")
    };
    (status, value)
}

async fn read_sse_frame(body: &mut BodyDataStream, buf: &mut String) -> String {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(pos) = buf.find("\n\n") {
                let frame = buf[..pos].to_owned();
                buf.drain(..pos + 2);
                if !frame.trim().is_empty() && !frame.starts_with(':') {
                    return frame;
                }
                continue;
            }
            let chunk = body.next().await.expect("sse chunk").expect("sse ok");
            buf.push_str(&String::from_utf8_lossy(&chunk));
        }
    })
    .await
    .expect("timed out waiting for sse frame")
}

async fn read_sse_frames(body: Body, count: usize) -> Vec<String> {
    let mut stream = body.into_data_stream();
    let mut buf = String::new();
    let mut frames = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        while frames.len() < count {
            while let Some(pos) = buf.find("\n\n") {
                let frame = buf[..pos].to_owned();
                buf.drain(..pos + 2);
                if !frame.trim().is_empty() && !frame.starts_with(':') {
                    frames.push(frame);
                }
                if frames.len() == count {
                    return;
                }
            }
            let chunk = stream.next().await.expect("sse chunk").expect("sse ok");
            buf.push_str(&String::from_utf8_lossy(&chunk));
        }
    })
    .await
    .expect("timed out waiting for sse frames");
    frames
}

fn parse_sse_json(frame: &str) -> Value {
    let data = frame
        .lines()
        .find_map(|line| line.strip_prefix("data:"))
        .unwrap_or_else(|| panic!("SSE frame without data line: {frame:?}"));
    serde_json::from_str(data.trim()).expect("SSE data should be JSON")
}

#[tokio::test]
async fn create_session_submit_and_detail_recover_messages() {
    let app = make_app(Arc::new(EchoModel), 64);

    let (status, created) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"sess-1","title":"Demo","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["id"], "sess-1");

    let (status, dup) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"sess-1","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(dup["error"]["code"], "session_already_exists");

    let (status, accepted) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/sess-1/inbox",
        Some(r#"{"content":"hello"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(accepted["session_id"], "sess-1");
    assert!(accepted["turn_id"].as_str().is_some());

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let (status, detail) =
                send_json(&app.router, Method::GET, "/api/sessions/sess-1", None).await;
            assert_eq!(status, StatusCode::OK);
            if detail["summary"]["turn_status"] == "completed" {
                let messages = detail["messages"].as_array().expect("messages");
                assert_eq!(messages.len(), 2);
                assert_eq!(messages[0]["parts"][0]["text"], "hello");
                assert_eq!(messages[1]["parts"][0]["text"], "echo:hello");
                assert!(detail["last_seq"].as_u64().unwrap_or(0) >= 3);
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("session should complete");

    let (status, _) = send_json(&app.router, Method::DELETE, "/api/sessions/sess-1", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end regression test covering every session metadata field and error path"
)]
async fn patch_session_updates_title_status_preset_and_model() {
    let app = make_app(Arc::new(EchoModel), 64);
    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"manage-1","title":"Old title","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, updated) = send_json(
        &app.router,
        Method::PATCH,
        "/api/sessions/manage-1",
        Some(
            r#"{"title":"  New title  ","status":"archived","preset_id":"minimal","provider_id":"openai","model":"gpt-other"}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["title"], "New title");
    assert_eq!(updated["status"], "archived");
    assert_eq!(updated["preset_id"], "minimal");
    assert_eq!(updated["provider_id"], "openai");
    assert_eq!(updated["model"], "gpt-other");

    let (status, detail) =
        send_json(&app.router, Method::GET, "/api/sessions/manage-1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["summary"]["title"], "New title");
    assert_eq!(detail["summary"]["status"], "archived");
    assert_eq!(detail["summary"]["preset_id"], "minimal");
    assert_eq!(detail["summary"]["model"], "gpt-other");

    let (status, error) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/manage-1/inbox",
        Some(r#"{"content":"hi"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["error"]["code"], "session_archived");

    let (status, reactivated) = send_json(
        &app.router,
        Method::PATCH,
        "/api/sessions/manage-1",
        Some(r#"{"status":"active","title":""}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reactivated["status"], "active");
    assert!(reactivated.get("title").is_none());

    let request = Request::builder()
        .uri("/api/sessions/manage-1/events?after_seq=2")
        .body(Body::empty())
        .expect("sse request");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("sse response");
    let frames = read_sse_frames(response.into_body(), 1).await;
    assert!(frames[0].contains("\"type\":\"session_updated\""));
    assert!(frames[0].contains("\"status\":\"active\""));
    assert!(frames[0].contains("\"preset_id\":\"minimal\""));

    let (status, error) = send_json(
        &app.router,
        Method::PATCH,
        "/api/sessions/manage-1",
        Some("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["error"]["code"], "invalid_session_update");

    let (status, error) = send_json(
        &app.router,
        Method::PATCH,
        "/api/sessions/manage-1",
        Some(r#"{"preset_id":"missing"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["error"]["code"], "invalid_preset");

    let (status, error) = send_json(
        &app.router,
        Method::PATCH,
        "/api/sessions/manage-1",
        Some(r#"{"provider_id":"openai"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["error"]["code"], "bad_request");

    let (status, error) = send_json(
        &app.router,
        Method::PATCH,
        "/api/sessions/manage-1",
        Some(r#"{"status":"bogus"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["error"]["code"], "bad_request");

    let (status, error) = send_json(
        &app.router,
        Method::PATCH,
        "/api/sessions/missing",
        Some(r#"{"title":"x"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(error["error"]["code"], "session_not_found");
}

#[tokio::test]
async fn archiving_running_session_returns_busy() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let app = make_app(
        Arc::new(DelayedFinishModel {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        }),
        64,
    );
    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"archive-run","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/archive-run/inbox",
        Some(r#"{"content":"go"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    started.notified().await;

    let (status, error) = send_json(
        &app.router,
        Method::PATCH,
        "/api/sessions/archive-run",
        Some(r#"{"status":"archived"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["error"]["code"], "session_busy");

    release.notify_one();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let (_, detail) =
                send_json(&app.router, Method::GET, "/api/sessions/archive-run", None).await;
            if detail["summary"]["turn_status"] == "completed" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("turn should complete");

    let (status, updated) = send_json(
        &app.router,
        Method::PATCH,
        "/api/sessions/archive-run",
        Some(r#"{"status":"archived"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["status"], "archived");
}

#[tokio::test]
async fn list_sessions_orders_by_updated_at_desc_and_paginates() {
    let app = make_app(Arc::new(EchoModel), 64);
    for (id, title) in [("s-a", "A"), ("s-b", "B"), ("s-c", "C")] {
        let body = format!(
            r#"{{"id":"{id}","title":"{title}","provider_id":"openai","model":"gpt-test"}}"#
        );
        let (status, _) = send_json(&app.router, Method::POST, "/api/sessions", Some(&body)).await;
        assert_eq!(status, StatusCode::CREATED);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let (status, list) = send_json(&app.router, Method::GET, "/api/sessions", None).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = list
        .as_array()
        .expect("list array")
        .iter()
        .map(|item| item["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, vec!["s-c", "s-b", "s-a"]);

    let (status, _) = send_json(
        &app.router,
        Method::PATCH,
        "/api/sessions/s-a",
        Some(r#"{"title":"A2"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (_, list) = send_json(&app.router, Method::GET, "/api/sessions", None).await;
    let ids: Vec<&str> = list
        .as_array()
        .expect("list array")
        .iter()
        .map(|item| item["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ids, vec!["s-a", "s-c", "s-b"]);

    let (status, page) = send_json(
        &app.router,
        Method::GET,
        "/api/sessions?limit=1&offset=1",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page.as_array().expect("page array").len(), 1);
    assert_eq!(page[0]["id"], "s-c");

    let (status, empty) = send_json(
        &app.router,
        Method::GET,
        "/api/sessions?limit=10&offset=99",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(empty.as_array().expect("empty array").len(), 0);

    let (status, error) = send_json(&app.router, Method::GET, "/api/sessions?limit=0", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["error"]["code"], "bad_request");
}

#[tokio::test]
async fn submit_error_mappings_for_missing_and_archived_sessions() {
    let app = make_app(Arc::new(EchoModel), 64);

    let (status, err) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/missing/inbox",
        Some(r#"{"content":"hi"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(err["error"]["code"], "session_not_found");

    let now = Timestamp::now();
    app.runtime
        .create_session(SessionSummary {
            id: SessionId::new("archived-1").expect("id"),
            preset_id: PresetId::default(),
            workspace_root: std::path::PathBuf::from("."),
            extra_roots: Vec::new(),
            system_prompt_override: None,
            title: None,
            status: SessionStatus::Archived,
            turn_status: TurnStatus::Idle,
            model: ModelRef::new(
                ProviderId::new("openai").expect("provider"),
                ModelId::new("gpt-test").expect("model"),
            ),
            created_at: now,
            updated_at: now,
        })
        .await
        .expect("create archived");

    let (status, err) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/archived-1/inbox",
        Some(r#"{"content":"hi"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(err["error"]["code"], "session_archived");
}

#[tokio::test]
async fn stop_control_cancels_running_turn() {
    let started = Arc::new(Notify::new());
    let app = make_app(
        Arc::new(HangingModel {
            started: Arc::clone(&started),
        }),
        64,
    );

    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"hang-1","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/hang-1/inbox",
        Some(r#"{"content":"wait"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    started.notified().await;

    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/hang-1/control",
        Some(r#"{"action":"stop"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let (_, detail) =
                send_json(&app.router, Method::GET, "/api/sessions/hang-1", None).await;
            if detail["summary"]["turn_status"] == "cancelled" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("turn should be cancelled");
}

#[tokio::test]
async fn concurrent_first_submit_spawns_single_actor() {
    let in_flight = Arc::new(AtomicUsize::new(0));
    let max_in_flight = Arc::new(AtomicUsize::new(0));
    let app = make_app(
        Arc::new(CountingModel {
            in_flight,
            max_in_flight: Arc::clone(&max_in_flight),
        }),
        64,
    );

    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"race-1","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let id = SessionId::new("race-1").expect("id");
    let mut handles = Vec::new();
    for i in 0..5 {
        let runtime = Arc::clone(&app.runtime);
        let id = id.clone();
        handles.push(tokio::spawn(async move {
            runtime
                .submit(&id, Message::user(format!("m{i}")), None)
                .await
                .expect("submit");
        }));
    }
    for handle in handles {
        handle.await.expect("join");
    }

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let record = app
                .runtime
                .load_session(&id)
                .await
                .expect("load")
                .expect("exists");
            if record.messages.len() == 10 && record.summary.turn_status == TurnStatus::Completed {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("all 5 turns should complete");

    assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn sse_replays_durable_events_and_omits_id_on_deltas() {
    let app = make_app(Arc::new(EchoModel), 64);

    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"sse-1","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let request = Request::builder()
        .uri("/api/sessions/sse-1/events?after_seq=0")
        .body(Body::empty())
        .expect("sse request");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("sse response");
    assert_eq!(response.status(), StatusCode::OK);

    let mut stream = response.into_body().into_data_stream();
    let mut buf = String::new();
    let first = read_sse_frame(&mut stream, &mut buf).await;
    assert!(first.contains("id: 1") || first.contains("id:1"));
    assert!(first.contains("event: session_event") || first.contains("event:session_event"));

    app.hub.publish_delta(StreamDelta {
        session_id: SessionId::new("sse-1").expect("id"),
        turn_id: harness_core::TurnId::new("turn-1").expect("turn"),
        stream_index: 0,
        step: 1,
        kind: StreamDeltaKind::Text("tok".to_owned()),
    });
    let second = read_sse_frame(&mut stream, &mut buf).await;
    assert!(second.contains("event: stream_delta") || second.contains("event:stream_delta"));
    assert!(
        !second.contains("\nid:") && !second.starts_with("id:"),
        "delta must not carry SSE id: {second:?}"
    );
}

#[tokio::test]
async fn session_snapshot_and_sse_expose_usage_detail_counters() {
    let app = make_app(Arc::new(DetailedUsageModel), 64);
    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"usage-api","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/usage-api/inbox",
        Some(r#"{"content":"hi"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let (_, detail) =
                send_json(&app.router, Method::GET, "/api/sessions/usage-api", None).await;
            if detail["summary"]["turn_status"] == "completed" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("turn should complete");

    let (status, detail) =
        send_json(&app.router, Method::GET, "/api/sessions/usage-api", None).await;
    assert_eq!(status, StatusCode::OK);
    let expected = [
        ("prompt_tokens", 1_000),
        ("completion_tokens", 200),
        ("total_tokens", 1_200),
        ("cached_tokens", 640),
        ("cache_creation_tokens", 160),
        ("reasoning_tokens", 120),
    ];
    for (field, value) in expected {
        assert_eq!(
            detail["usage"]["total"][field], value,
            "usage.total.{field} in snapshot"
        );
        assert_eq!(
            detail["usage"]["last_context"]["usage"][field], value,
            "usage.last_context.usage.{field} in snapshot"
        );
        assert_eq!(
            detail["messages"][1]["usage"][field], value,
            "messages[1].usage.{field} in snapshot"
        );
    }

    let request = Request::builder()
        .uri("/api/sessions/usage-api/events?after_seq=0")
        .body(Body::empty())
        .expect("sse request");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("sse response");
    let frames = read_sse_frames(response.into_body(), 5).await;
    let recorded = parse_sse_json(&frames[2]);
    assert_eq!(recorded["event"]["type"], "model_usage_recorded");
    assert_eq!(recorded["event"]["cached_tokens"], 640);
    assert_eq!(recorded["event"]["cache_creation_tokens"], 160);
    assert_eq!(recorded["event"]["reasoning_tokens"], 120);

    let completed = parse_sse_json(&frames[4]);
    assert_eq!(completed["event"]["type"], "turn_completed");
    assert_eq!(completed["event"]["prompt_tokens"], 1_000);
    assert_eq!(completed["event"]["cached_tokens"], 640);
    assert_eq!(completed["event"]["cache_creation_tokens"], 160);
    assert_eq!(completed["event"]["reasoning_tokens"], 120);
}

#[tokio::test]
async fn sse_stream_delta_tool_call_payload_matches_frontend_contract() {
    let app = make_app(Arc::new(EchoModel), 64);
    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"sse-tool","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let request = Request::builder()
        .uri("/api/sessions/sse-tool/events?after_seq=0")
        .body(Body::empty())
        .expect("sse request");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("sse response");
    let mut stream = response.into_body().into_data_stream();
    let mut buf = String::new();
    let first = read_sse_frame(&mut stream, &mut buf).await;
    assert!(first.contains("session_created"));

    app.hub.publish_delta(StreamDelta {
        session_id: SessionId::new("sse-tool").expect("id"),
        turn_id: TurnId::new("turn-tool").expect("turn"),
        stream_index: 7,
        step: 2,
        kind: StreamDeltaKind::ToolCall(harness_core::ToolCall {
            call_id: "call-1".to_owned(),
            name: "read".to_owned(),
            arguments: serde_json::json!({"path": "README.md"}),
        }),
    });
    let second = read_sse_frame(&mut stream, &mut buf).await;
    assert!(second.contains("event: stream_delta") || second.contains("event:stream_delta"));
    assert!(
        !second.contains("\nid:") && !second.starts_with("id:"),
        "delta must not carry SSE id: {second:?}"
    );
    let payload = parse_sse_json(&second);
    assert_eq!(payload["session_id"], "sse-tool");
    assert_eq!(payload["turn_id"], "turn-tool");
    assert_eq!(payload["stream_index"], 7);
    assert_eq!(payload["step"], 2);
    assert_eq!(payload["kind"], "tool_call");
    assert_eq!(payload["delta"], "");
    assert_eq!(payload["tool_call"]["call_id"], "call-1");
    assert_eq!(payload["tool_call"]["name"], "read");
    assert_eq!(payload["tool_call"]["arguments"]["path"], "README.md");
}

#[tokio::test]
async fn sse_lagged_emits_resync() {
    let app = make_app(Arc::new(EchoModel), 2);
    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"lag-1","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let request = Request::builder()
        .uri("/api/sessions/lag-1/events?after_seq=1")
        .body(Body::empty())
        .expect("sse request");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("sse response");
    assert_eq!(response.status(), StatusCode::OK);

    // Overflow the small broadcast buffer.
    let session_id = SessionId::new("lag-1").expect("id");
    let turn_id = harness_core::TurnId::new("turn-1").expect("turn");
    for i in 0..8 {
        app.hub.publish_delta(StreamDelta {
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            stream_index: i,
            step: 1,
            kind: StreamDeltaKind::Text("x".to_owned()),
        });
    }

    let frames = read_sse_frames(response.into_body(), 1).await;
    assert!(
        frames[0].contains("event: resync") || frames[0].contains("event:resync"),
        "expected resync frame, got: {:?}",
        frames[0]
    );
    assert!(frames[0].contains("lagged"));
}

#[tokio::test]
async fn sse_disconnect_does_not_cancel_turn() {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let app = make_app(
        Arc::new(DelayedFinishModel {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        }),
        64,
    );

    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"disc-1","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let request = Request::builder()
        .uri("/api/sessions/disc-1/events?after_seq=0")
        .body(Body::empty())
        .expect("sse request");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("sse response");
    // Immediately drop the SSE response body to simulate client disconnect.
    drop(response);

    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/disc-1/inbox",
        Some(r#"{"content":"go"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    started.notified().await;
    release.notify_one();

    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let (_, detail) =
                send_json(&app.router, Method::GET, "/api/sessions/disc-1", None).await;
            if detail["summary"]["turn_status"] == "completed" {
                assert_eq!(detail["messages"][1]["parts"][0]["text"], "finished");
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("turn should complete even after SSE disconnect");
}

#[tokio::test]
async fn sse_prefers_last_event_id_and_falls_back_to_after_seq() {
    let app = make_app(Arc::new(EchoModel), 64);

    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"leid-1","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let session_id = SessionId::new("leid-1").expect("session id");
    for (index, text) in ["first", "second"].into_iter().enumerate() {
        app.runtime
            .store()
            .append_event(
                &session_id,
                SessionEvent::MessageAdded {
                    turn_id: TurnId::new(format!("turn-{index}")).expect("turn id"),
                    message: Message::user(text),
                },
            )
            .await
            .expect("append event");
    }

    // Without query parameter, Last-Event-ID: 1 replays seq 2 and 3.
    let request = Request::builder()
        .uri("/api/sessions/leid-1/events")
        .header("last-event-id", "1")
        .body(Body::empty())
        .expect("sse request");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("sse response");
    let frames = read_sse_frames(response.into_body(), 2).await;
    assert!(frames[0].contains("id: 2") || frames[0].contains("id:2"));
    assert!(frames[1].contains("id: 3") || frames[1].contains("id:3"));

    // A reconnect's Last-Event-ID wins over the initial after_seq query.
    let request = Request::builder()
        .uri("/api/sessions/leid-1/events?after_seq=2")
        .header("last-event-id", "0")
        .body(Body::empty())
        .expect("sse request");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("sse response");
    let frames = read_sse_frames(response.into_body(), 3).await;
    assert!(frames[0].contains("id: 1") || frames[0].contains("id:1"));
    assert!(frames[1].contains("id: 2") || frames[1].contains("id:2"));
    assert!(frames[2].contains("id: 3") || frames[2].contains("id:3"));

    // Without Last-Event-ID, after_seq is used as the initial cursor.
    let request = Request::builder()
        .uri("/api/sessions/leid-1/events?after_seq=2")
        .body(Body::empty())
        .expect("sse request");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("sse response");
    let frames = read_sse_frames(response.into_body(), 1).await;
    assert!(frames[0].contains("id: 3") || frames[0].contains("id:3"));
}

#[tokio::test]
async fn delete_completes_cleanly_and_subsequent_submit_returns_404() {
    let app = make_app(Arc::new(EchoModel), 64);
    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"del-race","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let router_del = app.router.clone();
    let router_sub = app.router.clone();
    let del_task = tokio::spawn(async move {
        send_json(&router_del, Method::DELETE, "/api/sessions/del-race", None).await
    });
    let sub_task = tokio::spawn(async move {
        send_json(
            &router_sub,
            Method::POST,
            "/api/sessions/del-race/inbox",
            Some(r#"{"content":"hi"}"#),
        )
        .await
    });

    let (del_status, _) = del_task.await.expect("delete join");
    let (sub_status, _) = sub_task.await.expect("submit join");
    assert_eq!(del_status, StatusCode::NO_CONTENT);
    assert!(matches!(
        sub_status,
        StatusCode::ACCEPTED | StatusCode::NOT_FOUND
    ));

    // After deletion completes, new submissions must return 404.
    let (status, err) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/del-race/inbox",
        Some(r#"{"content":"after-delete"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(err["error"]["code"], "session_not_found");
}
