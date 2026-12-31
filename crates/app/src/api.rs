//! Axum route assembly and health check.

mod auth;
mod chat;
mod credentials;
mod error;
mod events;
mod mcp;
mod presets;
mod providers;
mod session_files;
mod sessions;
mod skills;
mod tool_permissions;
#[cfg(test)]
mod ts_bindings;
mod web_tools;
mod workspace_policy;

pub(crate) use error::ApiError;

use axum::Json;
use axum::Router;
use axum::middleware;
use axum::routing::{get, post};
use serde::Serialize;

use crate::frontend;
use crate::state::AppState;

/// Builds the application router.
pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .nest("/auth", auth::router())
        .route("/chat", post(chat::chat))
        .nest("/presets", presets::router())
        .nest("/sessions", sessions::router())
        .nest("/providers", providers::router())
        .nest("/credentials", credentials::router())
        .nest("/workspace-policy", workspace_policy::router())
        .nest("/tool-permissions", tool_permissions::policy_router())
        .nest("/audit-logs", tool_permissions::audit_router())
        .nest("/mcp-servers", mcp::router())
        .nest("/skills", skills::router())
        .nest("/web-tools", web_tools::router())
        .fallback(error::api_not_found)
        .method_not_allowed_fallback(error::method_not_allowed)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth::guard_middleware,
        ));

    Router::new()
        .route("/health", get(health))
        .nest("/api", api)
        .fallback(frontend::serve)
        .method_not_allowed_fallback(error::method_not_allowed)
        .with_state(state)
}

/// Health check response body.
#[derive(Debug, Serialize)]
struct HealthResponse {
    status: &'static str,
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse { status: "ok" })
}
