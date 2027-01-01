//! HTTP handlers for session CRUD, inbox submission, and turn control.

use axum::Json;
use axum::Router;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use harness_core::sessions::{CompactionOutcome, SessionUpdate};
use harness_core::{
    BranchPoint, CompactionRecord, ContentPart, ContextUsage, ConversationTreeNodeSummary,
    ImagePart, Message, ModelId, ModelRef, PresetId, ProviderId, ReasoningEffort, Role, SessionId,
    SessionRecord, SessionStatus, SessionSummary, SessionUsage, TokenUsage, TurnId, TurnStatus,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::session_files::{
    SESSION_FILE_UPLOAD_LIMIT_BYTES, delete_session_file, upload_session_files,
};
use super::{events, tool_permissions};
use crate::api::ApiError;
use crate::session_workspace::SessionWorkspaces;
use crate::state::AppState;

pub(super) fn router() -> Router<AppState> {
    const INBOX_BODY_LIMIT_BYTES: usize = 48 * 1024 * 1024;
    Router::new()
        .route("/", get(list_sessions).post(create_session))
        .route(
            "/{id}",
            get(get_session)
                .patch(update_session)
                .delete(delete_session),
        )
        .route(
            "/{id}/inbox",
            post(submit_inbox).layer(DefaultBodyLimit::max(INBOX_BODY_LIMIT_BYTES)),
        )
        .route("/{id}/inbox/{turn_id}", delete(withdraw_queued_inbox))
        .route(
            "/{id}/files",
            post(upload_session_files)
                .layer(DefaultBodyLimit::max(SESSION_FILE_UPLOAD_LIMIT_BYTES)),
        )
        .route("/{id}/files/{name}", delete(delete_session_file))
        .route("/{id}/events", get(events::stream_events))
        .nest(
            "/{id}/approvals",
            tool_permissions::session_approvals_router(),
        )
        .route("/{id}/compact", post(compact_session))
        .route("/{id}/control", post(control_session))
        .route("/{id}/regenerate", post(regenerate_session))
        .route("/{id}/branches/select", post(select_branch))
        .route("/{id}/branches/fork", post(fork_branch))
        .route("/{id}/branches/{turn_id}", delete(prune_branch))
        .route("/{id}/todos", delete(clear_todos))
}

/// Query parameters for `GET /api/sessions`.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct ListSessionsQuery {
    /// Maximum number of sessions to return.
    #[serde(default)]
    pub(crate) limit: Option<usize>,
    /// Number of sessions to skip.
    #[serde(default)]
    pub(crate) offset: Option<usize>,
}

/// Request body for `POST /api/sessions`.
#[derive(Debug, Deserialize, TS)]
pub(crate) struct CreateSessionRequest {
    /// Session identifier.
    pub(crate) id: String,
    /// Optional human-readable title.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) title: Option<String>,
    /// Optional agent preset identifier (defaults to `standard`).
    #[serde(default)]
    #[ts(optional)]
    pub(crate) preset_id: Option<String>,
    /// Default provider identifier for this session.
    pub(crate) provider_id: String,
    /// Default model identifier within the provider.
    pub(crate) model: String,
    /// Optional workspace root directory; defaults to the configured workspace.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) workspace_root: Option<String>,
    /// Optional additional host directories authorized for this session.
    #[serde(default)]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub(crate) extra_roots: Vec<String>,
    /// Optional system prompt override for this session.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) system_prompt_override: Option<String>,
}

