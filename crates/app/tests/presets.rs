use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header::CONTENT_TYPE};
use futures::stream;
use harness_app::api::router;
use harness_app::state::AppState;
use harness_core::presets::PresetRegistry;
use harness_core::provider::ProviderConfigStore;
use harness_core::sessions::{EventHub, MemorySessionStore, SessionRuntime};
use harness_core::{
    AgentInput, ChatModel, ContentPart, CredentialStore, FinishReason, MemoryCredentialStore,
    Message, ModelError, ModelId, ModelOptions, ModelRef, ModelRequest, ModelResponse, ModelStream,
    ModelStreamEvent, PresetId, ProviderId, Role, SessionEvent, SessionId, SessionStatus,
    SessionStore, SessionSummary, TokenUsage, TurnScope, TurnStatus,
};
use jiff::Timestamp;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt as _;

const CONFIGURED_PROMPT: &str = "configured system prompt";
const MINIMAL_PROMPT: &str = "You are a helpful software engineer assistant.";

#[derive(Debug, Clone)]
struct CapturedRequest {
    system: Option<String>,
    tools: Vec<String>,
}

#[derive(Default)]
struct RecordingModel {
    requests: Mutex<Vec<CapturedRequest>>,
}

impl RecordingModel {
    fn captured(&self) -> Vec<CapturedRequest> {
        self.requests.lock().expect("lock").clone()
    }
}

#[async_trait]
impl ChatModel for RecordingModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        self.requests.lock().expect("lock").push(CapturedRequest {
            system: request.system,
            tools: request.tools.into_iter().map(|spec| spec.name).collect(),
        });
        Ok(simple_stream("ok"))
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

fn model_ref() -> ModelRef {
    ModelRef::new(
        ProviderId::new("openai").expect("provider id"),
        ModelId::new("gpt-test").expect("model id"),
    )
}

fn session_summary(id: &SessionId, preset_id: PresetId) -> SessionSummary {
    let now = Timestamp::now();
    SessionSummary {
        id: id.clone(),
        preset_id,
        title: Some(format!("Session {id}")),
        status: SessionStatus::Active,
        turn_status: TurnStatus::Idle,
        model: model_ref(),
        created_at: now,
        updated_at: now,
    }
}

fn build_registry(
    model: Arc<RecordingModel>,
    workspace: &Path,
    system_prompt: Option<String>,
) -> PresetRegistry {
    let chat_model: Arc<dyn ChatModel> = model;
    PresetRegistry::new(
        chat_model,
        workspace,
        ModelOptions::default(),
        system_prompt,
        NonZeroUsize::new(4).expect("max steps"),
    )
}

struct TestApp {
    router: Router,
    model: Arc<RecordingModel>,
    _providers_dir: TempDir,
    _workspace_dir: TempDir,
}

