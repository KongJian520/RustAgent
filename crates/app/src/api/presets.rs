//! Agent preset listing and custom preset CRUD endpoints.

use axum::Json;
use axum::Router;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use harness_core::PresetId;
use harness_core::presets::{PresetDraft, PresetInfo, PresetToolInfo};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::api::ApiError;
use crate::state::AppState;

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(list_presets).post(create_preset))
        .route(
            "/{id}",
            axum::routing::put(update_preset).delete(delete_preset),
        )
}

#[derive(Debug, Serialize, TS)]
pub(crate) struct PresetListResponse {
    presets: Vec<PresetInfo>,
    available_tools: Vec<PresetToolInfo>,
}

/// Request body for `POST /api/presets`.
#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreatePresetRequest {
    /// Custom preset identifier.
    pub(crate) id: String,
    /// Human-readable preset name.
    pub(crate) name: String,
    /// Short human-readable preset description.
    #[serde(default)]
    pub(crate) description: String,
    /// Optional system prompt override for the preset.
    #[serde(default)]
    pub(crate) system_prompt: Option<String>,
    /// Available tool names exposed by the preset.
    #[serde(default)]
    pub(crate) tools: Vec<String>,
}

/// Request body for `PUT /api/presets/{id}`.
#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdatePresetRequest {
    /// Human-readable preset name.
    pub(crate) name: String,
    /// Short human-readable preset description.
    #[serde(default)]
    pub(crate) description: String,
    /// Optional system prompt override for the preset.
    #[serde(default)]
    pub(crate) system_prompt: Option<String>,
    /// Available tool names exposed by the preset.
    #[serde(default)]
    pub(crate) tools: Vec<String>,
}

pub(super) async fn list_presets(State(state): State<AppState>) -> Json<PresetListResponse> {
    Json(PresetListResponse {
        presets: state.presets.definitions(),
        available_tools: state.presets.available_tools(),
    })
}

pub(crate) async fn create_preset(
    State(state): State<AppState>,
    payload: Result<Json<CreatePresetRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<PresetInfo>), ApiError> {
    let Json(request) = payload.map_err(ApiError::from)?;
    let id = parse_preset_id(&request.id)?;
    let draft = PresetDraft {
        id: id.as_str().to_owned(),
        name: request.name,
        description: request.description,
        system_prompt: request.system_prompt,
        tools: request.tools,
    };
    let info = state.presets.create_custom(&draft)?;
    Ok((StatusCode::CREATED, Json(info)))
}

pub(crate) async fn update_preset(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
    payload: Result<Json<UpdatePresetRequest>, JsonRejection>,
) -> Result<Json<PresetInfo>, ApiError> {
    let id = parse_preset_path(path)?;
    let Json(request) = payload.map_err(ApiError::from)?;
    let draft = PresetDraft {
        id: id.as_str().to_owned(),
        name: request.name,
        description: request.description,
        system_prompt: request.system_prompt,
        tools: request.tools,
    };
    let info = state.presets.update_custom(&id, &draft)?;
    Ok(Json(info))
}

pub(crate) async fn delete_preset(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let id = parse_preset_path(path)?;
    state.presets.delete_custom(&id)?;
    Ok(StatusCode::NO_CONTENT)
}

fn parse_preset_id(value: &str) -> Result<PresetId, ApiError> {
    PresetId::new(value)
        .map_err(|error| ApiError::InvalidPreset(format!("invalid preset id: {error}")))
}

fn parse_preset_path(path: Result<Path<String>, PathRejection>) -> Result<PresetId, ApiError> {
    let Path(value) = path.map_err(ApiError::from)?;
    parse_preset_id(&value)
}
