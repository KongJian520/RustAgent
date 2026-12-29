use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header::CONTENT_TYPE};
use harness_app::api::router;
use harness_app::state::AppState;
use harness_core::provider::{GenaiProvider, ProviderConfigStore, ProviderRegistry};
use harness_core::{
    Agent, AgentContext, ChatModel, CredentialStore, MemoryCredentialStore, ModelOptions,
    ReActExecutor, ToolRegistry,
};
use serde::Serialize;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt as _;

const SECRET: &str = "sk-test-provider-secret-sentinel-1234567890";

const HELLO_SSE: &str = r#"data: {"type":"response.created","response":{"id":"resp-1","object":"response","status":"in_progress"}}

data: {"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":"hello"}

data: {"type":"response.completed","response":{"id":"resp-1","object":"response","model":"test-model","status":"completed","output":[{"id":"msg_1","type":"message","role":"assistant","content":[{"type":"output_text","text":"hello"}]}],"usage":{"input_tokens":3,"output_tokens":1,"total_tokens":4}}}

"#;

const UPDATED_SSE: &str = r#"data: {"type":"response.created","response":{"id":"resp-2","object":"response","status":"in_progress"}}

data: {"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":"updated"}

data: {"type":"response.completed","response":{"id":"resp-2","object":"response","model":"test-model","status":"completed","output":[{"id":"msg_2","type":"message","role":"assistant","content":[{"type":"output_text","text":"updated"}]}],"usage":{"input_tokens":4,"output_tokens":1,"total_tokens":5}}}

"#;

struct TestApp {
    router: Router,
    providers: Arc<ProviderConfigStore>,
    _providers_dir: TempDir,
}

fn test_app() -> TestApp {
    let directory = tempfile::tempdir().expect("provider directory");
    let providers = Arc::new(ProviderConfigStore::new(directory.path()));
    TestApp {
        router: router_for_store(Arc::clone(&providers)),
        providers,
        _providers_dir: directory,
    }
}

fn router_for_store(providers: Arc<ProviderConfigStore>) -> Router {
    let credentials: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
    let registry = Arc::new(ProviderRegistry::new(
        Arc::clone(&providers),
        Arc::clone(&credentials),
    ));
    let chat_model: Arc<dyn ChatModel> =
        Arc::new(GenaiProvider::new(registry).expect("genai provider"));
    let context = Arc::new(AgentContext {
        model: chat_model,
        tools: Arc::new(ToolRegistry::new()),
        system_prompt: None,
        model_options: ModelOptions::default(),
    });
    let agent = Agent::new(context, Arc::new(ReActExecutor::default()));
    router(AppState::new(agent, providers, credentials))
}

#[derive(Debug, Clone, Serialize)]
struct ModelPayload {
    id: String,
    name: String,
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_modalities: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
struct ProviderPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    name: String,
    protocol: String,
    base_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    credential_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_model: Option<String>,
    models: Vec<ModelPayload>,
}

#[derive(Debug, Serialize)]
struct ChatPayload<'a> {
    provider_id: &'a str,
    model: &'a str,
    message: &'a str,
}

fn provider_payload(id: Option<&str>) -> ProviderPayload {
    ProviderPayload {
        id: id.map(str::to_owned),
        name: "Local AI".to_owned(),
        protocol: "openai_chat".to_owned(),
        base_url: "http://127.0.0.1:9000/v1/".to_owned(),
        credential_id: Some("local-ai".to_owned()),
        default_model: Some("model-a".to_owned()),
        models: vec![ModelPayload {
            id: "model-a".to_owned(),
            name: "Model A".to_owned(),
            enabled: true,
            context_window: Some(1_000_000),
            max_output_tokens: Some(128_000),
            input_modalities: Some(vec!["text".to_owned(), "image".to_owned()]),
        }],
    }
}

fn json_body<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("serialize JSON")
}

