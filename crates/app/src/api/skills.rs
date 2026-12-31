//! Skill discovery listing and enable/disable configuration HTTP endpoints.

use axum::Json;
use axum::Router;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Query, State};
use axum::routing::{get, put};
use harness_core::{SkillInfo, SkillsConfig};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::ApiError;
use crate::state::AppState;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(list_skills))
        .route("/config", put(update_skills_config))
}

#[derive(Debug, Default, Deserialize)]
struct ListSkillsQuery {
    #[serde(default)]
    session_id: Option<String>,
}

/// Response body for `GET /api/skills` and `PUT /api/skills/config`.
#[derive(Debug, Serialize, TS)]
pub(crate) struct SkillListResponse {
    pub(crate) skills: Vec<SkillInfo>,
    pub(crate) config: SkillsConfig,
}

async fn resolve_session_workspace(
    state: &AppState,
    session_id: Option<&str>,
) -> Option<std::path::PathBuf> {
    let raw = session_id?.trim();
    if raw.is_empty() {
        return None;
    }
    let id = harness_core::SessionId::new(raw.to_owned()).ok()?;
    let record = state.sessions.load_session(&id).await.ok().flatten()?;
    Some(record.summary.workspace_root)
}

async fn list_skills(
    State(state): State<AppState>,
    Query(query): Query<ListSkillsQuery>,
) -> Result<Json<SkillListResponse>, ApiError> {
    let workspace_root = resolve_session_workspace(&state, query.session_id.as_deref()).await;
    let registry = std::sync::Arc::clone(&state.skills);
    let response = tokio::task::spawn_blocking(move || SkillListResponse {
        skills: registry.list_skills(workspace_root.as_deref()),
        config: registry.config(),
    })
    .await
    .map_err(|error| ApiError::Internal(format!("skills scan task failed: {error}")))?;
    Ok(Json(response))
}

async fn update_skills_config(
    State(state): State<AppState>,
    Query(query): Query<ListSkillsQuery>,
    payload: Result<Json<SkillsConfig>, JsonRejection>,
) -> Result<Json<SkillListResponse>, ApiError> {
    let Json(next_config) = payload.map_err(ApiError::from)?;
    let workspace_root = resolve_session_workspace(&state, query.session_id.as_deref()).await;
    let registry = std::sync::Arc::clone(&state.skills);
    let response = tokio::task::spawn_blocking(move || -> Result<SkillListResponse, ApiError> {
        let config = registry
            .update_config(next_config)
            .map_err(|error| ApiError::Internal(error.to_string()))?;
        let skills = registry.list_skills(workspace_root.as_deref());
        Ok(SkillListResponse { skills, config })
    })
    .await
    .map_err(|error| ApiError::Internal(format!("skills update task failed: {error}")))??;
    Ok(Json(response))
}
