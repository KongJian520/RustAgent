//! Live broadcast hub for committed durable events and ephemeral deltas.
//!
//! `EventHub` never allocates sequence numbers; durable events must already be
//! committed to a [`crate::SessionStore`] before being published here.
//!
//! Subscribers interested in a single session should use
//! [`EventHub::subscribe_session`] so traffic from unrelated sessions cannot
//! fill their bounded buffer and trigger false `Lagged` resyncs.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::tool_policy::PendingApproval;
use crate::{EventEnvelope, SessionId, StreamDelta};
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
    /// An ephemeral interactive tool approval prompt.
    ApprovalRequested(PendingApproval),
    /// Notification that a pending tool approval was resolved or cancelled.
    ApprovalResolved {
        /// Owning session identifier.
        session_id: SessionId,
        /// Resolved approval identifier.
        approval_id: String,
        /// Outcome label (`allow_once`, `allow_session`, `allow_global`, `denied`, `cancelled`).
        decision: &'static str,
    },
}

/// Broadcast-only fan-out hub for session events and live streaming deltas.
#[derive(Clone)]
pub struct EventHub {
    capacity: usize,
    global_tx: broadcast::Sender<HubEvent>,
    sessions: Arc<Mutex<BTreeMap<SessionId, broadcast::Sender<HubEvent>>>>,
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
        let capacity = capacity.max(1);
        let (global_tx, _) = broadcast::channel(capacity);
        Self {
            capacity,
            global_tx,
            sessions: Arc::new(Mutex::new(BTreeMap::new())),
            shutdown: CancellationToken::new(),
        }
    }

    /// Subscribes to live events across all sessions published after this call.
    ///
    /// Prefer [`Self::subscribe_session`] for per-session SSE streams so high
    /// delta volume in other sessions cannot cause `Lagged` errors.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<HubEvent> {
        self.global_tx.subscribe()
    }

    /// Subscribes to live events for a single session published after this call.
    ///
    /// Callers performing catch-up should call `subscribe_session()` **before**
    /// reading historical events from `SessionStore`, then skip any durable
    /// event whose `seq <= last_replayed_seq`. When the last receiver for a
    /// session drops, its channel entry is reclaimed automatically.
    #[must_use]
    pub fn subscribe_session(&self, session_id: &SessionId) -> broadcast::Receiver<HubEvent> {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = sessions.get(session_id) {
            return existing.subscribe();
        }
        // Opportunistically prune channels with no remaining subscribers.
        sessions.retain(|_, tx| tx.receiver_count() > 0);
        let (tx, rx) = broadcast::channel(self.capacity);
        sessions.insert(session_id.clone(), tx);
        rx
    }

    /// Returns the number of sessions currently holding at least one live
    /// per-session subscriber.
    #[must_use]
    pub fn active_session_channels(&self) -> usize {
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sessions.retain(|_, tx| tx.receiver_count() > 0);
        sessions.len()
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
        let session_id = envelope.session_id.clone();
        self.publish_for_session(&session_id, HubEvent::Durable(envelope));
    }

    /// Publishes an ephemeral streaming delta to active subscribers.
    pub fn publish_delta(&self, delta: StreamDelta) {
        let session_id = delta.session_id.clone();
        self.publish_for_session(&session_id, HubEvent::Delta(delta));
    }

    /// Publishes an ephemeral tool approval request to active subscribers.
    pub fn publish_approval_requested(&self, approval: PendingApproval) {
        if let Ok(session_id) = SessionId::new(approval.session_id.clone()) {
            self.publish_for_session(&session_id, HubEvent::ApprovalRequested(approval));
        }
    }

    /// Publishes notification that a pending tool approval was resolved or cancelled.
    pub fn publish_approval_resolved(
        &self,
        session_id: &SessionId,
        approval_id: String,
        decision: &'static str,
    ) {
        self.publish_for_session(
            session_id,
            HubEvent::ApprovalResolved {
                session_id: session_id.clone(),
                approval_id,
                decision,
            },
        );
    }

    fn publish_for_session(&self, session_id: &SessionId, event: HubEvent) {
        let session_tx = {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(tx) = sessions.get(session_id) {
                if tx.receiver_count() > 0 {
                    Some(tx.clone())
                } else {
                    sessions.remove(session_id);
                    None
                }
            } else {
                None
            }
        };
        let has_global = self.global_tx.receiver_count() > 0;
        match (session_tx, has_global) {
            (Some(tx), true) => {
                let _ = tx.send(event.clone());
                let _ = self.global_tx.send(event);
            }
            (Some(tx), false) => {
                let _ = tx.send(event);
            }
            (None, true) => {
                let _ = self.global_tx.send(event);
            }
            (None, false) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{EventHub, HubEvent};
    use crate::{SessionId, StreamDelta, StreamDeltaKind, TurnId};

    #[test]
    fn per_session_channels_isolate_lag_and_reclaim_on_drop() {
        let hub = EventHub::new(4);
        let s1 = SessionId::new("s1").expect("session id");
        let s2 = SessionId::new("s2").expect("session id");
        let t1 = TurnId::new("t1").expect("turn id");
        let t2 = TurnId::new("t2").expect("turn id");

        let mut rx_s2 = hub.subscribe_session(&s2);
        assert_eq!(hub.active_session_channels(), 1);

        // Flood session 1 with far more events than channel capacity (4).
        for index in 0..64 {
            hub.publish_delta(StreamDelta {
                session_id: s1.clone(),
                turn_id: t1.clone(),
                stream_index: index,
                step: 1,
                kind: StreamDeltaKind::Text("flood".to_owned()),
            });
        }

        // Publish one event for session 2: rx_s2 must receive it cleanly with no Lagged error.
        hub.publish_delta(StreamDelta {
            session_id: s2.clone(),
            turn_id: t2,
            stream_index: 0,
            step: 1,
            kind: StreamDeltaKind::Text("clean".to_owned()),
        });

        let received = rx_s2.try_recv().expect("s2 must not lag from s1 flood");
        match received {
            HubEvent::Delta(delta) => {
                assert_eq!(delta.session_id, s2);
                assert_eq!(delta.kind, StreamDeltaKind::Text("clean".to_owned()));
            }
            HubEvent::Durable(_)
            | HubEvent::ApprovalRequested(_)
            | HubEvent::ApprovalResolved { .. } => panic!("expected delta"),
        }

        drop(rx_s2);
        assert_eq!(hub.active_session_channels(), 0);
    }
}