/// Per-turn reasoning effort override accepted by `POST /api/sessions/{id}/inbox`.
#[derive(Debug, Clone, Copy, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "ReasoningEffort")]
pub(crate) enum ReasoningEffortRequest {
    None,
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

impl From<ReasoningEffortRequest> for ReasoningEffort {
    fn from(value: ReasoningEffortRequest) -> Self {
        match value {
            ReasoningEffortRequest::None => Self::Zero,
            ReasoningEffortRequest::Minimal => Self::Minimal,
            ReasoningEffortRequest::Low => Self::Low,
            ReasoningEffortRequest::Medium => Self::Medium,
            ReasoningEffortRequest::High => Self::High,
            ReasoningEffortRequest::Xhigh => Self::XHigh,
            ReasoningEffortRequest::Max => Self::Max,
        }
    }
}

/// Request body for `POST /api/sessions/{id}/inbox`.
#[derive(Debug, Deserialize, TS)]
pub(crate) struct SubmitInboxRequest {
    /// User message content.
    pub(crate) content: String,
    /// Optional provider override for this turn.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) provider_id: Option<String>,
    /// Optional model override for this turn.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) model: Option<String>,
    /// Optional per-turn reasoning effort override.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) reasoning_effort: Option<ReasoningEffortRequest>,
    /// Optional image attachments appended after the user text.
    #[serde(default)]
    #[ts(as = "Option<Vec<ImageInputRequest>>", optional)]
    pub(crate) images: Vec<ImageInputRequest>,
}

/// Request body for one inline image attachment.
#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "ImageInput")]
pub(crate) struct ImageInputRequest {
    /// Image MIME type (`image/png`, `image/jpeg`, `image/webp`, or `image/gif`).
    pub(crate) mime_type: String,
    /// Base64-encoded image bytes without a data URL prefix.
    pub(crate) data_base64: String,
    /// Optional original filename.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) name: Option<String>,
}

/// Response body for `POST /api/sessions/{id}/inbox`.
#[derive(Debug, Serialize, TS)]
pub(crate) struct SubmitInboxResponse {
    pub(crate) session_id: String,
    pub(crate) turn_id: String,
}

/// Request body for `POST /api/sessions/{id}/control`.
#[derive(Debug, Deserialize, TS)]
pub(crate) struct ControlSessionRequest {
    /// Control action (`stop`).
    #[ts(type = "\"stop\"")]
    pub(crate) action: String,
}

/// Response body for `POST /api/sessions/{id}/control`.
#[derive(Debug, Serialize, TS)]
pub(crate) struct ControlSessionResponse {
    /// Queued turn IDs drained from the session inbox when stopping.
    pub(crate) withdrawn_turn_ids: Vec<String>,
}

/// Response body for `DELETE /api/sessions/{id}/inbox/{turn_id}`.
#[derive(Debug, Serialize, TS)]
pub(crate) struct WithdrawQueuedResponse {
    /// Whether the queued turn was still pending in the inbox and removed.
    pub(crate) withdrawn: bool,
}

/// Request body for `POST /api/sessions/{id}/regenerate`.
#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegenerateSessionRequest {
    /// Turn whose user message should be regenerated; omitted selects the latest turn.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) turn_id: Option<String>,
    /// Optional replacement user message text (creates a new sibling branch when editing).
    #[serde(default)]
    #[ts(optional)]
    pub(crate) content: Option<String>,
    /// Optional per-turn reasoning effort override for the new branch.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) reasoning_effort: Option<ReasoningEffortRequest>,
}

/// Request body for `POST /api/sessions/{id}/branches/select`.
#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct SelectBranchRequest {
    /// Turn id to activate at its branch point.
    pub(crate) turn_id: String,
}

/// Request body for `POST /api/sessions/{id}/branches/fork`.
#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct ForkBranchRequest {
    /// Parent turn id under which the next message will fork a new branch.
    pub(crate) parent_turn_id: String,
}

/// Request body for `PATCH /api/sessions/{id}`.
///
/// Omitted fields stay unchanged. For `title`, an empty or whitespace-only
/// string clears the title.
#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateSessionRequest {
    /// New human-readable title; empty string clears it.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) title: Option<String>,
    /// New lifecycle status (`active` or `archived`).
    #[serde(default)]
    #[ts(optional, as = "Option<SessionStatus>")]
    pub(crate) status: Option<String>,
    /// New agent preset identifier.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) preset_id: Option<String>,
    /// New default provider identifier; must be paired with `model`.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) provider_id: Option<String>,
    /// New default model identifier; must be paired with `provider_id`.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) model: Option<String>,
    /// New workspace root directory.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) workspace_root: Option<String>,
    /// Replacement list of additional host directories authorized for this session.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) extra_roots: Option<Vec<String>>,
    /// New system prompt override; an empty string clears it.
    #[serde(default)]
    #[ts(optional)]
    pub(crate) system_prompt_override: Option<String>,
}

