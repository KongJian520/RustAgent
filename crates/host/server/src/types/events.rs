//! SSE event envelopes and session HTTP request DTOs.

use serde::{Deserialize, Serialize};

use super::session::{
    AuditItem, BoardSnapshot, InboxItem, JobItem, PlanStep, SessionMode, SessionStatus,
    SteerIntent, ToolCallItem, UploadedFileItem,
};

/// Built-in core SSE event variants matching `web/src/types/protocol.ts`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum CoreSseEvent {
    /// Incremental assistant text or reasoning chunk.
    #[serde(rename = "token.delta")]
    TokenDelta {
        /// Owning session identifier.
        session_id: String,
        /// Target assistant message identifier.
        message_id: String,
        /// Appended text delta.
        delta: String,
        /// Target channel (`text` | `reasoning`).
        channel: &'static str,
    },
    /// Tool execution started, updated, or completed.
    #[serde(rename = "tool.lifecycle")]
    ToolLifecycle {
        /// Owning session identifier.
        session_id: String,
        /// Target assistant message identifier.
        message_id: String,
        /// Updated tool card.
        tool: ToolCallItem,
    },
    /// Updated blackboard projection.
    #[serde(rename = "board.snapshot")]
    BoardSnapshot {
        /// Owning session identifier.
        session_id: String,
        /// Latest blackboard state.
        board: BoardSnapshot,
        /// Projected plan steps.
        plan: Vec<PlanStep>,
        /// Active wait/job handles.
        jobs: Vec<JobItem>,
        /// Current step index.
        step: u32,
        /// Progress percentage.
        progress: u8,
        /// Estimated context window utilization percentage.
        context_pct: u8,
    },
    /// Confirmation that an inbox message was enqueued/consumed.
    #[serde(rename = "inbox.ack")]
    InboxAck {
        /// Owning session identifier.
        session_id: String,
        /// Inbox entry.
        item: InboxItem,
    },
    /// Audit event appended to the inspector timeline.
    #[serde(rename = "audit.event")]
    AuditEvent {
        /// Owning session identifier.
        session_id: String,
        /// Audit row.
        entry: AuditItem,
    },
    /// Session status transition.
    #[serde(rename = "session.status")]
    SessionStatus {
        /// Owning session identifier.
        session_id: String,
        /// New lifecycle status.
        status: SessionStatus,
    },
}

impl CoreSseEvent {
    /// Returns the owning session identifier for this built-in SSE event.
    #[must_use]
    pub fn session_id(&self) -> &str {
        match self {
            Self::TokenDelta { session_id, .. }
            | Self::ToolLifecycle { session_id, .. }
            | Self::BoardSnapshot { session_id, .. }
            | Self::InboxAck { session_id, .. }
            | Self::AuditEvent { session_id, .. }
            | Self::SessionStatus { session_id, .. } => session_id.as_str(),
        }
    }
}

/// Wire-format SSE event: either a built-in [`CoreSseEvent`] or a driver-defined JSON object.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum ServerSseEvent {
    /// Core workbench SSE event.
    Core(Box<CoreSseEvent>),
    /// Pluggable driver/domain SSE event serialized directly as a JSON object with `"type"`.
    Custom(serde_json::Value),
}

impl From<CoreSseEvent> for ServerSseEvent {
    fn from(event: CoreSseEvent) -> Self {
        Self::Core(Box::new(event))
    }
}

impl ServerSseEvent {
    /// Returns the owning session identifier when present on this SSE event.
    #[must_use]
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::Core(ev) => Some(ev.session_id()),
            Self::Custom(val) => val.get("session_id").and_then(serde_json::Value::as_str),
        }
    }

    /// Constructs a custom domain SSE event with `"type"` and `"session_id"` fields merged with `fields`.
    #[must_use]
    pub fn custom(
        event_type: &str,
        session_id: impl Into<String>,
        fields: serde_json::Value,
    ) -> Self {
        let mut map = match fields {
            serde_json::Value::Object(m) => m,
            other => {
                let mut m = serde_json::Map::new();
                m.insert("payload".to_owned(), other);
                m
            }
        };
        map.insert(
            "type".to_owned(),
            serde_json::Value::String(event_type.to_owned()),
        );
        map.insert(
            "session_id".to_owned(),
            serde_json::Value::String(session_id.into()),
        );
        Self::Custom(serde_json::Value::Object(map))
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreateSessionRequest {
    pub(crate) mode: SessionMode,
    #[serde(default)]
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) prompt: String,
    #[serde(default)]
    pub(crate) defer_start: bool,
}

#[derive(Debug, Deserialize)]
pub(crate) struct InboxRequest {
    pub(crate) intent: SteerIntent,
    pub(crate) content: String,
    #[serde(default)]
    pub(crate) attachments: Vec<UploadedFileItem>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ControlRequest {
    pub(crate) action: String,
}
