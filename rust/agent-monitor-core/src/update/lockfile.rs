//! A cross-process lock held by the operating system.
//!
//! Used by the trust store and the attempt ledger. The lock is a **system
//! lock on an open file handle**: `LockFileEx` (exclusive, byte 0) on Windows,
//! `flock(LOCK_EX)` on macOS. Consequences, all of them intended:
//!
//! * **At most one owner.** The system grants the lock to one handle at a time,
//!   across threads and processes.
//! * **No takeover by age.** There is no timeout after which a lock "expires".
//!   A live owner keeps it for as long as it runs, however long (a suspended
//!   process keeps it too). Only the end of the owner releases it.
//! * **A crash releases it.** When the process dies, however abruptly, the
//!   system closes its handles and drops its locks; nothing is left to clean up
//!   and the lock file is **never deleted** (it is an empty, permanent file).
//! * **Bounded wait, fail closed.** Acquisition polls without blocking until
//!   the deadline and then reports `Busy`; the caller does not proceed.
//! * **The lock file itself is protected.** It is opened without following a
//!   symbolic link (`O_NOFOLLOW`) or reparse point, must be a regular file, and
//!   after the lock is won the path must still name the very same file object
//!   (device and inode, or volume and file index); otherwise the attempt is
//!   repeated. On Windows no other process can delete or rename the file while
//!   any handle to it is open (no delete sharing).
//!
//! The protected data is still guarded by the callers' own generation checks;
//! the lock only serialises writers. Platforms without an implementation fail
//! closed (`Unsupported`): the updater is unavailable there, nothing else is.

use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) const DEFAULT_LOCK_WAIT: Duration = Duration::from_secs(5);
const LOCK_POLL: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LockError {
    /// Another owner kept the lock for the whole wait.
    Busy,
    Io(std::io::ErrorKind),
}

/// Holds the system lock until dropped. Dropping releases the lock and closes
/// the handle; it never deletes the file.
pub(super) struct FileLock {
    file: File,
}

