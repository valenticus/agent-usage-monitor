//! Cross-process locks and the race-free start gate of the update transaction.
//!
//! Two OS locks (`LockFileEx` on an open handle; the system drops them when the
//! owner dies, so there is no stale lock and no takeover by age):
//!
//! * `update.lock` serialises the **short critical sections** of the helper and
//!   of every AUM start (read the journal, decide, act). Nobody holds it while
//!   waiting for anything slow.
//! * `helper.lock` is held by the helper for its whole life (liveness probe).
//!
//! # Why checking that a journal exists is not enough
//!
//! A start gate that only reads the journal can lose a race: AUM reads
//! "not installing yet", the helper then moves to `Installing` and starts
//! Setup, and AUM goes on to run next to the installer. The protocol closes
//! it by making both sides decide **under the same lock** and by tying the
//! decision to the application's single-instance mutex:
//!
//! * AUM start: `update.lock`; read the journal; refuse when a transaction
//!   is past `WaitingForExit`; **create the single-instance mutex while still
//!   holding `update.lock`**; release.
//! * Helper: `update.lock`; require `WaitingForExit`; require that the mutex
//!   is **absent**; write `Installing`; release.
//!
//! Whichever side takes the lock first wins: either the mutex exists (the
//! helper waits and tries again) or the journal already says `Installing` (the
//! new AUM refuses to start). There is no instant at which both are true.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use agent_usage_monitor_core::update::{Journal, JournalError, JournalPhase};

use super::fsx::{FsxError, PinnedDir};

pub const UPDATE_DIR: &str = "update";
pub const GATE_LOCK: &str = "update.lock";
pub const HELPER_LOCK: &str = "helper.lock";
pub const JOURNAL_FILE: &str = "update-journal.json";
/// How long a fresh `WaitingForExit` is trusted before its helper must have
/// taken `helper.lock` (the helper process is still starting).
pub const HELPER_START_GRACE_SECONDS: i64 = 20;
/// How long an AUM start waits for a helper's critical section.
pub const GATE_WAIT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockError {
    /// Another owner kept the lock for the whole wait.
    Busy,
    Io(std::io::ErrorKind),
}

/// An exclusive OS lock on an open file; dropping it releases it. The file is
/// permanent and empty and is never deleted by this code. The lock also keeps
/// the **update folder pinned** (and so its ancestors), so the path-based
/// journal I/O of the core that runs under the lock cannot be redirected.
pub struct UpdateLock {
    file: File,
    _pin: PinnedDir,
}

impl UpdateLock {
    pub fn acquire_in(dir: PinnedDir, name: &str, wait: Duration) -> Result<UpdateLock, LockError> {
        let started = Instant::now();
        loop {
            match Self::try_acquire_in(dir.try_clone().map_err(fs_error)?, name)? {
                Some(lock) => return Ok(lock),
                None if started.elapsed() >= wait => return Err(LockError::Busy),
                None => std::thread::sleep(POLL),
            }
        }
    }

    /// `Ok(None)` when somebody else holds it right now.
    pub fn try_acquire_in(dir: PinnedDir, name: &str) -> Result<Option<UpdateLock>, LockError> {
        let file = dir.open_lock_file(name).map_err(fs_error)?;
        match try_lock(&file) {
            Ok(true) => Ok(Some(UpdateLock { file, _pin: dir })),
            Ok(false) => Ok(None),
            Err(error) => Err(LockError::Io(error.kind())),
        }
    }
}

fn fs_error(error: FsxError) -> LockError {
    match error {
        FsxError::Io(error) => LockError::Io(error.kind()),
        _ => LockError::Io(std::io::ErrorKind::InvalidInput),
    }
}

impl Drop for UpdateLock {
    fn drop(&mut self) {
        unlock(&self.file);
    }
}

fn try_lock(file: &File) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, ERROR_LOCK_VIOLATION};
    use windows_sys::Win32::Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        LockFileEx(
            file.as_raw_handle() as _,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        )
    };
    if ok != 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error().map(|code| code as u32) {
        Some(ERROR_LOCK_VIOLATION) | Some(ERROR_IO_PENDING) => Ok(false),
        _ => Err(error),
    }
}

fn unlock(file: &File) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
    use windows_sys::Win32::System::IO::OVERLAPPED;
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    unsafe {
        UnlockFileEx(file.as_raw_handle() as _, 0, 1, 0, &mut overlapped);
    }
}

/// The folder and file names of one update area.
#[derive(Debug, Clone)]
pub struct UpdateArea {
    root: PathBuf,
}

