//! System-wide workspace allowlist policy endpoints.

use std::path::PathBuf;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::routing::get;
use harness_core::WorkspacePolicy;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::ApiError;
use crate::session_workspace::SessionWorkspaces;
use crate::state::AppState;

pub(super) fn router() -> Router<AppState> {
    Router::new().route("/", get(get_workspace_policy).put(update_workspace_policy))
}

/// Request body for `PUT /api/workspace-policy`.
#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateWorkspacePolicyRequest {
    /// Replacement list of system-wide allowed host directories.
    pub(crate) global_allowed_roots: Vec<String>,
}

/// Serialized workspace allowlist policy returned by the HTTP API.
#[derive(Debug, Serialize, TS)]
pub(crate) struct WorkspacePolicyResponse {
    pub(crate) global_allowed_roots: Vec<String>,
}

impl From<WorkspacePolicy> for WorkspacePolicyResponse {
    fn from(policy: WorkspacePolicy) -> Self {
        Self {
            global_allowed_roots: policy
                .global_allowed_roots
                .into_iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
        }
    }
}

async fn get_workspace_policy(
    State(state): State<AppState>,
) -> Result<Json<WorkspacePolicyResponse>, ApiError> {
    let policy = state.workspace_policy.snapshot().map_err(ApiError::from)?;
    Ok(Json(policy.into()))
}

async fn update_workspace_policy(
    State(state): State<AppState>,
    payload: Result<Json<UpdateWorkspacePolicyRequest>, JsonRejection>,
) -> Result<Json<WorkspacePolicyResponse>, ApiError> {
    let Json(request) = payload.map_err(ApiError::from)?;
    let mut expanded: Vec<PathBuf> = Vec::with_capacity(request.global_allowed_roots.len());
    for raw in request.global_allowed_roots {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ApiError::BadRequest(
                "`global_allowed_roots` entries must not be empty".to_owned(),
            ));
        }
        expanded.push(SessionWorkspaces::expand_user_path(trimmed));
    }
    let updated = state
        .workspace_policy
        .replace(expanded)
        .map_err(ApiError::from)?;
    Ok(Json(updated.into()))
}
