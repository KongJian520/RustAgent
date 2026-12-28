//! Axum route assembly and health check.

mod chat;
mod credentials;
mod error;
mod events;
mod presets;
mod providers;
mod sessions;

pub(crate) use error::ApiError;

use axum::Json;
use axum::Router;
use axum::routing::{get, post};
use serde::Serialize;

use crate::frontend;
use crate::state::AppState;

/// Builds the application router.
pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/chat", post(chat::chat))
        .route("/presets", get(presets::list_presets))
        .nest("/sessions", sessions::router())
        .nest("/providers", providers::router())
        .nest("/credentials", credentials::router())
        .fallback(error::api_not_found)
        .method_not_allowed_fallback(error::method_not_allowed);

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