async fn send(
    app: &TestApp,
    method: Method,
    uri: &str,
    body: Option<&str>,
) -> (StatusCode, Value, String) {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(body) => {
            builder = builder.header(CONTENT_TYPE, "application/json");
            Body::from(body.to_owned())
        }
        None => Body::empty(),
    };
    let request = builder.body(body).expect("request");
    let response = app.router.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json body")
    };
    (status, json, text)
}

fn assert_error_body(body: &Value, code: &str) {
    assert_eq!(body["error"]["code"], code);
    assert!(body["error"]["message"].is_string());
    assert!(body["error"]["details"].is_object());
}

fn provider_file_count(app: &TestApp) -> usize {
    fs::read_dir(app.providers.directory())
        .expect("read provider directory")
        .count()
}

fn provider_file(app: &TestApp, provider_id: &str) -> std::path::PathBuf {
    app.providers
        .directory()
        .join(format!("{provider_id}.toml"))
}

#[tokio::test]
async fn provider_crud_lifecycle_persists_and_reloads() {
    let app = test_app();

    let create_body = json_body(&provider_payload(Some("local-ai")));
    let (status, created, _) = send(&app, Method::POST, "/api/providers", Some(&create_body)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["id"], "local-ai");
    assert_eq!(created["name"], "Local AI");
    assert_eq!(created["protocol"], "openai_chat");
    assert_eq!(created["base_url"], "http://127.0.0.1:9000/v1/");
    assert_eq!(created["credential_id"], "local-ai");
    assert_eq!(created["default_model"], "model-a");
    assert_eq!(created["models"][0]["id"], "model-a");
    assert_eq!(created["models"][0]["enabled"], true);
    assert_eq!(created["models"][0]["context_window"], 1_000_000);
    assert_eq!(created["models"][0]["max_output_tokens"], 128_000);
    assert_eq!(created["models"][0]["input_modalities"][0], "text");
    assert_eq!(created["models"][0]["input_modalities"][1], "image");

    let reopened = ProviderConfigStore::new(app.providers.directory());
    let reloaded = reopened.snapshot().expect("reload provider snapshot");
    assert_eq!(reloaded.providers.len(), 1);
    let reloaded_provider = reloaded
        .providers
        .values()
        .next()
        .expect("reloaded provider");
    assert_eq!(reloaded_provider.name, "Local AI");
    assert_eq!(reloaded_provider.models.len(), 1);

    let (status, list, _) = send(&app, Method::GET, "/api/providers", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["providers"].as_array().expect("providers").len(), 1);
    assert_eq!(
        list["diagnostics"].as_array().expect("diagnostics").len(),
        0
    );

    let (status, fetched, _) = send(&app, Method::GET, "/api/providers/local-ai", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched, created);

    let mut update = provider_payload(None);
    update.name = "Updated AI".to_owned();
    update.base_url = "http://127.0.0.1:9001/v1/".to_owned();
    update.default_model = None;
    update.models[0].name = "Model A Updated".to_owned();
    update.models[0].enabled = false;
    let update_body = json_body(&update);
    let (status, updated, _) = send(
        &app,
        Method::PUT,
        "/api/providers/local-ai",
        Some(&update_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["name"], "Updated AI");
    assert_eq!(updated["base_url"], "http://127.0.0.1:9001/v1/");
    assert!(updated["default_model"].is_null());
    assert_eq!(updated["models"][0]["name"], "Model A Updated");
    assert_eq!(updated["models"][0]["enabled"], false);

    let reloaded = reopened.snapshot().expect("reload updated snapshot");
    let reloaded_provider = reloaded
        .providers
        .values()
        .next()
        .expect("updated provider");
    assert_eq!(reloaded_provider.name, "Updated AI");
    assert_eq!(reloaded_provider.base_url, "http://127.0.0.1:9001/v1/");
    assert!(reloaded_provider.default_model.is_none());
    assert!(!reloaded_provider.models[0].enabled);

    let (status, _, text) = send(&app, Method::DELETE, "/api/providers/local-ai", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(text, "");
    assert!(!provider_file(&app, "local-ai").exists());

    let (status, error, _) = send(&app, Method::GET, "/api/providers/local-ai", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_error_body(&error, "provider_not_found");

    let snapshot = reopened.snapshot().expect("reload after delete");
    assert_eq!(snapshot.providers.len(), 0);
}

#[tokio::test]
async fn provider_conflicts_and_missing_targets_do_not_modify_files() {
    let app = test_app();
    let create_body = json_body(&provider_payload(Some("local-ai")));
    let (status, _, _) = send(&app, Method::POST, "/api/providers", Some(&create_body)).await;
    assert_eq!(status, StatusCode::CREATED);
    let original = fs::read_to_string(provider_file(&app, "local-ai")).expect("read provider file");

    let (status, error, _) = send(&app, Method::POST, "/api/providers", Some(&create_body)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_error_body(&error, "provider_already_exists");
    assert_eq!(
        fs::read_to_string(provider_file(&app, "local-ai")).expect("read unchanged provider file"),
        original
    );

    let update_body = json_body(&provider_payload(None));
    let (status, error, _) = send(
        &app,
        Method::PUT,
        "/api/providers/missing",
        Some(&update_body),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_error_body(&error, "provider_not_found");
    assert!(!provider_file(&app, "missing").exists());

    let (status, error, _) = send(&app, Method::DELETE, "/api/providers/missing", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_error_body(&error, "provider_not_found");

    let mut conflicting_create = provider_payload(Some("second-provider"));
    conflicting_create.credential_id = Some("local-ai".to_owned());
    let body = json_body(&conflicting_create);
    let (status, error, _) = send(&app, Method::POST, "/api/providers", Some(&body)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_error_body(&error, "credential_conflict");
    assert!(!provider_file(&app, "second-provider").exists());

    let mut second = provider_payload(Some("second-provider"));
    second.credential_id = Some("second-credential".to_owned());
    let second_body = json_body(&second);
    let (status, _, _) = send(&app, Method::POST, "/api/providers", Some(&second_body)).await;
    assert_eq!(status, StatusCode::CREATED);
    let second_original =
        fs::read_to_string(provider_file(&app, "second-provider")).expect("read second provider");

    let mut conflicting_update = provider_payload(None);
    conflicting_update.credential_id = Some("local-ai".to_owned());
    let conflicting_body = json_body(&conflicting_update);
    let (status, error, _) = send(
        &app,
        Method::PUT,
        "/api/providers/second-provider",
        Some(&conflicting_body),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_error_body(&error, "credential_conflict");
    assert_eq!(
        fs::read_to_string(provider_file(&app, "second-provider"))
            .expect("read unchanged second provider"),
        second_original
    );
}

#[tokio::test]
async fn invalid_provider_requests_do_not_write_files() {
    let app = test_app();

    let mut invalid_id = provider_payload(Some("Invalid Provider"));
    invalid_id.name = "Invalid ID".to_owned();
    let body = json_body(&invalid_id);
    let (status, error, _) = send(&app, Method::POST, "/api/providers", Some(&body)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_error_body(&error, "invalid_provider_id");

    let mut invalid_config = provider_payload(Some("bad-config"));
    invalid_config.base_url = "ftp://127.0.0.1:9000/v1/".to_owned();
    let body = json_body(&invalid_config);
    let (status, error, _) = send(&app, Method::POST, "/api/providers", Some(&body)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_error_body(&error, "invalid_provider_configuration");

    let mut invalid_protocol = provider_payload(Some("bad-protocol"));
    invalid_protocol.protocol = "grpc".to_owned();
    let body = json_body(&invalid_protocol);
    let (status, error, _) = send(&app, Method::POST, "/api/providers", Some(&body)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_error_body(&error, "invalid_provider_configuration");

    let mut invalid_modality = provider_payload(Some("bad-modality"));
    invalid_modality.models[0].input_modalities = Some(vec!["audio".to_owned()]);
    let body = json_body(&invalid_modality);
    let (status, error, _) = send(&app, Method::POST, "/api/providers", Some(&body)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_error_body(&error, "invalid_provider_configuration");

    let mut missing_default = provider_payload(Some("bad-default"));
    missing_default.default_model = Some("missing-model".to_owned());
    let body = json_body(&missing_default);
    let (status, error, _) = send(&app, Method::POST, "/api/providers", Some(&body)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_error_body(&error, "invalid_provider_configuration");

    assert_eq!(provider_file_count(&app), 0);
}

#[tokio::test]
async fn requests_use_unified_error_envelope() {
    let app = test_app();
    let create_body = json_body(&provider_payload(Some("local-ai")));
    let (status, _, _) = send(&app, Method::POST, "/api/providers", Some(&create_body)).await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, error, _) = send(&app, Method::POST, "/api/providers", Some("{not-json")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_error_body(&error, "invalid_json");

    let mut payload = serde_json::to_value(provider_payload(Some("unknown-field")))
        .expect("provider payload value");
    payload
        .as_object_mut()
        .expect("provider payload object")
        .insert("unknown".to_owned(), Value::Bool(true));
    let body = payload.to_string();
    let (status, error, _) = send(&app, Method::POST, "/api/providers", Some(&body)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_error_body(&error, "invalid_request_body");

    let mut update_with_id = provider_payload(Some("local-ai"));
    update_with_id.name = "Should Not Apply".to_owned();
    let body = json_body(&update_with_id);
    let (status, error, _) = send(&app, Method::PUT, "/api/providers/local-ai", Some(&body)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_error_body(&error, "invalid_request_body");
    let (status, fetched, _) = send(&app, Method::GET, "/api/providers/local-ai", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["name"], "Local AI");

    let request = Request::builder()
        .method("POST")
        .uri("/api/providers")
        .body(Body::from(create_body))
        .expect("request");
    let response = app.router.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let bytes = to_bytes(response.into_body(), 1024).await.expect("body");
    let error: Value = serde_json::from_slice(&bytes).expect("json body");
    assert_error_body(&error, "unsupported_media_type");

    let (status, error, _) = send(&app, Method::GET, "/api/providers/Invalid", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_error_body(&error, "invalid_provider_id");

    let (status, error, _) = send(&app, Method::GET, "/api/providers/%FF", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_error_body(&error, "invalid_provider_id");
}

#[tokio::test]
async fn provider_store_failure_maps_to_safe_error() {
    let file = tempfile::NamedTempFile::new().expect("provider path file");
    let invalid_path = file.path().to_string_lossy().into_owned();
    let providers = Arc::new(ProviderConfigStore::new(file.path()));
    let app = router_for_store(providers);
    let request = Request::builder()
        .uri("/api/providers")
        .body(Body::empty())
        .expect("request");
    let response = app.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let text = String::from_utf8_lossy(&bytes);
    let error: Value = serde_json::from_slice(&bytes).expect("json body");
    assert_error_body(&error, "provider_store_error");
    assert!(!text.contains(&invalid_path));
}

#[tokio::test]
async fn provider_responses_and_diagnostics_do_not_leak_secrets() {
    let app = test_app();
    let credential_body = format!(r#"{{"value":"{SECRET}"}}"#);
    let (status, _, text) = send(
        &app,
        Method::PUT,
        "/api/credentials/local-ai",
        Some(&credential_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!text.contains(SECRET));

    let create_body = json_body(&provider_payload(Some("local-ai")));
    let (status, _, text) = send(&app, Method::POST, "/api/providers", Some(&create_body)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(!text.contains(SECRET));

    let (status, _, text) = send(&app, Method::GET, "/api/providers", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!text.contains(SECRET));

    let (status, _, text) = send(&app, Method::GET, "/api/providers/local-ai", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!text.contains(SECRET));

    let mut update = provider_payload(None);
    update.name = "Updated AI".to_owned();
    let update_body = json_body(&update);
    let (status, _, text) = send(
        &app,
        Method::PUT,
        "/api/providers/local-ai",
        Some(&update_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!text.contains(SECRET));

    let (status, error, text) =
        send(&app, Method::POST, "/api/providers", Some(&create_body)).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_error_body(&error, "provider_already_exists");
    assert!(!text.contains(SECRET));

    let broken = format!("name = \"Broken\"\nsecret = \"{SECRET}\"\n[models\n");
    fs::write(app.providers.directory().join("broken.toml"), broken)
        .expect("write broken fragment");
    let (status, list, text) = send(&app, Method::GET, "/api/providers", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!text.contains(SECRET));
    let diagnostics = list["diagnostics"].as_array().expect("diagnostics");
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0]["provider_id"], "broken");
    assert_eq!(diagnostics[0]["kind"], "invalid_toml");
    assert_eq!(diagnostics[0]["using_last_good"], false);
    assert!(diagnostics[0].get("path").is_none());

    let provider_file_contents =
        fs::read_to_string(provider_file(&app, "local-ai")).expect("read provider file");
    assert!(!provider_file_contents.contains(SECRET));

    let (status, _, _) = send(&app, Method::DELETE, "/api/providers/local-ai", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, credential, _) = send(&app, Method::GET, "/api/credentials/local-ai", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(credential["configured"], true);
}

#[tokio::test]
async fn http_created_and_updated_provider_is_used_by_chat() {
    let (first_port, first_request) = spawn_sse_server(HELLO_SSE);
    let (second_port, second_request) = spawn_sse_server(UPDATED_SSE);
    let app = test_app();
    let credential_body = format!(r#"{{"value":"{SECRET}"}}"#);
    let (status, _, _) = send(
        &app,
        Method::PUT,
        "/api/credentials/local-ai",
        Some(&credential_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let mut payload = provider_payload(Some("chat-provider"));
    payload.protocol = "openai_responses".to_owned();
    payload.base_url = format!("http://127.0.0.1:{first_port}/v1/");
    payload.default_model = Some("test-model".to_owned());
    payload.models[0].id = "test-model".to_owned();
    payload.models[0].name = "Test Model".to_owned();
    let create_body = json_body(&payload);
    let (status, _, _) = send(&app, Method::POST, "/api/providers", Some(&create_body)).await;
    assert_eq!(status, StatusCode::CREATED);

    let chat_body = json_body(&ChatPayload {
        provider_id: "chat-provider",
        model: "test-model",
        message: "hi",
    });
    let (status, response, _) = send(&app, Method::POST, "/api/chat", Some(&chat_body)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["outcome"], "completed");
    assert_eq!(response["final_text"], "hello");
    assert_eq!(response["steps_executed"], 1);
    assert!(
        first_request
            .lock()
            .expect("capture lock")
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-test-provider-secret-sentinel-1234567890")
    );

    payload.id = None;
    payload.name = "Updated Chat Provider".to_owned();
    payload.base_url = format!("http://127.0.0.1:{second_port}/v1/");
    let update_body = json_body(&payload);
    let (status, _, _) = send(
        &app,
        Method::PUT,
        "/api/providers/chat-provider",
        Some(&update_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, response, _) = send(&app, Method::POST, "/api/chat", Some(&chat_body)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["outcome"], "completed");
    assert_eq!(response["final_text"], "updated");
    assert!(!second_request.lock().expect("capture lock").is_empty());
}

fn spawn_sse_server(body: &'static str) -> (u16, Arc<std::sync::Mutex<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock provider");
    let port = listener.local_addr().expect("mock provider address").port();
    let captured = Arc::new(std::sync::Mutex::new(String::new()));
    let captured_for_thread = Arc::clone(&captured);

    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept mock provider");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let request = read_http_request(&mut stream);
        *captured_for_thread.lock().expect("capture lock") = request;

        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        stream
            .write_all(response.as_bytes())
            .expect("write mock response");
        let _ = stream.shutdown(Shutdown::Both);
    });

    (port, captured)
}

fn read_http_request(stream: &mut TcpStream) -> String {
    let mut data = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        let read = stream.read(&mut buffer).expect("read request");
        if read == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..read]);
        if let Some(header_end) = header_end(&data) {
            let headers = String::from_utf8_lossy(&data[..header_end]);
            let body_length = content_length(&headers).unwrap_or(0);
            if data.len() >= header_end + 4 + body_length {
                break;
            }
        }
    }
    String::from_utf8_lossy(&data).into_owned()
}

fn header_end(data: &[u8]) -> Option<usize> {
    data.windows(4).position(|window| window == b"\r\n\r\n")
}

fn content_length(headers: &str) -> Option<usize> {
    headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse().ok())
            .flatten()
    })
}

fn spawn_json_server(body: &'static str) -> (u16, Arc<std::sync::Mutex<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock discovery server");
    let port = listener
        .local_addr()
        .expect("mock discovery address")
        .port();
    let captured = Arc::new(std::sync::Mutex::new(String::new()));
    let captured_for_thread = Arc::clone(&captured);

    thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept mock discovery request");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let request = read_http_request(&mut stream);
        *captured_for_thread.lock().expect("capture lock") = request;

        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        stream
            .write_all(response.as_bytes())
            .expect("write mock json response");
        let _ = stream.shutdown(Shutdown::Both);
    });

    (port, captured)
}

#[tokio::test]
async fn draft_discover_models_rejects_credential_id_and_uses_inline_api_key() {
    let app = test_app();
    let credential_body = format!(r#"{{"value":"{SECRET}"}}"#);
    let (status, _, _) = send(
        &app,
        Method::PUT,
        "/api/credentials/local-ai",
        Some(&credential_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Passing `credential_id` to the draft discovery endpoint must be rejected
    // so stored secrets can never be forwarded to arbitrary caller-supplied URLs.
    let bad_body = r#"{
        "protocol": "openai_responses",
        "base_url": "http://127.0.0.1:1/v1/",
        "credential_id": "local-ai"
    }"#;
    let (status, error, _) = send(
        &app,
        Method::POST,
        "/api/providers/discover-models",
        Some(bad_body),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_error_body(&error, "invalid_request_body");

    let (port, captured) = spawn_json_server(r#"{"data":[{"id":"draft-model"}]}"#);
    let inline_body = format!(
        r#"{{"protocol":"openai_responses","base_url":"http://127.0.0.1:{port}/v1/","api_key":"sk-inline-draft"}}"#
    );
    let (status, body, _) = send(
        &app,
        Method::POST,
        "/api/providers/discover-models",
        Some(&inline_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["models"], serde_json::json!(["draft-model"]));
    assert!(
        captured
            .lock()
            .expect("capture lock")
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-inline-draft")
    );
}

#[tokio::test]
async fn saved_provider_discover_models_uses_persisted_config_and_credential() {
    let (port, captured) = spawn_json_server(
        r#"{"data":[{"id":"saved-model","name":"Saved Model","context_window":65536}]}"#,
    );
    let app = test_app();
    let credential_body = format!(r#"{{"value":"{SECRET}"}}"#);
    let (status, _, _) = send(
        &app,
        Method::PUT,
        "/api/credentials/local-ai",
        Some(&credential_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let mut payload = provider_payload(Some("saved-provider"));
    payload.protocol = "openai_responses".to_owned();
    payload.base_url = format!("http://127.0.0.1:{port}/v1/");
    let create_body = json_body(&payload);
    let (status, _, _) = send(&app, Method::POST, "/api/providers", Some(&create_body)).await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, body, _) = send(
        &app,
        Method::POST,
        "/api/providers/saved-provider/discover-models",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["models"], serde_json::json!(["saved-model"]));
    assert_eq!(body["details"][0]["context_window"], 65_536);
    assert!(
        captured
            .lock()
            .expect("capture lock")
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-test-provider-secret-sentinel-1234567890")
    );

    let (status, error, _) = send(
        &app,
        Method::POST,
        "/api/providers/missing-provider/discover-models",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_error_body(&error, "provider_not_found");
}
