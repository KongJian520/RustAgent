use std::num::NonZeroUsize;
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
use harness_core::provider::{
    Modality, ModelDescriptor, Provider, ProviderConfigStore, ProviderProtocol,
};
use harness_core::sessions::{EventHub, MemorySessionStore, SessionRuntime, SqliteSessionStore};
use harness_core::{
    ChatModel, ContentPart, CredentialStore, FinishReason, ImagePart, MemoryCredentialStore,
    Message, ModelError, ModelId, ModelOptions, ModelRef, ModelRequest, ModelResponse, ModelStream,
    ModelStreamEvent, PresetId, ProviderId, SessionEvent, SessionId, SessionStatus, SessionStore,
    SessionSummary, TurnId, TurnStatus,
};
use jiff::Timestamp;
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt as _;

fn make_app(
    model: Arc<dyn ChatModel>,
    providers: Arc<ProviderConfigStore>,
) -> (Router, Arc<SessionRuntime>) {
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
    let runtime = Arc::new(SessionRuntime::with_presets(
        Arc::clone(&presets),
        store,
        EventHub::default(),
    ));
    let credentials: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let state =
        AppState::with_presets(agent, presets, providers, credentials, Arc::clone(&runtime));
    (router(state), runtime)
}

async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let request_body = if let Some(value) = body {
        builder = builder.header(CONTENT_TYPE, "application/json");
        Body::from(value.to_string())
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

async fn wait_for_completed(router: &Router, session_id: &str, after_seq: u64) -> Value {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let (status, detail) = send_json(
                router,
                Method::GET,
                &format!("/api/sessions/{session_id}"),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            if detail["summary"]["turn_status"] == "completed"
                && detail["last_seq"]
                    .as_u64()
                    .is_some_and(|seq| seq > after_seq)
            {
                return detail;
            }
            assert_ne!(detail["summary"]["turn_status"], "failed", "{detail}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("turn should complete")
}

async fn current_last_seq(router: &Router, session_id: &str) -> u64 {
    let (status, detail) = send_json(
        router,
        Method::GET,
        &format!("/api/sessions/{session_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    detail["last_seq"].as_u64().expect("last_seq")
}

struct WriteOnceModel;

#[async_trait]
impl ChatModel for WriteOnceModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        let has_tool_result = request.messages.last().is_some_and(|message| {
            message
                .parts
                .iter()
                .any(|part| matches!(part, ContentPart::ToolResult { .. }))
        });
        let response = if has_tool_result {
            ModelResponse {
                message: Message::assistant(vec![ContentPart::Text("done".to_owned())]),
                usage: None,
                finish_reason: Some(FinishReason::Completed),
            }
        } else {
            let text = request
                .messages
                .iter()
                .rev()
                .find(|message| message.role == harness_core::Role::User)
                .map_or_else(String::new, Message::text);
            ModelResponse {
                message: Message::assistant(vec![ContentPart::ToolCall(harness_core::ToolCall {
                    call_id: "call-write".to_owned(),
                    name: "write".to_owned(),
                    arguments: json!({"file_path": "note.txt", "content": text}),
                })]),
                usage: None,
                finish_reason: Some(FinishReason::ToolCall),
            }
        };
        Ok(Box::pin(stream::iter(vec![Ok(ModelStreamEvent::End(
            response,
        ))])))
    }
}

#[tokio::test]
async fn sessions_use_and_can_update_their_own_workspace_roots() {
    let providers_dir = TempDir::new().expect("providers dir");
    let providers = Arc::new(ProviderConfigStore::new(providers_dir.path()));
    let (app, _runtime) = make_app(Arc::new(WriteOnceModel), providers);
    let workspace_a = TempDir::new().expect("workspace a");
    let workspace_b = TempDir::new().expect("workspace b");
    let workspace_c = TempDir::new().expect("workspace c");
    let root_a = std::fs::canonicalize(workspace_a.path()).expect("canonical a");
    let root_b = std::fs::canonicalize(workspace_b.path()).expect("canonical b");
    let root_c = std::fs::canonicalize(workspace_c.path()).expect("canonical c");

    for (id, root) in [("ws-a", &root_a), ("ws-b", &root_b)] {
        let (status, created) = send_json(
            &app,
            Method::POST,
            "/api/sessions",
            Some(&json!({
                "id": id,
                "provider_id": "openai",
                "model": "test-model",
                "workspace_root": root,
            })),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["workspace_root"], root.to_string_lossy().as_ref());
    }

    for (id, content) in [("ws-a", "session A"), ("ws-b", "session B")] {
        let (status, submitted) = send_json(
            &app,
            Method::POST,
            &format!("/api/sessions/{id}/inbox"),
            Some(&json!({"content": content})),
        )
        .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{submitted}");
        wait_for_completed(&app, id, 0).await;
    }

    assert_eq!(
        std::fs::read_to_string(root_a.join("note.txt")).expect("read a"),
        "session A"
    );
    assert_eq!(
        std::fs::read_to_string(root_b.join("note.txt")).expect("read b"),
        "session B"
    );
    assert!(!workspace_a.path().join("workspace-b.txt").exists());

    let (status, updated) = send_json(
        &app,
        Method::PATCH,
        "/api/sessions/ws-a",
        Some(&json!({"workspace_root": root_c})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["workspace_root"], root_c.to_string_lossy().as_ref());
    let before_second_turn = current_last_seq(&app, "ws-a").await;

    let (status, submitted) = send_json(
        &app,
        Method::POST,
        "/api/sessions/ws-a/inbox",
        Some(&json!({"content": "session C"})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{submitted}");
    wait_for_completed(&app, "ws-a", before_second_turn).await;
    assert_eq!(
        std::fs::read_to_string(root_c.join("note.txt")).expect("read c"),
        "session C"
    );
    assert_eq!(
        std::fs::read_to_string(root_a.join("note.txt")).expect("read a unchanged"),
        "session A"
    );

    let missing = root_a.join("does-not-exist");
    let (status, error) = send_json(
        &app,
        Method::POST,
        "/api/sessions",
        Some(&json!({
            "id": "ws-invalid",
            "provider_id": "openai",
            "model": "test-model",
            "workspace_root": missing,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["error"]["code"], "bad_request");
    let (status, error) = send_json(
        &app,
        Method::PATCH,
        "/api/sessions/ws-b",
        Some(&json!({"workspace_root": missing})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
}

#[derive(Default)]
struct CapturingModel {
    requests: Mutex<Vec<ModelRequest>>,
}

impl CapturingModel {
    fn requests(&self) -> Vec<ModelRequest> {
        self.requests.lock().expect("requests lock").clone()
    }
}

#[async_trait]
impl ChatModel for CapturingModel {
    async fn stream(&self, request: ModelRequest) -> Result<ModelStream, ModelError> {
        self.requests.lock().expect("requests lock").push(request);
        let response = ModelResponse {
            message: Message::assistant(vec![ContentPart::Text("seen".to_owned())]),
            usage: None,
            finish_reason: Some(FinishReason::Completed),
        };
        Ok(Box::pin(stream::iter(vec![Ok(ModelStreamEvent::End(
            response,
        ))])))
    }
}

fn image_request(name: &str) -> Value {
    json!({
        "mime_type": "image/png",
        "data_base64": "aGVsbG8=",
        "name": name,
    })
}

#[tokio::test]
async fn image_parts_flow_through_api_snapshot_and_model_request() {
    let providers_dir = TempDir::new().expect("providers dir");
    let providers = Arc::new(ProviderConfigStore::new(providers_dir.path()));
    let model = Arc::new(CapturingModel::default());
    let (app, _runtime) = make_app(model.clone(), Arc::clone(&providers));
    let workspace = TempDir::new().expect("workspace");
    let (status, created) = send_json(
        &app,
        Method::POST,
        "/api/sessions",
        Some(&json!({
            "id": "vision-1",
            "provider_id": "openai",
            "model": "vision-model",
            "workspace_root": workspace.path(),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");

    let (status, submitted) = send_json(
        &app,
        Method::POST,
        "/api/sessions/vision-1/inbox",
        Some(&json!({
            "content": "describe this image",
            "images": [image_request("pixel.png")],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{submitted}");
    let detail = wait_for_completed(&app, "vision-1", 0).await;
    let parts = detail["messages"][0]["parts"].as_array().expect("parts");
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0]["type"], "text");
    assert_eq!(parts[0]["text"], "describe this image");
    assert_eq!(parts[1]["type"], "image");
    assert_eq!(parts[1]["mime_type"], "image/png");
    assert_eq!(parts[1]["data_base64"], "aGVsbG8=");
    assert_eq!(parts[1]["name"], "pixel.png");
    let before_second_turn = detail["last_seq"].as_u64().expect("last_seq");

    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    let user_message = requests[0]
        .messages
        .iter()
        .find(|message| message.role == harness_core::Role::User)
        .expect("user message");
    let image = user_message.images().first().copied().expect("image part");
    assert_eq!(image.mime_type, "image/png");
    assert_eq!(image.data_base64, "aGVsbG8=");
    assert_eq!(image.name.as_deref(), Some("pixel.png"));

    let (status, submitted) = send_json(
        &app,
        Method::POST,
        "/api/sessions/vision-1/inbox",
        Some(&json!({"content": "", "images": [image_request("only.png")]})),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{submitted}");
    let detail = wait_for_completed(&app, "vision-1", before_second_turn).await;
    let messages = detail["messages"].as_array().expect("messages");
    let image_only = messages
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .expect("last user message");
    assert_eq!(image_only["parts"].as_array().expect("parts").len(), 1);
    assert_eq!(image_only["parts"][0]["type"], "image");
}

#[tokio::test]
async fn image_input_validation_and_capability_checks_return_400() {
    let providers_dir = TempDir::new().expect("providers dir");
    let providers = Arc::new(ProviderConfigStore::new(providers_dir.path()));
    providers
        .create(Provider {
            id: ProviderId::new("text-only").expect("provider id"),
            name: "Text Only".to_owned(),
            protocol: ProviderProtocol::OpenAiResponses,
            base_url: "http://127.0.0.1:1/v1".to_owned(),
            credential_id: None,
            default_model: None,
            models: vec![ModelDescriptor {
                id: ModelId::new("text-model").expect("model id"),
                name: "Text Model".to_owned(),
                enabled: true,
                context_window: None,
                max_output_tokens: None,
                input_modalities: Some(vec![Modality::Text]),
            }],
        })
        .expect("create provider");
    let (app, _runtime) = make_app(Arc::new(CapturingModel::default()), providers);

    for (id, provider, model) in [
        ("images-1", "openai", "vision-model"),
        ("images-text-only", "text-only", "text-model"),
    ] {
        let (status, response) = send_json(
            &app,
            Method::POST,
            "/api/sessions",
            Some(&json!({"id": id, "provider_id": provider, "model": model})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{response}");
    }

    let invalid_bodies = [
        json!({"content": "", "images": []}),
        json!({"content": "x", "images": [image_request("a"), image_request("b"), image_request("c"), image_request("d"), image_request("e")]}),
        json!({"content": "x", "images": [{"mime_type": "image/bmp", "data_base64": "aGVsbG8="}]}),
        json!({"content": "x", "images": [{"mime_type": "image/png", "data_base64": "not base64!"}]}),
    ];
    for body in invalid_bodies {
        let (status, response) = send_json(
            &app,
            Method::POST,
            "/api/sessions/images-1/inbox",
            Some(&body),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {response}");
        assert_eq!(response["error"]["code"], "bad_request");
    }

    let (status, response) = send_json(
        &app,
        Method::POST,
        "/api/sessions/images-text-only/inbox",
        Some(&json!({"content": "look", "images": [image_request("pixel.png")]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("does not support image"))
    );
}

#[tokio::test]
async fn sqlite_persists_workspace_prompt_override_and_image_parts() {
    let dir = TempDir::new().expect("temp dir");
    let db_path = dir.path().join("sessions.sqlite3");
    let workspace = TempDir::new().expect("workspace");
    let root = std::fs::canonicalize(workspace.path()).expect("canonical workspace");
    let id = SessionId::new("persisted-multimodal").expect("session id");
    let turn_id = TurnId::new("turn-1").expect("turn id");
    let now = Timestamp::now();
    let image =
        ImagePart::new("image/png", "aGVsbG8=", Some("pixel.png".to_owned())).expect("valid image");

    {
        let store = SqliteSessionStore::open_with_legacy_workspace(&db_path, "/legacy-workspace")
            .await
            .expect("open store");
        store
            .create_session(SessionSummary {
                id: id.clone(),
                preset_id: PresetId::default(),
                workspace_root: root.clone(),
                extra_roots: Vec::new(),
                system_prompt_override: Some("Session prompt".to_owned()),
                title: None,
                status: SessionStatus::Active,
                turn_status: TurnStatus::Idle,
                model: ModelRef::new(
                    ProviderId::new("openai").expect("provider"),
                    ModelId::new("vision-model").expect("model"),
                ),
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("create");
        store
            .append_event(
                &id,
                SessionEvent::TurnStarted {
                    turn_id,
                    user_message: Message::user_with_images(Some("look"), vec![image.clone()]),
                },
            )
            .await
            .expect("append turn");
    }

    let reopened = SqliteSessionStore::open_with_legacy_workspace(&db_path, "/other-legacy")
        .await
        .expect("reopen store");
    let record = reopened
        .load_session(&id)
        .await
        .expect("load")
        .expect("exists");
    assert_eq!(record.summary.workspace_root, root);
    assert_eq!(
        record.summary.system_prompt_override.as_deref(),
        Some("Session prompt")
    );
    assert_eq!(record.messages.len(), 1);
    assert_eq!(record.messages[0].images(), vec![&image]);

    let events = reopened.list_events(&id, 0, 10).await.expect("events");
    assert!(matches!(
        &events.events[0].event,
        SessionEvent::SessionCreated { workspace_root, system_prompt_override, .. }
            if workspace_root == &root
                && system_prompt_override.as_deref() == Some("Session prompt")
    ));
}

#[tokio::test]
async fn default_session_workspace_is_provisioned_empty_and_cleaned_up_on_delete() {
    let providers_dir = TempDir::new().expect("providers dir");
    let managed_base = TempDir::new().expect("managed workspaces base");
    let custom_dir = TempDir::new().expect("custom workspace");
    let custom_file = custom_dir.path().join("keep.txt");
    std::fs::write(&custom_file, "do not delete").expect("write custom file");

    let providers = Arc::new(ProviderConfigStore::new(providers_dir.path()));
    let presets = Arc::new(PresetRegistry::new(
        Arc::new(WriteOnceModel),
        ModelOptions::default(),
        Some("test system prompt".to_owned()),
        NonZeroUsize::new(4).expect("max steps"),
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
    let credentials: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let state =
        AppState::with_presets(agent, presets, providers, credentials, Arc::clone(&runtime))
            .with_workspaces_dir(managed_base.path());
    let app = router(state);

    // 1. Omitted workspace_root provisions a fresh empty managed folder under <base>/<id>/workspace.
    let (status, created) = send_json(
        &app,
        Method::POST,
        "/api/sessions",
        Some(&json!({
            "id": "managed-1",
            "provider_id": "openai",
            "model": "test-model",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["workspace_managed"], true);
    let managed_path = std::path::PathBuf::from(
        created["workspace_root"]
            .as_str()
            .expect("workspace_root string"),
    );
    assert!(managed_path.is_dir());
    assert_eq!(
        std::fs::read_dir(&managed_path).expect("read dir").count(),
        0
    );

    // Write a file inside the managed workspace, then delete the session: the managed tree is removed.
    std::fs::write(managed_path.join("scratch.txt"), "temp").expect("write scratch");
    let (status, _) = send_json(&app, Method::DELETE, "/api/sessions/managed-1", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!managed_base.path().join("managed-1").exists());

    // 2. Explicit workspace_root marks workspace_managed = false and survives session deletion.
    let (status, custom_created) = send_json(
        &app,
        Method::POST,
        "/api/sessions",
        Some(&json!({
            "id": "custom-1",
            "provider_id": "openai",
            "model": "test-model",
            "workspace_root": custom_dir.path(),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{custom_created}");
    assert_eq!(custom_created["workspace_managed"], false);

    let (status, _) = send_json(&app, Method::DELETE, "/api/sessions/custom-1", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        custom_file.exists(),
        "custom workspace files must remain intact"
    );
}

#[tokio::test]
async fn workspace_policy_api_and_session_extra_roots_roundtrip() {
    let policy_dir = tempfile::tempdir().expect("policy dir");
    let policy_path = policy_dir.path().join("workspace_policy.toml");
    let global_dir = tempfile::tempdir().expect("global dir");
    let extra_dir = tempfile::tempdir().expect("extra dir");
    let canonical_global = std::fs::canonicalize(global_dir.path()).expect("canonical global");
    let canonical_extra = std::fs::canonicalize(extra_dir.path()).expect("canonical extra");

    let policy_store =
        Arc::new(harness_core::WorkspacePolicyStore::open(&policy_path).expect("open policy"));
    let model: Arc<dyn ChatModel> = Arc::new(WriteOnceModel);
    let presets = Arc::new(PresetRegistry::new(
        Arc::clone(&model),
        ModelOptions::default(),
        None,
        NonZeroUsize::new(8).expect("non-zero"),
    ));
    let agent = presets
        .agent_for(&PresetId::default())
        .expect("standard preset");
    let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
    let runtime = Arc::new(
        SessionRuntime::with_presets(Arc::clone(&presets), store, EventHub::default())
            .with_workspace_policy(Arc::clone(&policy_store)),
    );
    let providers = Arc::new(ProviderConfigStore::new(
        tempfile::tempdir().expect("providers dir").path(),
    ));
    let credentials: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let state =
        AppState::with_presets(agent, presets, providers, credentials, Arc::clone(&runtime))
            .with_workspace_policy(Arc::clone(&policy_store));
    let app = router(state);

    // Default global policy is empty.
    let (status, initial) = send_json(&app, Method::GET, "/api/workspace-policy", None).await;
    assert_eq!(status, StatusCode::OK, "{initial}");
    assert_eq!(initial["global_allowed_roots"], json!([]));

    // Update global policy via HTTP API.
    let (status, updated) = send_json(
        &app,
        Method::PUT,
        "/api/workspace-policy",
        Some(&json!({
            "global_allowed_roots": [global_dir.path(), global_dir.path()]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(
        updated["global_allowed_roots"],
        json!([canonical_global.to_string_lossy()])
    );

    // Invalid directory is rejected with 400.
    let (status, err) = send_json(
        &app,
        Method::PUT,
        "/api/workspace-policy",
        Some(&json!({
            "global_allowed_roots": [policy_dir.path().join("missing-dir")]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{err}");
    assert_eq!(err["error"]["code"], "invalid_workspace_policy");

    // Session extra_roots can be set at creation and updated via PATCH.
    let (status, created) = send_json(
        &app,
        Method::POST,
        "/api/sessions",
        Some(&json!({
            "id": "extra-roots-1",
            "provider_id": "openai",
            "model": "test-model",
            "extra_roots": [extra_dir.path()],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(
        created["extra_roots"],
        json!([canonical_extra.to_string_lossy()])
    );

    let (status, patched) = send_json(
        &app,
        Method::PATCH,
        "/api/sessions/extra-roots-1",
        Some(&json!({ "extra_roots": [] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["extra_roots"], json!([]));
}
