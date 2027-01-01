//! In-memory [`SessionStore`] with per-session sequence allocation.
//!
//! This store is intended for V1 runtime bring-up and tests. Process restarts
//! discard all state, and durable event history is retained in memory without
//! eviction so `after_seq` catch-up matches future SQLite semantics.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use crate::{
    EventEnvelope, EventPage, NewToolAuditEntry, SessionEvent, SessionId, SessionRecord,
    SessionStore, SessionStoreError, SessionSummary, SessionUsage, ToolAuditEntry, ToolAuditFilter,
    ToolAuditPage, ToolAuditStore,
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
    audit_logs: Vec<ToolAuditEntry>,
    next_audit_id: i64,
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
                audit_logs: Vec::new(),
                next_audit_id: 1,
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
                tree: crate::sessions::ConversationTree::default(),
                usage: SessionUsage::default(),
                compaction: None,
                todos: crate::agent::todo::TodoList::default(),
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
            record.apply_event(&envelope);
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

#[async_trait]
impl ToolAuditStore for MemorySessionStore {
    async fn append_audit(&self, entry: NewToolAuditEntry) -> Result<(), SessionStoreError> {
        let mut state = self.lock_state()?;
        let id = state.next_audit_id;
        state.next_audit_id = state.next_audit_id.saturating_add(1);
        state.audit_logs.push(ToolAuditEntry {
            id,
            timestamp: entry.timestamp,
            session_id: entry.session_id,
            turn_id: entry.turn_id,
            call_id: entry.call_id,
            tool_name: entry.tool_name,
            tool_source: entry.tool_source,
            arguments_summary: entry.arguments_summary,
            decision: entry.decision,
            matched_rule: entry.matched_rule,
            outcome: entry.outcome,
            duration_ms: entry.duration_ms,
        });
        Ok(())
    }

    async fn query_audit(
        &self,
        filter: &ToolAuditFilter,
    ) -> Result<ToolAuditPage, SessionStoreError> {
        let state = self.lock_state()?;
        let limit = filter.limit.clamp(1, 500);
        let matching: Vec<&ToolAuditEntry> = state
            .audit_logs
            .iter()
            .rev()
            .filter(|entry| {
                filter
                    .session_id
                    .as_deref()
                    .is_none_or(|sid| entry.session_id == sid)
                    && filter
                        .tool_name
                        .as_deref()
                        .is_none_or(|name| entry.tool_name == name)
                    && filter
                        .decision
                        .is_none_or(|decision| entry.decision == decision)
            })
            .collect();
        let total = matching.len();
        let entries: Vec<ToolAuditEntry> = matching
            .into_iter()
            .skip(filter.offset)
            .take(limit)
            .cloned()
            .collect();
        let has_more = filter.offset.saturating_add(entries.len()) < total;
        Ok(ToolAuditPage {
            entries,
            total,
            has_more,
        })
    }
}
