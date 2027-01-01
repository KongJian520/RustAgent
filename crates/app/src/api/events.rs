//! Server-Sent Events endpoint for durable session events and live deltas.
//!
//! Durable events carry SSE `id: <seq>` and `event: session_event`.
//! Ephemeral streaming deltas intentionally omit SSE `id` so clients never
//! treat a live delta as a durable recovery cursor.

use std::collections::{BTreeSet, VecDeque};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures::stream::{self, Stream};
use harness_core::sessions::{HubEvent, SessionRuntimeError};
use harness_core::{
    EventEnvelope, SessionEvent, SessionId, SessionStatus, SessionStore, StreamDelta,
    StreamDeltaKind, TurnId, TurnOutcome,
};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use super::ApiError;
use crate::api::sessions::MessageResponse;
use crate::state::AppState;

const REPLAY_PAGE_SIZE: usize = 128;
const SSE_CHANNEL_CAPACITY: usize = 128;
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);

/// Query parameters for `GET /api/sessions/{id}/events`.
#[derive(Debug, Deserialize)]
pub(crate) struct EventsQuery {
    /// Durable event sequence cursor to replay strictly after.
    #[serde(default)]
    pub(crate) after_seq: Option<u64>,
}

#[derive(Debug, Serialize, TS)]
#[ts(rename = "DurableEventEnvelope")]
pub(crate) struct DurableEventPayload {
    #[ts(type = "number")]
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

#[derive(Debug, Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(rename = "SessionEvent")]
pub(crate) enum SessionEventPayload {
    SessionCreated {
        provider_id: String,
        model: String,
        preset_id: String,
        workspace_root: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(as = "Option<Vec<String>>", optional)]
        extra_roots: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        system_prompt_override: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        title: Option<String>,
    },
    SessionDeleted,
    TurnStarted {
        turn_id: String,
        user_message: MessageResponse,
    },
    ToolCallStarted {
        turn_id: String,
        #[ts(type = "number")]
        step: usize,
        call_id: String,
        name: String,
        #[ts(type = "unknown")]
        arguments: serde_json::Value,
    },
    ToolCallFinished {
        turn_id: String,
        #[ts(type = "number")]
        step: usize,
        call_id: String,
        content: String,
        is_error: bool,
    },
    MessageAdded {
        turn_id: String,
        message: MessageResponse,
    },
    ConversationRewound {
        #[ts(type = "number")]
        keep_messages: usize,
    },
    BranchPrepared {
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        parent_turn_id: Option<String>,
    },
    BranchSelected {
        turn_id: String,
    },
    BranchPruned {
        turn_id: String,
    },
    ModelUsageRecorded {
        turn_id: String,
        provider_id: String,
        model_id: String,
        #[ts(type = "number")]
        prompt_tokens: u64,
        #[ts(type = "number")]
        completion_tokens: u64,
        #[ts(type = "number")]
        total_tokens: u64,
        #[ts(type = "number")]
        cached_tokens: u64,
        #[ts(type = "number")]
        cache_creation_tokens: u64,
        #[ts(type = "number")]
        reasoning_tokens: u64,
    },
    SubagentUsageRecorded {
        turn_id: String,
        #[ts(type = "number")]
        prompt_tokens: u64,
        #[ts(type = "number")]
        completion_tokens: u64,
        #[ts(type = "number")]
        total_tokens: u64,
        #[ts(type = "number")]
        cached_tokens: u64,
        #[ts(type = "number")]
        cache_creation_tokens: u64,
        #[ts(type = "number")]
        reasoning_tokens: u64,
    },
    TurnCompleted {
        turn_id: String,
        #[ts(type = "\"completed\" | \"max_steps_reached\"")]
        outcome: &'static str,
        final_text: String,
        #[ts(type = "number")]
        steps_executed: usize,
        #[ts(type = "number")]
        prompt_tokens: u64,
        #[ts(type = "number")]
        completion_tokens: u64,
        #[ts(type = "number")]
        total_tokens: u64,
        #[ts(type = "number")]
        cached_tokens: u64,
        #[ts(type = "number")]
        cache_creation_tokens: u64,
        #[ts(type = "number")]
        reasoning_tokens: u64,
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
        #[ts(type = "number")]
        compacted_messages: usize,
        #[ts(type = "number")]
        tokens_before: u64,
        #[ts(type = "number")]
        tokens_after: u64,
    },
    ModelChanged {
        provider_id: String,
        model: String,
    },
    SessionUpdated {
        title: Option<String>,
        #[ts(as = "SessionStatus")]
        status: &'static str,
        provider_id: String,
        model: String,
        preset_id: String,
        workspace_root: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(as = "Option<Vec<String>>", optional)]
        extra_roots: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        system_prompt_override: Option<String>,
    },
    TodoUpdated {
        todos: harness_core::TodoList,
    },
}

