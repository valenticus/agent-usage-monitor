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

pub use super::engine::GATE_WAIT;
use super::engine::{EngineRuntime, RuntimeError, RuntimeLock};
use super::fsx::{FsxError, PinnedDir};

pub const UPDATE_DIR: &str = "update";
pub const GATE_LOCK: &str = "update.lock";
pub const HELPER_LOCK: &str = "helper.lock";
pub const JOURNAL_FILE: &str = "update-journal.json";
/// How long a fresh `WaitingForExit` is trusted before its helper must have
/// taken `helper.lock` (the helper process is still starting).
pub const HELPER_START_GRACE_SECONDS: i64 = 20;
/// How long an AUM start waits for a helper's critical section.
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

impl RuntimeLock for UpdateLock {}

impl From<LockError> for RuntimeError {
    fn from(error: LockError) -> Self {
        match error {
            LockError::Busy => RuntimeError::Busy,
            LockError::Io(kind) => RuntimeError::Io(kind),
        }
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

/// Windows implementation of the shared Engine runtime port. The existing
/// pinned directory and LockFileEx semantics remain the authority for all I/O.
impl EngineRuntime for UpdateArea {
    fn read_journal(&self) -> Result<Option<Journal>, JournalError> {
        Journal::read(&UpdateArea::journal_path(self))
    }

    fn write_journal(&self, journal: &Journal) -> Result<(), JournalError> {
        journal.write_atomic(&UpdateArea::journal_path(self))
    }

    fn lock_gate(&self, wait: Duration) -> Result<Box<dyn RuntimeLock + '_>, RuntimeError> {
        Ok(Box::new(UpdateArea::lock_gate(self, wait)?))
    }

    fn try_helper_lock(&self) -> Result<Option<Box<dyn RuntimeLock + '_>>, RuntimeError> {
        Ok(UpdateArea::try_helper_lock(self)?.map(|lock| Box::new(lock) as Box<dyn RuntimeLock>))
    }

    fn helper_alive(&self) -> Result<bool, RuntimeError> {
        UpdateArea::helper_alive(self).map_err(Into::into)
    }

    fn read_private_file(&self, name: &str, max_bytes: u64) -> Result<Option<Vec<u8>>, String> {
        let dir = PinnedDir::open(self.root()).map_err(|error| error.to_string())?;
        if !dir.exists(name).map_err(|error| error.to_string())? {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(
            &mut std::io::Read::take(
                dir.open_read(name).map_err(|error| error.to_string())?,
                max_bytes,
            ),
            &mut bytes,
        )
        .map_err(|error| error.to_string())?;
        Ok(Some(bytes))
    }

    fn write_private_file(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        PinnedDir::open(self.root())
            .and_then(|dir| dir.write_atomic(name, bytes))
            .map_err(|error| error.to_string())
    }

    fn remove_private_file(&self, name: &str) {
        if let Ok(dir) = PinnedDir::open(self.root()) {
            let _ = dir.remove(name);
        }
    }

    fn cleanup_terminal(&self, journal: &Journal, gate: &super::engine::OwnedGate<'_>) {
        if gate.belongs_to(self) && self.single_gate() {
            super::staging::cleanup_transaction(self.root(), journal);
        }
    }

    fn cleanup_terminal_after_release(&self, journal: &Journal) {
        super::staging::cleanup_transaction(self.root(), journal);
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

    #[test]
    fn runtime_error_preserves_lock_error_category() {
        assert_eq!(RuntimeError::from(LockError::Busy), RuntimeError::Busy);
        assert_eq!(
            RuntimeError::from(LockError::Io(std::io::ErrorKind::PermissionDenied)),
            RuntimeError::Io(std::io::ErrorKind::PermissionDenied)
        );
    }

    #[test]
    fn read_private_file_is_missing_bounded_and_fail_closed_on_access_errors() {
        let dir = tempfile::tempdir().unwrap();
        let area = UpdateArea::new(dir.path().to_path_buf());

        assert_eq!(area.read_private_file("absent", 3).unwrap(), None);

        std::fs::write(dir.path().join("larger"), b"abcdef").unwrap();
        assert_eq!(
            area.read_private_file("larger", 3).unwrap(),
            Some(b"abc".to_vec()),
            "reads are bounded at max_bytes"
        );

        std::fs::create_dir(dir.path().join("not-a-file")).unwrap();
        assert!(area.read_private_file("not-a-file", 3).is_err());
    }
}
