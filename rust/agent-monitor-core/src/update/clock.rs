//! Injectable time source for the update core.
//!
//! Everything that depends on the time of day (key-status expiry, clock
//! rollback) or on elapsed time (download budgets, stall detection) reads it
//! through [`Clock`], so tests need neither the real clock nor `sleep`.

use std::time::{Duration, Instant};

pub trait Clock: Send + Sync {
    /// Seconds since the Unix epoch (wall clock; may jump).
    fn now_unix(&self) -> i64;
    /// Monotonic time since an arbitrary start; never goes back.
    fn monotonic(&self) -> Duration;
}

/// The operating-system clock.
pub struct SystemClock {
    start: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        SystemClock {
            start: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_unix(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs().min(i64::MAX as u64) as i64)
            .unwrap_or(0)
    }

    fn monotonic(&self) -> Duration {
        self.start.elapsed()
    }
}

/// A clock that only moves when told to (tests).
#[cfg(test)]
pub struct ManualClock {
    unix: std::sync::atomic::AtomicI64,
    monotonic_ms: std::sync::atomic::AtomicU64,
}

#[cfg(test)]
impl ManualClock {
    pub fn new(unix: i64) -> Self {
        ManualClock {
            unix: std::sync::atomic::AtomicI64::new(unix),
            monotonic_ms: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Advances both the wall clock and the monotonic clock.
    pub fn advance(&self, by: Duration) {
        use std::sync::atomic::Ordering::SeqCst;
        self.unix.fetch_add(by.as_secs() as i64, SeqCst);
        self.monotonic_ms.fetch_add(by.as_millis() as u64, SeqCst);
    }

    /// Moves only the wall clock (a clock jump), in seconds, possibly back.
    pub fn jump_wall_clock(&self, seconds: i64) {
        self.unix
            .fetch_add(seconds, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
impl Clock for ManualClock {
    fn now_unix(&self) -> i64 {
        self.unix.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn monotonic(&self) -> Duration {
        Duration::from_millis(self.monotonic_ms.load(std::sync::atomic::Ordering::SeqCst))
    }
}
