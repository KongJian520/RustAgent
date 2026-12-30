//! API error mapping and JSON error envelopes.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use harness_core::presets::PresetError;
use harness_core::provider::{ProviderError, ProviderStoreError};
use harness_core::{
    AgentError, CredentialError, McpError, ModelError, ToolPolicyError, WorkspacePolicyError,
};
use serde::Serialize;
use ts_rs::TS;

use harness_core::sessions::SessionRuntimeError;

pub(super) async fn api_not_found() -> Response {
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

pub(super) async fn method_not_allowed() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        Json(ErrorResponse {
            error: ErrorDetail {
                code: "method_not_allowed",
                message: "method not allowed".to_owned(),
                details: BTreeMap::new(),
            },
        }),
    )
        .into_response()
}

/// API error mapped to a JSON error body.
#[derive(Debug)]
pub(crate) enum ApiError {
    BadRequest(String),
    Internal(String),
    InvalidPreset(String),
    Preset(PresetError),
    Provider(ProviderError),
    ProviderStore(ProviderStoreError),
    RequestBody(JsonRejection),
    Path(PathRejection),
    Query(QueryRejection),
    Agent(AgentError),
    Credential(CredentialError),
    Session(SessionRuntimeError),
    WorkspacePolicy(WorkspacePolicyError),
    ToolPolicy(ToolPolicyError),
    Mcp(McpError),
}

/// Error response body.
#[derive(Debug, Serialize, TS)]
#[ts(rename = "ApiErrorEnvelope")]
pub(crate) struct ErrorResponse {
    error: ErrorDetail,
}

/// Error detail serialized in [`ErrorResponse`].
#[derive(Debug, Serialize, TS)]
#[ts(rename = "ApiErrorDetail")]
pub(crate) struct ErrorDetail {
    code: &'static str,
    message: String,
    #[ts(type = "Record<string, string>")]
    details: BTreeMap<String, String>,
}

impl From<AgentError> for ApiError {
    fn from(error: AgentError) -> Self {
        Self::Agent(error)
    }
}

impl From<PresetError> for ApiError {
    fn from(error: PresetError) -> Self {
        Self::Preset(error)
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

impl From<WorkspacePolicyError> for ApiError {
    fn from(error: WorkspacePolicyError) -> Self {
        Self::WorkspacePolicy(error)
    }
}

impl From<ToolPolicyError> for ApiError {
    fn from(error: ToolPolicyError) -> Self {
        Self::ToolPolicy(error)
    }
}

impl From<McpError> for ApiError {
    fn from(error: McpError) -> Self {
        Self::Mcp(error)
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

impl From<QueryRejection> for ApiError {
    fn from(rejection: QueryRejection) -> Self {
        Self::Query(rejection)
    }
}

impl ApiError {
    fn response_parts(self) -> (StatusCode, &'static str, String) {
        match self {
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, "bad_request", message),
            Self::Internal(message) => {
                tracing::error!(error = %message, "internal server error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "internal server error".to_owned(),
                )
            }
            Self::InvalidPreset(message) => (StatusCode::BAD_REQUEST, "invalid_preset", message),
            Self::Preset(error) => Self::preset_error_parts(error),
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
            Self::Query(rejection) => Self::query_error_parts(&rejection),
            Self::Agent(error) => Self::agent_error_parts(error),
            Self::Credential(error) => Self::credential_error_parts(error),
            Self::Session(error) => Self::session_error_parts(error),
            Self::WorkspacePolicy(error) => Self::workspace_policy_error_parts(error),
            Self::ToolPolicy(error) => Self::tool_policy_error_parts(error),
            Self::Mcp(error) => Self::mcp_error_parts(error),
        }
    }

    fn mcp_error_parts(error: McpError) -> (StatusCode, &'static str, String) {
        match error {
            McpError::InvalidConfig(message) => {
                (StatusCode::BAD_REQUEST, "invalid_mcp_config", message)
            }
            McpError::NotFound(message) => (StatusCode::NOT_FOUND, "mcp_server_not_found", message),
            McpError::Transport(message) => {
                (StatusCode::BAD_GATEWAY, "mcp_transport_error", message)
            }
            McpError::Store(message) => {
                tracing::error!(error = %message, "MCP config store operation failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "mcp_store_error",
                    "MCP config store operation failed".to_owned(),
                )
            }
        }
    }

    fn tool_policy_error_parts(error: ToolPolicyError) -> (StatusCode, &'static str, String) {
        match error {
            ToolPolicyError::InvalidRule(message) => {
                (StatusCode::BAD_REQUEST, "invalid_tool_policy", message)
            }
            ToolPolicyError::ApprovalNotFound(message) => {
                (StatusCode::NOT_FOUND, "approval_not_found", message)
            }
            ToolPolicyError::Store(message) => {
                tracing::error!(error = %message, "tool permission store operation failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "tool_policy_store_error",
                    "tool permission store operation failed".to_owned(),
                )
            }
        }
    }

    fn workspace_policy_error_parts(
        error: WorkspacePolicyError,
    ) -> (StatusCode, &'static str, String) {
        match error {
            WorkspacePolicyError::InvalidPath(message) => {
                (StatusCode::BAD_REQUEST, "invalid_workspace_policy", message)
            }
            WorkspacePolicyError::Store(message) => {
                tracing::error!(error = %message, "workspace policy store operation failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "workspace_policy_store_error",
                    "workspace policy store operation failed".to_owned(),
                )
            }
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
            SessionRuntimeError::InvalidTurn(message) => {
                (StatusCode::BAD_REQUEST, "invalid_turn", message)
            }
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
            SessionRuntimeError::InvalidUpdate(message) => {
                (StatusCode::BAD_REQUEST, "invalid_session_update", message)
            }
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

    fn preset_error_parts(error: PresetError) -> (StatusCode, &'static str, String) {
        match error {
            PresetError::Invalid(message) => (StatusCode::BAD_REQUEST, "invalid_preset", message),
            PresetError::AlreadyExists(id) => (
                StatusCode::CONFLICT,
                "preset_exists",
                format!("preset `{id}` already exists"),
            ),
            PresetError::NotFound(id) => (
                StatusCode::NOT_FOUND,
                "preset_not_found",
                format!("preset `{id}` not found"),
            ),
            PresetError::Builtin(id) => (
                StatusCode::CONFLICT,
                "preset_builtin",
                format!("built-in preset `{id}` is read-only"),
            ),
            PresetError::Store(message) => {
                tracing::error!(error = %message, "preset store operation failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "preset_store_error",
                    "preset store operation failed".to_owned(),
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
                "invalid_path_parameter",
                "request path parameter is invalid".to_owned(),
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

    fn query_error_parts(rejection: &QueryRejection) -> (StatusCode, &'static str, String) {
        let status = rejection.status();
        if status == StatusCode::BAD_REQUEST {
            (
                status,
                "invalid_query",
                "query parameters are invalid".to_owned(),
            )
        } else {
            tracing::error!(status = %status, "request query extraction failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "request query could not be parsed".to_owned(),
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
            AgentError::IncompleteResponse(reason) => (
                StatusCode::BAD_GATEWAY,
                "incomplete_model_response",
                format!("model response did not complete: {reason}"),
            ),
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
                    "credential store operation failed".to_owned(),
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

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;

    use super::ApiError;

    #[test]
    fn internal_error_redacts_underlying_message_from_client_response() {
        let (status, code, message) =
            ApiError::Internal("sqlite path /secret/state.db failed".to_owned()).response_parts();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(code, "internal_error");
        assert_eq!(message, "internal server error");
        assert!(!message.contains("state.db"));
    }
}