impl From<&SessionEvent> for SessionEventPayload {
    #[expect(
        clippy::too_many_lines,
        reason = "single exhaustive mapping from every durable session event to its SSE payload"
    )]
    fn from(event: &SessionEvent) -> Self {
        match event {
            SessionEvent::SessionCreated {
                model,
                preset_id,
                workspace_root,
                extra_roots,
                system_prompt_override,
                title,
            } => Self::SessionCreated {
                provider_id: model.provider_id.as_str().to_owned(),
                model: model.model_id.as_str().to_owned(),
                preset_id: preset_id.as_str().to_owned(),
                workspace_root: workspace_root.to_string_lossy().into_owned(),
                extra_roots: extra_roots
                    .iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect(),
                system_prompt_override: system_prompt_override.clone(),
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
            SessionEvent::ConversationRewound { keep_messages } => Self::ConversationRewound {
                keep_messages: *keep_messages,
            },
            SessionEvent::BranchPrepared { parent_turn_id } => Self::BranchPrepared {
                parent_turn_id: parent_turn_id.as_ref().map(|id| id.as_str().to_owned()),
            },
            SessionEvent::BranchSelected { turn_id } => Self::BranchSelected {
                turn_id: turn_id.as_str().to_owned(),
            },
            SessionEvent::BranchPruned { turn_id } => Self::BranchPruned {
                turn_id: turn_id.as_str().to_owned(),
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
                cached_tokens: usage.cached_tokens,
                cache_creation_tokens: usage.cache_creation_tokens,
                reasoning_tokens: usage.reasoning_tokens,
            },
            SessionEvent::SubagentUsageRecorded { turn_id, usage } => Self::SubagentUsageRecorded {
                turn_id: turn_id.as_str().to_owned(),
                prompt_tokens: usage.prompt_tokens,
                completion_tokens: usage.completion_tokens,
                total_tokens: usage.total_tokens,
                cached_tokens: usage.cached_tokens,
                cache_creation_tokens: usage.cache_creation_tokens,
                reasoning_tokens: usage.reasoning_tokens,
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
                    cached_tokens: summary.usage.cached_tokens,
                    cache_creation_tokens: summary.usage.cache_creation_tokens,
                    reasoning_tokens: summary.usage.reasoning_tokens,
                }
            }
            SessionEvent::TurnCancelled { turn_id } => Self::TurnCancelled {
                turn_id: turn_id.as_str().to_owned(),
            },
            SessionEvent::TurnFailed { turn_id, error } => Self::TurnFailed {
                turn_id: turn_id.as_str().to_owned(),
                error: error.clone(),
            },
            SessionEvent::ContextCompacted {
                summary,
                compacted_messages,
                tokens_before,
                tokens_after,
            } => Self::ContextCompacted {
                summary: summary.clone(),
                compacted_messages: *compacted_messages,
                tokens_before: *tokens_before,
                tokens_after: *tokens_after,
            },
            SessionEvent::ModelChanged { model } => Self::ModelChanged {
                provider_id: model.provider_id.as_str().to_owned(),
                model: model.model_id.as_str().to_owned(),
            },
            SessionEvent::SessionUpdated {
                title,
                status,
                model,
                preset_id,
                workspace_root,
                extra_roots,
                system_prompt_override,
            } => Self::SessionUpdated {
                title: title.clone(),
                status: status.as_str(),
                provider_id: model.provider_id.as_str().to_owned(),
                model: model.model_id.as_str().to_owned(),
                preset_id: preset_id.as_str().to_owned(),
                workspace_root: workspace_root.to_string_lossy().into_owned(),
                extra_roots: extra_roots
                    .iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect(),
                system_prompt_override: system_prompt_override.clone(),
            },
            SessionEvent::TodoUpdated { todos } => Self::TodoUpdated {
                todos: todos.clone(),
            },
        }
    }
}

