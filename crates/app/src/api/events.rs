//! Server-Sent Events endpoint for durable session events and live deltas.
//!
//! Durable events carry SSE `id: <seq>` and `event: session_event`.
//! Ephemeral streaming deltas intentionally omit SSE `id` so clients never
//! treat a live delta as a durable recovery cursor.

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures::stream::{self, Stream};
use harness_core::{EventEnvelope, SessionEvent, StreamDelta, StreamDeltaKind, TurnOutcome};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;

use crate::api::sessions::MessageResponse;
use crate::sessions::HubEvent;
use crate::state::AppState;

const REPLAY_PAGE_SIZE: usize = 128;
const SSE_CHANNEL_CAPACITY: usize = 128;
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

/// Query parameters for `GET /api/events`.
#[derive(Debug, Deserialize)]
pub(crate) struct EventsQuery {
    /// Durable event sequence cursor to replay strictly after.
    #[serde(default)]
    pub(crate) after_seq: Option<u64>,
}

#[derive(Debug, Serialize)]
struct DurableEventPayload {
    seq: u64,
    session_id: String,
    timestamp: String,
    event: SessionEventPayload,
}

impl DurableEventPayload {
    fn into_sse(envelope: &EventEnvelope) -> Event {
        let payload = Self {
            seq: envelope.seq,
            session_id: envelope.session_id.as_str().to_owned(),
            timestamp: envelope.timestamp.to_string(),
            event: SessionEventPayload::from(&envelope.event),
        };
        let data = serde_json::to_string(&payload).unwrap_or_default();
        Event::default()
            .id(envelope.seq.to_string())
            .event("session_event")
            .data(data)
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum SessionEventPayload {
    SessionCreated {
        provider_id: String,
        model: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    SessionDeleted,
    TurnStarted {
        turn_id: String,
        user_message: MessageResponse,
    },
    ToolCallStarted {
        turn_id: String,
        step: usize,
        call_id: String,
        name: String,
        arguments: serde_json::Value,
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
        message: MessageResponse,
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
        outcome: &'static str,
        final_text: String,
        steps_executed: usize,
        prompt_tokens: u64,
        completion_tokens: u64,
        total_tokens: u64,
    },
    TurnCancelled {
        turn_id: String,
    },
    TurnFailed {
        turn_id: String,
        error: String,
    },
}

impl From<&SessionEvent> for SessionEventPayload {
    fn from(event: &SessionEvent) -> Self {
        match event {
            SessionEvent::SessionCreated { model, title } => Self::SessionCreated {
                provider_id: model.provider_id.as_str().to_owned(),
                model: model.model_id.as_str().to_owned(),
                title: title.clone(),
            },
            SessionEvent::SessionDeleted => Self::SessionDeleted,
            SessionEvent::TurnStarted {
                turn_id,
                user_message,
            } => Self::TurnStarted {
                turn_id: turn_id.as_str().to_owned(),
                user_message: MessageResponse::from(user_message.clone()),
            },
            SessionEvent::ToolCallStarted {
                turn_id,
                step,
                call,
            } => Self::ToolCallStarted {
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
            } => Self::ToolCallFinished {
                turn_id: turn_id.as_str().to_owned(),
                step: *step,
                call_id: call_id.clone(),
                content: content.clone(),
                is_error: *is_error,
            },
            SessionEvent::MessageAdded { turn_id, message } => Self::MessageAdded {
                turn_id: turn_id.as_str().to_owned(),
                message: MessageResponse::from(message.clone()),
            },
            SessionEvent::ModelUsageRecorded {
                turn_id,
                model,
                usage,
            } => Self::ModelUsageRecorded {
                turn_id: turn_id.as_str().to_owned(),
                provider_id: model.provider_id.as_str().to_owned(),
                model_id: model.model_id.as_str().to_owned(),
                prompt_tokens: usage.prompt_tokens,
                completion_tokens: usage.completion_tokens,
                total_tokens: usage.total_tokens,
            },
            SessionEvent::TurnCompleted { turn_id, outcome } => {
                let (outcome_name, summary) = match outcome {
                    TurnOutcome::Completed(summary) => ("completed", summary),
                    TurnOutcome::MaxStepsReached { partial } => ("max_steps_reached", partial),
                };
                Self::TurnCompleted {
                    turn_id: turn_id.as_str().to_owned(),
                    outcome: outcome_name,
                    final_text: summary.final_text.clone(),
                    steps_executed: summary.steps_executed,
                    prompt_tokens: summary.usage.prompt_tokens,
                    completion_tokens: summary.usage.completion_tokens,
                    total_tokens: summary.usage.total_tokens,
                }
            }
            SessionEvent::TurnCancelled { turn_id } => Self::TurnCancelled {
                turn_id: turn_id.as_str().to_owned(),
            },
            SessionEvent::TurnFailed { turn_id, error } => Self::TurnFailed {
                turn_id: turn_id.as_str().to_owned(),
                error: error.clone(),
            },
        }
    }
}

#[derive(Debug, Serialize)]
struct StreamDeltaPayload {
    session_id: String,
    turn_id: String,
    stream_index: u64,
    step: usize,
    kind: &'static str,
    delta: String,
}

impl StreamDeltaPayload {
    fn into_sse(delta: StreamDelta) -> Event {
        let (kind, text) = match delta.kind {
            StreamDeltaKind::Text(text) => ("text", text),
            StreamDeltaKind::Reasoning(text) => ("reasoning", text),
        };
        let payload = Self {
            session_id: delta.session_id.as_str().to_owned(),
            turn_id: delta.turn_id.as_str().to_owned(),
            stream_index: delta.stream_index,
            step: delta.step,
            kind,
            delta: text,
        };
        let data = serde_json::to_string(&payload).unwrap_or_default();
        // Intentionally omit `.id(...)` so live deltas never overwrite the durable cursor.
        Event::default().event("stream_delta").data(data)
    }
}

#[derive(Debug, Serialize)]
struct ResyncPayload {
    reason: &'static str,
    high_water_seq: u64,
}

impl ResyncPayload {
    fn into_sse(reason: &'static str, high_water_seq: u64) -> Event {
        let payload = Self {
            reason,
            high_water_seq,
        };
        let data = serde_json::to_string(&payload).unwrap_or_default();
        Event::default().event("resync").data(data)
    }
}

pub(crate) async fn stream_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|text| text.trim().parse::<u64>().ok());
    let initial_after_seq = query.after_seq.or(last_event_id).unwrap_or(0);

    // Subscribe BEFORE reading historical events so concurrent commits are not lost.
    let mut rx = state.sessions.hub().subscribe();
    let store = state.sessions.store().clone();
    let (tx, stream_rx) = mpsc::channel::<Result<Event, Infallible>>(SSE_CHANNEL_CAPACITY);

    tokio::spawn(async move {
        let mut last_sent_seq = initial_after_seq;
        let mut cursor = initial_after_seq;
        let mut replay_target: Option<u64> = None;

        loop {
            let Ok(page) = store.list_events(None, cursor, REPLAY_PAGE_SIZE).await else {
                let _ = tx
                    .send(Ok(ResyncPayload::into_sse("store_error", last_sent_seq)))
                    .await;
                return;
            };
            if page.resync_required {
                let _ = tx
                    .send(Ok(ResyncPayload::into_sse(
                        "cursor_expired",
                        page.high_water_seq,
                    )))
                    .await;
                return;
            }
            let target = *replay_target.get_or_insert(page.high_water_seq);
            let mut reached_target = false;
            for envelope in page.events {
                if envelope.seq > target {
                    reached_target = true;
                    break;
                }
                if envelope.seq <= last_sent_seq {
                    continue;
                }
                last_sent_seq = envelope.seq;
                cursor = envelope.seq;
                if tx
                    .send(Ok(DurableEventPayload::into_sse(&envelope)))
                    .await
                    .is_err()
                {
                    return;
                }
            }
            if !page.has_more || reached_target || cursor >= target {
                break;
            }
        }

        loop {
            match rx.recv().await {
                Ok(HubEvent::Durable(envelope)) => {
                    if envelope.seq <= last_sent_seq {
                        continue;
                    }
                    last_sent_seq = envelope.seq;
                    if tx
                        .send(Ok(DurableEventPayload::into_sse(&envelope)))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                Ok(HubEvent::Delta(delta)) => {
                    if tx
                        .send(Ok(StreamDeltaPayload::into_sse(delta)))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                Err(RecvError::Lagged(_)) => {
                    let _ = tx
                        .send(Ok(ResyncPayload::into_sse("lagged", last_sent_seq)))
                        .await;
                    return;
                }
                Err(RecvError::Closed) => return,
            }
        }
    });

    let body = stream::unfold(stream_rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    Sse::new(body).keep_alive(KeepAlive::new().interval(KEEPALIVE_INTERVAL))
}