/// Serialized session summary.
#[derive(Debug, Serialize, TS)]
#[ts(rename = "SessionSummary")]
pub(crate) struct SessionSummaryResponse {
    pub(crate) id: String,
    pub(crate) preset_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub(crate) title: Option<String>,
    #[ts(as = "SessionStatus")]
    pub(crate) status: &'static str,
    #[ts(as = "TurnStatus")]
    pub(crate) turn_status: &'static str,
    pub(crate) provider_id: String,
    pub(crate) model: String,
    pub(crate) workspace_root: String,
    pub(crate) workspace_managed: bool,
    pub(crate) extra_roots: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub(crate) system_prompt_override: Option<String>,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
}

impl SessionSummaryResponse {
    fn from_summary(summary: SessionSummary, workspaces: &SessionWorkspaces) -> Self {
        let workspace_managed = workspaces.is_managed(&summary.id, &summary.workspace_root);
        Self {
            id: summary.id.as_str().to_owned(),
            preset_id: summary.preset_id.as_str().to_owned(),
            title: summary.title,
            status: summary.status.as_str(),
            turn_status: summary.turn_status.as_str(),
            provider_id: summary.model.provider_id.as_str().to_owned(),
            model: summary.model.model_id.as_str().to_owned(),
            workspace_root: summary.workspace_root.to_string_lossy().into_owned(),
            workspace_managed,
            extra_roots: summary
                .extra_roots
                .into_iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
            system_prompt_override: summary.system_prompt_override,
            created_at: summary.created_at.to_string(),
            updated_at: summary.updated_at.to_string(),
        }
    }
}

/// Serialized message item for session snapshot responses.
#[derive(Debug, Serialize, TS)]
#[ts(rename = "Message")]
pub(crate) struct MessageResponse {
    #[ts(as = "Role")]
    pub(crate) role: &'static str,
    pub(crate) parts: Vec<ContentPartResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub(crate) usage: Option<TokenUsageResponse>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub(crate) turn_id: Option<String>,
}

impl From<Message> for MessageResponse {
    fn from(message: Message) -> Self {
        Self {
            role: message.role.as_str(),
            parts: message
                .parts
                .into_iter()
                .map(ContentPartResponse::from)
                .collect(),
            usage: message.usage.map(TokenUsageResponse::from),
            turn_id: message.turn_id.map(|turn_id| turn_id.as_str().to_owned()),
        }
    }
}

/// Serialized content part inside [`MessageResponse`].
#[derive(Debug, Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(rename = "ContentPart")]
pub(crate) enum ContentPartResponse {
    Text {
        text: String,
    },
    Reasoning {
        text: String,
    },
    ToolCall {
        call_id: String,
        name: String,
        #[ts(type = "unknown")]
        arguments: serde_json::Value,
    },
    ToolResult {
        call_id: String,
        name: String,
        content: String,
        is_error: bool,
    },
    Image {
        mime_type: String,
        data_base64: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        name: Option<String>,
    },
}

impl From<ContentPart> for ContentPartResponse {
    fn from(part: ContentPart) -> Self {
        match part {
            ContentPart::Text(text) => Self::Text { text },
            ContentPart::Reasoning(text) => Self::Reasoning { text },
            ContentPart::ToolCall(call) => Self::ToolCall {
                call_id: call.call_id,
                name: call.name,
                arguments: call.arguments,
            },
            ContentPart::ToolResult {
                call_id,
                name,
                content,
                is_error,
            } => Self::ToolResult {
                call_id,
                name,
                content,
                is_error,
            },
            ContentPart::Image(image) => Self::Image {
                mime_type: image.mime_type,
                data_base64: image.data_base64,
                name: image.name,
            },
        }
    }
}

