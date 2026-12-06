//! Scheduling policy for automatic update checks.
//!
//! Moved verbatim from the Phase 1 checker (`update_checker.rs`) with its tests.

use std::time::Duration;

pub const AUTOMATIC_CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const CLOCK_SKEW_TOLERANCE_SECONDS: i64 = 5 * 60;

/// After a rolled-back or failed attempt a version is not retried for 24 h.
pub const VERSION_RETRY_BACKOFF_SECONDS: i64 = 24 * 60 * 60;

pub fn automatic_check_due(
    now_unix: i64,
    last_success_unix: Option<i64>,
    last_attempt_unix: Option<i64>,
) -> bool {
    let interval = AUTOMATIC_CHECK_INTERVAL.as_secs() as i64;
    if timestamp_is_recent(now_unix, last_attempt_unix, interval) {
        return false;
    }
    !timestamp_is_recent(now_unix, last_success_unix, interval)
}

fn timestamp_is_recent(now_unix: i64, timestamp: Option<i64>, interval: i64) -> bool {
    timestamp.is_some_and(|timestamp| {
        let age = now_unix.saturating_sub(timestamp);
        if age < -CLOCK_SKEW_TOLERANCE_SECONDS {
            false
        } else {
            age.max(0) < interval
        }
    })
}

/// True while a version that failed or was rolled back at `last_failure_unix`
/// must not be attempted again. A failure time far in the future (clock error)
/// does not block.
pub fn version_retry_blocked(now_unix: i64, last_failure_unix: i64) -> bool {
    let age = now_unix.saturating_sub(last_failure_unix);
    if age < -CLOCK_SKEW_TOLERANCE_SECONDS {
        return false;
    }
    age.max(0) < VERSION_RETRY_BACKOFF_SECONDS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_checks_follow_success_timestamp_and_respect_clock_skew() {
        let interval = AUTOMATIC_CHECK_INTERVAL.as_secs() as i64;
        assert!(automatic_check_due(10_000, None, None));
        assert!(!automatic_check_due(10_000, Some(10_000), None));
        assert!(!automatic_check_due(
            10_000,
            Some(10_000 - interval + 1),
            None
        ));
        assert!(automatic_check_due(10_000, Some(10_000 - interval), None));
        assert!(!automatic_check_due(10_000, Some(10_001), None));
        assert!(!automatic_check_due(10_000, Some(10_000 + 60), None));
        assert!(automatic_check_due(
            10_000,
            Some(10_000 + CLOCK_SKEW_TOLERANCE_SECONDS + 1),
            None
        ));
        assert!(automatic_check_due(
            10_000,
            Some(10_000 + 24 * 60 * 60),
            None
        ));
        assert!(!automatic_check_due(
            10_000,
            Some(10_000 + 60),
            Some(10_000)
        ));
        assert!(!automatic_check_due(10_000, None, Some(10_000)));
        assert!(automatic_check_due(10_000, None, Some(10_000 - interval)));
        assert!(automatic_check_due(
            10_000,
            None,
            Some(10_000 + interval * 10)
        ));
        assert!(!automatic_check_due(10_000, None, Some(10_000 + 60)));
    }

    #[test]
    fn failed_version_is_blocked_for_24_hours_only() {
        let day = VERSION_RETRY_BACKOFF_SECONDS;
        assert!(version_retry_blocked(1_000, 1_000));
        assert!(version_retry_blocked(1_000 + day - 1, 1_000));
        assert!(!version_retry_blocked(1_000 + day, 1_000));
        // A failure stamped far in the future (clock error) cannot block forever.
        assert!(!version_retry_blocked(1_000, 1_000 + day * 10));
        assert!(version_retry_blocked(1_000, 1_000 + 60));
    }
}
