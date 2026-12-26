//! Session event tracking, output streaming sink, and usage accounting for `runner.react`.

use std::sync::Arc;

use harness_kernel::BoxFuture;
use harness_protocol::{
    now_unix_ms, AgentContext, ChatMessage, EventEnvelope, EventId, EventLogStore, HarnessEvent,
    OutputSink, OutputStream, ParentSessionId, ProtocolError, SessionId, SessionMeta, StateStore,
    TokenUsage, ToolCallId,
};

pub(crate) struct BusOutputSink {
    pub(crate) agent: AgentContext,
    pub(crate) call_id: ToolCallId,
}

impl OutputSink for BusOutputSink {
    fn emit(&self, stream: OutputStream, chunk: String) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.agent.scope.bus().publish(EventEnvelope {
                event_id: EventId::new(),
                parent_id: None,
                seq: 0,
                timestamp_ms: now_unix_ms(),
                session_id: Some(self.agent.session_id),
                parent_session_id: self.agent.scope.resolve::<ParentSessionId>().map(|p| p.0),
                agent_id: Some(self.agent.agent_id),
                scope_id: self.agent.scope.id(),
                payload: HarnessEvent::ToolOutputChunk {
                    call_id: self.call_id.clone(),
                    stream,
                    chunk,
                },
            });
        })
    }
}

pub(crate) struct EventTracker {
    agent: AgentContext,
    event_log: Option<Arc<dyn EventLogStore>>,
    last_event_id: Option<EventId>,
    next_seq: u64,
    initial_history: Vec<ChatMessage>,
}

impl EventTracker {
    pub(crate) async fn load(
        agent: &AgentContext,
        event_log: Option<Arc<dyn EventLogStore>>,
    ) -> Result<Self, ProtocolError> {
        let mut last_event_id = None;
        let mut next_seq = 1_u64;
        let mut initial_history = Vec::new();

        if let Some(store) = &event_log {
            let existing = store.read_session(agent.session_id).await?;
            for record in existing {
                last_event_id = Some(record.event_id);
                next_seq = next_seq.max(record.seq.saturating_add(1));
                if let HarnessEvent::MessageRecorded { message, .. } = record.payload {
                    initial_history.push(message);
                }
            }
        }

        Ok(Self {
            agent: agent.clone(),
            event_log,
            last_event_id,
            next_seq,
            initial_history,
        })
    }

    pub(crate) fn take_initial_history(&mut self) -> Vec<ChatMessage> {
        std::mem::take(&mut self.initial_history)
    }

    pub(crate) fn last_event_id(&self) -> Option<EventId> {
        self.last_event_id
    }

    pub(crate) async fn record_durable(
        &mut self,
        payload: HarnessEvent,
    ) -> Result<EventId, ProtocolError> {
        let event_id = EventId::new();
        let envelope = EventEnvelope {
            event_id,
            parent_id: self.last_event_id,
            seq: self.next_seq,
            timestamp_ms: now_unix_ms(),
            session_id: Some(self.agent.session_id),
            parent_session_id: self.agent.scope.resolve::<ParentSessionId>().map(|p| p.0),
            agent_id: Some(self.agent.agent_id),
            scope_id: self.agent.scope.id(),
            payload,
        };
        if let Some(store) = &self.event_log {
            store.append(&envelope).await?;
        }
        harness_protocol::audit::record_audit_envelope(&envelope);
        self.agent.scope.bus().publish(envelope);
        self.last_event_id = Some(event_id);
        self.next_seq = self.next_seq.saturating_add(1);
        Ok(event_id)
    }

    pub(crate) fn emit_ephemeral(&self, payload: HarnessEvent) {
        self.agent.scope.bus().publish(EventEnvelope {
            event_id: EventId::new(),
            parent_id: self.last_event_id,
            seq: 0,
            timestamp_ms: now_unix_ms(),
            session_id: Some(self.agent.session_id),
            parent_session_id: self.agent.scope.resolve::<ParentSessionId>().map(|p| p.0),
            agent_id: Some(self.agent.agent_id),
            scope_id: self.agent.scope.id(),
            payload,
        });
    }
}

pub(crate) async fn ensure_session_indexed(
    state_store: Option<&dyn StateStore>,
    session_id: SessionId,
    prompt: &str,
) -> Result<(), ProtocolError> {
    let Some(store) = state_store else {
        return Ok(());
    };
    let now = now_unix_ms();
    match store.get_session(session_id).await? {
        Some(mut existing) => {
            if existing.title == "New Session" || existing.title.trim().is_empty() {
                existing.title = derive_session_title(prompt);
            }
            existing.updated_at_ms = now;
            store.upsert_session(&existing).await?;
        }
        None => {
            store
                .upsert_session(&SessionMeta {
                    session_id,
                    title: derive_session_title(prompt),
                    head_event_id: None,
                    created_at_ms: now,
                    updated_at_ms: now,
                })
                .await?;
        }
    }
    Ok(())
}

pub(crate) async fn update_session_head(
    state_store: Option<&dyn StateStore>,
    session_id: SessionId,
    head_event_id: Option<EventId>,
) -> Result<(), ProtocolError> {
    let Some(store) = state_store else {
        return Ok(());
    };
    if let Some(mut meta) = store.get_session(session_id).await? {
        meta.head_event_id = head_event_id;
        meta.updated_at_ms = now_unix_ms();
        store.upsert_session(&meta).await?;
    }
    Ok(())
}

fn derive_session_title(prompt: &str) -> String {
    let first_line = prompt.lines().next().unwrap_or("").trim();
    if first_line.is_empty() {
        return "New Session".into();
    }
    let truncated: String = first_line.chars().take(48).collect();
    if first_line.chars().count() > 48 {
        format!("{truncated}…")
    } else {
        truncated
    }
}

pub(crate) fn accumulate_usage(total: &mut TokenUsage, step: TokenUsage) {
    total.prompt_tokens = total.prompt_tokens.saturating_add(step.prompt_tokens);
    total.cached_prompt_tokens = total
        .cached_prompt_tokens
        .saturating_add(step.cached_prompt_tokens);
    total.completion_tokens = total
        .completion_tokens
        .saturating_add(step.completion_tokens);
    total.reasoning_tokens = total.reasoning_tokens.saturating_add(step.reasoning_tokens);
}