/// Serialized token usage counters.
#[derive(Debug, Serialize, TS)]
#[ts(rename = "TokenUsage")]
pub(crate) struct TokenUsageResponse {
    #[serde(rename = "prompt_tokens")]
    #[ts(type = "number")]
    pub(crate) prompt: u64,
    #[serde(rename = "completion_tokens")]
    #[ts(type = "number")]
    pub(crate) completion: u64,
    #[serde(rename = "total_tokens")]
    #[ts(type = "number")]
    pub(crate) total: u64,
    #[serde(rename = "cached_tokens")]
    #[ts(type = "number")]
    pub(crate) cached: u64,
    #[serde(rename = "cache_creation_tokens")]
    #[ts(type = "number")]
    pub(crate) cache_creation: u64,
    #[serde(rename = "reasoning_tokens")]
    #[ts(type = "number")]
    pub(crate) reasoning: u64,
}

impl From<TokenUsage> for TokenUsageResponse {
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

/// Serialized most-recent single-call context usage.
#[derive(Debug, Serialize, TS)]
#[ts(rename = "ContextUsage")]
pub(crate) struct ContextUsageResponse {
    pub(crate) turn_id: String,
    pub(crate) provider_id: String,
    pub(crate) model_id: String,
    pub(crate) usage: TokenUsageResponse,
}

impl From<ContextUsage> for ContextUsageResponse {
    fn from(ctx: ContextUsage) -> Self {
        Self {
            turn_id: ctx.turn_id.as_str().to_owned(),
            provider_id: ctx.model.provider_id.as_str().to_owned(),
            model_id: ctx.model.model_id.as_str().to_owned(),
            usage: TokenUsageResponse::from(ctx.usage),
        }
    }
}

/// Serialized session token usage projection.
#[derive(Debug, Serialize, TS)]
#[ts(rename = "SessionUsage")]
pub(crate) struct SessionUsageResponse {
    pub(crate) total: TokenUsageResponse,
    pub(crate) last_context: Option<ContextUsageResponse>,
}

impl From<SessionUsage> for SessionUsageResponse {
    fn from(usage: SessionUsage) -> Self {
        Self {
            total: TokenUsageResponse::from(usage.total),
            last_context: usage.last_context.map(ContextUsageResponse::from),
        }
    }
}

/// Serialized conversation compaction projection.
#[derive(Debug, Serialize, TS)]
#[ts(rename = "ContextCompaction")]
pub(crate) struct CompactionResponse {
    pub(crate) summary: String,
    #[ts(type = "number")]
    pub(crate) compacted_messages: usize,
    #[ts(type = "number")]
    pub(crate) tokens_before: u64,
    #[ts(type = "number")]
    pub(crate) tokens_after: u64,
}

impl From<CompactionRecord> for CompactionResponse {
    fn from(compaction: CompactionRecord) -> Self {
        Self {
            summary: compaction.summary,
            compacted_messages: compaction.compacted_messages,
            tokens_before: compaction.tokens_before,
            tokens_after: compaction.tokens_after,
        }
    }
}

/// Response body for `POST /api/sessions/{id}/compact`.
#[derive(Debug, Serialize, TS)]
pub(crate) struct CompactSessionResponse {
    pub(crate) session_id: String,
    pub(crate) summary: String,
    #[ts(type = "number")]
    pub(crate) compacted_messages: usize,
    #[ts(type = "number")]
    pub(crate) tokens_before: u64,
    #[ts(type = "number")]
    pub(crate) tokens_after: u64,
}

impl From<CompactionOutcome> for CompactSessionResponse {
    fn from(outcome: CompactionOutcome) -> Self {
        Self {
            session_id: outcome.session_id.as_str().to_owned(),
            summary: outcome.summary,
            compacted_messages: outcome.compacted_messages,
            tokens_before: outcome.tokens_before,
            tokens_after: outcome.tokens_after,
        }
    }
}

fn normalize_prompt(prompt: Option<String>) -> Option<String> {
    prompt
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn build_images(inputs: &[ImageInputRequest]) -> Result<Vec<ImagePart>, ApiError> {
    harness_core::validate_image_count(inputs.len()).map_err(ApiError::BadRequest)?;
    inputs
        .iter()
        .map(|input| {
            ImagePart::new(
                &input.mime_type,
                input.data_base64.clone(),
                input.name.clone(),
            )
            .map_err(ApiError::BadRequest)
        })
        .collect()
}

/// Serialized full session snapshot returned by `GET /api/sessions/{id}`.
#[derive(Debug, Serialize, TS)]
#[ts(rename = "SessionRecord")]
pub(crate) struct SessionRecordResponse {
    pub(crate) summary: SessionSummaryResponse,
    pub(crate) messages: Vec<MessageResponse>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<BranchPoint>>", optional)]
    pub(crate) branches: Vec<BranchPoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<ConversationTreeNodeSummary>>", optional)]
    pub(crate) tree_nodes: Vec<ConversationTreeNodeSummary>,
    pub(crate) usage: SessionUsageResponse,
    pub(crate) compaction: Option<CompactionResponse>,
    #[serde(default)]
    #[ts(as = "Option<harness_core::TodoList>", optional)]
    pub(crate) todos: harness_core::TodoList,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub(crate) active_turn_id: Option<String>,
    #[ts(type = "number")]
    pub(crate) last_seq: u64,
}

impl SessionRecordResponse {
    fn from_record(record: SessionRecord, workspaces: &SessionWorkspaces) -> Self {
        let branches = record.tree.active_branch_points();
        let tree_nodes = record.tree.node_summaries();
        Self {
            summary: SessionSummaryResponse::from_summary(record.summary, workspaces),
            messages: record
                .messages
                .into_iter()
                .map(MessageResponse::from)
                .collect(),
            branches,
            tree_nodes,
            usage: SessionUsageResponse::from(record.usage),
            compaction: record.compaction.map(CompactionResponse::from),
            todos: record.todos,
            active_turn_id: record
                .active_turn_id
                .map(|turn_id| turn_id.as_str().to_owned()),
            last_seq: record.last_seq,
        }
    }
}

impl ApiError {
    fn parse_session_id(value: &str) -> Result<SessionId, Self> {
        SessionId::new(value)
            .map_err(|error| Self::BadRequest(format!("invalid `session_id`: {error}")))
    }

    pub(super) fn parse_session_path(
        path: Result<Path<String>, PathRejection>,
    ) -> Result<SessionId, Self> {
        let Path(value) = path.map_err(Self::from)?;
        Self::parse_session_id(&value)
    }

    fn parse_model_ref(provider_id: String, model: String) -> Result<ModelRef, Self> {
        let provider_id = ProviderId::new(provider_id)
            .map_err(|error| Self::BadRequest(format!("invalid `provider_id`: {error}")))?;
        let model_id = ModelId::new(model)
            .map_err(|error| Self::BadRequest(format!("invalid `model`: {error}")))?;
        Ok(ModelRef::new(provider_id, model_id))
    }
}

pub(crate) async fn list_sessions(
    State(state): State<AppState>,
    query: Result<axum::extract::Query<ListSessionsQuery>, QueryRejection>,
) -> Result<Json<Vec<SessionSummaryResponse>>, ApiError> {
    let axum::extract::Query(query) = query.map_err(ApiError::from)?;
    if query.limit == Some(0) {
        return Err(ApiError::BadRequest(
            "`limit` must be greater than 0".to_owned(),
        ));
    }
    let sessions = state
        .sessions
        .list_sessions_page(query.offset.unwrap_or(0), query.limit)
        .await?;
    Ok(Json(
        sessions
            .into_iter()
            .map(|summary| SessionSummaryResponse::from_summary(summary, &state.workspaces))
            .collect(),
    ))
}

pub(crate) async fn create_session(
    State(state): State<AppState>,
    payload: Result<Json<CreateSessionRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<SessionSummaryResponse>), ApiError> {
    let Json(request) = payload.map_err(ApiError::from)?;
    let id = ApiError::parse_session_id(&request.id)?;
    let model = ApiError::parse_model_ref(request.provider_id, request.model)?;
    let preset_id = match request.preset_id {
        Some(raw) => PresetId::new(raw)
            .map_err(|error| ApiError::InvalidPreset(format!("invalid `preset_id`: {error}")))?,
        None => PresetId::default(),
    };
    if !state.presets.contains(&preset_id) {
        return Err(ApiError::InvalidPreset(format!(
            "unknown preset `{preset_id}`"
        )));
    }
    let now = Timestamp::now();
    let title = request
        .title
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let (workspace_root, provisioned) = if let Some(raw) = request
        .workspace_root
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        let resolved = SessionWorkspaces::resolve_custom(&raw)
            .map_err(|error| ApiError::BadRequest(format!("invalid `workspace_root`: {error}")))?;
        (resolved, None)
    } else {
        let provisioned = state.workspaces.provision_default(&id).map_err(|error| {
            ApiError::Internal(format!(
                "failed to create default session workspace: {error}"
            ))
        })?;
        let path = provisioned.path().to_path_buf();
        (path, Some(provisioned))
    };
    let extra_roots = resolve_extra_roots(request.extra_roots)?;
    let summary = SessionSummary {
        id: id.clone(),
        preset_id,
        workspace_root,
        extra_roots,
        system_prompt_override: normalize_prompt(request.system_prompt_override),
        title,
        status: SessionStatus::Active,
        turn_status: TurnStatus::Idle,
        model,
        created_at: now,
        updated_at: now,
    };
    let created = match state.sessions.create_session(summary).await {
        Ok(created) => created,
        Err(error) => {
            if let Some(provisioned) = provisioned {
                provisioned.rollback(&state.workspaces, &id);
            }
            return Err(error.into());
        }
    };
    Ok((
        StatusCode::CREATED,
        Json(SessionSummaryResponse::from_summary(
            created,
            &state.workspaces,
        )),
    ))
}

pub(crate) async fn get_session(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<SessionRecordResponse>, ApiError> {
    let id = ApiError::parse_session_path(path)?;
    let record = state
        .sessions
        .load_session(&id)
        .await?
        .ok_or(harness_core::sessions::SessionRuntimeError::NotFound(id))?;
    Ok(Json(SessionRecordResponse::from_record(
        record,
        &state.workspaces,
    )))
}

pub(crate) async fn delete_session(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let id = ApiError::parse_session_path(path)?;
    let existing_workspace = state
        .sessions
        .load_session(&id)
        .await?
        .map(|record| record.summary.workspace_root);
    state.sessions.delete_session(&id).await?;
    if let Some(workspace_root) = existing_workspace {
        state.workspaces.cleanup_if_managed(&id, &workspace_root);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn update_session(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
    payload: Result<Json<UpdateSessionRequest>, JsonRejection>,
) -> Result<Json<SessionSummaryResponse>, ApiError> {
    let id = ApiError::parse_session_path(path)?;
    let Json(request) = payload.map_err(ApiError::from)?;
    let mut update = SessionUpdate::default();
    if let Some(title) = request.title {
        let trimmed = title.trim();
        update.title = Some((!trimmed.is_empty()).then(|| trimmed.to_owned()));
    }
    if let Some(status) = request.status {
        update.status = Some(
            status
                .parse::<SessionStatus>()
                .map_err(ApiError::BadRequest)?,
        );
    }
    if let Some(preset_id) = request.preset_id {
        let preset_id = PresetId::new(preset_id)
            .map_err(|error| ApiError::InvalidPreset(format!("invalid `preset_id`: {error}")))?;
        if !state.presets.contains(&preset_id) {
            return Err(ApiError::InvalidPreset(format!(
                "unknown preset `{preset_id}`"
            )));
        }
        update.preset_id = Some(preset_id);
    }
    match (request.provider_id, request.model) {
        (Some(provider_id), Some(model)) => {
            update.model = Some(ApiError::parse_model_ref(provider_id, model)?);
        }
        (None, None) => {}
        _ => {
            return Err(ApiError::BadRequest(
                "`provider_id` and `model` must be provided together".to_owned(),
            ));
        }
    }
    if let Some(raw) = request.workspace_root {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(ApiError::BadRequest(
                "`workspace_root` must not be empty".to_owned(),
            ));
        }
        update.workspace_root =
            Some(SessionWorkspaces::resolve_custom(raw).map_err(|error| {
                ApiError::BadRequest(format!("invalid `workspace_root`: {error}"))
            })?);
    }
    if let Some(raw_roots) = request.extra_roots {
        update.extra_roots = Some(resolve_extra_roots(raw_roots)?);
    }
    if let Some(system_prompt_override) = request.system_prompt_override {
        update.system_prompt_override = Some(normalize_prompt(Some(system_prompt_override)));
    }
    let summary = state.sessions.update_session(&id, update).await?;
    Ok(Json(SessionSummaryResponse::from_summary(
        summary,
        &state.workspaces,
    )))
}

fn resolve_extra_roots(raw_roots: Vec<String>) -> Result<Vec<std::path::PathBuf>, ApiError> {
    let mut resolved = Vec::with_capacity(raw_roots.len());
    for raw in raw_roots {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ApiError::BadRequest(
                "`extra_roots` entries must not be empty".to_owned(),
            ));
        }
        let path = SessionWorkspaces::resolve_custom(trimmed)
            .map_err(|error| ApiError::BadRequest(format!("invalid `extra_roots`: {error}")))?;
        if !resolved.contains(&path) {
            resolved.push(path);
        }
    }
    Ok(resolved)
}

pub(crate) async fn submit_inbox(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
    payload: Result<Json<SubmitInboxRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<SubmitInboxResponse>), ApiError> {
    let id = ApiError::parse_session_path(path)?;
    let Json(request) = payload.map_err(ApiError::from)?;
    if request.content.trim().is_empty() && request.images.is_empty() {
        return Err(ApiError::BadRequest(
            "`content` must not be empty when no images are attached".to_owned(),
        ));
    }
    let model_override = match (request.provider_id, request.model) {
        (Some(provider_id), Some(model)) => Some(ApiError::parse_model_ref(provider_id, model)?),
        (None, None) => None,
        _ => {
            return Err(ApiError::BadRequest(
                "`provider_id` and `model` must be provided together".to_owned(),
            ));
        }
    };
    let images = build_images(&request.images)?;
    if !images.is_empty() {
        let target_model = match &model_override {
            Some(model) => model.clone(),
            None => {
                state
                    .sessions
                    .load_session(&id)
                    .await?
                    .ok_or_else(|| {
                        harness_core::sessions::SessionRuntimeError::NotFound(id.clone())
                    })?
                    .summary
                    .model
            }
        };
        if state.providers.model_supports_images(&target_model) == Some(false) {
            return Err(ApiError::BadRequest(
                "selected model does not support image input".to_owned(),
            ));
        }
    }
    let message = Message::user_with_images(Some(&request.content), images);
    let reasoning_effort = request.reasoning_effort.map(ReasoningEffort::from);
    let turn_id = state
        .sessions
        .submit_with_options(&id, message, model_override, reasoning_effort)
        .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(SubmitInboxResponse {
            session_id: id.as_str().to_owned(),
            turn_id: turn_id.as_str().to_owned(),
        }),
    ))
}

