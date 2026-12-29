//! Integration tests for local password authentication, session cookies,
//! Bearer auth, rate limiting, and Host/Origin browser boundary protection.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use harness_app::api::router;
use harness_app::auth::{AuthManager, SESSION_COOKIE_NAME};
use harness_app::state::AppState;
use harness_core::provider::ProviderConfigStore;
use harness_core::{
    Agent, AgentContext, ChatModel, MemoryCredentialStore, ModelError, ModelOptions, ModelRequest,
    ModelStream, ReActExecutor, SecretString, ToolRegistry,
};
use serde_json::{Value, json};
use tower::ServiceExt as _;

struct UnusedModel;

#[async_trait::async_trait]
impl ChatModel for UnusedModel {
    async fn stream(&self, _request: ModelRequest) -> Result<ModelStream, ModelError> {
        Err(ModelError::Internal)
    }
}

fn authed_app(password: &str) -> axum::Router {
    let dir = tempfile::tempdir().expect("tempdir");
    let providers = Arc::new(ProviderConfigStore::new(dir.path()));
    let credentials = Arc::new(MemoryCredentialStore::new());
    let agent = Agent::new(
        Arc::new(AgentContext {
            model: Arc::new(UnusedModel),
            tools: Arc::new(ToolRegistry::new()),
            system_prompt: None,
            model_options: ModelOptions::default(),
        }),
        Arc::new(ReActExecutor::default()),
    );
    let auth = AuthManager::with_password(
        SecretString::from(password.to_owned()),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    );
    let state = AppState::new(agent, providers, credentials).with_auth(auth);
    router(state)
}

async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for &(name, value) in headers {
        builder = builder.header(name, value);
    }
    let request = match body {
        Some(json_val) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json_val.to_string()))
            .expect("request with json"),
        None => builder.body(Body::empty()).expect("empty request"),
    };
    let response = app.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let resp_headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("read body");
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json body")
    };
    (status, resp_headers, value)
}

#[tokio::test]
async fn unauthenticated_api_requests_are_rejected_while_health_and_status_stay_open() {
    let app = authed_app("top-secret");

    let (status, _, body) = send(&app, Method::GET, "/health", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");

    let (status, _, body) = send(&app, Method::GET, "/api/auth/status", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["auth_required"], true);
    assert_eq!(body["authenticated"], false);

    for path in ["/api/sessions", "/api/providers", "/api/workspace-policy"] {
        let (status, _, err) = send(&app, Method::GET, path, &[], None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "path={path}");
        assert_eq!(err["error"]["code"], "unauthorized");
    }
}

#[tokio::test]
async fn login_cookie_and_bearer_unlock_api_and_logout_revokes_cookie() {
    let app = authed_app("my-local-pass");

    // Wrong password -> 401
    let (status, _, err) = send(
        &app,
        Method::POST,
        "/api/auth/login",
        &[],
        Some(json!({ "password": "wrong" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(err["error"]["code"], "invalid_credentials");

    // Correct password -> 200 + HttpOnly SameSite=Strict cookie
    let (status, headers, body) = send(
        &app,
        Method::POST,
        "/api/auth/login",
        &[],
        Some(json!({ "password": "my-local-pass" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["authenticated"], true);

    let set_cookie = headers
        .get(header::SET_COOKIE)
        .expect("set-cookie header")
        .to_str()
        .expect("cookie string");
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Strict"));
    let cookie_pair = set_cookie.split(';').next().expect("cookie pair");
    assert!(cookie_pair.starts_with(&format!("{SESSION_COOKIE_NAME}=")));

    // Cookie authenticates protected endpoints
    let (status, _, _) = send(
        &app,
        Method::GET,
        "/api/workspace-policy",
        &[("cookie", cookie_pair)],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Bearer header also authenticates protected endpoints
    let (status, _, _) = send(
        &app,
        Method::GET,
        "/api/workspace-policy",
        &[("authorization", "Bearer my-local-pass")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Logout revokes cookie
    let (status, logout_headers, _) = send(
        &app,
        Method::POST,
        "/api/auth/logout",
        &[("cookie", cookie_pair)],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let cleared = logout_headers
        .get(header::SET_COOKIE)
        .expect("clear cookie")
        .to_str()
        .expect("cookie string");
    assert!(cleared.contains("Max-Age=0"));

    // Old cookie is rejected after logout
    let (status, _, _) = send(
        &app,
        Method::GET,
        "/api/workspace-policy",
        &[("cookie", cookie_pair)],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn host_and_origin_headers_block_dns_rebinding_and_cross_origin_writes() {
    let app = authed_app("secret");

    let (status, _, err) = send(
        &app,
        Method::GET,
        "/api/auth/status",
        &[("host", "attacker.example:8080")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(err["error"]["code"], "forbidden_host");

    let (status, _, err) = send(
        &app,
        Method::POST,
        "/api/auth/login",
        &[
            ("host", "127.0.0.1:8080"),
            ("origin", "https://evil.example"),
        ],
        Some(json!({ "password": "secret" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(err["error"]["code"], "forbidden_origin");

    let (status, _, _) = send(
        &app,
        Method::POST,
        "/api/auth/login",
        &[
            ("host", "127.0.0.1:8080"),
            ("origin", "http://localhost:5173"),
        ],
        Some(json!({ "password": "secret" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}
