//! Agent preset listing endpoint.

use axum::Json;
use axum::extract::State;
use serde::Serialize;

use crate::state::AppState;
use harness_core::presets::PresetInfo;

#[derive(Debug, Serialize)]
pub(super) struct PresetListResponse {
    presets: Vec<PresetInfo>,
}

pub(super) async fn list_presets(State(state): State<AppState>) -> Json<PresetListResponse> {
    Json(PresetListResponse {
        presets: state.presets.definitions(),
    })
}