pub(crate) async fn compact_session(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<CompactSessionResponse>, ApiError> {
    let id = ApiError::parse_session_path(path)?;
    let outcome = state.sessions.compact(&id).await?;
    Ok(Json(CompactSessionResponse::from(outcome)))
}

pub(crate) async fn regenerate_session(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
    payload: Result<Json<RegenerateSessionRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<SubmitInboxResponse>), ApiError> {
    let id = ApiError::parse_session_path(path)?;
    let Json(request) = payload.map_err(ApiError::from)?;
    let turn_id = request
        .turn_id
        .map(|raw| {
            TurnId::new(raw).map_err(|error| {
                harness_core::sessions::SessionRuntimeError::InvalidTurn(format!(
                    "invalid `turn_id`: {error}"
                ))
            })
        })
        .transpose()?;
    let edited_content = request
        .content
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    let reasoning_effort = request.reasoning_effort.map(ReasoningEffort::from);
    let new_turn_id = state
        .sessions
        .regenerate_with_options(&id, turn_id.as_ref(), edited_content, reasoning_effort)
        .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(SubmitInboxResponse {
            session_id: id.as_str().to_owned(),
            turn_id: new_turn_id.as_str().to_owned(),
        }),
    ))
}

pub(crate) async fn select_branch(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
    payload: Result<Json<SelectBranchRequest>, JsonRejection>,
) -> Result<Json<SessionRecordResponse>, ApiError> {
    let id = ApiError::parse_session_path(path)?;
    let Json(request) = payload.map_err(ApiError::from)?;
    let turn_id = TurnId::new(request.turn_id).map_err(|error| {
        harness_core::sessions::SessionRuntimeError::InvalidTurn(format!(
            "invalid `turn_id`: {error}"
        ))
    })?;
    let record = state.sessions.select_branch(&id, &turn_id).await?;
    Ok(Json(SessionRecordResponse::from_record(
        record,
        &state.workspaces,
    )))
}

