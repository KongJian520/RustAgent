use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header::CONTENT_TYPE};
use harness_app::api::router;
use harness_app::state::AppState;
use harness_core::provider::{GenaiProvider, ProviderConfigStore, ProviderRegistry};
use harness_core::{
    Agent, AgentContext, ChatModel, CredentialError, CredentialId, CredentialInfo, CredentialStore,
    MemoryCredentialStore, ModelOptions, ReActExecutor, SecretString, ToolRegistry,
};
use serde_json::Value;
use tower::ServiceExt as _;

struct TestApp {
    router: Router,
    _providers_dir: tempfile::TempDir,
}

fn test_app_with_credentials(credentials: Arc<dyn CredentialStore>) -> TestApp {
    let directory = tempfile::tempdir().expect("provider directory");
    let providers = Arc::new(ProviderConfigStore::new(directory.path()));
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
    TestApp {
        router: router(AppState::new(agent, providers, credentials)),
        _providers_dir: directory,
    }
}

fn test_app() -> TestApp {
    test_app_with_credentials(Arc::new(MemoryCredentialStore::new()))
}

async fn send_raw(
    app: &Router,
    method: &str,
    uri: &str,
    content_type: Option<&str>,
    body: &str,
) -> (StatusCode, String, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(content_type) = content_type {
        builder = builder.header(CONTENT_TYPE, content_type);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_owned())).expect("request"))
        .await
        .expect("response");
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, text, json)
}

struct FailingCredentialStore;

const CREDENTIAL_FAILURE: &str = "internal credential detail must not leak";

#[async_trait]
impl CredentialStore for FailingCredentialStore {
    async fn resolve(&self, _id: &CredentialId) -> Result<Option<SecretString>, CredentialError> {
        Err(CredentialError::Store(CREDENTIAL_FAILURE.to_owned()))
    }

    async fn set(&self, _id: &CredentialId, _value: SecretString) -> Result<(), CredentialError> {
        Err(CredentialError::Store(CREDENTIAL_FAILURE.to_owned()))
    }

    async fn unset(&self, _id: &CredentialId) -> Result<(), CredentialError> {
        Err(CredentialError::Store(CREDENTIAL_FAILURE.to_owned()))
    }

    async fn describe(&self, _id: &CredentialId) -> Result<CredentialInfo, CredentialError> {
        Err(CredentialError::Store(CREDENTIAL_FAILURE.to_owned()))
    }
}

#[tokio::test]
async fn invalid_bodies_paths_and_queries_return_unified_error_envelope() {
    let app = test_app();
    let router = &app.router;

    for (method, uri) in [
        ("POST", "/api/chat"),
        ("POST", "/api/sessions"),
        ("POST", "/api/sessions/s1/inbox"),
        ("POST", "/api/sessions/s1/control"),
        ("PUT", "/api/credentials/c1"),
    ] {
        let (status, _, body) =
            send_raw(router, method, uri, Some("application/json"), "{not-json").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {uri}");
        assert_eq!(body["error"]["code"], "invalid_json", "{method} {uri}");
    }

    let (status, _, body) = send_raw(
        router,
        "POST",
        "/api/sessions",
        Some("application/json"),
        "{}",
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"]["code"], "invalid_request_body");

    let (status, _, body) = send_raw(router, "POST", "/api/sessions", None, "{}").await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(body["error"]["code"], "unsupported_media_type");

    for uri in ["/api/sessions/%FF", "/api/credentials/%FF"] {
        let (status, _, body) = send_raw(router, "GET", uri, None, "").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(body["error"]["code"], "invalid_path_parameter", "{uri}");
    }

    let (status, _, body) = send_raw(
        router,
        "GET",
        "/api/sessions/s1/events?after_seq=not-a-number",
        None,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "invalid_query");

    let (status, _, body) = send_raw(router, "GET", "/api/chat", None, "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body["error"]["code"], "method_not_allowed");

    let (status, _, body) = send_raw(router, "GET", "/api/sessions?limit=0", None, "").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], "bad_request");
}

#[tokio::test]
async fn credential_store_errors_are_sanitized() {
    let app = test_app_with_credentials(Arc::new(FailingCredentialStore));

    let (status, text, body) = send_raw(
        &app.router,
        "PUT",
        "/api/credentials/c1",
        Some("application/json"),
        r#"{"value":"secret"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["error"]["code"], "credential_store_error");
    assert!(!text.contains(CREDENTIAL_FAILURE), "leaked: {text}");
    assert!(!text.contains("secret"), "leaked secret: {text}");

    let (status, text, body) = send_raw(&app.router, "GET", "/api/credentials/c1", None, "").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body["error"]["code"], "credential_store_error");
    assert!(!text.contains(CREDENTIAL_FAILURE), "leaked: {text}");
}