fn make_app() -> TestApp {
    let providers_dir = tempfile::tempdir().expect("providers dir");
    let workspace_dir = tempfile::tempdir().expect("workspace dir");
    let model = Arc::new(RecordingModel::default());
    let presets = Arc::new(build_registry(
        Arc::clone(&model),
        workspace_dir.path(),
        Some(CONFIGURED_PROMPT.to_owned()),
    ));
    let agent = presets
        .agent_for(&PresetId::default())
        .expect("standard agent");
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = Arc::new(SessionRuntime::with_presets(
        Arc::clone(&presets),
        store,
        EventHub::default(),
    ));
    let providers = Arc::new(ProviderConfigStore::new(providers_dir.path()));
    let credentials: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let state =
        AppState::with_presets(agent, presets, providers, credentials, Arc::clone(&runtime));
    TestApp {
        router: router(state),
        model,
        _providers_dir: providers_dir,
        _workspace_dir: workspace_dir,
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

async fn wait_for_turn_status(router: &Router, id: &str, expected: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let (status, detail) =
                send_json(router, Method::GET, &format!("/api/sessions/{id}"), None).await;
            assert_eq!(status, StatusCode::OK);
            if detail["summary"]["turn_status"] == expected {
                return detail;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("timed out waiting for turn status")
}

async fn wait_for_runtime_status(
    runtime: &SessionRuntime,
    id: &SessionId,
    expected: TurnStatus,
) -> harness_core::SessionRecord {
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
    .expect("timed out waiting for runtime turn status")
}

#[test]
fn preset_id_validation_roundtrips_and_rejects_invalid_forms() {
    assert_eq!(PresetId::default().as_str(), "standard");
    assert_eq!(PresetId::default().to_string(), "standard");
    assert_eq!(
        PresetId::new("standard").expect("valid").as_str(),
        "standard"
    );

    let max_length = "a".repeat(32);
    for valid in ["standard", "a", "A_b-9", "0abc", max_length.as_str()] {
        assert!(
            PresetId::new(valid).is_ok(),
            "expected {valid:?} to be valid"
        );
    }
    for invalid in [
        "", " bad", "bad ", "a/b", "a\\b", "../x", "-bad", "_bad", "a.b", "预设",
    ] {
        assert!(
            PresetId::new(invalid).is_err(),
            "expected {invalid:?} to be rejected"
        );
    }
    let too_long = "a".repeat(33);
    assert!(PresetId::new(too_long).is_err());

    let parsed: PresetId = "minimal".parse().expect("parse preset id");
    assert_eq!(parsed.as_str(), "minimal");
}

#[tokio::test]
async fn preset_registry_exposes_metadata_and_distinct_tool_whitelists() {
    let workspace = tempfile::tempdir().expect("workspace");
    let model = Arc::new(RecordingModel::default());
    let registry = build_registry(
        Arc::clone(&model),
        workspace.path(),
        Some(CONFIGURED_PROMPT.to_owned()),
    );

    let definitions = registry.definitions();
    let ids: Vec<&str> = definitions.iter().map(|info| info.id.as_str()).collect();
    assert_eq!(ids, vec!["standard", "minimal"]);
    assert_eq!(definitions[0].name, "Standard");
    assert_eq!(
        definitions[0].tools,
        vec!["current_time", "edit", "read", "write"]
    );
    assert_eq!(definitions[1].name, "Minimal");
    assert_eq!(definitions[1].tools, vec!["edit", "read", "write"]);
    assert!(definitions.iter().all(|info| !info.description.is_empty()));

    let standard_id = PresetId::new("standard").expect("preset id");
    let minimal_id = PresetId::new("minimal").expect("preset id");
    let unknown_id = PresetId::new("ghost").expect("preset id");
    assert!(registry.contains(&standard_id));
    assert!(registry.contains(&minimal_id));
    assert!(!registry.contains(&unknown_id));
    assert!(registry.agent_for(&unknown_id).is_none());

    let standard = registry.agent_for(&standard_id).expect("standard agent");
    let minimal = registry.agent_for(&minimal_id).expect("minimal agent");
    standard
        .run(TurnScope::default(), AgentInput::user("hi", model_ref()))
        .await
        .expect("standard run");
    minimal
        .run(TurnScope::default(), AgentInput::user("hi", model_ref()))
        .await
        .expect("minimal run");

    let captured = model.captured();
    assert_eq!(captured.len(), 2);
    assert_eq!(captured[0].system.as_deref(), Some(CONFIGURED_PROMPT));
    let mut standard_tools = captured[0].tools.clone();
    standard_tools.sort();
    assert_eq!(
        standard_tools,
        vec!["current_time", "edit", "read", "write"]
    );
    let mut declared_standard = definitions[0].tools.clone();
    declared_standard.sort();
    assert_eq!(declared_standard, standard_tools);

    assert_eq!(captured[1].system.as_deref(), Some(MINIMAL_PROMPT));
    let mut minimal_tools = captured[1].tools.clone();
    minimal_tools.sort();
    assert_eq!(minimal_tools, vec!["edit", "read", "write"]);
    let mut declared_minimal = definitions[1].tools.clone();
    declared_minimal.sort();
    assert_eq!(declared_minimal, minimal_tools);
}

#[tokio::test]
async fn presets_api_lists_builtins_and_sessions_bind_selected_preset() {
    let app = make_app();

    let (status, body) = send_json(&app.router, Method::GET, "/api/presets", None).await;
    assert_eq!(status, StatusCode::OK);
    let presets = body["presets"].as_array().expect("presets array");
    assert_eq!(presets.len(), 2);
    assert_eq!(presets[0]["id"], "standard");
    assert_eq!(presets[0]["name"], "Standard");
    assert_eq!(
        presets[0]["tools"],
        serde_json::json!(["current_time", "edit", "read", "write"])
    );
    assert_eq!(presets[1]["id"], "minimal");
    assert_eq!(presets[1]["name"], "Minimal");
    assert_eq!(
        presets[1]["tools"],
        serde_json::json!(["edit", "read", "write"])
    );

    let (status, created) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"std-1","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["preset_id"], "standard");

    let (status, created) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(r#"{"id":"min-1","preset_id":"minimal","provider_id":"openai","model":"gpt-test"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["preset_id"], "minimal");

    let (status, listed) = send_json(&app.router, Method::GET, "/api/sessions", None).await;
    assert_eq!(status, StatusCode::OK);
    let sessions = listed.as_array().expect("sessions array");
    assert_eq!(sessions.len(), 2);
    let min = sessions
        .iter()
        .find(|session| session["id"] == "min-1")
        .expect("min-1 listed");
    assert_eq!(min["preset_id"], "minimal");
    let std = sessions
        .iter()
        .find(|session| session["id"] == "std-1")
        .expect("std-1 listed");
    assert_eq!(std["preset_id"], "standard");

    let (status, detail) = send_json(&app.router, Method::GET, "/api/sessions/min-1", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["summary"]["preset_id"], "minimal");

    for (id, expected_prompt, expected_tools) in [
        (
            "std-1",
            CONFIGURED_PROMPT,
            vec!["current_time", "edit", "read", "write"],
        ),
        ("min-1", MINIMAL_PROMPT, vec!["edit", "read", "write"]),
    ] {
        let (status, _) = send_json(
            &app.router,
            Method::POST,
            &format!("/api/sessions/{id}/inbox"),
            Some(r#"{"content":"hello"}"#),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let detail = wait_for_turn_status(&app.router, id, "completed").await;
        assert_eq!(detail["messages"][1]["parts"][0]["text"], "ok");
        let captured = app.model.captured();
        let last = captured.last().expect("model request captured");
        assert_eq!(last.system.as_deref(), Some(expected_prompt));
        let mut tools = last.tools.clone();
        tools.sort();
        assert_eq!(tools, expected_tools);
    }
}

#[tokio::test]
async fn create_session_rejects_unknown_and_malformed_preset_ids() {
    let app = make_app();

    for preset in ["ghost", "bad id!"] {
        let body = format!(
            r#"{{"id":"bad-session","preset_id":"{preset}","provider_id":"openai","model":"gpt-test"}}"#
        );
        let (status, error) =
            send_json(&app.router, Method::POST, "/api/sessions", Some(&body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "preset {preset:?}");
        assert_eq!(error["error"]["code"], "invalid_preset");
    }

    let (status, listed) = send_json(&app.router, Method::GET, "/api/sessions", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed.as_array().expect("sessions array").len(), 0);
}

#[tokio::test]
async fn runtime_turn_fails_clearly_when_session_preset_is_missing() {
    let workspace = tempfile::tempdir().expect("workspace");
    let model = Arc::new(RecordingModel::default());
    let presets = build_registry(Arc::clone(&model), workspace.path(), None);
    let standard_agent = presets
        .agent_for(&PresetId::default())
        .expect("standard agent");
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = SessionRuntime::new(standard_agent, Arc::clone(&store), EventHub::default());

    let id = SessionId::new("missing-preset").expect("session id");
    let minimal = PresetId::new("minimal").expect("preset id");
    runtime
        .create_session(session_summary(&id, minimal))
        .await
        .expect("create session");
    runtime
        .submit(&id, Message::user("hi"), None)
        .await
        .expect("submit");

    let record = wait_for_runtime_status(&runtime, &id, TurnStatus::Failed).await;
    assert_eq!(record.summary.turn_status, TurnStatus::Failed);
    assert!(
        model.captured().is_empty(),
        "unknown preset must not call model"
    );

    let page = store.list_events(&id, 0, 10).await.expect("list events");
    let last = page.events.last().expect("events present");
    match &last.event {
        SessionEvent::TurnFailed { error, .. } => assert!(
            error.contains("preset `minimal` is not available"),
            "unexpected error: {error}"
        ),
        other => panic!("expected TurnFailed, got {other:?}"),
    }
}