pub(crate) async fn fork_branch(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
    payload: Result<Json<ForkBranchRequest>, JsonRejection>,
) -> Result<Json<SessionRecordResponse>, ApiError> {
    let id = ApiError::parse_session_path(path)?;
    let Json(request) = payload.map_err(ApiError::from)?;
    let parent_turn_id = TurnId::new(request.parent_turn_id).map_err(|error| {
        harness_core::sessions::SessionRuntimeError::InvalidTurn(format!(
            "invalid `parent_turn_id`: {error}"
        ))
    })?;
    let record = state.sessions.fork_branch(&id, &parent_turn_id).await?;
    Ok(Json(SessionRecordResponse::from_record(
        record,
        &state.workspaces,
    )))
}

pub(crate) async fn prune_branch(
    State(state): State<AppState>,
    path: Result<Path<(String, String)>, PathRejection>,
) -> Result<Json<SessionRecordResponse>, ApiError> {
    let Path((raw_id, raw_turn_id)) = path.map_err(ApiError::from)?;
    let id = ApiError::parse_session_id(&raw_id)?;
    let turn_id = TurnId::new(raw_turn_id).map_err(|error| {
        harness_core::sessions::SessionRuntimeError::InvalidTurn(format!(
            "invalid `turn_id`: {error}"
        ))
    })?;
    let record = state.sessions.prune_branch(&id, &turn_id).await?;
    Ok(Json(SessionRecordResponse::from_record(
        record,
        &state.workspaces,
    )))
}

