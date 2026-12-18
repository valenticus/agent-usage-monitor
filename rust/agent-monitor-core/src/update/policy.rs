//! Scheduling policy for automatic update checks.
//!
//! Moved verbatim from the Phase 1 checker (`update_checker.rs`) with its tests.

use std::time::Duration;

use super::consent::UpdateConsent;
use super::state::FailureKind;

pub const AUTOMATIC_CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const CLOCK_SKEW_TOLERANCE_SECONDS: i64 = 5 * 60;

/// After a rolled-back or failed attempt a version is not retried for 24 h.
pub const VERSION_RETRY_BACKOFF_SECONDS: i64 = 24 * 60 * 60;

pub fn automatic_check_due(
    now_unix: i64,
    last_success_unix: Option<i64>,
    last_attempt_unix: Option<i64>,
) -> bool {
    automatic_check_delay(now_unix, last_success_unix, last_attempt_unix).is_zero()
}

/// Time until both persisted automatic-check timestamps stop blocking a
/// reservation. The ledger remains the authority and rechecks under its lock
/// before issuing a permit; this value is only a wake-up hint for the UI.
pub fn automatic_check_delay(
    now_unix: i64,
    last_success_unix: Option<i64>,
    last_attempt_unix: Option<i64>,
) -> Duration {
    let interval = AUTOMATIC_CHECK_INTERVAL.as_secs() as i64;
    let remaining = |timestamp: Option<i64>| {
        timestamp
            .filter(|timestamp| {
                now_unix.saturating_sub(*timestamp) >= -CLOCK_SKEW_TOLERANCE_SECONDS
            })
            .map(|timestamp| {
                timestamp
                    .saturating_add(interval)
                    .saturating_sub(now_unix)
                    .max(0) as u64
            })
            .unwrap_or(0)
    };
    Duration::from_secs(remaining(last_success_unix).max(remaining(last_attempt_unix)))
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

/// After this many blocking failures a version is not attempted again until a
/// newer version exists.
pub const MAX_ATTEMPTS: u32 = 3;

/// Whether a finished, failed transaction forbids another attempt of the same
/// target version now. Failures that do not block a version (a failed check, a
/// failed download) are governed by the automatic-check schedule only.
pub fn retry_blocked(kind: FailureKind, attempt: u32, failed_at_unix: i64, now_unix: i64) -> bool {
    kind.blocks_version()
        && (attempt >= MAX_ATTEMPTS || version_retry_blocked(now_unix, failed_at_unix))
}

/// State of the settings store as far as automatic checks are concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageHealth {
    /// Readable and writable: the attempt timestamp can be persisted.
    Writable,
    /// No persistent storage at all.
    Unavailable,
    /// The settings file exists but cannot be read or parsed.
    Corrupt,
    /// The settings folder cannot be written.
    NotWritable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckBlocked {
    Consent,
    Storage(StorageHealth),
    NotDue,
    /// The attempt timestamp could not be saved, so no request was made.
    TimestampNotPersisted,
}

/// Shared fail-closed gate (Windows and macOS) for an **automatic** check: it
/// needs the user's consent, healthy persistent storage, and a due schedule.
/// Manual checks are a user action and do not use this gate.
pub fn automatic_check_gate(
    consent: UpdateConsent,
    storage: StorageHealth,
    due: bool,
) -> Result<(), CheckBlocked> {
    if consent != UpdateConsent::Enabled {
        return Err(CheckBlocked::Consent);
    }
    if storage != StorageHealth::Writable {
        return Err(CheckBlocked::Storage(storage));
    }
    if !due {
        return Err(CheckBlocked::NotDue);
    }
    Ok(())
}

/// Runs one automatic check. The attempt timestamp is persisted **before** the
/// request; when that fails the request closure is never called, so an
/// unwritable store cannot turn into a request on every timer tick.
pub fn run_automatic_check<T>(
    consent: UpdateConsent,
    storage: StorageHealth,
    due: bool,
    persist_attempt: impl FnOnce() -> bool,
    request: impl FnOnce() -> T,
) -> Result<T, CheckBlocked> {
    automatic_check_gate(consent, storage, due)?;
    if !persist_attempt() {
        return Err(CheckBlocked::TimestampNotPersisted);
    }
    Ok(request())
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
    fn automatic_check_delay_matches_the_due_policy_and_handles_clock_skew() {
        let interval = AUTOMATIC_CHECK_INTERVAL.as_secs() as i64;
        assert_eq!(automatic_check_delay(100, None, None), Duration::ZERO);
        assert_eq!(
            automatic_check_delay(100, Some(90), Some(80)),
            Duration::from_secs((interval - 10) as u64)
        );
        assert_eq!(
            automatic_check_delay(100, Some(70), Some(80)),
            Duration::from_secs((interval - 20) as u64)
        );
        assert_eq!(
            automatic_check_delay(100, None, Some(100 + interval + 1)),
            Duration::ZERO
        );
        assert_eq!(
            automatic_check_delay(100, None, Some(100 - interval)),
            Duration::ZERO
        );
        assert_eq!(
            automatic_check_delay(100, None, Some(100 + CLOCK_SKEW_TOLERANCE_SECONDS)),
            Duration::from_secs((interval + CLOCK_SKEW_TOLERANCE_SECONDS) as u64)
        );
    }

    #[test]
    fn gate_requires_consent_healthy_storage_and_a_due_schedule() {
        use CheckBlocked::*;
        let ok = |c, s, d| automatic_check_gate(c, s, d);
        assert_eq!(
            ok(UpdateConsent::Enabled, StorageHealth::Writable, true),
            Ok(())
        );
        assert_eq!(
            ok(UpdateConsent::Enabled, StorageHealth::Writable, false),
            Err(NotDue)
        );
        for consent in [
            UpdateConsent::NeedsInvitation,
            UpdateConsent::Disabled,
            UpdateConsent::NotApplicable,
        ] {
            assert_eq!(ok(consent, StorageHealth::Writable, true), Err(Consent));
        }
        for storage in [
            StorageHealth::Unavailable,
            StorageHealth::Corrupt,
            StorageHealth::NotWritable,
        ] {
            assert_eq!(
                ok(UpdateConsent::Enabled, storage, true),
                Err(Storage(storage))
            );
        }
    }

    #[test]
    fn the_request_never_runs_when_a_gate_or_the_timestamp_write_fails() {
        use std::cell::Cell;
        let requested = Cell::new(0);
        let persisted = Cell::new(0);
        let run = |consent, storage, due, persist_ok: bool| {
            run_automatic_check(
                consent,
                storage,
                due,
                || {
                    persisted.set(persisted.get() + 1);
                    persist_ok
                },
                || requested.set(requested.get() + 1),
            )
        };
        // Success: persisted first, then requested.
        assert_eq!(
            run(UpdateConsent::Enabled, StorageHealth::Writable, true, true),
            Ok(())
        );
        assert_eq!((persisted.get(), requested.get()), (1, 1));
        // The timestamp could not be saved: no request.
        assert_eq!(
            run(UpdateConsent::Enabled, StorageHealth::Writable, true, false),
            Err(CheckBlocked::TimestampNotPersisted)
        );
        assert_eq!((persisted.get(), requested.get()), (2, 1));
        // Gate failures do not even touch the store.
        for (consent, storage, due) in [
            (UpdateConsent::Disabled, StorageHealth::Writable, true),
            (UpdateConsent::Enabled, StorageHealth::Corrupt, true),
            (UpdateConsent::Enabled, StorageHealth::Unavailable, true),
            (UpdateConsent::Enabled, StorageHealth::NotWritable, true),
            (UpdateConsent::Enabled, StorageHealth::Writable, false),
        ] {
            assert!(run(consent, storage, due, true).is_err());
        }
        assert_eq!((persisted.get(), requested.get()), (2, 1));
    }

    #[test]
    fn retry_policy_depends_on_the_failure_kind() {
        let day = VERSION_RETRY_BACKOFF_SECONDS;
        for kind in [FailureKind::Check, FailureKind::Download] {
            assert!(!retry_blocked(kind, MAX_ATTEMPTS, 1_000, 1_000), "{kind:?}");
        }
        for kind in [
            FailureKind::Verify,
            FailureKind::Prepare,
            FailureKind::Install,
            FailureKind::Relaunch,
        ] {
            assert!(retry_blocked(kind, 1, 1_000, 1_000 + day - 1), "{kind:?}");
            assert!(!retry_blocked(kind, 1, 1_000, 1_000 + day), "{kind:?}");
            // Exhausted attempts block until a newer version exists.
            assert!(
                retry_blocked(kind, MAX_ATTEMPTS, 1_000, 1_000 + day * 30),
                "{kind:?}"
            );
        }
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
