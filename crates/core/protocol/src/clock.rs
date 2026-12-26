//! Minimal injectable wall-clock abstraction for deterministic domain logic and tests.

use crate::event::now_unix_ms;

/// Injectable wall-clock time source for business-domain timestamps and TTLs.
pub trait Clock: Send + Sync + 'static {
    /// Returns the current wall-clock time in Unix epoch milliseconds.
    fn now_unix_ms(&self) -> i64;
}

/// Default [`Clock`] implementation backed by the system clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_unix_ms(&self) -> i64 {
        now_unix_ms()
    }
}
