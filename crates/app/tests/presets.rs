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
use harness_app::config::Config;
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

fn build_registry(model: Arc<RecordingModel>, system_prompt: Option<String>) -> PresetRegistry {
    let chat_model: Arc<dyn ChatModel> = model;
    PresetRegistry::new(
        chat_model,
        ModelOptions::default(),
        system_prompt,
        NonZeroUsize::new(4).expect("max steps"),
    )
}

fn build_stored_registry(
    model: Arc<RecordingModel>,
    system_prompt: Option<String>,
    presets_path: &Path,
) -> PresetRegistry {
    build_registry(model, system_prompt)
        .with_store_path(presets_path)
        .expect("load preset store")
}

struct TestApp {
    router: Router,
    model: Arc<RecordingModel>,
    _providers_dir: TempDir,
    _workspace_dir: TempDir,
    _presets_dir: Option<TempDir>,
}

fn make_app() -> TestApp {
    let presets_dir = tempfile::tempdir().expect("presets dir");
    let presets_path = presets_dir.path().join("presets.toml");
    make_app_at(&presets_path, Some(presets_dir))
}

fn make_app_with_store(presets_path: &Path) -> TestApp {
    make_app_at(presets_path, None)
}

fn make_app_at(presets_path: &Path, presets_dir: Option<TempDir>) -> TestApp {
    let providers_dir = tempfile::tempdir().expect("providers dir");
    let workspace_dir = tempfile::tempdir().expect("workspace dir");
    let model = Arc::new(RecordingModel::default());
    let presets = Arc::new(build_stored_registry(
        Arc::clone(&model),
        Some(CONFIGURED_PROMPT.to_owned()),
        presets_path,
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
        _presets_dir: presets_dir,
    }
}

async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(axum::http::header::AUTHORIZATION, "Bearer test-password");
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
    let model = Arc::new(RecordingModel::default());
    let registry = build_registry(Arc::clone(&model), Some(CONFIGURED_PROMPT.to_owned()));

    let definitions = registry.definitions();
    let ids: Vec<&str> = definitions.iter().map(|info| info.id.as_str()).collect();
    assert_eq!(ids, vec!["standard", "minimal"]);
    assert_eq!(definitions[0].name, "Standard");
    assert_eq!(
        definitions[0].tools,
        vec![
            "current_time",
            "edit",
            "exec",
            "glob",
            "grep",
            "read",
            "write"
        ]
    );
    assert_eq!(
        definitions[0].system_prompt.as_deref(),
        Some(CONFIGURED_PROMPT)
    );
    assert!(definitions[0].builtin);
    assert_eq!(definitions[1].name, "Minimal");
    assert_eq!(
        definitions[1].tools,
        vec!["edit", "glob", "grep", "read", "write"]
    );
    assert_eq!(
        definitions[1].system_prompt.as_deref(),
        Some(MINIMAL_PROMPT)
    );
    assert!(definitions[1].builtin);
    assert!(definitions.iter().all(|info| !info.description.is_empty()));

    let tools = registry.available_tools();
    let tool_names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    assert_eq!(
        tool_names,
        vec![
            "current_time",
            "edit",
            "exec",
            "glob",
            "grep",
            "read",
            "write"
        ]
    );
    assert!(tools.iter().all(|tool| !tool.description.is_empty()));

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
        vec![
            "current_time",
            "edit",
            "exec",
            "glob",
            "grep",
            "read",
            "write"
        ]
    );
    let mut declared_standard = definitions[0].tools.clone();
    declared_standard.sort();
    assert_eq!(declared_standard, standard_tools);

    assert_eq!(captured[1].system.as_deref(), Some(MINIMAL_PROMPT));
    let mut minimal_tools = captured[1].tools.clone();
    minimal_tools.sort();
    assert_eq!(minimal_tools, vec!["edit", "glob", "grep", "read", "write"]);
    let mut declared_minimal = definitions[1].tools.clone();
    declared_minimal.sort();
    assert_eq!(declared_minimal, minimal_tools);
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "end-to-end presets API contract test covers builtins, session binding, and tool lists"
)]
async fn presets_api_lists_builtins_and_sessions_bind_selected_preset() {
    let app = make_app();

    let (status, body) = send_json(&app.router, Method::GET, "/api/presets", None).await;
    assert_eq!(status, StatusCode::OK);
    let presets = body["presets"].as_array().expect("presets array");
    assert_eq!(presets.len(), 2);
    assert_eq!(presets[0]["id"], "standard");
    assert_eq!(presets[0]["name"], "Standard");
    assert_eq!(presets[0]["system_prompt"], CONFIGURED_PROMPT);
    assert_eq!(presets[0]["builtin"], true);
    assert_eq!(
        presets[0]["tools"],
        serde_json::json!([
            "current_time",
            "edit",
            "exec",
            "glob",
            "grep",
            "read",
            "write"
        ])
    );
    assert_eq!(presets[1]["id"], "minimal");
    assert_eq!(presets[1]["name"], "Minimal");
    assert_eq!(presets[1]["system_prompt"], MINIMAL_PROMPT);
    assert_eq!(presets[1]["builtin"], true);
    assert_eq!(
        presets[1]["tools"],
        serde_json::json!(["edit", "glob", "grep", "read", "write"])
    );
    let tools = body["available_tools"]
        .as_array()
        .expect("available tools array");
    assert_eq!(
        tools
            .iter()
            .map(|tool| tool["name"].as_str().expect("tool name"))
            .collect::<Vec<_>>(),
        vec![
            "current_time",
            "edit",
            "exec",
            "glob",
            "grep",
            "read",
            "write"
        ]
    );
    assert!(tools.iter().all(|tool| {
        tool["description"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    }));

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
            vec![
                "current_time",
                "edit",
                "exec",
                "glob",
                "grep",
                "read",
                "write",
            ],
        ),
        (
            "min-1",
            MINIMAL_PROMPT,
            vec!["edit", "glob", "grep", "read", "write"],
        ),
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
    let model = Arc::new(RecordingModel::default());
    let presets = build_registry(Arc::clone(&model), None);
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

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "exercises create, validation, update, delete, and restart persistence as one API workflow"
)]
async fn presets_api_crud_validates_persists_and_protects_builtins() {
    let presets_dir = tempfile::tempdir().expect("presets dir");
    let presets_path = presets_dir.path().join("presets.toml");
    let app = make_app_with_store(&presets_path);

    let (status, created) = send_json(
        &app.router,
        Method::POST,
        "/api/presets",
        Some(
            r#"{
                "id":"reviewer",
                "name":"  Code Reviewer  ",
                "description":"  Reviews code.  ",
                "system_prompt":"  You are a strict reviewer.  ",
                "tools":["read","edit","read"]
            }"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["id"], "reviewer");
    assert_eq!(created["name"], "Code Reviewer");
    assert_eq!(created["description"], "Reviews code.");
    assert_eq!(created["system_prompt"], "You are a strict reviewer.");
    assert_eq!(created["tools"], serde_json::json!(["edit", "read"]));
    assert_eq!(created["builtin"], false);

    let raw = std::fs::read_to_string(&presets_path).expect("preset store exists");
    assert!(
        raw.contains("version = 1"),
        "store must be versioned: {raw}"
    );
    assert!(
        raw.contains("[[presets]]"),
        "store must contain presets: {raw}"
    );
    assert!(
        raw.contains("id = \"reviewer\""),
        "store missing custom: {raw}"
    );
    assert!(
        !raw.contains("standard"),
        "builtin must not be persisted: {raw}"
    );
    assert!(
        !raw.contains("minimal"),
        "builtin must not be persisted: {raw}"
    );

    for body in [
        r#"{"id":"reviewer","name":"Duplicate"}"#,
        r#"{"id":"standard","name":"Collision"}"#,
    ] {
        let (status, error) =
            send_json(&app.router, Method::POST, "/api/presets", Some(body)).await;
        assert_eq!(status, StatusCode::CONFLICT, "body: {body}");
        assert_eq!(error["error"]["code"], "preset_exists");
    }

    for body in [
        r#"{"id":"bad id","name":"Bad"}"#,
        r#"{"id":"blank","name":"   "}"#,
        r#"{"id":"bad-tool","name":"Bad","tools":["shell"]}"#,
        r#"{"id":"empty-tool","name":"Bad","tools":["read",""]}"#,
    ] {
        let (status, error) =
            send_json(&app.router, Method::POST, "/api/presets", Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
        assert_eq!(error["error"]["code"], "invalid_preset");
    }

    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/presets",
        Some(r#"{"id":"extra","name":"Extra","unknown":true}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, updated) = send_json(
        &app.router,
        Method::PUT,
        "/api/presets/reviewer",
        Some(
            r#"{"name":"Reviewer","description":"d","system_prompt":"Updated prompt","tools":["write"]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["id"], "reviewer");
    assert_eq!(updated["name"], "Reviewer");
    assert_eq!(updated["description"], "d");
    assert_eq!(updated["system_prompt"], "Updated prompt");
    assert_eq!(updated["tools"], serde_json::json!(["write"]));
    assert_eq!(updated["builtin"], false);

    let (status, error) = send_json(
        &app.router,
        Method::PUT,
        "/api/presets/reviewer",
        Some(r#"{"name":"   "}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["error"]["code"], "invalid_preset");

    let (status, error) = send_json(
        &app.router,
        Method::PUT,
        "/api/presets/standard",
        Some(r#"{"name":"Standard"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["error"]["code"], "preset_builtin");

    let (status, error) =
        send_json(&app.router, Method::DELETE, "/api/presets/standard", None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["error"]["code"], "preset_builtin");

    for method in [Method::PUT, Method::DELETE] {
        let body = (method == Method::PUT).then_some(r#"{"name":"Ghost"}"#);
        let (status, error) = send_json(&app.router, method, "/api/presets/ghost", body).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(error["error"]["code"], "preset_not_found");
    }

    let (status, error) = send_json(
        &app.router,
        Method::PUT,
        "/api/presets/bad%20id",
        Some(r#"{"name":"Bad"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["error"]["code"], "invalid_preset");

    drop(app);
    let restarted = make_app_with_store(&presets_path);
    let (status, body) = send_json(&restarted.router, Method::GET, "/api/presets", None).await;
    assert_eq!(status, StatusCode::OK);
    let presets = body["presets"].as_array().expect("presets array");
    assert_eq!(presets.len(), 3);
    assert_eq!(presets[0]["id"], "standard");
    assert_eq!(presets[1]["id"], "minimal");
    assert_eq!(presets[2]["id"], "reviewer");
    assert_eq!(presets[2]["system_prompt"], "Updated prompt");
    assert_eq!(presets[2]["tools"], serde_json::json!(["write"]));
    assert_eq!(presets[2]["builtin"], false);

    let (status, body) = send_json(
        &restarted.router,
        Method::DELETE,
        "/api/presets/reviewer",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(body, Value::Null);

    let (status, body) = send_json(&restarted.router, Method::GET, "/api/presets", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["presets"].as_array().expect("presets array").len(), 2);

    drop(restarted);
    let reloaded = make_app_with_store(&presets_path);
    let (status, body) = send_json(&reloaded.router, Method::GET, "/api/presets", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["presets"].as_array().expect("presets array").len(), 2);
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "exercises custom preset updates and the prompt override lifecycle in one scenario"
)]
async fn custom_preset_and_session_prompt_override_drive_turns() {
    let app = make_app();

    let (status, created) = send_json(
        &app.router,
        Method::POST,
        "/api/presets",
        Some(
            r#"{"id":"reviewer","name":"Reviewer","system_prompt":"You are a strict reviewer.","tools":["read"]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["id"], "reviewer");

    let (status, created) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(
            r#"{"id":"custom-1","preset_id":"reviewer","provider_id":"openai","model":"gpt-test"}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["preset_id"], "reviewer");

    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/custom-1/inbox",
        Some(r#"{"content":"review this"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    wait_for_turn_status(&app.router, "custom-1", "completed").await;
    let last = app.model.captured().pop().expect("captured request");
    assert_eq!(last.system.as_deref(), Some("You are a strict reviewer."));
    assert_eq!(last.tools, vec!["read"]);

    let (status, updated) = send_json(
        &app.router,
        Method::PUT,
        "/api/presets/reviewer",
        Some(
            r#"{"name":"Reviewer","system_prompt":"Updated reviewer prompt","tools":["read","write"]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["system_prompt"], "Updated reviewer prompt");

    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/custom-1/inbox",
        Some(r#"{"content":"again"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    wait_for_turn_status(&app.router, "custom-1", "completed").await;
    let last = app.model.captured().pop().expect("captured request");
    assert_eq!(last.system.as_deref(), Some("Updated reviewer prompt"));
    assert_eq!(last.tools, vec!["read", "write"]);

    let (status, created) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions",
        Some(
            r#"{"id":"override-1","provider_id":"openai","model":"gpt-test","system_prompt_override":"  Override prompt  "}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["system_prompt_override"], "Override prompt");

    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/override-1/inbox",
        Some(r#"{"content":"first"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    wait_for_turn_status(&app.router, "override-1", "completed").await;
    let last = app.model.captured().pop().expect("captured request");
    assert_eq!(last.system.as_deref(), Some("Override prompt"));
    assert_eq!(
        last.tools,
        vec![
            "current_time",
            "edit",
            "exec",
            "glob",
            "grep",
            "read",
            "write"
        ]
    );

    let (status, updated) = send_json(
        &app.router,
        Method::PATCH,
        "/api/sessions/override-1",
        Some(r#"{"system_prompt_override":"   "}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(updated["system_prompt_override"].is_null());

    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/override-1/inbox",
        Some(r#"{"content":"second"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    wait_for_turn_status(&app.router, "override-1", "completed").await;
    let last = app.model.captured().pop().expect("captured request");
    assert_eq!(last.system.as_deref(), Some(CONFIGURED_PROMPT));

    let (status, updated) = send_json(
        &app.router,
        Method::PATCH,
        "/api/sessions/override-1",
        Some(r#"{"system_prompt_override":"Second override"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["system_prompt_override"], "Second override");

    let (status, _) = send_json(
        &app.router,
        Method::POST,
        "/api/sessions/override-1/inbox",
        Some(r#"{"content":"third"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    wait_for_turn_status(&app.router, "override-1", "completed").await;
    let last = app.model.captured().pop().expect("captured request");
    assert_eq!(last.system.as_deref(), Some("Second override"));
}

#[tokio::test]
async fn app_state_from_config_loads_preset_store_and_rejects_invalid_store() {
    let dir = tempfile::tempdir().expect("dir");
    let presets_path = dir.path().join("presets.toml");
    let credentials_path = dir.path().join("credentials.toml");
    let providers_path = dir.path().join("providers.d");
    let database_path = dir.path().join("sessions.sqlite3");
    let raw_config = format!(
        r#"
ip = "127.0.0.1"
port = 18080

[log]
filter = "info"

[auth]
password = "test-password"

[credentials]
path = "{}"

[providers]
dir = "{}"

[presets]
path = "{}"

[session]
database_path = "{}"

[agent]
max_steps = 4
generate_titles = false
"#,
        credentials_path.to_string_lossy().replace('\\', "\\\\"),
        providers_path.to_string_lossy().replace('\\', "\\\\"),
        presets_path.to_string_lossy().replace('\\', "\\\\"),
        database_path.to_string_lossy().replace('\\', "\\\\"),
    );
    let make_config = || Config::from_toml(&raw_config).expect("valid config");

    std::fs::write(&presets_path, "version = 99\npresets = []\n").expect("write invalid store");
    let error = AppState::from_config(make_config())
        .await
        .err()
        .expect("invalid preset store must fail");
    let rendered = format!("{error:#}");
    assert!(
        rendered.contains("failed to load preset store") && rendered.contains("version 99"),
        "unexpected error: {rendered}"
    );

    std::fs::write(
        &presets_path,
        r#"version = 1

[[presets]]
id = "stored"
name = "Stored Preset"
description = "loaded from disk"
system_prompt = "Stored prompt"
tools = ["read"]
"#,
    )
    .expect("write valid store");
    let state = AppState::from_config(make_config())
        .await
        .expect("valid preset store must load");
    let (status, body) = send_json(&router(state), Method::GET, "/api/presets", None).await;
    assert_eq!(status, StatusCode::OK);
    let presets = body["presets"].as_array().expect("presets array");
    assert_eq!(presets.len(), 3);
    assert_eq!(presets[2]["id"], "stored");
    assert_eq!(presets[2]["system_prompt"], "Stored prompt");
    assert_eq!(presets[2]["tools"], serde_json::json!(["read"]));
    assert_eq!(presets[2]["builtin"], false);
}
