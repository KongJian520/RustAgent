//! Deterministic manual [`Clock`] for tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use harness_protocol::Clock;

/// Controllable [`Clock`] implementation backed by a shared atomic Unix millisecond counter.
#[derive(Debug, Clone)]
pub struct ManualClock {
    now_ms: Arc<AtomicI64>,
}

impl ManualClock {
    /// Creates a manual clock initialized to `initial_unix_ms`.
    #[must_use]
    pub fn new(initial_unix_ms: i64) -> Self {
        Self {
            now_ms: Arc::new(AtomicI64::new(initial_unix_ms)),
        }
    }

    /// Sets the clock to an exact Unix epoch millisecond timestamp.
    pub fn set(&self, unix_ms: i64) {
        self.now_ms.store(unix_ms, Ordering::SeqCst);
    }

    /// Advances the clock by `delta_ms` milliseconds and returns the updated timestamp.
    #[must_use]
    pub fn advance_ms(&self, delta_ms: i64) -> i64 {
        let prev = self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
        prev.saturating_add(delta_ms)
    }

    /// Advances the clock by `delta_secs` seconds and returns the updated timestamp.
    #[must_use]
    pub fn advance_secs(&self, delta_secs: i64) -> i64 {
        self.advance_ms(delta_secs.saturating_mul(1_000))
    }
}

impl Clock for ManualClock {
    fn now_unix_ms(&self) -> i64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}