pub(crate) async fn withdraw_queued_inbox(
    State(state): State<AppState>,
    path: Result<Path<(String, String)>, PathRejection>,
) -> Result<Json<WithdrawQueuedResponse>, ApiError> {
    let Path((raw_id, raw_turn_id)) = path.map_err(ApiError::from)?;
    let id = ApiError::parse_session_id(&raw_id)?;
    let turn_id = TurnId::new(raw_turn_id).map_err(|error| {
        harness_core::sessions::SessionRuntimeError::InvalidTurn(format!(
            "invalid `turn_id`: {error}"
        ))
    })?;
    let withdrawn = state.sessions.withdraw_queued(&id, &turn_id).await?;
    Ok(Json(WithdrawQueuedResponse { withdrawn }))
}

pub(crate) async fn clear_todos(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<harness_core::TodoList>, ApiError> {
    let id = ApiError::parse_session_path(path)?;
    let cleared = state.sessions.clear_todos(&id).await?;
    Ok(Json(cleared))
}

pub(crate) async fn control_session(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
    payload: Result<Json<ControlSessionRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<ControlSessionResponse>), ApiError> {
    let id = ApiError::parse_session_path(path)?;
    let Json(request) = payload.map_err(ApiError::from)?;
    match request.action.as_str() {
        "stop" => {
            let withdrawn_turn_ids = state
                .sessions
                .stop(&id)
                .await?
                .into_iter()
                .map(|turn_id| turn_id.to_string())
                .collect();
            Ok((
                StatusCode::ACCEPTED,
                Json(ControlSessionResponse { withdrawn_turn_ids }),
            ))
        }
        other => Err(ApiError::BadRequest(format!(
            "unsupported control action `{other}`"
        ))),
    }
}
