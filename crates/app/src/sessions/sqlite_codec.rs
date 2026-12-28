//! JSON serialization DTOs for SQLite session projections and durable events.
//!
//! Keeping these DTOs private to `harness-app` keeps `harness-core` free of
//! `serde` and storage dependencies.

use harness_core::{
    ContentPart, Message, ModelId, ModelRef, ProviderId, ProviderMeta, Role, SessionEvent,
    SessionStoreError, TokenUsage, ToolCall, TurnId, TurnOutcome, TurnSummary,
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
        let role = match message.role {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        };
        Self {
            role: role.to_owned(),
            parts: message.parts.iter().map(ContentPartDto::from).collect(),
            provider_meta: message.provider_meta.as_ref().map(|meta| ProviderMetaDto {
                provider: meta.provider.clone(),
                model: meta.model.clone(),
                replay_state: meta.replay_state.clone(),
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
        Ok(Self {
            role,
            parts,
            provider_meta,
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

pub(super) fn encode_messages(messages: &[Message]) -> Result<String, SessionStoreError> {
    let dtos: Vec<MessageDto> = messages.iter().map(MessageDto::from).collect();
    serde_json::to_string(&dtos).map_err(backend_err)
}

pub(super) fn decode_messages(json: &str) -> Result<Vec<Message>, SessionStoreError> {
    let dtos: Vec<MessageDto> = serde_json::from_str(json).map_err(backend_err)?;
    dtos.into_iter().map(Message::try_from).collect()
}

pub(super) const fn event_type(event: &SessionEvent) -> &'static str {
    match event {
        SessionEvent::SessionCreated { .. } => "session_created",
        SessionEvent::SessionDeleted => "session_deleted",
        SessionEvent::TurnStarted { .. } => "turn_started",
        SessionEvent::ToolCallStarted { .. } => "tool_call_started",
        SessionEvent::ToolCallFinished { .. } => "tool_call_finished",
        SessionEvent::MessageAdded { .. } => "message_added",
        SessionEvent::TurnCompleted { .. } => "turn_completed",
        SessionEvent::TurnCancelled { .. } => "turn_cancelled",
        SessionEvent::TurnFailed { .. } => "turn_failed",
    }
}

pub(super) fn event_turn_id(event: &SessionEvent) -> Option<&str> {
    match event {
        SessionEvent::SessionCreated { .. } | SessionEvent::SessionDeleted => None,
        SessionEvent::TurnStarted { turn_id, .. }
        | SessionEvent::ToolCallStarted { turn_id, .. }
        | SessionEvent::ToolCallFinished { turn_id, .. }
        | SessionEvent::MessageAdded { turn_id, .. }
        | SessionEvent::TurnCompleted { turn_id, .. }
        | SessionEvent::TurnCancelled { turn_id }
        | SessionEvent::TurnFailed { turn_id, .. } => Some(turn_id.as_str()),
    }
}

pub(super) fn encode_event(event: &SessionEvent) -> Result<String, SessionStoreError> {
    let dto = match event {
        SessionEvent::SessionCreated { model, title } => SessionEventDto::SessionCreated {
            provider_id: model.provider_id.as_str().to_owned(),
            model_id: model.model_id.as_str().to_owned(),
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
        SessionEvent::TurnCompleted { turn_id, outcome } => {
            let outcome = match outcome {
                TurnOutcome::Completed(summary) => TurnOutcomeDto::Completed {
                    final_text: summary.final_text.clone(),
                    steps_executed: summary.steps_executed,
                    prompt_tokens: summary.usage.prompt_tokens,
                    completion_tokens: summary.usage.completion_tokens,
                    total_tokens: summary.usage.total_tokens,
                },
                TurnOutcome::MaxStepsReached { partial } => TurnOutcomeDto::MaxStepsReached {
                    final_text: partial.final_text.clone(),
                    steps_executed: partial.steps_executed,
                    prompt_tokens: partial.usage.prompt_tokens,
                    completion_tokens: partial.usage.completion_tokens,
                    total_tokens: partial.usage.total_tokens,
                },
            };
            SessionEventDto::TurnCompleted {
                turn_id: turn_id.as_str().to_owned(),
                outcome,
            }
        }
        SessionEvent::TurnCancelled { turn_id } => SessionEventDto::TurnCancelled {
            turn_id: turn_id.as_str().to_owned(),
        },
        SessionEvent::TurnFailed { turn_id, error } => SessionEventDto::TurnFailed {
            turn_id: turn_id.as_str().to_owned(),
            error: error.clone(),
        },
    };
    serde_json::to_string(&dto).map_err(backend_err)
}

impl TurnOutcomeDto {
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
                    },
                },
            },
        }
    }
}

pub(super) fn decode_event(json: &str) -> Result<SessionEvent, SessionStoreError> {
    let dto: SessionEventDto = serde_json::from_str(json).map_err(backend_err)?;
    match dto {
        SessionEventDto::SessionCreated {
            provider_id,
            model_id,
            title,
        } => Ok(SessionEvent::SessionCreated {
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
        SessionEventDto::TurnCompleted { turn_id, outcome } => Ok(SessionEvent::TurnCompleted {
            turn_id: TurnId::new(turn_id).map_err(backend_err)?,
            outcome: outcome.into_domain(),
        }),
        SessionEventDto::TurnCancelled { turn_id } => Ok(SessionEvent::TurnCancelled {
            turn_id: TurnId::new(turn_id).map_err(backend_err)?,
        }),
        SessionEventDto::TurnFailed { turn_id, error } => Ok(SessionEvent::TurnFailed {
            turn_id: TurnId::new(turn_id).map_err(backend_err)?,
            error,
        }),
    }
}
