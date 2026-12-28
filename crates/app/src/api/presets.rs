//! Agent preset listing endpoint.

use axum::Json;
use axum::extract::State;
use serde::Serialize;

use crate::presets::PresetInfo;
use crate::state::AppState;

#[derive(Debug, Serialize)]
pub(super) struct PresetListResponse {
    presets: Vec<PresetInfo>,
}

pub(super) async fn list_presets(State(state): State<AppState>) -> Json<PresetListResponse> {
    Json(PresetListResponse {
        presets: state.presets.definitions(),
    })
}
