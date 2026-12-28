use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header::CONTENT_TYPE};
use harness_app::api::router;
use harness_app::state::AppState;
use harness_core::provider::{GenaiProvider, ProviderConfigStore, ProviderRegistry};
use harness_core::{
    Agent, AgentContext, ChatModel, CredentialStore, MemoryCredentialStore, ModelOptions,
    ReActExecutor, ToolRegistry,
};
use serde_json::Value;
use tower::ServiceExt as _;

struct TestApp {
    router: Router,
    _providers_dir: tempfile::TempDir,
}

fn test_app() -> TestApp {
    let credentials: Arc<dyn CredentialStore> = Arc::new(MemoryCredentialStore::new());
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
