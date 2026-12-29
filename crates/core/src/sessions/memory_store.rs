//! In-memory [`SessionStore`] with per-session sequence allocation.
//!
//! This store is intended for V1 runtime bring-up and tests. Process restarts
//! discard all state, and durable event history is retained in memory without
//! eviction so `after_seq` catch-up matches future SQLite semantics.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use crate::{
    CompactionRecord, ContextUsage, EventEnvelope, EventPage, SessionEvent, SessionId,
    SessionRecord, SessionStore, SessionStoreError, SessionSummary, SessionUsage, TurnStatus,
};
use async_trait::async_trait;
use jiff::Timestamp;

/// In-memory implementation of [`SessionStore`].
pub struct MemorySessionStore {
    state: Mutex<MemoryState>,
}

struct MemoryState {
    sessions: BTreeMap<SessionId, SessionRecord>,
    events: BTreeMap<SessionId, Vec<EventEnvelope>>,
}

impl Default for MemorySessionStore {
    fn default() -> Self {
        Self::new()
    }
}

impl MemorySessionStore {
    /// Creates an empty in-memory session store.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(MemoryState {
                sessions: BTreeMap::new(),
                events: BTreeMap::new(),
            }),
        }
    }

    fn lock_state(&self) -> Result<MutexGuard<'_, MemoryState>, SessionStoreError> {
        self.state
            .lock()
            .map_err(|_| SessionStoreError::Backend("session store lock poisoned".to_owned()))
    }
}

impl MemoryState {
    fn commit_event(
        &mut self,
        session_id: SessionId,
        event: SessionEvent,
        timestamp: Timestamp,
    ) -> EventEnvelope {
        let seq = self
            .events
            .get(&session_id)
            .and_then(|events| events.last())
            .map_or(1, |envelope| envelope.seq.saturating_add(1));
        let envelope = EventEnvelope {
            seq,
            session_id: session_id.clone(),
            timestamp,
            event,
        };
        self.events
            .entry(session_id)
            .or_default()
            .push(envelope.clone());
        envelope
    }

    fn apply_event(record: &mut SessionRecord, envelope: &EventEnvelope) {
        record.last_seq = envelope.seq;
        record.summary.updated_at = envelope.timestamp;
        match &envelope.event {
            SessionEvent::TurnStarted {
                turn_id,
                user_message,
            } => {
                record.summary.turn_status = TurnStatus::Running;
                record.active_turn_id = Some(turn_id.clone());
                record.messages.push(user_message.clone());
            }
            SessionEvent::MessageAdded { message, .. } => {
                record.messages.push(message.clone());
            }
            SessionEvent::ConversationRewound { keep_messages } => {
                record.messages.truncate(*keep_messages);
                let retained = record.messages.len();
                if record
                    .compaction
                    .as_ref()
                    .is_some_and(|compaction| compaction.compacted_messages > retained)
                {
                    record.compaction = None;
                }
            }
            SessionEvent::ModelUsageRecorded {
                turn_id,
                model,
                usage,
            } => {
                record.usage.total.accumulate(*usage);
                record.usage.last_context = Some(ContextUsage {
                    turn_id: turn_id.clone(),
                    model: model.clone(),
                    usage: *usage,
                });
            }
            SessionEvent::TurnCompleted { .. } => {
                record.summary.turn_status = TurnStatus::Completed;
                record.active_turn_id = None;
            }
            SessionEvent::TurnCancelled { .. } => {
                record.summary.turn_status = TurnStatus::Cancelled;
                record.active_turn_id = None;
            }
            SessionEvent::TurnFailed { .. } => {
                record.summary.turn_status = TurnStatus::Failed;
                record.active_turn_id = None;
            }
            SessionEvent::ContextCompacted {
                summary,
                compacted_messages,
                tokens_before,
                tokens_after,
            } => {
                record.compaction = Some(CompactionRecord {
                    summary: summary.clone(),
                    compacted_messages: *compacted_messages,
                    tokens_before: *tokens_before,
                    tokens_after: *tokens_after,
                });
            }
            SessionEvent::ModelChanged { model } => {
                record.summary.model = model.clone();
            }
            SessionEvent::SessionUpdated {
                title,
                status,
                model,
                preset_id,
                workspace_root,
                extra_roots,
                system_prompt_override,
            } => {
                record.summary.title.clone_from(title);
                record.summary.status = *status;
                record.summary.model = model.clone();
                record.summary.preset_id = preset_id.clone();
                record.summary.workspace_root.clone_from(workspace_root);
                record.summary.extra_roots.clone_from(extra_roots);
                record
                    .summary
                    .system_prompt_override
                    .clone_from(system_prompt_override);
            }
            SessionEvent::SessionCreated { .. }
            | SessionEvent::SessionDeleted
            | SessionEvent::ToolCallStarted { .. }
            | SessionEvent::ToolCallFinished { .. } => {}
        }
    }
}

