//! Sequenced, ring-buffered global SSE event hub supporting `Last-Event-ID` / `after_seq`
//! incremental replay and automatic `resync` signaling when a subscriber falls behind.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use tokio::sync::broadcast;

use super::types::ServerSseEvent;

/// Default maximum number of recent events retained in the in-memory replay ring.
pub(crate) const DEFAULT_RING_CAPACITY: usize = 4096;

/// Live broadcast channel capacity per subscriber before Tokio reports `Lagged`.
const BROADCAST_CAPACITY: usize = 1024;

/// A single workbench SSE event stamped with a process-wide monotonically increasing sequence ID.
#[derive(Debug, Clone)]
pub(crate) struct SequencedEvent {
    pub(crate) seq: u64,
    pub(crate) event: ServerSseEvent,
}

/// Outcome of subscribing to [`EventStreamHub`] with an optional `after_seq` resume cursor.
pub(crate) enum SubscribeOutcome {
    /// Fresh subscription with no cursor; client has or will fetch the full REST snapshot.
    Ready {
        current_seq: u64,
        rx: broadcast::Receiver<SequencedEvent>,
    },
    /// All events strictly after `after_seq` are still in the ring and returned in `replay`.
    Replay {
        current_seq: u64,
        replay: Vec<SequencedEvent>,
        rx: broadcast::Receiver<SequencedEvent>,
    },
    /// Cursor is out of range (evicted from ring or ahead of a restarted server); client must
    /// refetch the full REST snapshot while keeping this stream open.
    Resync {
        current_seq: u64,
        reason: &'static str,
        rx: broadcast::Receiver<SequencedEvent>,
    },
}

struct RingState {
    next_seq: u64,
    ring: VecDeque<SequencedEvent>,
}

/// Process-wide multiplexed SSE hub shared across all sessions and HTTP stream handlers.
pub(crate) struct EventStreamHub {
    ring_capacity: usize,
    state: Mutex<RingState>,
    tx: broadcast::Sender<SequencedEvent>,
}

impl EventStreamHub {
    pub(crate) fn new() -> Self {
        Self::with_capacity(DEFAULT_RING_CAPACITY)
    }

    pub(crate) fn with_capacity(ring_capacity: usize) -> Self {
        let cap = ring_capacity.max(1);
        let (tx, _rx) = broadcast::channel(BROADCAST_CAPACITY);
        Self {
            ring_capacity: cap,
            state: Mutex::new(RingState {
                next_seq: 1,
                ring: VecDeque::with_capacity(cap.min(1024)),
            }),
            tx,
        }
    }

    /// Assigns the next monotonic `seq`, appends to the replay ring, and broadcasts to live
    /// subscribers while holding the ring lock so `subscribe()` is linearizable with `publish()`.
    pub(crate) fn publish(&self, event: ServerSseEvent) -> SequencedEvent {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let seq = guard.next_seq;
        guard.next_seq = guard.next_seq.saturating_add(1);
        let item = SequencedEvent { seq, event };
        if guard.ring.len() >= self.ring_capacity {
            let _ = guard.ring.pop_front();
        }
        guard.ring.push_back(item.clone());
        let _ = self.tx.send(item.clone());
        item
    }

    /// Subscribes to the live broadcast stream and atomically computes any replay or resync action
    /// for an optional `after_seq` cursor.
    pub(crate) fn subscribe(&self, after_seq: Option<u64>) -> SubscribeOutcome {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let rx = self.tx.subscribe();
        let current_seq = guard.next_seq.saturating_sub(1);

        let Some(cursor) = after_seq else {
            return SubscribeOutcome::Ready { current_seq, rx };
        };

        if cursor > current_seq {
            return SubscribeOutcome::Resync {
                current_seq,
                reason: "server_restarted",
                rx,
            };
        }

        if cursor == current_seq {
            return SubscribeOutcome::Replay {
                current_seq,
                replay: Vec::new(),
                rx,
            };
        }

        let oldest_seq = guard.ring.front().map(|e| e.seq);
        if oldest_seq.is_none_or(|oldest| cursor.saturating_add(1) < oldest) {
            return SubscribeOutcome::Resync {
                current_seq,
                reason: "buffer_evicted",
                rx,
            };
        }

        let replay = guard
            .ring
            .iter()
            .filter(|e| e.seq > cursor)
            .cloned()
            .collect();
        SubscribeOutcome::Replay {
            current_seq,
            replay,
            rx,
        }
    }

