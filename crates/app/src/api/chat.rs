//! Direct chat endpoint.

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use harness_core::{
    AgentInput, ModelId, ModelRef, ProviderId, TokenUsage, TurnOutcome, TurnScope, TurnSummary,
};
use serde::{Deserialize, Serialize};

use super::ApiError;
use crate::state::AppState;

/// Request body for `POST /api/chat`.
#[derive(Debug, Deserialize)]
pub(crate) struct ChatRequest {
    /// Selected provider identifier.
    pub(crate) provider_id: String,
    /// Selected model identifier within the provider.
    pub(crate) model: String,
    /// User message for the model.
    pub(crate) message: String,
}

/// Response body for `POST /api/chat`.
#[derive(Debug, Serialize)]
pub(crate) struct ChatResponse {
    /// `completed` or `max_steps_reached`.
    pub(crate) outcome: &'static str,
    /// Final assistant text, or best-effort partial text.
    pub(crate) final_text: String,
    /// Number of model calls made.
    pub(crate) steps_executed: usize,
    /// Accumulated token usage.
    pub(crate) usage: UsageResponse,
}

/// Token usage serialized in API responses.
#[derive(Debug, Serialize)]
pub(crate) struct UsageResponse {
    #[serde(rename = "prompt_tokens")]
    pub(crate) prompt: u64,
    #[serde(rename = "completion_tokens")]
    pub(crate) completion: u64,
    #[serde(rename = "total_tokens")]
    pub(crate) total: u64,
    #[serde(rename = "cached_tokens")]
    pub(crate) cached: u64,
    #[serde(rename = "cache_creation_tokens")]
    pub(crate) cache_creation: u64,
    #[serde(rename = "reasoning_tokens")]
    pub(crate) reasoning: u64,
}

impl From<TokenUsage> for UsageResponse {
    fn from(usage: TokenUsage) -> Self {
        Self {
            prompt: usage.prompt_tokens,
            completion: usage.completion_tokens,
            total: usage.total_tokens,
            cached: usage.cached_tokens,
            cache_creation: usage.cache_creation_tokens,
            reasoning: usage.reasoning_tokens,
        }
    }
}

impl ChatResponse {
    fn from_summary(outcome: &'static str, summary: TurnSummary) -> Self {
        Self {
            outcome,
            final_text: summary.final_text,
            steps_executed: summary.steps_executed,
            usage: UsageResponse::from(summary.usage),
        }
    }
}

pub(super) async fn chat(
    State(state): State<AppState>,
    payload: Result<Json<ChatRequest>, JsonRejection>,
) -> Result<Json<ChatResponse>, ApiError> {
    let Json(request) = payload.map_err(ApiError::from)?;
    if request.message.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "`message` must not be empty".to_owned(),
        ));
    }
    let provider_id = ProviderId::new(request.provider_id)
        .map_err(|error| ApiError::BadRequest(format!("invalid `provider_id`: {error}")))?;
    let model_id = ModelId::new(request.model)
        .map_err(|error| ApiError::BadRequest(format!("invalid `model`: {error}")))?;

    let model_ref = ModelRef::new(provider_id, model_id);
    let mut input = AgentInput::user(request.message, model_ref.clone());
    if let Some(budget) = state.providers.resolve_context_budget(&model_ref) {
        input = input.with_context_budget(budget);
    }

    let outcome = state
        .agent
        .run(TurnScope::default(), input)
        .await
        .map_err(ApiError::from)?;
    let (outcome_name, summary) = match outcome {
        TurnOutcome::Completed(summary) => ("completed", summary),
        TurnOutcome::MaxStepsReached { partial } => ("max_steps_reached", partial),
    };
    Ok(Json(ChatResponse::from_summary(outcome_name, summary)))
}
