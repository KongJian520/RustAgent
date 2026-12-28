//! Live broadcast hub for committed durable events and ephemeral deltas.
//!
//! `EventHub` never allocates sequence numbers; durable events must already be
//! committed to a [`crate::SessionStore`] before being published here.

use crate::{EventEnvelope, StreamDelta};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

/// Default bounded capacity for live broadcast subscribers.
pub const DEFAULT_BROADCAST_CAPACITY: usize = 512;

/// Item distributed over [`EventHub`].
#[derive(Debug, Clone, PartialEq)]
pub enum HubEvent {
    /// A durable, per-session sequenced event committed to the store.
    Durable(EventEnvelope),
    /// An ephemeral streaming delta with no durable sequence number.
    Delta(StreamDelta),
}

/// Broadcast-only fan-out hub for session events and live streaming deltas.
#[derive(Clone)]
pub struct EventHub {
    tx: broadcast::Sender<HubEvent>,
    shutdown: CancellationToken,
}

impl Default for EventHub {
    fn default() -> Self {
        Self::new(DEFAULT_BROADCAST_CAPACITY)
    }
}

impl EventHub {
    /// Creates a hub with the given bounded channel capacity.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(1));
        Self {
            tx,
            shutdown: CancellationToken::new(),
        }
    }

    /// Subscribes to live events published after this call.
    ///
    /// Callers performing catch-up should call `subscribe()` **before** reading
    /// historical events from `SessionStore`, then skip any durable event whose
    /// `seq <= last_replayed_seq`.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<HubEvent> {
        self.tx.subscribe()
    }

    /// Returns a token that resolves when the hub is shutting down.
    ///
    /// SSE pumps select on this token so a graceful server shutdown does not
    /// wait forever for long-lived event streams to disconnect.
    #[must_use]
    pub fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    /// Resolves every shutdown token, asking live subscribers to stop.
    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }

    /// Publishes an already-committed durable event to active subscribers.
    pub fn publish_durable(&self, envelope: EventEnvelope) {
        let _ = self.tx.send(HubEvent::Durable(envelope));
    }

    /// Publishes an ephemeral streaming delta to active subscribers.
    pub fn publish_delta(&self, delta: StreamDelta) {
        let _ = self.tx.send(HubEvent::Delta(delta));
    }
}