impl FileLock {
    pub(super) fn acquire(path: &Path, wait: Duration) -> Result<FileLock, LockError> {
        let started = Instant::now();
        loop {
            let file = open_lock_file(path).map_err(|e| LockError::Io(e.kind()))?;
            match imp::try_lock(&file) {
                Ok(true) => {
                    if same_object(&file, path).map_err(|e| LockError::Io(e.kind()))? {
                        return Ok(FileLock { file });
                    }
                    // The path names another file now: the lock we hold is on
                    // a stale object. Try again against the real one.
                    drop(file);
                    if started.elapsed() >= wait {
                        return Err(LockError::Busy);
                    }
                    std::thread::sleep(LOCK_POLL);
                }
                Ok(false) => {
                    drop(file);
                    if started.elapsed() >= wait {
                        return Err(LockError::Busy);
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
        imp::unlock(&self.file);
    }
}

#[cfg(windows)]
fn open_lock_file(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        // No delete/rename of the lock file while anyone holds it open.
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    }
    Ok(file)
}

#[cfg(unix)]
fn open_lock_file(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    // `O_NOFOLLOW` = 0x100 on macOS and 0x20000 on Linux; the platform
    // constant comes from libc where it is a dependency.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(imp::O_NOFOLLOW_CLOEXEC)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    }
    Ok(file)
}

#[cfg(not(any(windows, unix)))]
fn open_lock_file(_path: &Path) -> std::io::Result<File> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

/// True if `path` still names the object `file` is an open handle of.
#[cfg(unix)]
fn same_object(file: &File, path: &Path) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let held = file.metadata()?;
    match std::fs::symlink_metadata(path) {
        Ok(named) => Ok(named.is_file() && named.dev() == held.dev() && named.ino() == held.ino()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn same_object(file: &File, path: &Path) -> std::io::Result<bool> {
    let named = match open_lock_file(path) {
        Ok(named) => named,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    Ok(imp::identity(file)? == imp::identity(&named)?)
}

#[cfg(not(any(windows, unix)))]
fn same_object(_file: &File, _path: &Path) -> std::io::Result<bool> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

#[cfg(windows)]
mod imp {
    use std::fs::File;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle, LOCKFILE_EXCLUSIVE_LOCK,
        LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, UnlockFileEx,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    const ERROR_LOCK_VIOLATION: i32 = 33;

    /// Exclusive lock of byte 0, without waiting. `Ok(false)` = held elsewhere.
    pub(super) fn try_lock(file: &File) -> std::io::Result<bool> {
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        let locked = unsafe {
            LockFileEx(
                file.as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut overlapped,
            )
        };
        if locked != 0 {
            return Ok(true);
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION) {
            Ok(false)
        } else {
            Err(error)
        }
    }

    pub(super) fn unlock(file: &File) {
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        unsafe { UnlockFileEx(file.as_raw_handle(), 0, 1, 0, &mut overlapped) };
    }

    /// Volume serial number and file index: the identity of the file object.
    pub(super) fn identity(file: &File) -> std::io::Result<(u32, u32, u32)> {
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::fs::File;
    use std::os::fd::AsRawFd;

    pub(super) const O_NOFOLLOW_CLOEXEC: i32 = libc::O_NOFOLLOW | libc::O_CLOEXEC;

    /// `flock(LOCK_EX | LOCK_NB)`. `Ok(false)` = held elsewhere.
    pub(super) fn try_lock(file: &File) -> std::io::Result<bool> {
        loop {
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(true);
            }
            let error = std::io::Error::last_os_error();
            match error.raw_os_error() {
                Some(libc::EWOULDBLOCK) => return Ok(false),
                Some(libc::EINTR) => continue,
                _ => return Err(error),
            }
        }
    }

    pub(super) fn unlock(file: &File) {
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// Not shipped (Linux and others): fail closed.
#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use std::fs::File;

    #[cfg(unix)]
    pub(super) const O_NOFOLLOW_CLOEXEC: i32 = 0;

    pub(super) fn try_lock(_file: &File) -> std::io::Result<bool> {
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }

    pub(super) fn unlock(_file: &File) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Child, ChildStdin, Command, Stdio};

    // ------------------------------------------------- real child processes
    //
    // The test binary starts itself with `AUM_LOCK_ROLE` set and runs only
    // `child_entry`; every other test returns at once in a child. The children
    // are real, separate processes, so the system locks are exercised across
    // processes, not only across threads.

    const ROLE: &str = "AUM_LOCK_ROLE";

    fn spawn(role: &str, vars: &[(&str, &str)]) -> Child {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "update::lockfile::tests::child_entry",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(ROLE, role)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for (key, value) in vars {
            command.env(key, value);
        }
        command.spawn().unwrap()
    }

    /// Reads the child's lines until one starts with `CHILD:<what>`.
    fn wait_for(reader: &mut BufReader<std::process::ChildStdout>, what: &str) -> String {
        let marker = format!("CHILD:{what}");
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).unwrap();
            assert!(n > 0, "child ended before it reported {what}");
            // The harness prints "test <name> ... " before the child's text on
            // the same line, so the marker is searched, not expected first.
            if let Some(at) = line.find(&marker) {
                return line[at + marker.len()..].trim().to_string();
            }
        }
    }

    struct Holder {
        child: Child,
        stdin: Option<ChildStdin>,
        _out: BufReader<std::process::ChildStdout>,
    }

    /// A process that takes the lock and holds it until told to stop.
    fn hold(path: &Path) -> Holder {
        let mut child = spawn("hold", &[("AUM_LOCK_PATH", path.to_str().unwrap())]);
        let stdin = child.stdin.take();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        wait_for(&mut out, "LOCKED");
        Holder {
            child,
            stdin,
            _out: out,
        }
    }

    impl Holder {
        /// Orderly end: the child releases and exits.
        fn release(mut self) {
            drop(self.stdin.take());
            assert!(self.child.wait().unwrap().success());
        }
    }

    /// A second process that tries to take the lock for `wait_ms`.
    fn contend(path: &Path, wait_ms: u64) -> String {
        let mut child = spawn(
            "try",
            &[
                ("AUM_LOCK_PATH", path.to_str().unwrap()),
                ("AUM_LOCK_WAIT_MS", &wait_ms.to_string()),
            ],
        );
        drop(child.stdin.take());
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let result = wait_for(&mut out, "RESULT");
        child.wait().unwrap();
        result
    }

    fn lock_path() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.lock");
        (dir, path)
    }

    #[test]
    fn child_entry() {
        let Ok(role) = std::env::var(ROLE) else {
            return; // an ordinary run of the suite
        };
        let say = |text: &str| {
            println!("CHILD:{text}");
            std::io::stdout().flush().unwrap();
        };
        let path = std::path::PathBuf::from(std::env::var("AUM_LOCK_PATH").unwrap_or_default());
        match role.as_str() {
            "hold" => {
                let _lock = FileLock::acquire(&path, Duration::from_secs(10)).unwrap();
                say("LOCKED");
                // Held until the parent closes our stdin (or kills us).
                let mut ignored = String::new();
                let _ = std::io::stdin().read_line(&mut ignored);
            }
            "try" => {
                let wait = std::env::var("AUM_LOCK_WAIT_MS").unwrap().parse().unwrap();
                match FileLock::acquire(&path, Duration::from_millis(wait)) {
                    Ok(_) => say("RESULT:ACQUIRED"),
                    Err(LockError::Busy) => say("RESULT:BUSY"),
                    Err(other) => say(&format!("RESULT:ERROR {other:?}")),
                }
            }
            "store-writer" => {
                use crate::update::store::TrustStore;
                let store = TrustStore::open(&path).unwrap();
                let rounds: usize = std::env::var("AUM_ROUNDS").unwrap().parse().unwrap();
                wait_for_go(&path);
                for _ in 0..rounds {
                    store
                        .update_raw(|state| {
                            let mut next = state.clone();
                            next.last_seen_unix += 1;
                            Ok(next)
                        })
                        .unwrap();
                }
                say("RESULT:DONE");
            }
            "store-settler" => {
                use crate::update::channel::Channel;
                use crate::update::clock::ManualClock;
                use crate::update::rollback::OfferRejected;
                use crate::update::rollback::TrustState;
                use crate::update::store::{StoreError, TrustStore};
                use crate::update::testkit::*;
                use crate::update::trust::verify_key_status;
                let id: u64 = std::env::var("AUM_STATEMENT").unwrap().parse().unwrap();
                let mut value = status_value();
                value["statement_id"] = serde_json::json!(id);
                let (doc, sig) = signed_status(&value);
                let status =
                    verify_key_status(&doc, &sig, &anchors(), NOW, &TrustState::default()).unwrap();
                wait_for_go(&path);
                for _ in 0..600 {
                    let store = TrustStore::open(&path).unwrap();
                    let clock = ManualClock::new(NOW);
                    let outcome = match store.current(&clock, Channel::WindowsInstaller) {
                        Err(StoreError::Lost { .. }) => store.recover(&status, NOW),
                        Ok(base) => store.accept_status(&base, &status),
                        Err(other) => Err(other),
                    };
                    match outcome {
                        Ok(_) | Err(StoreError::Rejected(OfferRejected::StatusReplay)) => {
                            say("RESULT:DONE");
                            return;
                        }
                        Err(StoreError::RecoveryRefused) => match store.load() {
                            Err(StoreError::Lost {
                                floor_statement_id, ..
                            }) if floor_statement_id >= id => {
                                say("RESULT:DONE");
                                return;
                            }
                            _ => continue,
                        },
                        Err(StoreError::Stale | StoreError::Busy) => continue,
                        Err(other) => {
                            say(&format!("RESULT:ERROR {other:?}"));
                            return;
                        }
                    }
                }
                say("RESULT:ERROR never settled");
            }
            "reserve" => {
                use crate::update::attempt::{AttemptLedger, ReserveError};
                let ledger = AttemptLedger::open(&path).unwrap();
                wait_for_go(&path);
                match ledger.reserve_automatic(1_790_000_000) {
                    Ok(_) => say("RESULT:RESERVED"),
                    Err(ReserveError::NotDue) => say("RESULT:NOTDUE"),
                    Err(other) => say(&format!("RESULT:ERROR {other:?}")),
                }
            }
            other => panic!("unknown role {other}"),
        }
    }

    /// Children of one test start together once the parent creates `go`.
    fn wait_for_go(dir: &Path) {
        let go = dir.join("go");
        let started = Instant::now();
        while !go.exists() {
            assert!(started.elapsed() < Duration::from_secs(60), "no go signal");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    // ------------------------------------------------------------ in-process

    #[test]
    fn a_second_owner_is_refused_and_the_wait_is_bounded() {
        let (_d, path) = lock_path();
        let first = FileLock::acquire(&path, Duration::from_secs(1)).unwrap();
        let started = Instant::now();
        let second = FileLock::acquire(&path, Duration::from_millis(150));
        assert!(matches!(second, Err(LockError::Busy)));
        assert!(started.elapsed() >= Duration::from_millis(150));
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(first);
        // Released, and the file is still there (it is never deleted).
        assert!(path.exists());
        assert!(FileLock::acquire(&path, Duration::from_millis(150)).is_ok());
        assert!(path.exists());
    }

    #[test]
    fn a_lock_file_that_nobody_holds_is_just_a_file_whatever_its_age() {
        let (_d, path) = lock_path();
        std::fs::write(&path, b"left by an old version").unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert!(FileLock::acquire(&path, Duration::from_millis(150)).is_ok());
    }

    #[test]
    fn a_directory_or_a_link_in_place_of_the_lock_file_is_refused() {
        let (d, path) = lock_path();
        std::fs::create_dir(&path).unwrap();
        assert!(matches!(
            FileLock::acquire(&path, Duration::from_millis(100)),
            Err(LockError::Io(_))
        ));
        std::fs::remove_dir(&path).unwrap();
        // A link (junction on Windows) to a directory, then to a file where
        // the platform allows creating it.
        let target = d.path().join("elsewhere");
        std::fs::create_dir(&target).unwrap();
        if crate::update::secure_fs::dir_link(&target, &path) {
            assert!(FileLock::acquire(&path, Duration::from_millis(100)).is_err());
        }
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&path);
            let victim = d.path().join("victim");
            std::fs::write(&victim, b"x").unwrap();
            std::os::unix::fs::symlink(&victim, &path).unwrap();
            assert!(FileLock::acquire(&path, Duration::from_millis(100)).is_err());
            assert_eq!(std::fs::read(&victim).unwrap(), b"x");
        }
    }

    #[test]
    fn a_replaced_lock_file_is_not_mistaken_for_the_held_one() {
        // Whoever deletes and recreates the file between the open and the lock
        // makes the held object differ from the named one: not accepted.
        let (_d, path) = lock_path();
        let first = open_lock_file(&path).unwrap();
        assert!(same_object(&first, &path).unwrap());
        drop(first);
        let held = open_lock_file(&path).unwrap();
        // On Windows a held file cannot be deleted at all (no delete sharing),
        // which is the stronger protection; elsewhere it can and is detected.
        if std::fs::remove_file(&path).is_ok() {
            std::fs::write(&path, b"").unwrap();
            assert!(!same_object(&held, &path).unwrap());
        } else {
            assert!(same_object(&held, &path).unwrap());
        }
    }

    // ------------------------------------------------------ separate processes

    #[test]
    fn another_process_cannot_take_a_held_lock_and_can_after_an_orderly_release() {
        let (_d, path) = lock_path();
        let holder = hold(&path);
        assert_eq!(contend(&path, 300), ":BUSY");
        holder.release();
        assert_eq!(contend(&path, 3000), ":ACQUIRED");
        assert!(path.exists(), "the lock file is never deleted");
    }

    #[test]
    fn a_live_owner_keeps_the_lock_for_longer_than_sixty_seconds() {
        let (_d, path) = lock_path();
        let holder = hold(&path);
        // The old implementation let a second writer take over a lock after
        // 60 s. Here the owner is alive, so nothing may: a contender waits the
        // whole time and is still refused.
        let started = Instant::now();
        let mut contender = spawn(
            "try",
            &[
                ("AUM_LOCK_PATH", path.to_str().unwrap()),
                ("AUM_LOCK_WAIT_MS", "63000"),
            ],
        );
        drop(contender.stdin.take());
        let mut out = BufReader::new(contender.stdout.take().unwrap());
        assert_eq!(wait_for(&mut out, "RESULT"), ":BUSY");
        contender.wait().unwrap();
        assert!(started.elapsed() >= Duration::from_secs(62));
        // And the owner still has it.
        assert_eq!(contend(&path, 200), ":BUSY");
        holder.release();
    }

    #[test]
    fn an_old_looking_lock_file_of_a_live_owner_is_not_taken_over() {
        let (_d, path) = lock_path();
        let holder = hold(&path);
        let ancient = std::time::SystemTime::now() - Duration::from_secs(24 * 3600);
        // Back-dating works where the file may be opened for writing by name.
        let _ = std::fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|f| f.set_modified(ancient));
        assert_eq!(contend(&path, 300), ":BUSY");
        holder.release();
    }

    /// Suspends and resumes a process (the process stays alive, so it keeps
    /// its system lock).
    fn suspend(child: &Child) {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            #[link(name = "ntdll")]
            unsafe extern "system" {
                fn NtSuspendProcess(handle: *mut std::ffi::c_void) -> i32;
            }
            assert_eq!(unsafe { NtSuspendProcess(child.as_raw_handle()) }, 0);
        }
        #[cfg(unix)]
        {
            let status = Command::new("kill")
                .args(["-STOP", &child.id().to_string()])
                .status()
                .unwrap();
            assert!(status.success());
        }
    }

    fn resume(child: &Child) {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            #[link(name = "ntdll")]
            unsafe extern "system" {
                fn NtResumeProcess(handle: *mut std::ffi::c_void) -> i32;
            }
            assert_eq!(unsafe { NtResumeProcess(child.as_raw_handle()) }, 0);
        }
        #[cfg(unix)]
        {
            let status = Command::new("kill")
                .args(["-CONT", &child.id().to_string()])
                .status()
                .unwrap();
            assert!(status.success());
        }
    }

