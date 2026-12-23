//! Typed control message inbox for safe turn-boundary injection.

use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::id::ControlMessageId;

/// Origin subsystem of a [`ControlMessage`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlSource {
    /// Interactive user steering input.
    User,
    /// Orchestrator or dispatcher guidance (progress, budget, pivot, plan).
    Orchestrator,
    /// Background job completion or status notification.
    Background,
    /// Harness system notice.
    System,
}

/// Delivery priority for [`ControlMessage`] items (higher priority drains first).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ControlPriority {
    /// Low-priority informational notice.
    Low,
    /// Default priority control message.
    #[default]
    Normal,
    /// High-priority steering or completion notice.
    High,
}

/// Typed control message queued for injection at a safe turn boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlMessage {
    /// Unique control message identifier.
    pub id: ControlMessageId,
    /// Originating subsystem.
    pub source: ControlSource,
    /// Delivery priority.
    #[serde(default)]
    pub priority: ControlPriority,
    /// Concise message content injected as `MessageOrigin::Control`.
    pub content: String,
    /// Optional deduplication key; newer unexpired messages with the same key replace older ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedupe_key: Option<String>,
    /// Creation timestamp in Unix epoch milliseconds.
    pub created_at_ms: i64,
    /// Optional expiration timestamp in Unix epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
}

impl ControlMessage {
    /// Constructs a new control message with a fresh identifier and no dedupe key or expiry.
    #[must_use]
    pub fn new(
        source: ControlSource,
        priority: ControlPriority,
        content: impl Into<String>,
        created_at_ms: i64,
    ) -> Self {
        Self {
            id: ControlMessageId::new(),
            source,
            priority,
            content: content.into(),
            dedupe_key: None,
            created_at_ms,
            expires_at_ms: None,
        }
    }

    /// Sets the deduplication key used by [`SessionInbox`].
    #[must_use]
    pub fn with_dedupe_key(mut self, dedupe_key: impl Into<String>) -> Self {
        self.dedupe_key = Some(dedupe_key.into());
        self
    }

    /// Returns `true` if this message has expired relative to `now_unix_ms`.
    #[must_use]
    pub fn is_expired(&self, now_unix_ms: i64) -> bool {
        self.expires_at_ms
            .is_some_and(|expires| now_unix_ms >= expires)
    }
}

/// Thread-safe session inbox holding pending [`ControlMessage`] items until a safe injection point.
#[derive(Debug, Clone)]
pub struct SessionInbox {
    items: Arc<Mutex<Vec<ControlMessage>>>,
    max_capacity: usize,
}

impl Default for SessionInbox {
    fn default() -> Self {
        Self::new(64)
    }
}

impl SessionInbox {
    /// Creates an empty inbox retaining at most `max_capacity` pending messages.
    #[must_use]
    pub fn new(max_capacity: usize) -> Self {
        Self {
            items: Arc::new(Mutex::new(Vec::new())),
            max_capacity: max_capacity.max(1),
        }
    }

    /// Enqueues `message`, replacing any existing item with the same non-empty `dedupe_key`.
    pub fn enqueue(&self, message: ControlMessage) {
        let mut guard = self.items.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(key) = &message.dedupe_key {
            guard.retain(|existing| existing.dedupe_key.as_deref() != Some(key.as_str()));
        }
        guard.push(message);
        if guard.len() > self.max_capacity {
            // Evict lowest-priority oldest messages first when capacity is exceeded.
            guard.sort_by(|a, b| {
                b.priority
                    .cmp(&a.priority)
                    .then_with(|| a.created_at_ms.cmp(&b.created_at_ms))
            });
            guard.truncate(self.max_capacity);
        }
    }

    /// Drops expired messages and drains up to `max_items` ready messages ordered by
    /// descending [`ControlPriority`] then ascending `created_at_ms`.
    #[must_use]
    pub fn drain_ready(&self, now_unix_ms: i64, max_items: usize) -> Vec<ControlMessage> {
        let mut guard = self.items.lock().unwrap_or_else(PoisonError::into_inner);
        guard.retain(|msg| !msg.is_expired(now_unix_ms));
        if guard.is_empty() || max_items == 0 {
            return Vec::new();
        }
        guard.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.created_at_ms.cmp(&b.created_at_ms))
        });
        let take = guard.len().min(max_items);
        guard.drain(..take).collect()
    }

    /// Returns a snapshot of all currently queued messages (for persistence across restarts).
    #[must_use]
    pub fn snapshot(&self, now_unix_ms: i64) -> Vec<ControlMessage> {
        let mut guard = self.items.lock().unwrap_or_else(PoisonError::into_inner);
        guard.retain(|msg| !msg.is_expired(now_unix_ms));
        guard.clone()
    }

    /// Restores persisted unexpired messages into this inbox.
    pub fn restore(&self, messages: impl IntoIterator<Item = ControlMessage>, now_unix_ms: i64) {
        for msg in messages {
            if !msg.is_expired(now_unix_ms) {
                self.enqueue(msg);
            }
        }
    }

    /// Returns the number of currently queued messages (before expiry pruning).
    #[must_use]
    pub fn len(&self) -> usize {
        self.items
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Returns `true` if no messages are currently queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
