//! Axum routes, handlers, and API error responses.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use harness_core::{
    AgentError, AgentInput, CredentialError, CredentialId, CredentialInfo, ModelError, ModelId,
    ModelRef, ProviderId, SecretString, TokenUsage, TurnOutcome, TurnScope, TurnSummary,
};
use serde::{Deserialize, Serialize};

use crate::state::AppState;

/// Builds the application router.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/api/chat", post(chat))
        .route(
            "/api/credentials/{id}",
            get(describe_credential)
                .put(set_credential)
                .delete(unset_credential),
        )
        .with_state(state)
}

/// Health check response body.
#[derive(Debug, Serialize)]
struct HealthResponse {
    status: &'static str,
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse { status: "ok" })
}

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
}

impl From<TokenUsage> for UsageResponse {
    fn from(usage: TokenUsage) -> Self {
        Self {
            prompt: usage.prompt_tokens,
            completion: usage.completion_tokens,
            total: usage.total_tokens,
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

async fn chat(
    State(state): State<AppState>,
    Json(request): Json<ChatRequest>,
) -> Result<Json<ChatResponse>, ApiError> {
    if request.message.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "`message` must not be empty".to_owned(),
        ));
    }
    let provider_id = ProviderId::new(request.provider_id)
        .map_err(|error| ApiError::BadRequest(format!("invalid `provider_id`: {error}")))?;
    let model_id = ModelId::new(request.model)
        .map_err(|error| ApiError::BadRequest(format!("invalid `model`: {error}")))?;

    let outcome = state
        .agent
        .run(
            TurnScope::default(),
            AgentInput::user(request.message, ModelRef::new(provider_id, model_id)),
        )
        .await
        .map_err(ApiError::from)?;
    let (outcome_name, summary) = match outcome {
        TurnOutcome::Completed(summary) => ("completed", summary),
        TurnOutcome::MaxStepsReached { partial } => ("max_steps_reached", partial),
    };
    Ok(Json(ChatResponse::from_summary(outcome_name, summary)))
}

/// Request body for `PUT /api/credentials/{id}`.
#[derive(Debug, Deserialize)]
pub(crate) struct SetCredentialRequest {
    /// Non-empty secret value.
    pub(crate) value: String,
}

/// Safe credential description returned by the HTTP API.
#[derive(Debug, Serialize)]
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
    Path(id): Path<String>,
) -> Result<Json<CredentialInfoResponse>, ApiError> {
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
    Path(id): Path<String>,
    Json(request): Json<SetCredentialRequest>,
) -> Result<Json<CredentialInfoResponse>, ApiError> {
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
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let id = CredentialId::new(id).map_err(ApiError::from)?;
    state.credentials.unset(&id).await.map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

/// API error mapped to a JSON error body.
#[derive(Debug)]
pub(crate) enum ApiError {
    BadRequest(String),
    Agent(AgentError),
    Credential(CredentialError),
}

/// Error response body.
#[derive(Debug, Serialize)]
struct ErrorResponse {
    error: ErrorDetail,
}

/// Error detail serialized in [`ErrorResponse`].
#[derive(Debug, Serialize)]
struct ErrorDetail {
    code: &'static str,
    message: String,
}

impl From<AgentError> for ApiError {
    fn from(error: AgentError) -> Self {
        Self::Agent(error)
    }
}

impl From<CredentialError> for ApiError {
    fn from(error: CredentialError) -> Self {
        Self::Credential(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, "bad_request", message),
            Self::Agent(AgentError::Model(ModelError::ProviderNotFound { .. })) => (
                StatusCode::NOT_FOUND,
                "provider_not_found",
                "provider not found".to_owned(),
            ),
            Self::Agent(AgentError::Model(ModelError::ModelNotFound { .. })) => (
                StatusCode::NOT_FOUND,
                "model_not_found",
                "model not found".to_owned(),
            ),
            Self::Agent(AgentError::Model(ModelError::ModelDisabled { .. })) => (
                StatusCode::CONFLICT,
                "model_disabled",
                "model is disabled".to_owned(),
            ),
            Self::Agent(AgentError::Model(ModelError::CredentialUnavailable)) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "missing_credential",
                "credential unavailable".to_owned(),
            ),
            Self::Agent(AgentError::Model(
                error @ (ModelError::InvalidConfiguration
                | ModelError::UnsupportedCapability
                | ModelError::UnsupportedProtocol { .. }
                | ModelError::Internal),
            )) => {
                tracing::error!(error = %error, "model configuration failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "model_configuration_error",
                    "model configuration error".to_owned(),
                )
            }
            Self::Agent(AgentError::Model(error @ ModelError::RateLimited)) => (
                StatusCode::TOO_MANY_REQUESTS,
                "upstream_rate_limited",
                error.to_string(),
            ),
            Self::Agent(AgentError::Model(error @ ModelError::Timeout)) => (
                StatusCode::GATEWAY_TIMEOUT,
                "upstream_timeout",
                error.to_string(),
            ),
            Self::Agent(AgentError::Model(error)) => {
                tracing::error!(error = %error, "model request failed");
                let code = match error {
                    ModelError::AuthenticationFailed => "upstream_authentication_failed",
                    ModelError::Transport => "upstream_transport_error",
                    _ => "upstream_error",
                };
                (StatusCode::BAD_GATEWAY, code, error.to_string())
            }
            Self::Agent(AgentError::UnknownTool { name }) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "unknown_tool",
                format!("model requested unknown tool `{name}`"),
            ),
            Self::Agent(AgentError::InvalidStream(message)) => {
                (StatusCode::BAD_GATEWAY, "invalid_stream", message)
            }
            Self::Agent(AgentError::Cancelled) => (
                StatusCode::REQUEST_TIMEOUT,
                "cancelled",
                "agent execution cancelled".to_owned(),
            ),
            Self::Agent(AgentError::DeadlineExceeded) => (
                StatusCode::GATEWAY_TIMEOUT,
                "deadline_exceeded",
                "agent execution deadline exceeded".to_owned(),
            ),
            Self::Credential(CredentialError::InvalidId(message)) => {
                (StatusCode::BAD_REQUEST, "invalid_credential_id", message)
            }
            Self::Credential(CredentialError::Store(message)) => {
                tracing::error!(error = %message, "credential store operation failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "credential_store_error",
                    message,
                )
            }
        };
        let body = ErrorResponse {
            error: ErrorDetail { code, message },
        };
        (status, Json(body)).into_response()
    }
}