impl UpdateArea {
    pub fn new(root: PathBuf) -> Self {
        UpdateArea { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn journal_path(&self) -> PathBuf {
        self.root.join(JOURNAL_FILE)
    }

    pub fn gate_lock_path(&self) -> PathBuf {
        self.root.join(GATE_LOCK)
    }

    pub fn helper_lock_path(&self) -> PathBuf {
        self.root.join(HELPER_LOCK)
    }

    fn pinned(&self) -> Result<PinnedDir, LockError> {
        PinnedDir::open(&self.root).map_err(fs_error)
    }

    pub fn lock_gate(&self, wait: Duration) -> Result<UpdateLock, LockError> {
        UpdateLock::acquire_in(self.pinned()?, GATE_LOCK, wait)
    }

    /// The helper's life-long lock; `Ok(None)` when another helper owns it.
    pub fn try_helper_lock(&self) -> Result<Option<UpdateLock>, LockError> {
        UpdateLock::try_acquire_in(self.pinned()?, HELPER_LOCK)
    }

    /// True while a live helper owns `helper.lock`.
    pub fn helper_alive(&self) -> Result<bool, LockError> {
        Ok(self.try_helper_lock()?.is_none())
    }
}

/// Phases in which the old application must not start next to the installer.
pub fn blocks_application_start(phase: JournalPhase) -> bool {
    matches!(
        phase,
        JournalPhase::WaitingForExit | JournalPhase::Installing | JournalPhase::RollingBack
    )
}

/// What the start gate decided.
pub enum Entry {
    /// Start. The guard (if any) keeps `update.lock` until the caller has
    /// created the single-instance mutex; drop it right after.
    Proceed(Option<UpdateLock>),
    /// A transaction is replacing the application: do not start.
    Refuse,
    /// A transaction is past the point where AUM may run, but no helper is
    /// alive and none is starting: recovery must run (F9.4c wires it).
    NeedsRecovery(Option<UpdateLock>),
}

/// The decision of an application start (see the module documentation).
pub fn enter(area: &UpdateArea, now_unix: i64) -> Entry {
    let journal_path = area.journal_path();
    // No update folder or no journal: no transaction exists. The journal is
    // always written before the application exits for an update, so an absent
    // file cannot hide one.
    match PinnedDir::open(area.root()) {
        Ok(dir) => match dir.exists(JOURNAL_FILE) {
            Ok(false) => return Entry::Proceed(None),
            Ok(true) => {}
            Err(_) => {}
        },
        Err(error) if error.is_not_found() => return Entry::Proceed(None),
        Err(_) => {}
    }
    let lock = match area.lock_gate(GATE_WAIT) {
        Ok(lock) => lock,
        Err(LockError::Busy) => return Entry::Refuse,
        Err(LockError::Io(_)) => {
            // The lock file cannot be used: never lock the user out because of
            // a damaged folder, but still honour a readable blocking journal.
            return match Journal::read(&journal_path) {
                Ok(Some(journal)) if blocks_application_start(journal.phase) => Entry::Refuse,
                _ => Entry::Proceed(None),
            };
        }
    };
    match Journal::read(&journal_path) {
        Ok(Some(journal)) if blocks_application_start(journal.phase) => {
            let starting = now_unix.saturating_sub(journal.updated_unix)
                < HELPER_START_GRACE_SECONDS
                && now_unix >= journal.updated_unix;
            match area.helper_alive() {
                Ok(true) => Entry::Refuse,
                Ok(false) if starting => Entry::Refuse,
                Ok(false) => Entry::NeedsRecovery(Some(lock)),
                Err(_) => Entry::Refuse,
            }
        }
        // Absent, terminal, not yet blocking, or damaged: the application may
        // start (a damaged journal is reported by recovery, never by a lockout).
        Ok(_) | Err(JournalError::Malformed) | Err(JournalError::Invalid(_)) => {
            Entry::Proceed(Some(lock))
        }
        Err(_) => Entry::Proceed(Some(lock)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_owner_of_the_lock_is_refused_until_the_first_drops() {
        let dir = tempfile::tempdir().unwrap();
        let open = || PinnedDir::open(dir.path()).unwrap();
        let first = UpdateLock::acquire_in(open(), GATE_LOCK, Duration::from_millis(50)).unwrap();
        assert_eq!(
            UpdateLock::acquire_in(open(), GATE_LOCK, Duration::from_millis(60)).err(),
            Some(LockError::Busy)
        );
        assert!(
            UpdateLock::try_acquire_in(open(), GATE_LOCK)
                .unwrap()
                .is_none()
        );
        drop(first);
        assert!(
            UpdateLock::try_acquire_in(open(), GATE_LOCK)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn the_lock_file_is_a_plain_file_and_is_never_deleted_by_release() {
        let dir = tempfile::tempdir().unwrap();
        let pinned = PinnedDir::open(dir.path()).unwrap();
        drop(UpdateLock::acquire_in(pinned, HELPER_LOCK, Duration::from_millis(50)).unwrap());
        assert!(dir.path().join(HELPER_LOCK).is_file());
    }
}
