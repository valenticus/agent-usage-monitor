//! The attempt ledger: atomic, cross-process reservation of an automatic check.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::lockfile::{DEFAULT_LOCK_WAIT, FileLock, LockError};
use super::paths::{is_link_or_reparse, read_bounded_nofollow, sha256_hex, write_atomic_nofollow};
use super::policy::{automatic_check_delay, automatic_check_due};

const LEDGER_FILE: &str = "update-attempts.json";
const LOCK_FILE: &str = "update-attempts.lock";
const SCHEMA: u32 = 1;
const MAX_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("automatic check not reserved: {self:?}")]
pub enum ReserveError {
    NotDue,
    NotPersisted(std::io::ErrorKind),
    Busy,
    Damaged,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
struct Times {
    last_attempt_unix: Option<i64>,
    last_success_unix: Option<i64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    schema: u32,
    times: Times,
    sha256: String,
}

fn checksum(times: &Times) -> String {
    sha256_hex(&serde_json::to_vec(times).unwrap_or_default())
}

/// Proof that an automatic check was reserved and its timestamp persisted.
#[derive(Debug)]
pub struct Reservation(());

pub struct AttemptLedger {
    dir: PathBuf,
    lock_wait: Duration,
    #[cfg(test)]
    fail_write: bool,
}

impl AttemptLedger {
    pub fn open(dir: &Path) -> Result<Self, ReserveError> {
        std::fs::create_dir_all(dir).map_err(|e| ReserveError::NotPersisted(e.kind()))?;
        let metadata =
            std::fs::symlink_metadata(dir).map_err(|e| ReserveError::NotPersisted(e.kind()))?;
        if is_link_or_reparse(&metadata) || !metadata.is_dir() {
            return Err(ReserveError::NotPersisted(std::io::ErrorKind::InvalidInput));
        }
        Ok(AttemptLedger {
            dir: dir.to_path_buf(),
            lock_wait: DEFAULT_LOCK_WAIT,
            #[cfg(test)]
            fail_write: false,
        })
    }

    #[cfg(test)]
    pub(super) fn with_failing_writes(mut self) -> Self {
        self.fail_write = true;
        self
    }

