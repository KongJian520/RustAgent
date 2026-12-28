//! JSON serialization DTOs for SQLite session projections and durable events.
//!
//! Keeping these DTOs private to the sessions module keeps storage details out
//! of the session domain model.

use crate::{
    CompactionRecord, ContentPart, ContextUsage, Message, ModelId, ModelRef, PresetId, ProviderId,
    ProviderMeta, Role, SessionEvent, SessionStoreError, SessionUsage, TokenUsage, ToolCall,
    TurnId, TurnOutcome, TurnSummary,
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
    ModelUsageRecorded {
        turn_id: String,
        provider_id: String,
        model_id: String,
        prompt_tokens: u64,
        completion_tokens: u64,
        total_tokens: u64,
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
    },
}

fn default_preset_id() -> String {
    PresetId::default().to_string()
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
    },
    MaxStepsReached {
        final_text: String,
        steps_executed: usize,
        prompt_tokens: u64,
        completion_tokens: u64,
        total_tokens: u64,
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
            usage: message.usage.map(|u| TokenUsageDto {
                prompt: u.prompt_tokens,
                completion: u.completion_tokens,
                total: u.total_tokens,
            }),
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
        let usage = dto.usage.map(|u| TokenUsage {
            prompt_tokens: u.prompt,
            completion_tokens: u.completion,
            total_tokens: u.total,
            cached_tokens: 0,
            cache_creation_tokens: 0,
            reasoning_tokens: 0,
        });
        Ok(Self {
            role,
            parts,
            provider_meta,
            usage,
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
            total: TokenUsageDto {
                prompt: usage.total.prompt_tokens,
                completion: usage.total.completion_tokens,
                total: usage.total.total_tokens,
            },
            last_context: usage.last_context.as_ref().map(|ctx| ContextUsageDto {
                turn_id: ctx.turn_id.as_str().to_owned(),
                provider_id: ctx.model.provider_id.as_str().to_owned(),
                model_id: ctx.model.model_id.as_str().to_owned(),
                usage: TokenUsageDto {
                    prompt: ctx.usage.prompt_tokens,
                    completion: ctx.usage.completion_tokens,
                    total: ctx.usage.total_tokens,
                },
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
                    usage: TokenUsage {
                        prompt_tokens: ctx.usage.prompt,
                        completion_tokens: ctx.usage.completion,
                        total_tokens: ctx.usage.total,
                        cached_tokens: 0,
                        cache_creation_tokens: 0,
                        reasoning_tokens: 0,
                    },
                })
            })
            .transpose()?;
        Ok(SessionUsage {
            total: TokenUsage {
                prompt_tokens: dto.total.prompt,
                completion_tokens: dto.total.completion,
                total_tokens: dto.total.total,
                cached_tokens: 0,
                cache_creation_tokens: 0,
                reasoning_tokens: 0,
            },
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
            SessionEvent::ModelUsageRecorded { .. } => "model_usage_recorded",
            SessionEvent::TurnCompleted { .. } => "turn_completed",
            SessionEvent::TurnCancelled { .. } => "turn_cancelled",
            SessionEvent::TurnFailed { .. } => "turn_failed",
            SessionEvent::ContextCompacted { .. } => "context_compacted",
            SessionEvent::ModelChanged { .. } => "model_changed",
            SessionEvent::SessionUpdated { .. } => "session_updated",
        }
    }

    pub(super) fn event_turn_id(event: &SessionEvent) -> Option<&str> {
        match event {
            SessionEvent::SessionCreated { .. }
            | SessionEvent::SessionDeleted
            | SessionEvent::ContextCompacted { .. }
            | SessionEvent::ModelChanged { .. }
            | SessionEvent::SessionUpdated { .. } => None,
            SessionEvent::TurnStarted { turn_id, .. }
            | SessionEvent::ToolCallStarted { turn_id, .. }
            | SessionEvent::ToolCallFinished { turn_id, .. }
            | SessionEvent::MessageAdded { turn_id, .. }
            | SessionEvent::ModelUsageRecorded { turn_id, .. }
            | SessionEvent::TurnCompleted { turn_id, .. }
            | SessionEvent::TurnCancelled { turn_id }
            | SessionEvent::TurnFailed { turn_id, .. } => Some(turn_id.as_str()),
        }
    }

    pub(super) fn encode_event(event: &SessionEvent) -> Result<String, SessionStoreError> {
        let dto = match event {
            SessionEvent::SessionCreated {
                preset_id,
                model,
                title,
            } => SessionEventDto::SessionCreated {
                provider_id: model.provider_id.as_str().to_owned(),
                model_id: model.model_id.as_str().to_owned(),
                preset_id: preset_id.as_str().to_owned(),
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
            },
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
            } => SessionEventDto::SessionUpdated {
                title: title.clone(),
                status: status.as_str().to_owned(),
                provider_id: model.provider_id.as_str().to_owned(),
                model_id: model.model_id.as_str().to_owned(),
                preset_id: preset_id.as_str().to_owned(),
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
                title,
            } => Ok(SessionEvent::SessionCreated {
                preset_id: PresetId::new(preset_id).map_err(backend_err)?,
                model: ModelRef::new(
                    ProviderId::new(provider_id).map_err(backend_err)?,
                    ModelId::new(model_id).map_err(backend_err)?,
                ),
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
            SessionEventDto::ModelUsageRecorded {
                turn_id,
                provider_id,
                model_id,
                prompt_tokens,
                completion_tokens,
                total_tokens,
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
                    cached_tokens: 0,
                    cache_creation_tokens: 0,
                    reasoning_tokens: 0,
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
            }),
        }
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
            },
            TurnOutcome::MaxStepsReached { partial } => Self::MaxStepsReached {
                final_text: partial.final_text.clone(),
                steps_executed: partial.steps_executed,
                prompt_tokens: partial.usage.prompt_tokens,
                completion_tokens: partial.usage.completion_tokens,
                total_tokens: partial.usage.total_tokens,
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
            } => TurnOutcome::Completed(TurnSummary {
                final_text,
                steps_executed,
                usage: TokenUsage {
                    prompt_tokens,
                    completion_tokens,
                    total_tokens,
                    cached_tokens: 0,
                    cache_creation_tokens: 0,
                    reasoning_tokens: 0,
                },
            }),
            Self::MaxStepsReached {
                final_text,
                steps_executed,
                prompt_tokens,
                completion_tokens,
                total_tokens,
            } => TurnOutcome::MaxStepsReached {
                partial: TurnSummary {
                    final_text,
                    steps_executed,
                    usage: TokenUsage {
                        prompt_tokens,
                        completion_tokens,
                        total_tokens,
                        cached_tokens: 0,
                        cache_creation_tokens: 0,
                        reasoning_tokens: 0,
                    },
                },
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{CompactionRecord, SessionEvent};

    use super::SqliteCodec;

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
}