#[derive(Debug, Serialize, TS)]
pub(crate) struct StreamDeltaPayload {
    session_id: String,
    turn_id: String,
    #[ts(type = "number")]
    stream_index: u64,
    #[ts(type = "number")]
    step: usize,
    #[ts(type = "\"text\" | \"reasoning\" | \"tool_call\"")]
    kind: &'static str,
    delta: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    tool_call: Option<StreamToolCallPayload>,
}

/// Serialized tool-call snapshot carried by live `tool_call` deltas.
#[derive(Debug, Serialize, TS)]
#[ts(rename = "StreamToolCall")]
pub(crate) struct StreamToolCallPayload {
    call_id: String,
    name: String,
    #[ts(type = "unknown")]
    arguments: serde_json::Value,
}

impl StreamDeltaPayload {
    fn from_delta(delta: StreamDelta) -> Self {
        let (kind, text, tool_call) = match delta.kind {
            StreamDeltaKind::Text(text) => ("text", text, None),
            StreamDeltaKind::Reasoning(text) => ("reasoning", text, None),
            StreamDeltaKind::ToolCall(call) => (
                "tool_call",
                String::new(),
                Some(StreamToolCallPayload {
                    call_id: call.call_id,
                    name: call.name,
                    arguments: call.arguments,
                }),
            ),
        };
        Self {
            session_id: delta.session_id.as_str().to_owned(),
            turn_id: delta.turn_id.as_str().to_owned(),
            stream_index: delta.stream_index,
            step: delta.step,
            kind,
            delta: text,
            tool_call,
        }
    }

    fn into_sse(delta: StreamDelta) -> Event {
        let payload = Self::from_delta(delta);
        let data = serde_json::to_string(&payload).unwrap_or_default();
        // Intentionally omit `.id(...)` so live deltas never overwrite the durable cursor.
        Event::default().event("stream_delta").data(data)
    }
}

#[derive(Debug, Serialize, TS)]
pub(crate) struct ResyncPayload {
    reason: &'static str,
    #[ts(type = "number")]
    high_water_seq: u64,
}

