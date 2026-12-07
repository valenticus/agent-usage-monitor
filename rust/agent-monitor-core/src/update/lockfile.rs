//! A small cross-process lock: an exclusively created file.
//!
//! Used by the trust store and the attempt ledger. `create_new` is atomic on
//! every supported file system, so two threads or two processes cannot both
//! hold it. A lock older than [`LOCK_STALE`] is taken to be abandoned by a
//! crashed holder and removed; the callers' own compare-and-swap (generation)
//! still protects against a lost update in that case.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(super) const LOCK_STALE: Duration = Duration::from_secs(60);
pub(super) const DEFAULT_LOCK_WAIT: Duration = Duration::from_secs(5);
const LOCK_POLL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LockError {
    /// Another holder kept the lock for the whole wait.
    Busy,
    Io(std::io::ErrorKind),
}

pub(super) struct FileLock(PathBuf);

impl FileLock {
    pub(super) fn acquire(path: &Path, wait: Duration) -> Result<FileLock, LockError> {
        let started = Instant::now();
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(_) => return Ok(FileLock(path.to_path_buf())),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let abandoned = std::fs::metadata(path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|modified| modified.elapsed().ok())
                        .is_some_and(|age| age > LOCK_STALE);
                    if abandoned {
                        let _ = std::fs::remove_file(path);
                        continue;
                    }
                    if started.elapsed() >= wait {
                        return Err(LockError::Busy);
                    }
                    std::thread::sleep(LOCK_POLL);
                }
                // Windows reports a lock file that another holder has just
                // removed (delete pending) as "access denied": contention, not
                // a permanent refusal; a real one still ends the wait.
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                    if started.elapsed() >= wait {
                        return Err(LockError::Io(error.kind()));
                    }
                    std::thread::sleep(LOCK_POLL);
                }
                Err(error) => return Err(LockError::Io(error.kind())),
            }
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