    #[test]
    fn a_suspended_owner_keeps_the_lock_and_still_has_it_when_resumed() {
        let (_d, path) = lock_path();
        let holder = hold(&path);
        suspend(&holder.child);
        // Suspended is not dead: nobody may take the lock.
        assert_eq!(contend(&path, 400), ":BUSY");
        resume(&holder.child);
        assert_eq!(contend(&path, 300), ":BUSY");
        holder.release();
        assert_eq!(contend(&path, 3000), ":ACQUIRED");
    }

    #[test]
    fn a_crashed_owner_releases_the_lock_automatically() {
        let (_d, path) = lock_path();
        let mut holder = hold(&path);
        assert_eq!(contend(&path, 200), ":BUSY");
        // Killed without any chance to clean up.
        holder.child.kill().unwrap();
        holder.child.wait().unwrap();
        assert_eq!(contend(&path, 5000), ":ACQUIRED");
        assert!(FileLock::acquire(&path, Duration::from_secs(5)).is_ok());
        assert!(path.exists());
    }

    // ------------------------------------------- the users of the lock

    fn finish(mut children: Vec<Child>) -> Vec<String> {
        children
            .iter_mut()
            .map(|child| {
                drop(child.stdin.take());
                let mut out = BufReader::new(child.stdout.take().unwrap());
                let result = wait_for(&mut out, "RESULT");
                child.wait().unwrap();
                result
            })
            .collect()
    }

