//! Configurable built-in web tools (`web_fetch` / `web_search`) HTTP endpoints.

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::routing::get;
use harness_core::WebToolsConfig;

use super::ApiError;
use crate::state::AppState;

pub(super) fn router() -> Router<AppState> {
    Router::new().route("/", get(get_web_tools).put(update_web_tools))
}

async fn get_web_tools(State(state): State<AppState>) -> Json<WebToolsConfig> {
    Json(state.web_tools.current())
}

async fn update_web_tools(
    State(state): State<AppState>,
    payload: Result<Json<WebToolsConfig>, JsonRejection>,
) -> Result<Json<WebToolsConfig>, ApiError> {
    let Json(next) = payload.map_err(ApiError::from)?;
    let store = std::sync::Arc::clone(&state.web_tools);
    let saved = tokio::task::spawn_blocking(move || store.replace(next))
        .await
        .map_err(|error| ApiError::Internal(format!("web tools update task failed: {error}")))?
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    Ok(Json(saved))
}