#[tokio::test]
async fn chat_rejects_invalid_model_reference() {
    let app = test_app();
    let request = Request::builder()
        .method("POST")
        .uri("/api/chat")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"provider_id":"Invalid Provider","model":"test-model","message":"hi"}"#,
        ))
        .expect("request");
    let response = app.router.clone().oneshot(request).await.expect("response");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), 1024).await.expect("body");
    let body: Value = serde_json::from_slice(&body).expect("json body");
    assert_eq!(body["error"]["code"], "bad_request");
}

#[tokio::test]
async fn health_route_returns_ok() {
    let app = test_app();
    let request = Request::builder()
        .uri("/health")
        .body(Body::empty())
        .expect("request");
    let response = app.router.clone().oneshot(request).await.expect("response");

    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1024).await.expect("body");
    let body: Value = serde_json::from_slice(&body).expect("json body");
    assert_eq!(body["status"], "ok");
}

#[tokio::test]
async fn unknown_api_route_returns_json_404() {
    let app = test_app();
    let request = Request::builder()
        .uri("/api/does-not-exist")
        .body(Body::empty())
        .expect("request");
    let response = app.router.clone().oneshot(request).await.expect("response");

    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = to_bytes(response.into_body(), 4096).await.expect("body");
    let body: Value = serde_json::from_slice(&body).expect("json body");
    assert_eq!(body["error"]["code"], "not_found");
}

#[tokio::test]
async fn frontend_route_behavior_matches_build_profile() {
    let app = test_app();
    let request = Request::builder()
        .uri("/")
        .body(Body::empty())
        .expect("request");
    let response = app.router.clone().oneshot(request).await.expect("response");

    if cfg!(debug_assertions) {
        assert!(matches!(
            response.status(),
            StatusCode::BAD_GATEWAY | StatusCode::OK
        ));
        if response.status() == StatusCode::BAD_GATEWAY {
            let body = to_bytes(response.into_body(), 8192).await.expect("body");
            let text = String::from_utf8_lossy(&body);
            assert!(text.contains("pnpm dev"), "unexpected proxy error: {text}");
        }
    } else {
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get("cache-control")
                .and_then(|v| v.to_str().ok()),
            Some("no-cache")
        );
        let body = to_bytes(response.into_body(), 64 * 1024)
            .await
            .expect("body");
        let html = String::from_utf8_lossy(&body);
        assert!(html.contains("<title>ai-harness-rs</title>"));

        let missing = Request::builder()
            .uri("/assets/missing-file.js")
            .body(Body::empty())
            .expect("request");
        let missing_resp = app.router.clone().oneshot(missing).await.expect("response");
        assert_eq!(missing_resp.status(), StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn chat_rejects_empty_message() {
    let app = test_app();
    let request = Request::builder()
        .method("POST")
        .uri("/api/chat")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"provider_id":"test-provider","model":"test-model","message":"   "}"#,
        ))
        .expect("request");
    let response = app.router.clone().oneshot(request).await.expect("response");

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), 1024).await.expect("body");
    let body: Value = serde_json::from_slice(&body).expect("json body");
    assert_eq!(body["error"]["code"], "bad_request");
}

#[tokio::test]
async fn credentials_can_be_updated_at_runtime() {
    let app = test_app();
    let secret = "sk-test-secret-1234567890";
    let request = Request::builder()
        .method("PUT")
        .uri("/api/credentials/test-credential")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"value":"sk-test-secret-1234567890"}"#))
        .expect("request");
    let response = app.router.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1024).await.expect("body");
    let body_text = String::from_utf8_lossy(&body);
    assert!(!body_text.contains(secret), "response leaked the secret");
    let body: Value = serde_json::from_slice(&body).expect("json body");
    assert_eq!(body["configured"], true);
    assert_eq!(body["writable"], true);
    assert!(
        body["masked"]
            .as_str()
            .is_some_and(|masked| masked != secret)
    );

    let request = Request::builder()
        .uri("/api/credentials/test-credential")
        .body(Body::empty())
        .expect("request");
    let response = app.router.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1024).await.expect("body");
    let body: Value = serde_json::from_slice(&body).expect("json body");
    assert_eq!(body["configured"], true);

    let request = Request::builder()
        .method("DELETE")
        .uri("/api/credentials/test-credential")
        .body(Body::empty())
        .expect("request");
    let response = app.router.clone().oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}