#[async_trait]
impl SessionStore for MemorySessionStore {
    async fn list_sessions(&self) -> Result<Vec<SessionSummary>, SessionStoreError> {
        let state = self.lock_state()?;
        let mut sessions: Vec<SessionSummary> = state
            .sessions
            .values()
            .map(|record| record.summary.clone())
            .collect();
        sessions.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(sessions)
    }

    async fn load_session(
        &self,
        id: &SessionId,
    ) -> Result<Option<SessionRecord>, SessionStoreError> {
        let state = self.lock_state()?;
        Ok(state.sessions.get(id).cloned())
    }

    async fn create_session(
        &self,
        session: SessionSummary,
    ) -> Result<EventEnvelope, SessionStoreError> {
        let mut state = self.lock_state()?;
        if state.sessions.contains_key(&session.id) {
            return Err(SessionStoreError::AlreadyExists(session.id));
        }
        let event = SessionEvent::SessionCreated {
            preset_id: session.preset_id.clone(),
            model: session.model.clone(),
            workspace_root: session.workspace_root.clone(),
            extra_roots: session.extra_roots.clone(),
            system_prompt_override: session.system_prompt_override.clone(),
            title: session.title.clone(),
        };
        let timestamp = session.created_at;
        let id = session.id.clone();
        let envelope = state.commit_event(id.clone(), event, timestamp);
        state.sessions.insert(
            id,
            SessionRecord {
                summary: session,
                messages: Vec::new(),
                usage: SessionUsage::default(),
                compaction: None,
                active_turn_id: None,
                last_seq: envelope.seq,
            },
        );
        Ok(envelope)
    }

    async fn delete_session(&self, id: &SessionId) -> Result<EventEnvelope, SessionStoreError> {
        let mut state = self.lock_state()?;
        let Some(removed) = state.sessions.remove(id) else {
            return Err(SessionStoreError::NotFound(id.clone()));
        };
        let seq = state
            .events
            .remove(id)
            .and_then(|events| events.last().map(|envelope| envelope.seq))
            .unwrap_or(removed.last_seq)
            .saturating_add(1);
        Ok(EventEnvelope {
            seq,
            session_id: id.clone(),
            timestamp: Timestamp::now(),
            event: SessionEvent::SessionDeleted,
        })
    }

    async fn append_event(
        &self,
        id: &SessionId,
        event: SessionEvent,
    ) -> Result<EventEnvelope, SessionStoreError> {
        let mut state = self.lock_state()?;
        if !state.sessions.contains_key(id) {
            return Err(SessionStoreError::NotFound(id.clone()));
        }
        let timestamp = Timestamp::now();
        let envelope = state.commit_event(id.clone(), event, timestamp);
        if let Some(record) = state.sessions.get_mut(id) {
            MemoryState::apply_event(record, &envelope);
        }
        Ok(envelope)
    }

    async fn list_events(
        &self,
        session_id: &SessionId,
        after_seq: u64,
        limit: usize,
    ) -> Result<EventPage, SessionStoreError> {
        let state = self.lock_state()?;
        let limit = limit.max(1);
        let session_events = state.events.get(session_id);
        let high_water_seq = session_events
            .and_then(|events| events.last())
            .map_or(0, |envelope| envelope.seq);

        let mut events = Vec::new();
        let mut has_more = false;
        for envelope in session_events
            .into_iter()
            .flatten()
            .filter(|candidate| candidate.seq > after_seq)
        {
            if events.len() == limit {
                has_more = true;
                break;
            }
            events.push(envelope.clone());
        }

        Ok(EventPage {
            events,
            high_water_seq,
            has_more,
            // MemorySessionStore retains full history in V1 without eviction.
            resync_required: false,
        })
    }
}
