//! Axum routes, handlers, and API error responses.

mod events;
mod providers;
mod sessions;

use std::collections::BTreeMap;

use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use harness_core::provider::{ProviderError, ProviderStoreError};
use harness_core::{
    AgentError, AgentInput, CredentialError, CredentialId, CredentialInfo, ModelError, ModelId,
    ModelRef, ProviderId, SecretString, TokenUsage, TurnOutcome, TurnScope, TurnSummary,
};
use serde::{Deserialize, Serialize};

use crate::frontend;
use crate::presets::PresetInfo;
use crate::sessions::SessionRuntimeError;
use crate::state::AppState;

/// Builds the application router.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/api/chat", post(chat))
        .route("/api/presets", get(list_presets))
        .route("/api/events", get(events::stream_events))
        .route(
            "/api/sessions",
            get(sessions::list_sessions).post(sessions::create_session),
        )
        .route(
            "/api/sessions/{id}",
            get(sessions::get_session).delete(sessions::delete_session),
        )
        .route("/api/sessions/{id}/inbox", post(sessions::submit_inbox))
        .route(
            "/api/sessions/{id}/compact",
            post(sessions::compact_session),
        )
        .route(
            "/api/sessions/{id}/control",
            post(sessions::control_session),
        )
        .route(
            "/api/providers",
            get(providers::list_providers).post(providers::create_provider),
        )
        .route(
            "/api/providers/discover-models",
            post(providers::discover_models),
        )
        .route(
            "/api/providers/{provider_id}",
            get(providers::get_provider)
                .put(providers::update_provider)
                .delete(providers::delete_provider),
        )
        .route(
            "/api/credentials/{id}",
            get(describe_credential)
                .put(set_credential)
                .delete(unset_credential),
        )
        .route("/api", any(api_not_found))
        .route("/api/{*rest}", any(api_not_found))
        .fallback(frontend::serve)
        .with_state(state)
}

async fn api_not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(ErrorResponse {
            error: ErrorDetail {
                code: "not_found",
                message: "API endpoint not found".to_owned(),
                details: BTreeMap::new(),
            },
        }),
    )
        .into_response()
}

/// Health check response body.
#[derive(Debug, Serialize)]
struct HealthResponse {
    status: &'static str,
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse { status: "ok" })
}

/// Response body for `GET /api/presets`.
#[derive(Debug, Serialize)]
struct PresetListResponse {
    presets: Vec<PresetInfo>,
}

