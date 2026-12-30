//! Credential management endpoints.

use axum::Json;
use axum::Router;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use harness_core::{CredentialId, CredentialInfo, SecretString};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::ApiError;
use crate::state::AppState;

pub(super) fn router() -> Router<AppState> {
    Router::new().route(
        "/{id}",
        get(describe_credential)
            .put(set_credential)
            .delete(unset_credential),
    )
}

/// Request body for `PUT /api/credentials/{id}`.
#[derive(Deserialize, TS)]
pub(crate) struct SetCredentialRequest {
    /// Non-empty secret value.
    pub(crate) value: String,
}

impl std::fmt::Debug for SetCredentialRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SetCredentialRequest")
            .field("value", &"[REDACTED]")
            .finish()
    }
}

/// Safe credential description returned by the HTTP API.
#[derive(Debug, Serialize, TS)]
#[ts(rename = "CredentialInfo")]
pub(crate) struct CredentialInfoResponse {
    pub(crate) configured: bool,
    pub(crate) writable: bool,
    pub(crate) source: Option<String>,
    pub(crate) masked: Option<String>,
}

impl From<CredentialInfo> for CredentialInfoResponse {
    fn from(info: CredentialInfo) -> Self {
        Self {
            configured: info.configured,
            writable: info.writable,
            source: info.source,
            masked: info.masked,
        }
    }
}

async fn describe_credential(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<CredentialInfoResponse>, ApiError> {
    let Path(id) = path.map_err(ApiError::from)?;
    let id = CredentialId::new(id).map_err(ApiError::from)?;
    let info = state
        .credentials
        .describe(&id)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(info.into()))
}

async fn set_credential(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
    payload: Result<Json<SetCredentialRequest>, JsonRejection>,
) -> Result<Json<CredentialInfoResponse>, ApiError> {
    let Path(id) = path.map_err(ApiError::from)?;
    let Json(request) = payload.map_err(ApiError::from)?;
    let id = CredentialId::new(id).map_err(ApiError::from)?;
    if request.value.is_empty() {
        return Err(ApiError::BadRequest("`value` must not be empty".to_owned()));
    }
    state
        .credentials
        .set(&id, SecretString::from(request.value))
        .await
        .map_err(ApiError::from)?;
    let info = state
        .credentials
        .describe(&id)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(info.into()))
}

async fn unset_credential(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let Path(id) = path.map_err(ApiError::from)?;
    let id = CredentialId::new(id).map_err(ApiError::from)?;
    state.credentials.unset(&id).await.map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT)
}