    #[test]
    fn concurrent_trust_store_writes_from_separate_processes_are_serialised() {
        use crate::update::channel::Channel;
        use crate::update::clock::ManualClock;
        use crate::update::store::TrustStore;
        use crate::update::testkit::*;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store");
        let store = TrustStore::open(&path).unwrap();
        let mut state = crate::update::rollback::TrustState::default();
        let mut value = status_value();
        value["statement_id"] = serde_json::json!(5);
        let (doc, sig) = signed_status(&value);
        let status =
            crate::update::trust::verify_key_status(&doc, &sig, &anchors(), NOW, &state).unwrap();
        state = state.accept_status(&status, NOW).unwrap();
        state.sequence_high = 10;
        state.manifest_digest = Some(sha_hex(b"m"));
        state.revoked_versions = vec!["0.5.0".into()];
        store.commit_raw(0, &state).unwrap();
        let children: Vec<_> = (0..4)
            .map(|_| {
                spawn(
                    "store-writer",
                    &[
                        ("AUM_LOCK_PATH", path.to_str().unwrap()),
                        ("AUM_ROUNDS", "12"),
                    ],
                )
            })
            .collect();
        std::fs::write(path.join("go"), b"").unwrap();
        let results = finish(children);
        assert!(results.iter().all(|r| r == ":DONE"), "{results:?}");
        let loaded = store.load().unwrap();
        // No lost update: every one of the 48 increments is there.
        assert_eq!(loaded.generation, 1 + 4 * 12);
        assert_eq!(loaded.state.last_seen_unix, state.last_seen_unix + 4 * 12);
        // High-water marks and revocations did not move.
        assert_eq!(loaded.state.sequence_high, 10);
        assert_eq!(loaded.state.manifest_digest, state.manifest_digest);
        assert_eq!(loaded.state.revoked_versions, state.revoked_versions);
        store
            .current(&ManualClock::new(NOW), Channel::WindowsInstaller)
            .unwrap();
        assert_eq!(
            std::fs::read(path.join("trust-state.json")).unwrap(),
            std::fs::read(path.join("trust-state.floor")).unwrap()
        );
    }