async fn list_presets(State(state): State<AppState>) -> Json<PresetListResponse> {
    Json(PresetListResponse {
        presets: state.presets.definitions(),
    })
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

    let model_ref = ModelRef::new(provider_id, model_id);
    let mut input = AgentInput::user(request.message, model_ref.clone());
    if let Some(budget) = AppState::resolve_context_budget(&state.providers, &model_ref) {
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
    InvalidPreset(String),
    Provider(ProviderError),
    ProviderStore(ProviderStoreError),
    RequestBody(JsonRejection),
    Path(PathRejection),
    Agent(AgentError),
    Credential(CredentialError),
    Session(SessionRuntimeError),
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
    details: BTreeMap<String, String>,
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

impl From<SessionRuntimeError> for ApiError {
    fn from(error: SessionRuntimeError) -> Self {
        Self::Session(error)
    }
}

impl From<ProviderError> for ApiError {
    fn from(error: ProviderError) -> Self {
        Self::Provider(error)
    }
}

impl From<ProviderStoreError> for ApiError {
    fn from(error: ProviderStoreError) -> Self {
        Self::ProviderStore(error)
    }
}

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> Self {
        Self::RequestBody(rejection)
    }
}

impl From<PathRejection> for ApiError {
    fn from(rejection: PathRejection) -> Self {
        Self::Path(rejection)
    }
}

impl ApiError {
    fn response_parts(self) -> (StatusCode, &'static str, String) {
        match self {
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, "bad_request", message),
            Self::InvalidPreset(message) => (StatusCode::BAD_REQUEST, "invalid_preset", message),
            Self::Provider(error) => Self::provider_error_parts(error),
            Self::ProviderStore(error) => {
                tracing::error!(error = %error, "provider snapshot failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "provider_store_error",
                    "provider store operation failed".to_owned(),
                )
            }
            Self::RequestBody(rejection) => Self::request_body_error_parts(&rejection),
            Self::Path(rejection) => Self::path_error_parts(&rejection),
            Self::Agent(error) => Self::agent_error_parts(error),
            Self::Credential(error) => Self::credential_error_parts(error),
            Self::Session(error) => Self::session_error_parts(error),
        }
    }

    fn session_error_parts(error: SessionRuntimeError) -> (StatusCode, &'static str, String) {
        match error {
            SessionRuntimeError::NotFound(_) => (
                StatusCode::NOT_FOUND,
                "session_not_found",
                "session not found".to_owned(),
            ),
            SessionRuntimeError::AlreadyExists(_) => (
                StatusCode::CONFLICT,
                "session_already_exists",
                "session already exists".to_owned(),
            ),
            SessionRuntimeError::Archived(_) => (
                StatusCode::CONFLICT,
                "session_archived",
                "session is archived".to_owned(),
            ),
            SessionRuntimeError::ActorStopped => (
                StatusCode::SERVICE_UNAVAILABLE,
                "session_unavailable",
                "session runtime unavailable".to_owned(),
            ),
            SessionRuntimeError::Busy(_) => (
                StatusCode::CONFLICT,
                "session_busy",
                "session has an active turn".to_owned(),
            ),
            SessionRuntimeError::NothingToCompact(_) => (
                StatusCode::CONFLICT,
                "nothing_to_compact",
                "nothing to compact".to_owned(),
            ),
            SessionRuntimeError::CompactionUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "compaction_unavailable",
                "compaction is unavailable".to_owned(),
            ),
            SessionRuntimeError::Compaction(error) => Self::agent_error_parts(error),
            SessionRuntimeError::Store(error) => {
                tracing::error!(error = %error, "session store operation failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "session_store_error",
                    "session store operation failed".to_owned(),
                )
            }
        }
    }

    fn provider_error_parts(error: ProviderError) -> (StatusCode, &'static str, String) {
        match error {
            ProviderError::NotFound(_) => (
                StatusCode::NOT_FOUND,
                "provider_not_found",
                "provider not found".to_owned(),
            ),
            ProviderError::AlreadyExists(_) => (
                StatusCode::CONFLICT,
                "provider_already_exists",
                "provider already exists".to_owned(),
            ),
            ProviderError::InvalidId(_) => (
                StatusCode::BAD_REQUEST,
                "invalid_provider_id",
                "provider id is invalid".to_owned(),
            ),
            ProviderError::InvalidConfiguration(_) => (
                StatusCode::BAD_REQUEST,
                "invalid_provider_configuration",
                "provider configuration is invalid".to_owned(),
            ),
            ProviderError::UnsupportedVersion(_) => (
                StatusCode::BAD_REQUEST,
                "unsupported_provider_version",
                "provider configuration version is not supported".to_owned(),
            ),
            ProviderError::CredentialConflict { .. } => (
                StatusCode::CONFLICT,
                "credential_conflict",
                "credential is already used by another provider".to_owned(),
            ),
            ProviderError::CredentialNotBound => (
                StatusCode::CONFLICT,
                "credential_not_bound",
                "provider has no credential binding".to_owned(),
            ),
            error @ ProviderError::StoreIo(_) => {
                tracing::error!(error = %error, "provider store operation failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "provider_store_error",
                    "provider store operation failed".to_owned(),
                )
            }
        }
    }

    fn request_body_error_parts(rejection: &JsonRejection) -> (StatusCode, &'static str, String) {
        let status = rejection.status();
        let (code, message) = match status {
            StatusCode::UNSUPPORTED_MEDIA_TYPE => (
                "unsupported_media_type",
                "Content-Type must be application/json",
            ),
            StatusCode::BAD_REQUEST => ("invalid_json", "request body is not valid JSON"),
            _ => ("invalid_request_body", "request body is invalid"),
        };
        (status, code, message.to_owned())
    }

    fn path_error_parts(rejection: &PathRejection) -> (StatusCode, &'static str, String) {
        let status = rejection.status();
        if status == StatusCode::BAD_REQUEST {
            (
                status,
                "invalid_provider_id",
                "provider id is invalid".to_owned(),
            )
        } else {
            tracing::error!(status = %status, "request path extraction failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "request path could not be parsed".to_owned(),
            )
        }
    }

    fn agent_error_parts(error: AgentError) -> (StatusCode, &'static str, String) {
        match error {
            AgentError::Model(ModelError::ProviderNotFound { .. }) => (
                StatusCode::NOT_FOUND,
                "provider_not_found",
                "provider not found".to_owned(),
            ),
            AgentError::Model(ModelError::ModelNotFound { .. }) => (
                StatusCode::NOT_FOUND,
                "model_not_found",
                "model not found".to_owned(),
            ),
            AgentError::Model(ModelError::ModelDisabled { .. }) => (
                StatusCode::CONFLICT,
                "model_disabled",
                "model is disabled".to_owned(),
            ),
            AgentError::Model(ModelError::CredentialUnavailable) => (
                StatusCode::SERVICE_UNAVAILABLE,
                "missing_credential",
                "credential unavailable".to_owned(),
            ),
            AgentError::Model(
                error @ (ModelError::InvalidConfiguration
                | ModelError::UnsupportedCapability
                | ModelError::UnsupportedProtocol { .. }
                | ModelError::Internal),
            ) => {
                tracing::error!(error = %error, "model configuration failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "model_configuration_error",
                    "model configuration error".to_owned(),
                )
            }
            AgentError::Model(error @ ModelError::RateLimited) => (
                StatusCode::TOO_MANY_REQUESTS,
                "upstream_rate_limited",
                error.to_string(),
            ),
            AgentError::Model(error @ ModelError::Timeout) => (
                StatusCode::GATEWAY_TIMEOUT,
                "upstream_timeout",
                error.to_string(),
            ),
            AgentError::Model(error) => {
                tracing::error!(error = %error, "model request failed");
                let code = match error {
                    ModelError::AuthenticationFailed => "upstream_authentication_failed",
                    ModelError::Transport => "upstream_transport_error",
                    _ => "upstream_error",
                };
                (StatusCode::BAD_GATEWAY, code, error.to_string())
            }
            AgentError::UnknownTool { name } => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "unknown_tool",
                format!("model requested unknown tool `{name}`"),
            ),
            AgentError::InvalidStream(message) => {
                (StatusCode::BAD_GATEWAY, "invalid_stream", message)
            }
            error @ AgentError::ContextBudgetExceeded { .. } => (
                StatusCode::BAD_REQUEST,
                "context_budget_exceeded",
                error.to_string(),
            ),
            AgentError::InvalidMessageSequence(message) => {
                (StatusCode::BAD_REQUEST, "invalid_message_sequence", message)
            }
            AgentError::Cancelled => (
                StatusCode::REQUEST_TIMEOUT,
                "cancelled",
                "agent execution cancelled".to_owned(),
            ),
            AgentError::DeadlineExceeded => (
                StatusCode::GATEWAY_TIMEOUT,
                "deadline_exceeded",
                "agent execution deadline exceeded".to_owned(),
            ),
        }
    }

    fn credential_error_parts(error: CredentialError) -> (StatusCode, &'static str, String) {
        match error {
            CredentialError::InvalidId(message) => {
                (StatusCode::BAD_REQUEST, "invalid_credential_id", message)
            }
            CredentialError::Store(message) => {
                tracing::error!(error = %message, "credential store operation failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "credential_store_error",
                    message,
                )
            }
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = self.response_parts();
        let body = ErrorResponse {
            error: ErrorDetail {
                code,
                message,
                details: BTreeMap::new(),
            },
        };
        (status, Json(body)).into_response()
    }
}