    fn read(&self) -> Result<Times, ReserveError> {
        let path = self.dir.join(LEDGER_FILE);
        let bytes = match read_bounded_nofollow(&path, MAX_BYTES) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Times::default()),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::InvalidData | std::io::ErrorKind::InvalidInput
                ) =>
            {
                return Err(ReserveError::Damaged);
            }
            Err(e) => return Err(ReserveError::NotPersisted(e.kind())),
        };
        let envelope: Envelope =
            serde_json::from_slice(&bytes).map_err(|_| ReserveError::Damaged)?;
        if envelope.schema != SCHEMA || envelope.sha256 != checksum(&envelope.times) {
            return Err(ReserveError::Damaged);
        }
        Ok(envelope.times)
    }

    fn write(&self, times: &Times) -> Result<(), ReserveError> {
        #[cfg(test)]
        if self.fail_write {
            return Err(ReserveError::NotPersisted(
                std::io::ErrorKind::PermissionDenied,
            ));
        }
        let envelope = Envelope {
            schema: SCHEMA,
            times: times.clone(),
            sha256: checksum(times),
        };
        let bytes = serde_json::to_vec(&envelope).map_err(|_| ReserveError::Damaged)?;
        write_atomic_nofollow(&self.dir.join(LEDGER_FILE), &bytes)
            .map_err(|e| ReserveError::NotPersisted(e.kind()))
    }

    fn lock(&self) -> Result<FileLock, ReserveError> {
        FileLock::acquire(&self.dir.join(LOCK_FILE), self.lock_wait).map_err(|e| match e {
            LockError::Busy => ReserveError::Busy,
            LockError::Io(kind) => ReserveError::NotPersisted(kind),
        })
    }

    pub fn next_check_delay(&self, now_unix: i64) -> Result<Duration, ReserveError> {
        let _lock = self.lock()?;
        let times = self.read()?;
        Ok(automatic_check_delay(
            now_unix,
            times.last_success_unix,
            times.last_attempt_unix,
        ))
    }

    pub fn reserve_automatic(&self, now_unix: i64) -> Result<Reservation, ReserveError> {
        let _lock = self.lock()?;
        let mut times = self.read()?;
        if !automatic_check_due(now_unix, times.last_success_unix, times.last_attempt_unix) {
            return Err(ReserveError::NotDue);
        }
        times.last_attempt_unix = Some(now_unix);
        self.write(&times)?;
        Ok(Reservation(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::policy::AUTOMATIC_CHECK_INTERVAL;
    use std::sync::{Arc, Barrier};

    const NOW: i64 = 1_790_000_000;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn the_first_reservation_wins_and_persists_across_a_restart() {
        let d = dir();
        let ledger = AttemptLedger::open(d.path()).unwrap();
        assert!(ledger.reserve_automatic(NOW).is_ok());
        assert_eq!(ledger.next_check_delay(NOW), Ok(AUTOMATIC_CHECK_INTERVAL));
        assert_eq!(
            ledger.reserve_automatic(NOW).err(),
            Some(ReserveError::NotDue)
        );
        let again = AttemptLedger::open(d.path()).unwrap();
        assert_eq!(
            again.next_check_delay(NOW + 60),
            Ok(AUTOMATIC_CHECK_INTERVAL - Duration::from_secs(60))
        );
        assert_eq!(
            again.reserve_automatic(NOW + 60).err(),
            Some(ReserveError::NotDue)
        );
        let later = NOW + AUTOMATIC_CHECK_INTERVAL.as_secs() as i64;
        assert!(again.reserve_automatic(later).is_ok());
    }

    #[test]
    fn parallel_callers_never_get_two_reservations_for_one_scheduled_check() {
        let d = dir();
        let barrier = Arc::new(Barrier::new(16));
        let path = d.path().to_path_buf();
        let threads: Vec<_> = (0..16)
            .map(|_| {
                let (barrier, path) = (Arc::clone(&barrier), path.clone());
                std::thread::spawn(move || {
                    let ledger = AttemptLedger::open(&path).unwrap();
                    barrier.wait();
                    ledger.reserve_automatic(NOW)
                })
            })
            .collect();
        let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        assert_eq!(
            results.iter().filter(|r| r.is_ok()).count(),
            1,
            "{results:?}"
        );
        assert!(
            results
                .iter()
                .filter(|r| r.is_err())
                .all(|r| r.as_ref().err() == Some(&ReserveError::NotDue)),
            "{results:?}"
        );
        assert!(FileLock::acquire(&path.join(LOCK_FILE), Duration::from_millis(500)).is_ok());
    }

    #[test]
    fn a_failed_save_gives_no_reservation_and_does_not_consume_the_schedule() {
        let d = dir();
        let broken = AttemptLedger::open(d.path()).unwrap().with_failing_writes();
        assert_eq!(
            broken.reserve_automatic(NOW).err(),
            Some(ReserveError::NotPersisted(
                std::io::ErrorKind::PermissionDenied
            ))
        );
        let ledger = AttemptLedger::open(d.path()).unwrap();
        assert!(ledger.reserve_automatic(NOW).is_ok());
    }

    #[test]
    fn a_damaged_ledger_blocks_and_is_never_reset() {
        let d = dir();
        let ledger = AttemptLedger::open(d.path()).unwrap();
        for bytes in [
            &b"garbage"[..],
            &b"{\"schema\":1,\"times\":{\"last_attempt_unix\":1,\"last_success_unix\":null},\"sha256\":\"00\"}"[..],
        ] {
            std::fs::write(d.path().join(LEDGER_FILE), bytes).unwrap();
            assert_eq!(
                ledger.reserve_automatic(NOW).err(),
                Some(ReserveError::Damaged)
            );
            assert_eq!(std::fs::read(d.path().join(LEDGER_FILE)).unwrap(), bytes);
        }
    }

    #[test]
    fn a_busy_lock_means_no_reservation() {
        let d = dir();
        let mut ledger = AttemptLedger::open(d.path()).unwrap();
        ledger.lock_wait = Duration::from_millis(50);
        let _held = FileLock::acquire(&d.path().join(LOCK_FILE), Duration::from_secs(1)).unwrap();
        assert_eq!(
            ledger.reserve_automatic(NOW).err(),
            Some(ReserveError::Busy)
        );
        assert!(!d.path().join(LEDGER_FILE).exists());
    }
}