#[derive(Debug, Serialize, TS)]
pub(crate) struct ApprovalResolvedPayload {
    session_id: String,
    approval_id: String,
    decision: &'static str,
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

impl ApprovalResolvedPayload {
    fn into_sse(session_id: &SessionId, approval_id: String, decision: &'static str) -> Event {
        let payload = Self {
            session_id: session_id.as_str().to_owned(),
            approval_id,
            decision,
        };
        let data = serde_json::to_string(&payload).unwrap_or_default();
        Event::default().event("approval_resolved").data(data)
    }
}

pub(crate) async fn stream_events(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
    headers: HeaderMap,
    query: Result<Query<EventsQuery>, QueryRejection>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let Path(id) = path.map_err(ApiError::from)?;
    let Query(query) = query.map_err(ApiError::from)?;
    let session_id = SessionId::new(id)
        .map_err(|error| ApiError::BadRequest(format!("invalid `session_id`: {error}")))?;
    if state.sessions.load_session(&session_id).await?.is_none() {
        return Err(ApiError::from(SessionRuntimeError::NotFound(session_id)));
    }
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .and_then(|text| text.trim().parse::<u64>().ok());
    // On EventSource reconnects the browser sends the latest durable seq as
    // `Last-Event-ID`; it must win over the initial `after_seq` baked into the
    // URL, otherwise every reconnect replays history from the first snapshot.
    let initial_after_seq = last_event_id.or(query.after_seq).unwrap_or(0);

    // Subscribe BEFORE reading historical events so concurrent commits are not lost.
    let rx = state.sessions.hub().subscribe_session(&session_id);
    let shutdown = state.sessions.hub().shutdown_token();
    let store = state.sessions.store().clone();
    let (tx, stream_rx) = mpsc::channel::<Result<Event, Infallible>>(SSE_CHANNEL_CAPACITY);

    tokio::spawn(pump_events(
        store,
        rx,
        tx,
        session_id,
        initial_after_seq,
        shutdown,
    ));

    let body = stream::unfold(stream_rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    Ok(Sse::new(body).keep_alive(KeepAlive::new().interval(KEEPALIVE_INTERVAL)))
}

/// Replays durable events from `initial_after_seq`, then forwards live hub events.
///
/// The task is tied to the SSE response body: when the client disconnects and
/// drops the receiver, `tx.closed()` resolves and aborts both the replay query
/// and the otherwise idle live loop so the task cannot leak.
async fn pump_events(
    store: Arc<dyn SessionStore>,
    mut rx: broadcast::Receiver<HubEvent>,
    tx: mpsc::Sender<Result<Event, Infallible>>,
    session_id: SessionId,
    initial_after_seq: u64,
    shutdown: CancellationToken,
) {
    let mut pump = EventPump {
        session_id,
        tx,
        last_sent_seq: initial_after_seq,
        closed_turns: BoundedTurnSet::new(MAX_TRACKED_CLOSED_TURNS),
    };

    if !pump
        .replay_history(&store, initial_after_seq, &shutdown)
        .await
    {
        return;
    }
    if !pump.drain_buffered(&mut rx).await {
        return;
    }
    if shutdown.is_cancelled() {
        return;
    }
    pump.forward_live(&mut rx, &shutdown).await;
}

struct EventPump {
    session_id: SessionId,
    tx: mpsc::Sender<Result<Event, Infallible>>,
    last_sent_seq: u64,
    closed_turns: BoundedTurnSet,
}

impl EventPump {
    /// Returns `true` when replay finished normally and pumping should continue.
    async fn replay_history(
        &mut self,
        store: &Arc<dyn SessionStore>,
        initial_after_seq: u64,
        shutdown: &CancellationToken,
    ) -> bool {
        let mut cursor = initial_after_seq;
        let mut replay_target: Option<u64> = None;

        loop {
            let page = tokio::select! {
                biased;
                () = self.tx.closed() => return false,
                () = shutdown.cancelled() => return false,
                page = store.list_events(&self.session_id, cursor, REPLAY_PAGE_SIZE) => page,
            };
            let Ok(page) = page else {
                let _ = self
                    .tx
                    .send(Ok(ResyncPayload::into_sse(
                        "store_error",
                        self.last_sent_seq,
                    )))
                    .await;
                return false;
            };
            if page.resync_required {
                let _ = self
                    .tx
                    .send(Ok(ResyncPayload::into_sse(
                        "cursor_expired",
                        page.high_water_seq,
                    )))
                    .await;
                return false;
            }
            let target = *replay_target.get_or_insert(page.high_water_seq);
            let mut reached_target = false;
            for envelope in page.events {
                if envelope.seq > target {
                    reached_target = true;
                    break;
                }
                if envelope.seq <= self.last_sent_seq {
                    continue;
                }
                self.last_sent_seq = envelope.seq;
                cursor = envelope.seq;
                record_closed_turn(&mut self.closed_turns, &envelope.event);
                if self
                    .tx
                    .send(Ok(DurableEventPayload::into_sse(&envelope)))
                    .await
                    .is_err()
                {
                    return false;
                }
            }
            if !page.has_more || reached_target || cursor >= target {
                return true;
            }
        }
    }

    /// Drains events buffered during replay; drops deltas belonging to turns
    /// whose terminal event was already replayed.
    async fn drain_buffered(&mut self, rx: &mut broadcast::Receiver<HubEvent>) -> bool {
        loop {
            match rx.try_recv() {
                Ok(event) => {
                    if !self.forward_hub_event(event).await {
                        return false;
                    }
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => return true,
                Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {
                    let _ = self
                        .tx
                        .send(Ok(ResyncPayload::into_sse("lagged", self.last_sent_seq)))
                        .await;
                    return false;
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Closed) => return false,
            }
        }
    }

    async fn forward_live(
        &mut self,
        rx: &mut broadcast::Receiver<HubEvent>,
        shutdown: &CancellationToken,
    ) {
        loop {
            tokio::select! {
                biased;
                // The receiver is dropped when the HTTP response body is dropped.
                () = self.tx.closed() => return,
                () = shutdown.cancelled() => return,
                event = rx.recv() => match event {
                    Ok(hub_event) => {
                        if !self.forward_hub_event(hub_event).await {
                            return;
                        }
                    }
                    Err(RecvError::Lagged(_)) => {
                        let _ = self
                            .tx
                            .send(Ok(ResyncPayload::into_sse("lagged", self.last_sent_seq)))
                            .await;
                        return;
                    }
                    Err(RecvError::Closed) => return,
                },
            }
        }
    }

    /// Forwards one hub event to the SSE stream; returns `false` when the stream
    /// should terminate (client disconnected or session deleted).
    async fn forward_hub_event(&mut self, event: HubEvent) -> bool {
        match event {
            HubEvent::Durable(envelope) => {
                if envelope.session_id != self.session_id || envelope.seq <= self.last_sent_seq {
                    return true;
                }
                let deleted = matches!(envelope.event, SessionEvent::SessionDeleted);
                self.last_sent_seq = envelope.seq;
                record_closed_turn(&mut self.closed_turns, &envelope.event);
                if self
                    .tx
                    .send(Ok(DurableEventPayload::into_sse(&envelope)))
                    .await
                    .is_err()
                {
                    return false;
                }
                !deleted
            }
            HubEvent::Delta(delta) => {
                if delta.session_id != self.session_id || self.closed_turns.contains(&delta.turn_id)
                {
                    return true;
                }
                self.tx
                    .send(Ok(StreamDeltaPayload::into_sse(delta)))
                    .await
                    .is_ok()
            }
            HubEvent::ApprovalRequested(approval) => {
                if approval.session_id != self.session_id.as_str() {
                    return true;
                }
                let data = serde_json::to_string(&approval).unwrap_or_default();
                let event = Event::default().event("approval_requested").data(data);
                self.tx.send(Ok(event)).await.is_ok()
            }
            HubEvent::ApprovalResolved {
                session_id,
                approval_id,
                decision,
            } => {
                if session_id != self.session_id {
                    return true;
                }
                self.tx
                    .send(Ok(ApprovalResolvedPayload::into_sse(
                        &session_id,
                        approval_id,
                        decision,
                    )))
                    .await
                    .is_ok()
            }
        }
    }
}

const MAX_TRACKED_CLOSED_TURNS: usize = 64;

/// Bounded FIFO set of terminal turn IDs so long-lived SSE connections drop
/// stale deltas without unbounded memory growth.
struct BoundedTurnSet {
    limit: usize,
    order: VecDeque<TurnId>,
    set: BTreeSet<TurnId>,
}

impl BoundedTurnSet {
    const fn new(limit: usize) -> Self {
        Self {
            limit,
            order: VecDeque::new(),
            set: BTreeSet::new(),
        }
    }

    fn contains(&self, turn_id: &TurnId) -> bool {
        self.set.contains(turn_id)
    }

    fn insert(&mut self, turn_id: TurnId) {
        if !self.set.insert(turn_id.clone()) {
            return;
        }
        self.order.push_back(turn_id);
        while self.order.len() > self.limit {
            if let Some(evicted) = self.order.pop_front() {
                self.set.remove(&evicted);
            }
        }
    }
}

fn record_closed_turn(closed_turns: &mut BoundedTurnSet, event: &SessionEvent) {
    match event {
        SessionEvent::TurnCompleted { turn_id, .. }
        | SessionEvent::TurnCancelled { turn_id }
        | SessionEvent::TurnFailed { turn_id, .. } => {
            closed_turns.insert(turn_id.clone());
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::sync::Arc;
    use std::time::Duration;

    use async_trait::async_trait;
    use axum::response::sse::Event;
    use harness_core::{
        EventEnvelope, EventPage, SessionEvent, SessionId, SessionRecord, SessionStore,
        SessionStoreError, SessionSummary, StreamDelta, StreamDeltaKind, TurnId,
    };
    use tokio::sync::{Notify, mpsc};

    use super::{BoundedTurnSet, SessionEventPayload, StreamDeltaPayload, pump_events};
    use harness_core::sessions::{EventHub, MemorySessionStore};
    use harness_core::{ModelId, ModelRef, ProviderId, TokenUsage, TurnSummary};

    /// Store whose `list_events` blocks until the caller (or a dropped SSE task)
    /// cancels it, signalling when the replay query has begun.
    struct GatedListEventsStore {
        inner: MemorySessionStore,
        list_started: Arc<Notify>,
    }

    #[async_trait]
    impl SessionStore for GatedListEventsStore {
        async fn list_sessions(&self) -> Result<Vec<SessionSummary>, SessionStoreError> {
            self.inner.list_sessions().await
        }

        async fn load_session(
            &self,
            id: &SessionId,
        ) -> Result<Option<SessionRecord>, SessionStoreError> {
            self.inner.load_session(id).await
        }

        async fn create_session(
            &self,
            session: SessionSummary,
        ) -> Result<EventEnvelope, SessionStoreError> {
            self.inner.create_session(session).await
        }

        async fn delete_session(&self, id: &SessionId) -> Result<EventEnvelope, SessionStoreError> {
            self.inner.delete_session(id).await
        }

        async fn append_event(
            &self,
            id: &SessionId,
            event: SessionEvent,
        ) -> Result<EventEnvelope, SessionStoreError> {
            self.inner.append_event(id, event).await
        }

        async fn list_events(
            &self,
            session_id: &SessionId,
            after_seq: u64,
            limit: usize,
        ) -> Result<EventPage, SessionStoreError> {
            self.list_started.notify_one();
            std::future::pending::<()>().await;
            self.inner.list_events(session_id, after_seq, limit).await
        }
    }

    #[tokio::test]
    async fn pump_events_exits_live_loop_when_client_disconnects() {
        let store: Arc<dyn SessionStore> = Arc::new(MemorySessionStore::new());
        let hub = EventHub::new(16);
        let rx = hub.subscribe();
        let shutdown = hub.shutdown_token();
        let (tx, mut stream_rx) = mpsc::channel::<Result<Event, Infallible>>(8);
        let session_id = SessionId::new("sse-test").expect("session id");
        let handle = tokio::spawn(pump_events(store, rx, tx, session_id.clone(), 0, shutdown));

        hub.publish_delta(StreamDelta {
            session_id,
            turn_id: TurnId::new("turn-1").expect("turn id"),
            stream_index: 0,
            step: 1,
            kind: StreamDeltaKind::Text("tok".to_owned()),
        });
        let forwarded = tokio::time::timeout(Duration::from_secs(1), stream_rx.recv())
            .await
            .expect("delta should be forwarded");
        assert!(forwarded.is_some(), "delta should reach the SSE body");

        // The task is now parked on an idle hub; dropping the body receiver must end it.
        drop(stream_rx);
        tokio::time::timeout(Duration::from_secs(1), handle)
            .await
            .expect("SSE task should exit after client disconnect")
            .expect("SSE task should not panic");
    }

    #[tokio::test]
    async fn pump_events_exits_replay_when_client_disconnects_while_store_pending() {
        let list_started = Arc::new(Notify::new());
        let store: Arc<dyn SessionStore> = Arc::new(GatedListEventsStore {
            inner: MemorySessionStore::new(),
            list_started: Arc::clone(&list_started),
        });
        let hub = EventHub::new(16);
        let rx = hub.subscribe();
        let shutdown = hub.shutdown_token();
        let (tx, stream_rx) = mpsc::channel::<Result<Event, Infallible>>(8);
        let session_id = SessionId::new("sse-test").expect("session id");
        let handle = tokio::spawn(pump_events(store, rx, tx, session_id, 0, shutdown));

        tokio::time::timeout(Duration::from_secs(1), list_started.notified())
            .await
            .expect("replay should start with a store query");
        drop(stream_rx);

        tokio::time::timeout(Duration::from_secs(1), handle)
            .await
            .expect("SSE task should stop waiting on the store after client disconnect")
            .expect("SSE task should not panic");
    }

    #[test]
    fn stream_delta_payload_matches_text_reasoning_and_tool_call_contract() {
        let session_id = SessionId::new("sse-shape").expect("session id");
        let turn_id = TurnId::new("turn-1").expect("turn id");

        let text = serde_json::to_value(StreamDeltaPayload::from_delta(StreamDelta {
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            stream_index: 0,
            step: 1,
            kind: StreamDeltaKind::Text("hello".to_owned()),
        }))
        .expect("serialize text delta");
        assert_eq!(text["session_id"], "sse-shape");
        assert_eq!(text["turn_id"], "turn-1");
        assert_eq!(text["stream_index"], 0);
        assert_eq!(text["step"], 1);
        assert_eq!(text["kind"], "text");
        assert_eq!(text["delta"], "hello");
        assert!(
            text.get("tool_call").is_none(),
            "text deltas must omit tool_call: {text}"
        );

        let reasoning = serde_json::to_value(StreamDeltaPayload::from_delta(StreamDelta {
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            stream_index: 1,
            step: 1,
            kind: StreamDeltaKind::Reasoning("thinking".to_owned()),
        }))
        .expect("serialize reasoning delta");
        assert_eq!(reasoning["kind"], "reasoning");
        assert_eq!(reasoning["delta"], "thinking");
        assert!(reasoning.get("tool_call").is_none());

        let tool_call = serde_json::to_value(StreamDeltaPayload::from_delta(StreamDelta {
            session_id,
            turn_id,
            stream_index: 2,
            step: 2,
            kind: StreamDeltaKind::ToolCall(harness_core::ToolCall {
                call_id: "call-1".to_owned(),
                name: "read".to_owned(),
                arguments: serde_json::json!({"file_path": "README.md"}),
            }),
        }))
        .expect("serialize tool call delta");
        assert_eq!(tool_call["stream_index"], 2);
        assert_eq!(tool_call["step"], 2);
        assert_eq!(tool_call["kind"], "tool_call");
        assert_eq!(tool_call["delta"], "");
        assert_eq!(tool_call["tool_call"]["call_id"], "call-1");
        assert_eq!(tool_call["tool_call"]["name"], "read");
        assert_eq!(
            tool_call["tool_call"]["arguments"]["file_path"],
            "README.md"
        );
    }

    #[test]
    fn durable_usage_payloads_serialize_detail_counters() {
        let model = ModelRef::new(
            ProviderId::new("openai").expect("provider"),
            ModelId::new("gpt-test").expect("model"),
        );
        let usage = TokenUsage {
            prompt_tokens: 1_000,
            completion_tokens: 200,
            total_tokens: 1_200,
            cached_tokens: 640,
            cache_creation_tokens: 160,
            reasoning_tokens: 120,
        };
        let turn_id = TurnId::new("turn-1").expect("turn id");

        let recorded = serde_json::to_value(SessionEventPayload::from(
            &SessionEvent::ModelUsageRecorded {
                turn_id: turn_id.clone(),
                model,
                usage,
            },
        ))
        .expect("serialize model usage payload");
        assert_eq!(recorded["type"], "model_usage_recorded");
        assert_eq!(recorded["prompt_tokens"], 1_000);
        assert_eq!(recorded["completion_tokens"], 200);
        assert_eq!(recorded["total_tokens"], 1_200);
        assert_eq!(recorded["cached_tokens"], 640);
        assert_eq!(recorded["cache_creation_tokens"], 160);
        assert_eq!(recorded["reasoning_tokens"], 120);

        let completed =
            serde_json::to_value(SessionEventPayload::from(&SessionEvent::TurnCompleted {
                turn_id,
                outcome: harness_core::TurnOutcome::Completed(TurnSummary {
                    final_text: "done".to_owned(),
                    steps_executed: 2,
                    usage,
                }),
            }))
            .expect("serialize turn completed payload");
        assert_eq!(completed["type"], "turn_completed");
        assert_eq!(completed["prompt_tokens"], 1_000);
        assert_eq!(completed["cached_tokens"], 640);
        assert_eq!(completed["cache_creation_tokens"], 160);
        assert_eq!(completed["reasoning_tokens"], 120);
    }

    #[test]
    fn bounded_turn_set_evicts_oldest_entries_in_fifo_order() {
        let mut set = BoundedTurnSet::new(2);
        let t1 = TurnId::new("t1").expect("t1");
        let t2 = TurnId::new("t2").expect("t2");
        let t3 = TurnId::new("t3").expect("t3");

        set.insert(t1.clone());
        set.insert(t2.clone());
        set.insert(t1.clone()); // duplicate does not evict
        assert!(set.contains(&t1));
        assert!(set.contains(&t2));

        set.insert(t3.clone());
        assert!(!set.contains(&t1));
        assert!(set.contains(&t2));
        assert!(set.contains(&t3));
    }
}
