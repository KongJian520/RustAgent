//! JSON serialization DTOs for SQLite session projections and durable events.
//!
//! Keeping these DTOs private to the sessions module keeps storage details out
//! of the session domain model.

use std::path::PathBuf;

use crate::{
    CompactionRecord, ContentPart, ContextUsage, ImagePart, Message, ModelId, ModelRef, PresetId,
    ProviderId, ProviderMeta, Role, SessionEvent, SessionStoreError, SessionUsage, TokenUsage,
    ToolCall, TurnId, TurnOutcome, TurnSummary,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::sqlite_schema::backend_err;

#[derive(Serialize, Deserialize)]
pub(super) struct MessageDto {
    role: String,
    parts: Vec<ContentPartDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider_meta: Option<ProviderMetaDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    usage: Option<TokenUsageDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ContentPartDto {
    Text {
        text: String,
    },
    Reasoning {
        text: String,
    },
    ToolCall {
        call_id: String,
        name: String,
        arguments: Value,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
}

#[derive(Serialize, Deserialize)]
struct ProviderMetaDto {
    provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replay_state: Option<Value>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SessionEventDto {
    SessionCreated {
        provider_id: String,
        model_id: String,
        #[serde(default = "default_preset_id")]
        preset_id: String,
        #[serde(default = "default_workspace_root")]
        workspace_root: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        extra_roots: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system_prompt_override: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    SessionDeleted,
    TurnStarted {
        turn_id: String,
        user_message: MessageDto,
    },
    ToolCallStarted {
        turn_id: String,
        step: usize,
        call_id: String,
        name: String,
        arguments: Value,
    },
    ToolCallFinished {
        turn_id: String,
        step: usize,
        call_id: String,
        content: String,
        is_error: bool,
    },
    MessageAdded {
        turn_id: String,
        message: MessageDto,
    },
    ConversationRewound {
        keep_messages: usize,
    },
    BranchPrepared {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_turn_id: Option<String>,
    },
    BranchSelected {
        turn_id: String,
    },
    BranchPruned {
        turn_id: String,
    },
    TodoUpdated {
        todos: crate::agent::todo::TodoList,
    },
    ModelUsageRecorded {
        turn_id: String,
        provider_id: String,
        model_id: String,
        prompt_tokens: u64,
        completion_tokens: u64,
        total_tokens: u64,
        #[serde(default)]
        cached_tokens: u64,
        #[serde(default)]
        cache_creation_tokens: u64,
        #[serde(default)]
        reasoning_tokens: u64,
    },
    SubagentUsageRecorded {
        turn_id: String,
        prompt_tokens: u64,
        completion_tokens: u64,
        total_tokens: u64,
        #[serde(default)]
        cached_tokens: u64,
        #[serde(default)]
        cache_creation_tokens: u64,
        #[serde(default)]
        reasoning_tokens: u64,
    },
    TurnCompleted {
        turn_id: String,
        outcome: TurnOutcomeDto,
    },
    TurnCancelled {
        turn_id: String,
    },
    TurnFailed {
        turn_id: String,
        error: String,
    },
    ContextCompacted {
        summary: String,
        compacted_messages: usize,
        tokens_before: u64,
        tokens_after: u64,
    },
    ModelChanged {
        provider_id: String,
        model_id: String,
    },
    SessionUpdated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        status: String,
        provider_id: String,
        model_id: String,
        preset_id: String,
        #[serde(default = "default_workspace_root")]
        workspace_root: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        extra_roots: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        system_prompt_override: Option<String>,
    },
}

fn default_preset_id() -> String {
    PresetId::default().to_string()
}

fn default_workspace_root() -> String {
    ".".to_owned()
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TurnOutcomeDto {
    Completed {
        final_text: String,
        steps_executed: usize,
        prompt_tokens: u64,
        completion_tokens: u64,
        total_tokens: u64,
        #[serde(default)]
        cached_tokens: u64,
        #[serde(default)]
        cache_creation_tokens: u64,
        #[serde(default)]
        reasoning_tokens: u64,
    },
    MaxStepsReached {
        final_text: String,
        steps_executed: usize,
        prompt_tokens: u64,
        completion_tokens: u64,
        total_tokens: u64,
        #[serde(default)]
        cached_tokens: u64,
        #[serde(default)]
        cache_creation_tokens: u64,
        #[serde(default)]
        reasoning_tokens: u64,
    },
}

impl From<&Message> for MessageDto {
    fn from(message: &Message) -> Self {
        Self {
            role: message.role.as_str().to_owned(),
            parts: message.parts.iter().map(ContentPartDto::from).collect(),
            provider_meta: message.provider_meta.as_ref().map(|meta| ProviderMetaDto {
                provider: meta.provider.clone(),
                model: meta.model.clone(),
                replay_state: meta.replay_state.clone(),
            }),
            usage: message.usage.map(TokenUsageDto::from),
            turn_id: message
                .turn_id
                .as_ref()
                .map(|turn_id| turn_id.as_str().to_owned()),
        }
    }
}

impl TryFrom<MessageDto> for Message {
    type Error = SessionStoreError;

    fn try_from(dto: MessageDto) -> Result<Self, Self::Error> {
        let role = match dto.role.as_str() {
            "system" => Role::System,
            "user" => Role::User,
            "assistant" => Role::Assistant,
            "tool" => Role::Tool,
            other => {
                return Err(SessionStoreError::Backend(format!(
                    "unknown message role `{other}`"
                )));
            }
        };
        let parts = dto
            .parts
            .into_iter()
            .map(ContentPart::from)
            .collect::<Vec<_>>();
        let provider_meta = dto.provider_meta.map(|meta| ProviderMeta {
            provider: meta.provider,
            model: meta.model,
            replay_state: meta.replay_state,
        });
        let usage = dto.usage.map(TokenUsage::from);
        let turn_id = dto
            .turn_id
            .map(|raw| TurnId::new(raw).map_err(backend_err))
            .transpose()?;
        Ok(Self {
            role,
            parts,
            provider_meta,
            usage,
            turn_id,
        })
    }
}

impl From<&ContentPart> for ContentPartDto {
    fn from(part: &ContentPart) -> Self {
        match part {
            ContentPart::Text(text) => Self::Text { text: text.clone() },
            ContentPart::Reasoning(text) => Self::Reasoning { text: text.clone() },
            ContentPart::ToolCall(call) => Self::ToolCall {
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            },
            ContentPart::ToolResult {
                call_id,
                name,
                content,
                is_error,
            } => Self::ToolResult {
                call_id: call_id.clone(),
                name: name.clone(),
                content: content.clone(),
                is_error: *is_error,
            },
            ContentPart::Image(image) => Self::Image {
                mime_type: image.mime_type.clone(),
                data_base64: image.data_base64.clone(),
                name: image.name.clone(),
            },
        }
    }
}

impl From<ContentPartDto> for ContentPart {
    fn from(dto: ContentPartDto) -> Self {
        match dto {
            ContentPartDto::Text { text } => Self::Text(text),
            ContentPartDto::Reasoning { text } => Self::Reasoning(text),
            ContentPartDto::ToolCall {
                call_id,
                name,
                arguments,
            } => Self::ToolCall(ToolCall {
                call_id,
                name,
                arguments,
            }),
            ContentPartDto::ToolResult {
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
            ContentPartDto::Image {
                mime_type,
                data_base64,
                name,
            } => Self::Image(ImagePart {
                mime_type,
                data_base64,
                name,
            }),
        }
    }
}

pub(super) struct SqliteCodec;

impl SqliteCodec {
    pub(super) fn encode_messages(messages: &[Message]) -> Result<String, SessionStoreError> {
        let dtos: Vec<MessageDto> = messages.iter().map(MessageDto::from).collect();
        serde_json::to_string(&dtos).map_err(backend_err)
    }

    pub(super) fn decode_messages(json: &str) -> Result<Vec<Message>, SessionStoreError> {
        let dtos: Vec<MessageDto> = serde_json::from_str(json).map_err(backend_err)?;
        dtos.into_iter().map(Message::try_from).collect()
    }
}

#[derive(Serialize, Deserialize)]
struct TokenUsageDto {
    #[serde(rename = "prompt_tokens")]
    prompt: u64,
    #[serde(rename = "completion_tokens")]
    completion: u64,
    #[serde(rename = "total_tokens")]
    total: u64,
    // Defaults keep JSON rows written before detailed usage counters existed readable.
    #[serde(rename = "cached_tokens", default)]
    cached: u64,
    #[serde(rename = "cache_creation_tokens", default)]
    cache_creation: u64,
    #[serde(rename = "reasoning_tokens", default)]
    reasoning: u64,
}

impl From<TokenUsage> for TokenUsageDto {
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

impl From<TokenUsageDto> for TokenUsage {
    fn from(dto: TokenUsageDto) -> Self {
        Self {
            prompt_tokens: dto.prompt,
            completion_tokens: dto.completion,
            total_tokens: dto.total,
            cached_tokens: dto.cached,
            cache_creation_tokens: dto.cache_creation,
            reasoning_tokens: dto.reasoning,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct ContextUsageDto {
    turn_id: String,
    provider_id: String,
    model_id: String,
    usage: TokenUsageDto,
}

#[derive(Serialize, Deserialize)]
struct SessionUsageDto {
    total: TokenUsageDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_context: Option<ContextUsageDto>,
}

impl SqliteCodec {
    pub(super) fn encode_usage(usage: &SessionUsage) -> Result<String, SessionStoreError> {
        let dto = SessionUsageDto {
            total: TokenUsageDto::from(usage.total),
            last_context: usage.last_context.as_ref().map(|ctx| ContextUsageDto {
                turn_id: ctx.turn_id.as_str().to_owned(),
                provider_id: ctx.model.provider_id.as_str().to_owned(),
                model_id: ctx.model.model_id.as_str().to_owned(),
                usage: TokenUsageDto::from(ctx.usage),
            }),
        };
        serde_json::to_string(&dto).map_err(backend_err)
    }

    pub(super) fn decode_usage(json: Option<&str>) -> Result<SessionUsage, SessionStoreError> {
        let Some(raw) = json.filter(|s| !s.trim().is_empty()) else {
            return Ok(SessionUsage::default());
        };
        let dto: SessionUsageDto = serde_json::from_str(raw).map_err(backend_err)?;
        let last_context = dto
            .last_context
            .map(|ctx| {
                Ok::<_, SessionStoreError>(ContextUsage {
                    turn_id: TurnId::new(ctx.turn_id).map_err(backend_err)?,
                    model: ModelRef::new(
                        ProviderId::new(ctx.provider_id).map_err(backend_err)?,
                        ModelId::new(ctx.model_id).map_err(backend_err)?,
                    ),
                    usage: TokenUsage::from(ctx.usage),
                })
            })
            .transpose()?;
        Ok(SessionUsage {
            total: TokenUsage::from(dto.total),
            last_context,
        })
    }

    pub(super) const fn event_type(event: &SessionEvent) -> &'static str {
        match event {
            SessionEvent::SessionCreated { .. } => "session_created",
            SessionEvent::SessionDeleted => "session_deleted",
            SessionEvent::TurnStarted { .. } => "turn_started",
            SessionEvent::ToolCallStarted { .. } => "tool_call_started",
            SessionEvent::ToolCallFinished { .. } => "tool_call_finished",
            SessionEvent::MessageAdded { .. } => "message_added",
            SessionEvent::ConversationRewound { .. } => "conversation_rewound",
            SessionEvent::BranchPrepared { .. } => "branch_prepared",
            SessionEvent::BranchSelected { .. } => "branch_selected",
            SessionEvent::BranchPruned { .. } => "branch_pruned",
            SessionEvent::ModelUsageRecorded { .. } => "model_usage_recorded",
            SessionEvent::SubagentUsageRecorded { .. } => "subagent_usage_recorded",
            SessionEvent::TurnCompleted { .. } => "turn_completed",
            SessionEvent::TurnCancelled { .. } => "turn_cancelled",
            SessionEvent::TurnFailed { .. } => "turn_failed",
            SessionEvent::ContextCompacted { .. } => "context_compacted",
            SessionEvent::ModelChanged { .. } => "model_changed",
            SessionEvent::SessionUpdated { .. } => "session_updated",
            SessionEvent::TodoUpdated { .. } => "todo_updated",
        }
    }

    pub(super) fn event_turn_id(event: &SessionEvent) -> Option<&str> {
        match event {
            SessionEvent::SessionCreated { .. }
            | SessionEvent::SessionDeleted
            | SessionEvent::ContextCompacted { .. }
            | SessionEvent::ConversationRewound { .. }
            | SessionEvent::BranchPrepared { .. }
            | SessionEvent::ModelChanged { .. }
            | SessionEvent::SessionUpdated { .. }
            | SessionEvent::TodoUpdated { .. } => None,
            SessionEvent::TurnStarted { turn_id, .. }
            | SessionEvent::BranchSelected { turn_id }
            | SessionEvent::BranchPruned { turn_id }
            | SessionEvent::ToolCallStarted { turn_id, .. }
            | SessionEvent::ToolCallFinished { turn_id, .. }
            | SessionEvent::MessageAdded { turn_id, .. }
            | SessionEvent::ModelUsageRecorded { turn_id, .. }
            | SessionEvent::SubagentUsageRecorded { turn_id, .. }
            | SessionEvent::TurnCompleted { turn_id, .. }
            | SessionEvent::TurnCancelled { turn_id }
            | SessionEvent::TurnFailed { turn_id, .. } => Some(turn_id.as_str()),
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "single exhaustive domain-to-DTO mapping for every session event"
    )]
    pub(super) fn encode_event(event: &SessionEvent) -> Result<String, SessionStoreError> {
        let dto = match event {
            SessionEvent::SessionCreated {
                preset_id,
                model,
                workspace_root,
                extra_roots,
                system_prompt_override,
                title,
            } => SessionEventDto::SessionCreated {
                provider_id: model.provider_id.as_str().to_owned(),
                model_id: model.model_id.as_str().to_owned(),
                preset_id: preset_id.as_str().to_owned(),
                workspace_root: workspace_root.to_string_lossy().into_owned(),
                extra_roots: extra_roots
                    .iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect(),
                system_prompt_override: system_prompt_override.clone(),
                title: title.clone(),
            },
            SessionEvent::SessionDeleted => SessionEventDto::SessionDeleted,
            SessionEvent::TurnStarted {
                turn_id,
                user_message,
            } => SessionEventDto::TurnStarted {
                turn_id: turn_id.as_str().to_owned(),
                user_message: MessageDto::from(user_message),
            },
            SessionEvent::ToolCallStarted {
                turn_id,
                step,
                call,
            } => SessionEventDto::ToolCallStarted {
                turn_id: turn_id.as_str().to_owned(),
                step: *step,
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            },
            SessionEvent::ToolCallFinished {
                turn_id,
                step,
                call_id,
                content,
                is_error,
            } => SessionEventDto::ToolCallFinished {
                turn_id: turn_id.as_str().to_owned(),
                step: *step,
                call_id: call_id.clone(),
                content: content.clone(),
                is_error: *is_error,
            },
            SessionEvent::MessageAdded { turn_id, message } => SessionEventDto::MessageAdded {
                turn_id: turn_id.as_str().to_owned(),
                message: MessageDto::from(message),
            },
            SessionEvent::ConversationRewound { keep_messages } => {
                SessionEventDto::ConversationRewound {
                    keep_messages: *keep_messages,
                }
            }
            SessionEvent::BranchPrepared { parent_turn_id } => SessionEventDto::BranchPrepared {
                parent_turn_id: parent_turn_id.as_ref().map(|id| id.as_str().to_owned()),
            },
            SessionEvent::BranchSelected { turn_id } => SessionEventDto::BranchSelected {
                turn_id: turn_id.as_str().to_owned(),
            },
            SessionEvent::BranchPruned { turn_id } => SessionEventDto::BranchPruned {
                turn_id: turn_id.as_str().to_owned(),
            },
            SessionEvent::TodoUpdated { todos } => SessionEventDto::TodoUpdated {
                todos: todos.clone(),
            },
            SessionEvent::ModelUsageRecorded {
                turn_id,
                model,
                usage,
            } => SessionEventDto::ModelUsageRecorded {
                turn_id: turn_id.as_str().to_owned(),
                provider_id: model.provider_id.as_str().to_owned(),
                model_id: model.model_id.as_str().to_owned(),
                prompt_tokens: usage.prompt_tokens,
                completion_tokens: usage.completion_tokens,
                total_tokens: usage.total_tokens,
                cached_tokens: usage.cached_tokens,
                cache_creation_tokens: usage.cache_creation_tokens,
                reasoning_tokens: usage.reasoning_tokens,
            },
            SessionEvent::SubagentUsageRecorded { turn_id, usage } => {
                SessionEventDto::SubagentUsageRecorded {
                    turn_id: turn_id.as_str().to_owned(),
                    prompt_tokens: usage.prompt_tokens,
                    completion_tokens: usage.completion_tokens,
                    total_tokens: usage.total_tokens,
                    cached_tokens: usage.cached_tokens,
                    cache_creation_tokens: usage.cache_creation_tokens,
                    reasoning_tokens: usage.reasoning_tokens,
                }
            }
            SessionEvent::TurnCompleted { turn_id, outcome } => SessionEventDto::TurnCompleted {
                turn_id: turn_id.as_str().to_owned(),
                outcome: TurnOutcomeDto::from_outcome(outcome),
            },
            SessionEvent::TurnCancelled { turn_id } => SessionEventDto::TurnCancelled {
                turn_id: turn_id.as_str().to_owned(),
            },
            SessionEvent::TurnFailed { turn_id, error } => SessionEventDto::TurnFailed {
                turn_id: turn_id.as_str().to_owned(),
                error: error.clone(),
            },
            SessionEvent::ContextCompacted {
                summary,
                compacted_messages,
                tokens_before,
                tokens_after,
            } => SessionEventDto::ContextCompacted {
                summary: summary.clone(),
                compacted_messages: *compacted_messages,
                tokens_before: *tokens_before,
                tokens_after: *tokens_after,
            },
            SessionEvent::ModelChanged { model } => SessionEventDto::ModelChanged {
                provider_id: model.provider_id.as_str().to_owned(),
                model_id: model.model_id.as_str().to_owned(),
            },
            SessionEvent::SessionUpdated {
                title,
                status,
                model,
                preset_id,
                workspace_root,
                extra_roots,
                system_prompt_override,
            } => SessionEventDto::SessionUpdated {
                title: title.clone(),
                status: status.as_str().to_owned(),
                provider_id: model.provider_id.as_str().to_owned(),
                model_id: model.model_id.as_str().to_owned(),
                preset_id: preset_id.as_str().to_owned(),
                workspace_root: workspace_root.to_string_lossy().into_owned(),
                extra_roots: extra_roots
                    .iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect(),
                system_prompt_override: system_prompt_override.clone(),
            },
        };
        serde_json::to_string(&dto).map_err(backend_err)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "single exhaustive DTO-to-domain mapping for every session event"
    )]
    pub(super) fn decode_event(json: &str) -> Result<SessionEvent, SessionStoreError> {
        let dto: SessionEventDto = serde_json::from_str(json).map_err(backend_err)?;
        match dto {
            SessionEventDto::SessionCreated {
                provider_id,
                model_id,
                preset_id,
                workspace_root,
                extra_roots,
                system_prompt_override,
                title,
            } => Ok(SessionEvent::SessionCreated {
                preset_id: PresetId::new(preset_id).map_err(backend_err)?,
                model: ModelRef::new(
                    ProviderId::new(provider_id).map_err(backend_err)?,
                    ModelId::new(model_id).map_err(backend_err)?,
                ),
                workspace_root: PathBuf::from(workspace_root),
                extra_roots: extra_roots.into_iter().map(PathBuf::from).collect(),
                system_prompt_override,
                title,
            }),
            SessionEventDto::SessionDeleted => Ok(SessionEvent::SessionDeleted),
            SessionEventDto::TurnStarted {
                turn_id,
                user_message,
            } => Ok(SessionEvent::TurnStarted {
                turn_id: TurnId::new(turn_id).map_err(backend_err)?,
                user_message: Message::try_from(user_message)?,
            }),
            SessionEventDto::ToolCallStarted {
                turn_id,
                step,
                call_id,
                name,
                arguments,
            } => Ok(SessionEvent::ToolCallStarted {
                turn_id: TurnId::new(turn_id).map_err(backend_err)?,
                step,
                call: ToolCall {
                    call_id,
                    name,
                    arguments,
                },
            }),
            SessionEventDto::ToolCallFinished {
                turn_id,
                step,
                call_id,
                content,
                is_error,
            } => Ok(SessionEvent::ToolCallFinished {
                turn_id: TurnId::new(turn_id).map_err(backend_err)?,
                step,
                call_id,
                content,
                is_error,
            }),
            SessionEventDto::MessageAdded { turn_id, message } => Ok(SessionEvent::MessageAdded {
                turn_id: TurnId::new(turn_id).map_err(backend_err)?,
                message: Message::try_from(message)?,
            }),
            SessionEventDto::ConversationRewound { keep_messages } => {
                Ok(SessionEvent::ConversationRewound { keep_messages })
            }
            SessionEventDto::BranchPrepared { parent_turn_id } => {
                Ok(SessionEvent::BranchPrepared {
                    parent_turn_id: parent_turn_id
                        .map(|raw| TurnId::new(raw).map_err(backend_err))
                        .transpose()?,
                })
            }
            SessionEventDto::BranchSelected { turn_id } => Ok(SessionEvent::BranchSelected {
                turn_id: TurnId::new(turn_id).map_err(backend_err)?,
            }),
            SessionEventDto::BranchPruned { turn_id } => Ok(SessionEvent::BranchPruned {
                turn_id: TurnId::new(turn_id).map_err(backend_err)?,
            }),
            SessionEventDto::TodoUpdated { todos } => Ok(SessionEvent::TodoUpdated { todos }),
            SessionEventDto::ModelUsageRecorded {
                turn_id,
                provider_id,
                model_id,
                prompt_tokens,
                completion_tokens,
                total_tokens,
                cached_tokens,
                cache_creation_tokens,
                reasoning_tokens,
            } => Ok(SessionEvent::ModelUsageRecorded {
                turn_id: TurnId::new(turn_id).map_err(backend_err)?,
                model: ModelRef::new(
                    ProviderId::new(provider_id).map_err(backend_err)?,
                    ModelId::new(model_id).map_err(backend_err)?,
                ),
                usage: TokenUsage {
                    prompt_tokens,
                    completion_tokens,
                    total_tokens,
                    cached_tokens,
                    cache_creation_tokens,
                    reasoning_tokens,
                },
            }),
            SessionEventDto::SubagentUsageRecorded {
                turn_id,
                prompt_tokens,
                completion_tokens,
                total_tokens,
                cached_tokens,
                cache_creation_tokens,
                reasoning_tokens,
            } => Ok(SessionEvent::SubagentUsageRecorded {
                turn_id: TurnId::new(turn_id).map_err(backend_err)?,
                usage: TokenUsage {
                    prompt_tokens,
                    completion_tokens,
                    total_tokens,
                    cached_tokens,
                    cache_creation_tokens,
                    reasoning_tokens,
                },
            }),
            SessionEventDto::TurnCompleted { turn_id, outcome } => {
                Ok(SessionEvent::TurnCompleted {
                    turn_id: TurnId::new(turn_id).map_err(backend_err)?,
                    outcome: outcome.into_domain(),
                })
            }
            SessionEventDto::TurnCancelled { turn_id } => Ok(SessionEvent::TurnCancelled {
                turn_id: TurnId::new(turn_id).map_err(backend_err)?,
            }),
            SessionEventDto::TurnFailed { turn_id, error } => Ok(SessionEvent::TurnFailed {
                turn_id: TurnId::new(turn_id).map_err(backend_err)?,
                error,
            }),
            SessionEventDto::ContextCompacted {
                summary,
                compacted_messages,
                tokens_before,
                tokens_after,
            } => Ok(SessionEvent::ContextCompacted {
                summary,
                compacted_messages,
                tokens_before,
                tokens_after,
            }),
            SessionEventDto::ModelChanged {
                provider_id,
                model_id,
            } => Ok(SessionEvent::ModelChanged {
                model: ModelRef::new(
                    ProviderId::new(provider_id).map_err(backend_err)?,
                    ModelId::new(model_id).map_err(backend_err)?,
                ),
            }),
            SessionEventDto::SessionUpdated {
                title,
                status,
                provider_id,
                model_id,
                preset_id,
                workspace_root,
                extra_roots,
                system_prompt_override,
            } => Ok(SessionEvent::SessionUpdated {
                title,
                status: status
                    .parse::<crate::SessionStatus>()
                    .map_err(SessionStoreError::Backend)?,
                model: ModelRef::new(
                    ProviderId::new(provider_id).map_err(backend_err)?,
                    ModelId::new(model_id).map_err(backend_err)?,
                ),
                preset_id: PresetId::new(preset_id).map_err(backend_err)?,
                workspace_root: PathBuf::from(workspace_root),
                extra_roots: extra_roots.into_iter().map(PathBuf::from).collect(),
                system_prompt_override,
            }),
        }
    }

    pub(super) fn encode_roots(roots: &[PathBuf]) -> Result<String, SessionStoreError> {
        let items: Vec<String> = roots
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        serde_json::to_string(&items).map_err(backend_err)
    }

    pub(super) fn decode_roots(json: &str) -> Result<Vec<PathBuf>, SessionStoreError> {
        if json.trim().is_empty() {
            return Ok(Vec::new());
        }
        let items: Vec<String> = serde_json::from_str(json).map_err(backend_err)?;
        Ok(items.into_iter().map(PathBuf::from).collect())
    }
}

#[derive(Serialize, Deserialize)]
struct ConversationNodeDto {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_id: Option<String>,
    messages: Vec<MessageDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_child_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum PendingBranchTargetDto {
    Root,
    Parent { turn_id: String },
}

#[derive(Serialize, Deserialize)]
struct ConversationTreeDto {
    nodes: Vec<ConversationNodeDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_root_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_branch: Option<PendingBranchTargetDto>,
}

impl SqliteCodec {
    pub(super) fn encode_todos(
        todos: &crate::agent::todo::TodoList,
    ) -> Result<String, SessionStoreError> {
        serde_json::to_string(todos).map_err(backend_err)
    }

    pub(super) fn decode_todos(
        json: Option<&str>,
    ) -> Result<crate::agent::todo::TodoList, SessionStoreError> {
        let Some(raw) = json.map(str::trim).filter(|value| !value.is_empty()) else {
            return Ok(crate::agent::todo::TodoList::default());
        };
        serde_json::from_str(raw).map_err(backend_err)
    }

    pub(super) fn encode_tree(
        tree: &crate::sessions::ConversationTree,
    ) -> Result<String, SessionStoreError> {
        let dto = ConversationTreeDto {
            nodes: tree
                .nodes
                .iter()
                .map(|node| ConversationNodeDto {
                    id: node.id.clone(),
                    parent_id: node.parent_id.clone(),
                    messages: node.messages.iter().map(MessageDto::from).collect(),
                    active_child_id: node.active_child_id.clone(),
                })
                .collect(),
            active_root_id: tree.active_root_id.clone(),
            pending_branch: tree.pending_branch.as_ref().map(|target| match target {
                crate::sessions::PendingBranchTarget::Root => PendingBranchTargetDto::Root,
                crate::sessions::PendingBranchTarget::Parent(turn_id) => {
                    PendingBranchTargetDto::Parent {
                        turn_id: turn_id.clone(),
                    }
                }
            }),
        };
        serde_json::to_string(&dto).map_err(backend_err)
    }

    pub(super) fn decode_tree(
        json: Option<&str>,
    ) -> Result<crate::sessions::ConversationTree, SessionStoreError> {
        let Some(raw) = json.map(str::trim).filter(|value| !value.is_empty()) else {
            return Ok(crate::sessions::ConversationTree::default());
        };
        let dto: ConversationTreeDto = serde_json::from_str(raw).map_err(backend_err)?;
        let nodes = dto
            .nodes
            .into_iter()
            .map(|node| {
                let messages = node
                    .messages
                    .into_iter()
                    .map(Message::try_from)
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(crate::sessions::ConversationNode {
                    id: node.id,
                    parent_id: node.parent_id,
                    messages,
                    active_child_id: node.active_child_id,
                })
            })
            .collect::<Result<Vec<_>, SessionStoreError>>()?;
        let pending_branch = dto.pending_branch.map(|target| match target {
            PendingBranchTargetDto::Root => crate::sessions::PendingBranchTarget::Root,
            PendingBranchTargetDto::Parent { turn_id } => {
                crate::sessions::PendingBranchTarget::Parent(turn_id)
            }
        });
        Ok(crate::sessions::ConversationTree {
            nodes,
            active_root_id: dto.active_root_id,
            pending_branch,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct CompactionRecordDto {
    summary: String,
    compacted_messages: usize,
    tokens_before: u64,
    tokens_after: u64,
}

impl SqliteCodec {
    pub(super) fn encode_compaction(
        compaction: &CompactionRecord,
    ) -> Result<String, SessionStoreError> {
        let dto = CompactionRecordDto {
            summary: compaction.summary.clone(),
            compacted_messages: compaction.compacted_messages,
            tokens_before: compaction.tokens_before,
            tokens_after: compaction.tokens_after,
        };
        serde_json::to_string(&dto).map_err(backend_err)
    }

    pub(super) fn decode_compaction(
        json: Option<&str>,
    ) -> Result<Option<CompactionRecord>, SessionStoreError> {
        let Some(raw) = json.filter(|value| !value.trim().is_empty()) else {
            return Ok(None);
        };
        let dto: CompactionRecordDto = serde_json::from_str(raw).map_err(backend_err)?;
        Ok(Some(CompactionRecord {
            summary: dto.summary,
            compacted_messages: dto.compacted_messages,
            tokens_before: dto.tokens_before,
            tokens_after: dto.tokens_after,
        }))
    }
}

impl TurnOutcomeDto {
    fn from_outcome(outcome: &TurnOutcome) -> Self {
        match outcome {
            TurnOutcome::Completed(summary) => Self::Completed {
                final_text: summary.final_text.clone(),
                steps_executed: summary.steps_executed,
                prompt_tokens: summary.usage.prompt_tokens,
                completion_tokens: summary.usage.completion_tokens,
                total_tokens: summary.usage.total_tokens,
                cached_tokens: summary.usage.cached_tokens,
                cache_creation_tokens: summary.usage.cache_creation_tokens,
                reasoning_tokens: summary.usage.reasoning_tokens,
            },
            TurnOutcome::MaxStepsReached { partial } => Self::MaxStepsReached {
                final_text: partial.final_text.clone(),
                steps_executed: partial.steps_executed,
                prompt_tokens: partial.usage.prompt_tokens,
                completion_tokens: partial.usage.completion_tokens,
                total_tokens: partial.usage.total_tokens,
                cached_tokens: partial.usage.cached_tokens,
                cache_creation_tokens: partial.usage.cache_creation_tokens,
                reasoning_tokens: partial.usage.reasoning_tokens,
            },
        }
    }

    fn into_domain(self) -> TurnOutcome {
        match self {
            Self::Completed {
                final_text,
                steps_executed,
                prompt_tokens,
                completion_tokens,
                total_tokens,
                cached_tokens,
                cache_creation_tokens,
                reasoning_tokens,
            } => TurnOutcome::Completed(TurnSummary {
                final_text,
                steps_executed,
                usage: TokenUsage {
                    prompt_tokens,
                    completion_tokens,
                    total_tokens,
                    cached_tokens,
                    cache_creation_tokens,
                    reasoning_tokens,
                },
            }),
            Self::MaxStepsReached {
                final_text,
                steps_executed,
                prompt_tokens,
                completion_tokens,
                total_tokens,
                cached_tokens,
                cache_creation_tokens,
                reasoning_tokens,
            } => TurnOutcome::MaxStepsReached {
                partial: TurnSummary {
                    final_text,
                    steps_executed,
                    usage: TokenUsage {
                        prompt_tokens,
                        completion_tokens,
                        total_tokens,
                        cached_tokens,
                        cache_creation_tokens,
                        reasoning_tokens,
                    },
                },
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        CompactionRecord, ContentPart, ContextUsage, Message, ModelId, ModelRef, ProviderId,
        SessionEvent, SessionUsage, TokenUsage, TurnId, TurnOutcome, TurnSummary,
    };

    use super::SqliteCodec;

    fn detailed_usage() -> TokenUsage {
        TokenUsage {
            prompt_tokens: 1_000,
            completion_tokens: 200,
            total_tokens: 1_200,
            cached_tokens: 640,
            cache_creation_tokens: 160,
            reasoning_tokens: 120,
        }
    }

    #[test]
    fn context_compacted_event_roundtrips_without_turn_id() {
        let event = SessionEvent::ContextCompacted {
            summary: "summary text".to_owned(),
            compacted_messages: 6,
            tokens_before: 1_200,
            tokens_after: 340,
        };
        assert_eq!(SqliteCodec::event_type(&event), "context_compacted");
        assert_eq!(SqliteCodec::event_turn_id(&event), None);

        let encoded = SqliteCodec::encode_event(&event).expect("encode event");
        assert!(encoded.contains("\"type\":\"context_compacted\""));
        assert_eq!(
            SqliteCodec::decode_event(&encoded).expect("decode event"),
            event
        );
    }

    #[test]
    fn compaction_record_roundtrips_and_absent_is_none() {
        let record = CompactionRecord {
            summary: "compacted".to_owned(),
            compacted_messages: 4,
            tokens_before: 900,
            tokens_after: 300,
        };
        let encoded = SqliteCodec::encode_compaction(&record).expect("encode compaction");

        assert_eq!(
            SqliteCodec::decode_compaction(Some(&encoded)).expect("decode compaction"),
            Some(record)
        );
        assert_eq!(SqliteCodec::decode_compaction(None).expect("none"), None);
        assert_eq!(
            SqliteCodec::decode_compaction(Some("   ")).expect("blank"),
            None
        );
    }

    #[test]
    fn usage_codec_roundtrips_detail_counters_and_reads_legacy_rows() {
        let usage = SessionUsage {
            total: detailed_usage(),
            last_context: Some(ContextUsage {
                turn_id: TurnId::new("turn-1").expect("turn id"),
                model: ModelRef::new(
                    ProviderId::new("openai").expect("provider"),
                    ModelId::new("gpt-test").expect("model"),
                ),
                usage: detailed_usage(),
            }),
        };
        let encoded = SqliteCodec::encode_usage(&usage).expect("encode usage");
        let decoded = SqliteCodec::decode_usage(Some(&encoded)).expect("decode usage");
        assert_eq!(decoded, usage);

        // Rows written before detail counters existed must still decode.
        let legacy = r#"{
            "total": {"prompt_tokens": 100, "completion_tokens": 20, "total_tokens": 120},
            "last_context": {
                "turn_id": "turn-1",
                "provider_id": "openai",
                "model_id": "gpt-test",
                "usage": {"prompt_tokens": 100, "completion_tokens": 20, "total_tokens": 120}
            }
        }"#;
        let decoded = SqliteCodec::decode_usage(Some(legacy)).expect("decode legacy usage");
        assert_eq!(
            decoded.total,
            TokenUsage {
                prompt_tokens: 100,
                completion_tokens: 20,
                total_tokens: 120,
                ..TokenUsage::default()
            }
        );
        assert_eq!(
            decoded.last_context.map(|ctx| ctx.usage),
            Some(TokenUsage {
                prompt_tokens: 100,
                completion_tokens: 20,
                total_tokens: 120,
                ..TokenUsage::default()
            })
        );
    }

    #[test]
    fn model_usage_and_turn_completed_events_roundtrip_detail_counters() {
        let usage_event = SessionEvent::ModelUsageRecorded {
            turn_id: TurnId::new("turn-1").expect("turn id"),
            model: ModelRef::new(
                ProviderId::new("openai").expect("provider"),
                ModelId::new("gpt-test").expect("model"),
            ),
            usage: detailed_usage(),
        };
        let encoded = SqliteCodec::encode_event(&usage_event).expect("encode usage event");
        assert_eq!(
            SqliteCodec::decode_event(&encoded).expect("decode usage event"),
            usage_event
        );

        let completed = SessionEvent::TurnCompleted {
            turn_id: TurnId::new("turn-1").expect("turn id"),
            outcome: TurnOutcome::Completed(TurnSummary {
                final_text: "done".to_owned(),
                steps_executed: 2,
                usage: detailed_usage(),
            }),
        };
        let encoded = SqliteCodec::encode_event(&completed).expect("encode completed event");
        assert_eq!(
            SqliteCodec::decode_event(&encoded).expect("decode completed event"),
            completed
        );

        // Events written before detail counters existed must still decode as zero details.
        let legacy_usage = r#"{
            "type": "model_usage_recorded",
            "turn_id": "turn-1",
            "provider_id": "openai",
            "model_id": "gpt-test",
            "prompt_tokens": 100,
            "completion_tokens": 20,
            "total_tokens": 120
        }"#;
        let decoded = SqliteCodec::decode_event(legacy_usage).expect("decode legacy usage event");
        let SessionEvent::ModelUsageRecorded { usage, .. } = decoded else {
            panic!("expected model usage event");
        };
        assert_eq!(usage.cached_tokens, 0);
        assert_eq!(usage.cache_creation_tokens, 0);
        assert_eq!(usage.reasoning_tokens, 0);

        let legacy_completed = r#"{
            "type": "turn_completed",
            "turn_id": "turn-1",
            "outcome": {
                "kind": "completed",
                "final_text": "done",
                "steps_executed": 1,
                "prompt_tokens": 100,
                "completion_tokens": 20,
                "total_tokens": 120
            }
        }"#;
        let decoded =
            SqliteCodec::decode_event(legacy_completed).expect("decode legacy completed event");
        let SessionEvent::TurnCompleted {
            outcome: TurnOutcome::Completed(summary),
            ..
        } = decoded
        else {
            panic!("expected completed turn");
        };
        assert_eq!(summary.usage.cached_tokens, 0);
        assert_eq!(summary.usage.cache_creation_tokens, 0);
        assert_eq!(summary.usage.reasoning_tokens, 0);
    }

    #[test]
    fn message_codec_roundtrips_detail_usage_and_reads_legacy_rows() {
        let mut message =
            crate::Message::assistant(vec![crate::ContentPart::Text("hi".to_owned())]);
        message.usage = Some(detailed_usage());
        let encoded =
            SqliteCodec::encode_messages(std::slice::from_ref(&message)).expect("encode messages");
        let decoded = SqliteCodec::decode_messages(&encoded).expect("decode messages");
        assert_eq!(decoded, vec![message]);

        let legacy = r#"[{
            "role": "assistant",
            "parts": [{"type": "text", "text": "hi"}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 2, "total_tokens": 3}
        }]"#;
        let decoded = SqliteCodec::decode_messages(legacy).expect("decode legacy message");
        assert_eq!(
            decoded[0].usage,
            Some(TokenUsage {
                prompt_tokens: 1,
                completion_tokens: 2,
                total_tokens: 3,
                ..TokenUsage::default()
            })
        );
    }

    #[test]
    fn message_codec_roundtrips_turn_id_and_legacy_rows_decode_none() {
        let turn_id = TurnId::new("turn-1").expect("turn id");
        let mut message = Message::assistant(vec![ContentPart::Text("hi".to_owned())]);
        message.turn_id = Some(turn_id);
        let encoded =
            SqliteCodec::encode_messages(std::slice::from_ref(&message)).expect("encode messages");
        assert!(encoded.contains("\"turn_id\":\"turn-1\""));
        assert_eq!(
            SqliteCodec::decode_messages(&encoded).expect("decode messages"),
            vec![message]
        );

        // Rows written before message turn ids existed must decode as `None`.
        let legacy = r#"[{"role":"assistant","parts":[{"type":"text","text":"hi"}]}]"#;
        let decoded = SqliteCodec::decode_messages(legacy).expect("decode legacy message");
        assert_eq!(decoded.len(), 1);
        assert!(decoded[0].turn_id.is_none());
    }

    #[test]
    fn conversation_rewound_event_roundtrips_without_turn_id() {
        let event = SessionEvent::ConversationRewound { keep_messages: 3 };
        assert_eq!(SqliteCodec::event_type(&event), "conversation_rewound");
        assert_eq!(SqliteCodec::event_turn_id(&event), None);

        let encoded = SqliteCodec::encode_event(&event).expect("encode event");
        assert!(encoded.contains("\"type\":\"conversation_rewound\""));
        assert!(encoded.contains("\"keep_messages\":3"));
        assert_eq!(
            SqliteCodec::decode_event(&encoded).expect("decode event"),
            event
        );
    }

    #[test]
    fn message_added_event_roundtrips_turn_id_and_legacy_event_decodes_none() {
        let turn_id = TurnId::new("turn-1").expect("turn id");
        let mut message = Message::user("hello");
        message.turn_id = Some(turn_id.clone());
        let event = SessionEvent::MessageAdded {
            turn_id: turn_id.clone(),
            message,
        };
        let encoded = SqliteCodec::encode_event(&event).expect("encode event");
        assert_eq!(
            SqliteCodec::decode_event(&encoded).expect("decode event"),
            event
        );

        // Legacy events omitted the message-level turn id; the envelope turn id
        // still decodes while the message stays `None`.
        let legacy = r#"{"type":"message_added","turn_id":"turn-1","message":{"role":"user","parts":[{"type":"text","text":"legacy"}]}}"#;
        let decoded = SqliteCodec::decode_event(legacy).expect("decode legacy event");
        let SessionEvent::MessageAdded {
            turn_id: decoded_turn_id,
            message,
        } = decoded
        else {
            panic!("expected message_added event");
        };
        assert_eq!(decoded_turn_id, turn_id);
        assert!(message.turn_id.is_none());
    }
}