    pub(crate) fn latest_seq(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .next_seq
            .saturating_sub(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{CoreSseEvent, SessionStatus};

    fn status_event(session_id: &str) -> ServerSseEvent {
        CoreSseEvent::SessionStatus {
            session_id: session_id.to_owned(),
            status: SessionStatus::Running,
        }
        .into()
    }

    #[test]
    fn subscribe_replays_exact_delta_and_handles_boundaries() {
        let hub = EventStreamHub::with_capacity(4);
        assert_eq!(hub.latest_seq(), 0);

        for idx in 1..=3 {
            let published = hub.publish(status_event(&format!("s-{idx}")));
            assert_eq!(published.seq, idx);
        }
        assert_eq!(hub.latest_seq(), 3);

        // Fresh subscribe without cursor -> Ready at latest seq.
        match hub.subscribe(None) {
            SubscribeOutcome::Ready { current_seq, .. } => assert_eq!(current_seq, 3),
            _ => panic!("expected Ready"),
        }

        // Caught up cursor -> empty Replay.
        match hub.subscribe(Some(3)) {
            SubscribeOutcome::Replay {
                current_seq,
                replay,
                ..
            } => {
                assert_eq!(current_seq, 3);
                assert!(replay.is_empty());
            }
            _ => panic!("expected empty Replay"),
        }

        // Cursor within ring -> replays (1, 3] = [2, 3].
        match hub.subscribe(Some(1)) {
            SubscribeOutcome::Replay {
                current_seq,
                replay,
                ..
            } => {
                assert_eq!(current_seq, 3);
                let seqs: Vec<u64> = replay.iter().map(|e| e.seq).collect();
                assert_eq!(seqs, vec![2, 3]);
            }
            _ => panic!("expected delta Replay"),
        }

        // Cursor at 0 while seq 1 is still in ring -> replays [1, 2, 3].
        match hub.subscribe(Some(0)) {
            SubscribeOutcome::Replay { replay, .. } => {
                let seqs: Vec<u64> = replay.iter().map(|e| e.seq).collect();
                assert_eq!(seqs, vec![1, 2, 3]);
            }
            _ => panic!("expected full Replay from 0"),
        }
    }

    #[test]
    fn subscribe_signals_resync_on_eviction_or_server_restart() {
        let hub = EventStreamHub::with_capacity(3);
        for idx in 1..=5 {
            let _ = hub.publish(status_event(&format!("s-{idx}")));
        }
        // Ring holds [3, 4, 5]. Cursor 2 needs seq 3 (oldest) -> still replayable.
        match hub.subscribe(Some(2)) {
            SubscribeOutcome::Replay { replay, .. } => {
                let seqs: Vec<u64> = replay.iter().map(|e| e.seq).collect();
                assert_eq!(seqs, vec![3, 4, 5]);
            }
            _ => panic!("expected Replay at exact oldest-1 boundary"),
        }

        // Cursor 1 needs seq 2 which was evicted -> Resync(buffer_evicted).
        match hub.subscribe(Some(1)) {
            SubscribeOutcome::Resync {
                current_seq,
                reason,
                ..
            } => {
                assert_eq!(current_seq, 5);
                assert_eq!(reason, "buffer_evicted");
            }
            _ => panic!("expected Resync for evicted cursor"),
        }

        // Cursor ahead of server seq (e.g. server restarted) -> Resync(server_restarted).
        match hub.subscribe(Some(99)) {
            SubscribeOutcome::Resync {
                current_seq,
                reason,
                ..
            } => {
                assert_eq!(current_seq, 5);
                assert_eq!(reason, "server_restarted");
            }
            _ => panic!("expected Resync for server restart"),
        }
    }
}