    #[test]
    fn concurrent_recovery_and_writes_from_separate_processes_end_consistent() {
        use crate::update::store::TrustStore;
        use crate::update::testkit::*;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store");
        let store = TrustStore::open(&path).unwrap();
        let mut state = crate::update::rollback::TrustState::default();
        let mut value = status_value();
        value["statement_id"] = serde_json::json!(5);
        let (doc, sig) = signed_status(&value);
        let status =
            crate::update::trust::verify_key_status(&doc, &sig, &anchors(), NOW, &state).unwrap();
        state = state.accept_status(&status, NOW).unwrap();
        state.revoked_key_ids = vec![id(P2).as_str().to_string()];
        let g = store.commit_raw(0, &state).unwrap();
        store.commit_raw(g, &state).unwrap();
        // The state file is lost: updating is blocked, the floor remains.
        std::fs::remove_file(path.join("trust-state.json")).unwrap();
        let children: Vec<_> = (6..=9)
            .map(|id| {
                spawn(
                    "store-settler",
                    &[
                        ("AUM_LOCK_PATH", path.to_str().unwrap()),
                        ("AUM_STATEMENT", &id.to_string()),
                    ],
                )
            })
            .collect();
        std::fs::write(path.join("go"), b"").unwrap();
        let results = finish(children);
        assert!(results.iter().all(|r| r == ":DONE"), "{results:?}");
        let loaded = store.load().unwrap();
        assert_eq!(loaded.state.statement_id, 9);
        assert_eq!(loaded.state.revoked_key_ids, state.revoked_key_ids);
    }

    #[test]
    fn concurrent_attempt_reservations_from_separate_processes_yield_one_permit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger");
        std::fs::create_dir(&path).unwrap();
        let children: Vec<_> = (0..8)
            .map(|_| spawn("reserve", &[("AUM_LOCK_PATH", path.to_str().unwrap())]))
            .collect();
        std::fs::write(path.join("go"), b"").unwrap();
        let results = finish(children);
        let reserved = results.iter().filter(|r| *r == ":RESERVED").count();
        let refused = results.iter().filter(|r| *r == ":NOTDUE").count();
        assert_eq!((reserved, refused), (1, 7), "{results:?}");
    }
}
