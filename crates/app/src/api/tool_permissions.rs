//! Tool permission policy, interactive approval resolution, and audit log HTTP endpoints.

use axum::Json;
use axum::Router;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use harness_core::{
    ApprovalDecision, PendingApproval, SessionId, ToolAuditDecision, ToolAuditFilter,
    ToolAuditPage, ToolPermissionPolicy,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::ApiError;
use crate::state::AppState;

const DEFAULT_AUDIT_LIMIT: usize = 50;
const MAX_AUDIT_LIMIT: usize = 500;

pub(super) fn policy_router() -> Router<AppState> {
    Router::new().route("/", get(get_tool_permissions).put(update_tool_permissions))
}

pub(super) fn audit_router() -> Router<AppState> {
    Router::new().route("/", get(list_audit_logs))
}

pub(super) fn session_approvals_router() -> Router<AppState> {
    Router::new()
        .route("/", get(list_session_approvals))
        .route("/{approval_id}", post(resolve_session_approval))
}

/// Response body for `GET /api/sessions/{id}/approvals`.
#[derive(Debug, Serialize, TS)]
pub(crate) struct PendingApprovalListResponse {
    pub(crate) approvals: Vec<PendingApproval>,
}

/// Query parameters for `GET /api/audit-logs`.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct AuditLogsQuery {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    tool_name: Option<String>,
    #[serde(default)]
    decision: Option<ToolAuditDecision>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
}

async fn get_tool_permissions(
    State(state): State<AppState>,
) -> Result<Json<ToolPermissionPolicy>, ApiError> {
    let policy = state.tool_permissions.snapshot().map_err(ApiError::from)?;
    Ok(Json(policy))
}

async fn update_tool_permissions(
    State(state): State<AppState>,
    payload: Result<Json<ToolPermissionPolicy>, JsonRejection>,
) -> Result<Json<ToolPermissionPolicy>, ApiError> {
    let Json(policy) = payload.map_err(ApiError::from)?;
    let updated = state
        .tool_permissions
        .replace(policy)
        .map_err(ApiError::from)?;
    Ok(Json(updated))
}

async fn list_session_approvals(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<PendingApprovalListResponse>, ApiError> {
    let Path(raw_id) = path.map_err(ApiError::from)?;
    let session_id = SessionId::new(raw_id)
        .map_err(|error| ApiError::BadRequest(format!("invalid `session_id`: {error}")))?;
    let approvals = state.approvals.list_pending(&session_id);
    Ok(Json(PendingApprovalListResponse { approvals }))
}

async fn resolve_session_approval(
    State(state): State<AppState>,
    path: Result<Path<(String, String)>, PathRejection>,
    payload: Result<Json<ApprovalDecision>, JsonRejection>,
) -> Result<Json<PendingApproval>, ApiError> {
    let Path((raw_id, approval_id)) = path.map_err(ApiError::from)?;
    let session_id = SessionId::new(raw_id)
        .map_err(|error| ApiError::BadRequest(format!("invalid `session_id`: {error}")))?;
    let Json(decision) = payload.map_err(ApiError::from)?;
    let resolved = state
        .approvals
        .resolve(&session_id, &approval_id, decision)
        .map_err(ApiError::from)?;
    Ok(Json(resolved))
}

async fn list_audit_logs(
    State(state): State<AppState>,
    query: Result<Query<AuditLogsQuery>, QueryRejection>,
) -> Result<Json<ToolAuditPage>, ApiError> {
    let Query(query) = query.map_err(ApiError::from)?;
    let filter = ToolAuditFilter {
        session_id: query
            .session_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        tool_name: query
            .tool_name
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        decision: query.decision,
        limit: query
            .limit
            .unwrap_or(DEFAULT_AUDIT_LIMIT)
            .clamp(1, MAX_AUDIT_LIMIT),
        offset: query.offset.unwrap_or(0),
    };
    let page = state
        .audit_store
        .query_audit(&filter)
        .await
        .map_err(|error| ApiError::Internal(format!("failed to query audit logs: {error}")))?;
    Ok(Json(page))
}
