//! MCP server configuration, lazy connection testing, and status HTTP endpoints.

use axum::Json;
use axum::Router;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::routing::{get, post};
use harness_core::{McpConfig, McpServerStatus, McpTestResult};
use serde::Serialize;
use ts_rs::TS;

use super::ApiError;
use crate::state::AppState;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(list_mcp_servers).put(update_mcp_servers))
        .route("/{id}/test", post(test_mcp_server))
}

/// Response body for `GET /api/mcp-servers`.
#[derive(Debug, Serialize, TS)]
pub(crate) struct McpServerListResponse {
    pub(crate) servers: Vec<McpServerStatus>,
}

async fn list_mcp_servers(
    State(state): State<AppState>,
) -> Result<Json<McpServerListResponse>, ApiError> {
    let servers = state.mcp.list_statuses().await.map_err(ApiError::from)?;
    Ok(Json(McpServerListResponse { servers }))
}

async fn update_mcp_servers(
    State(state): State<AppState>,
    payload: Result<Json<McpConfig>, JsonRejection>,
) -> Result<Json<McpServerListResponse>, ApiError> {
    let Json(config) = payload.map_err(ApiError::from)?;
    state
        .mcp
        .replace_config(config)
        .await
        .map_err(ApiError::from)?;
    let servers = state.mcp.list_statuses().await.map_err(ApiError::from)?;
    Ok(Json(McpServerListResponse { servers }))
}

async fn test_mcp_server(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<McpTestResult>, ApiError> {
    let Path(id) = path.map_err(ApiError::from)?;
    let result = state.mcp.test_server(&id).await.map_err(ApiError::from)?;
    Ok(Json(result))
}
