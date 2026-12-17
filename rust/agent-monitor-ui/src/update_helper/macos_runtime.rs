//! macOS implementation of the shared update runtime's filesystem boundary.
//!
//! This module is intentionally not an updater entry point. It supplies pinned
//! per-user transaction storage and the only supported bundle commit primitive
//! to the shared Engine; authorization and transaction policy stay shared.

use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use agent_usage_monitor_core::update::{
    Arch, ArtifactPlatform, Channel, Distribution, Fact, FailureKind, Journal, JournalError,
    JournalPhase, MAX_JOURNAL_BYTES, MacInstallIdentity, MacUpdateManagementConsent, TxId, TxName,
    VerifiedPackage, expected_backup_name, expected_staged_name,
};
use libc::{c_char, c_int, c_uint, c_void};
use sha2::{Digest, Sha256};

use crate::macos_recovery::{
    ContextError, FileIdentity as RecoveryFileIdentity, PersistedHelperIdentity, RecoveryContext,
    RecoveryOperation, VerifiedHelperIdentity,
};
use crate::shared_update_engine::{
    Authorizer, ChannelOps, EngineRuntime, Faults, OwnedGate, RuntimeError, RuntimeLock,
    SetupRequest, TxError, acquire_gate,
};
use crate::update_service::{
    Failure, InstallError, InstallEvent, InstallerAdapter, OfferInfo, SignedBundle, StagingPolicy,
};

const JOURNAL: &str = "journal.json";
const GATE_LOCK: &str = "update.lock";
const MAX_PRIVATE_FILE: u64 = 64 * 1024;
const RENAME_SWAP: c_uint = 0x0000_0002;
/// macOS `renameatx_np` exclusive destination semantics. Used to detach an
/// owned name into a same-parent quarantine without replacing an existing one.
const RENAME_EXCL: c_uint = 0x0000_0004;
const ATTR_VOL_INFO: u32 = 0x8000_0000;
const ATTR_VOL_CAPABILITIES: u32 = 0x0002_0000;
/// `sizeof(vol_capabilities_attr_t)`: capabilities[4] + valid[4] of u32.
const VOL_CAPABILITIES_ATTR_SIZE: usize = 32;
const VOL_CAP_INT_RENAME_SWAP: u32 = 0x0004_0000;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
const ACL_TYPE_EXTENDED: c_int = 0x0000_0100;

#[repr(C)]
struct AttrList {
    bitmapcount: u16,
    reserved: u16,
    commonattr: u32,
    volattr: u32,
    dirattr: u32,
    fileattr: u32,
    forkattr: u32,
}

const _: () = assert!(std::mem::size_of::<AttrList>() == 24);

unsafe extern "C" {
    fn fgetattrlist(
        fd: c_int,
        attributes: *mut AttrList,
        buffer: *mut c_void,
        buffer_size: usize,
        options: c_uint,
    ) -> c_int;
    fn renameatx_np(
        from_dir: c_int,
        from_name: *const c_char,
        to_dir: c_int,
        to_name: *const c_char,
        flags: c_uint,
    ) -> c_int;
    fn acl_get_fd_np(fd: c_int, acl_type: c_int) -> *mut c_void;
    fn acl_to_text(acl: *mut c_void, length: *mut isize) -> *mut c_char;
    fn acl_free(object: *mut c_void) -> c_int;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecStaticCodeCreateWithPath(path: *const c_void, flags: u32, code: *mut *mut c_void) -> i32;
    fn SecRequirementCreateWithString(
        text: *const c_void,
        flags: u32,
        requirement: *mut *mut c_void,
    ) -> i32;
    fn SecStaticCodeCheckValidity(code: *mut c_void, flags: u32, requirement: *mut c_void) -> i32;
    fn SecCodeCopySelf(flags: u32, code: *mut *mut c_void) -> i32;
    fn SecCodeCheckValidity(code: *mut c_void, flags: u32, requirement: *mut c_void) -> i32;
    fn SecCodeCopySigningInformation(
        code: *mut c_void,
        flags: u32,
        information: *mut *mut c_void,
    ) -> i32;
    fn SecCodeCopyDesignatedRequirement(
        code: *mut c_void,
        flags: u32,
        requirement: *mut *mut c_void,
    ) -> i32;
    fn SecRequirementCopyString(
        requirement: *mut c_void,
        flags: u32,
        text: *mut *mut c_void,
    ) -> i32;
    static kSecCodeInfoIdentifier: *const c_void;
    static kSecCodeInfoTeamIdentifier: *const c_void;
    static kSecCodeInfoUnique: *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFURLCreateFromFileSystemRepresentation(
        allocator: *const c_void,
        bytes: *const u8,
        length: isize,
        is_directory: u8,
    ) -> *const c_void;
    fn CFStringCreateWithCString(
        allocator: *const c_void,
        bytes: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    fn CFDataCreate(allocator: *const c_void, bytes: *const u8, length: isize) -> *const c_void;
    fn CFDataGetLength(data: *const c_void) -> isize;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFPropertyListCreateWithData(
        allocator: *const c_void,
        data: *const c_void,
        options: usize,
        format: *mut isize,
        error: *mut *mut c_void,
    ) -> *const c_void;
    fn CFDictionaryGetValue(dictionary: *const c_void, key: *const c_void) -> *const c_void;
    fn CFDataGetTypeID() -> usize;
    fn CFStringGetCString(
        value: *const c_void,
        buffer: *mut c_char,
        capacity: isize,
        encoding: u32,
    ) -> u8;
    fn CFGetTypeID(value: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFEqual(left: *const c_void, right: *const c_void) -> u8;
    fn CFRelease(value: *const c_void);
}

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const SEC_CS_CHECK_ALL_ARCHITECTURES: u32 = 1 << 0;
const SEC_CS_CHECK_NESTED_CODE: u32 = 1 << 3;
const SEC_CS_STRICT_VALIDATE: u32 = 1 << 4;
const SEC_CS_DEFAULT_FLAGS: u32 = 0;
const SEC_CS_SIGNING_INFORMATION: u32 = 1 << 1;

fn c_name(name: &str) -> io::Result<CString> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name
            .bytes()
            .any(|byte| byte == 0 || byte.is_ascii_control())
    {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    CString::new(name).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn identity(file: &File) -> io::Result<FileIdentity> {
    let metadata = file.metadata()?;
    Ok(FileIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    })
}

fn full_sync(file: &File) -> io::Result<()> {
    #[cfg(test)]
    test_support::record_full_sync(file.metadata().is_ok_and(|metadata| metadata.is_dir()));
    let result = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_FULLFSYNC) };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(libc::ENOTSUP) {
        return Err(error);
    }
    static FSYNC_FALLBACK_RECORDED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    if !FSYNC_FALLBACK_RECORDED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!("macOS updater durability limitation: F_FULLFSYNC unsupported; using fsync");
    }
    file.sync_all()
}

struct DirectoryWriteLock<'a>(&'a File);

impl<'a> DirectoryWriteLock<'a> {
    fn acquire(directory: &'a File) -> io::Result<Self> {
        if unsafe { libc::flock(directory.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(directory))
    }
}

impl Drop for DirectoryWriteLock<'_> {
    fn drop(&mut self) {
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// One rule for every private transaction file (journal, state files, locks, the
/// private DMG copy): a regular file of this user, closed to group and other,
/// with no second hard link that could alias it to a foreign object.
fn is_private_file(metadata: &std::fs::Metadata) -> bool {
    is_private_file_owned_by(metadata, unsafe { libc::geteuid() })
}

fn is_private_file_owned_by(metadata: &std::fs::Metadata, owner: libc::uid_t) -> bool {
    metadata.is_file()
        && metadata.uid() == owner
        && metadata.mode() & 0o077 == 0
        && metadata.nlink() == 1
}

/// The same for private transaction directories.
fn is_private_dir(metadata: &std::fs::Metadata) -> bool {
    metadata.is_dir()
        && metadata.uid() == unsafe { libc::geteuid() }
        && metadata.mode() & 0o077 == 0
}

fn open_dir_at(parent: RawFd, name: &CString) -> io::Result<File> {
    let fd = unsafe {
        libc::openat(
            parent,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn open_regular_at(parent: RawFd, relative: &str) -> io::Result<File> {
    let mut components = Path::new(relative).components().peekable();
    let mut current = None;
    while let Some(component) = components.next() {
        let Component::Normal(name) = component else {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        };
        let name = c_name(name.to_str().ok_or_else(invalid_path)?)?;
        let base = current.as_ref().map_or(parent, AsRawFd::as_raw_fd);
        let flags = libc::O_RDONLY
            | libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | if components.peek().is_some() {
                libc::O_DIRECTORY
            } else {
                0
            };
        let fd = unsafe { libc::openat(base, name.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        current = Some(unsafe { File::from_raw_fd(fd) });
    }
    let file = current.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(file)
}

/// Opens an existing absolute directory one component at a time without
/// following symlinks. The final directory must belong to this user and may
/// not be writable by group/other.
fn open_private_root(path: &Path) -> io::Result<File> {
    let current = open_directory_no_follow(path)?;
    let metadata = current.metadata()?;
    let mode = metadata.mode();
    if metadata.uid() != unsafe { libc::geteuid() } || mode & 0o022 != 0 {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(current)
}

fn open_private_transaction_root(path: &Path) -> io::Result<File> {
    let directory = open_private_root(path)?;
    if !is_private_dir(&directory.metadata()?) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(directory)
}

fn open_directory_no_follow(path: &Path) -> io::Result<File> {
    if !path.is_absolute() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let normalized: PathBuf = path.components().collect();
    if normalized.as_os_str().as_bytes() != path.as_os_str().as_bytes() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let mut current = File::open("/")?;
    for component in path.components() {
        let Component::Normal(name) = component else {
            if matches!(component, Component::RootDir) {
                continue;
            }
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        };
        let name = CString::new(name.as_bytes())
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        current = open_dir_at(current.as_raw_fd(), &name)?;
    }
    Ok(current)
}

struct MacLock {
    _file: File,
}
impl RuntimeLock for MacLock {}

/// A pinned, owner-only update-data directory. It does not create directories
/// or infer an installation identity; callers must establish both beforehand.
pub struct MacUpdateRuntime {
    root: File,
    path: PathBuf,
}

impl MacUpdateRuntime {
    /// Creates the per-user update directory and its staging child without
    /// following path components. Existing directories must already satisfy
    /// the private owner/mode contract; they are never repaired in place.
    pub fn create_update_tree(update_dir: &Path) -> io::Result<(Self, PathBuf)> {
        let parent_path = update_dir
            .parent()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let update_name = update_dir
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let parent = open_private_root(parent_path)?;
        create_private_dir_at(&parent, update_name)?;
        let runtime = Self::open(update_dir)?;
        create_private_dir_at(&runtime.root, "staging")?;
        Ok((runtime, update_dir.join("staging")))
    }

    pub fn open(root: &Path) -> io::Result<Self> {
        let root_dir = open_private_root(root)?;
        if !is_private_dir(&root_dir.metadata()?) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        Ok(Self {
            root: root_dir,
            path: root.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(
        &self,
        name: &str,
        wait: Duration,
        nonblocking: bool,
    ) -> Result<Option<MacLock>, RuntimeError> {
        let name = c_name(name).map_err(|_| RuntimeError::Io(io::ErrorKind::InvalidInput))?;
        let fd = unsafe {
            libc::openat(
                self.root.as_raw_fd(),
                name.as_ptr(),
                libc::O_CREAT | libc::O_RDWR | libc::O_CLOEXEC | libc::O_NOFOLLOW,
                0o600,
            )
        };
        if fd < 0 {
            return Err(RuntimeError::Io(io::Error::last_os_error().kind()));
        }
        // SAFETY: openat returned a new owned descriptor.
        let file = unsafe { File::from_raw_fd(fd) };
        let metadata = file
            .metadata()
            .map_err(|error| RuntimeError::Io(error.kind()))?;
        if !is_private_file(&metadata) {
            return Err(RuntimeError::Io(io::ErrorKind::PermissionDenied));
        }
        let deadline = Instant::now() + wait;
        loop {
            let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if result == 0 {
                return Ok(Some(MacLock { _file: file }));
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::WouldBlock
                && error.raw_os_error() != Some(libc::EAGAIN)
                && error.raw_os_error() != Some(libc::EWOULDBLOCK)
            {
                return Err(RuntimeError::Io(error.kind()));
            }
            if nonblocking || Instant::now() >= deadline {
                return if nonblocking {
                    Ok(None)
                } else {
                    Err(RuntimeError::Busy)
                };
            }
            thread::sleep(
                Duration::from_millis(25).min(deadline.saturating_duration_since(Instant::now())),
            );
        }
    }

    fn read_file(&self, name: &str, max_bytes: u64) -> Result<Option<Vec<u8>>, String> {
        // One rule for every private file: regular, ours, closed to group and
        // other, and not aliased by a second hard link (L4/L6).
        read_file_at(&self.root, name, max_bytes).map_err(|error| error.to_string())
    }

    fn write_file(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        write_file_at(&self.root, name, bytes)
    }
}

/// Reports health from the relaunched app and retries while the independent
/// helper still owns the single flock gate. The Engine remains the only code
/// that accepts health or advances the journal.
pub fn report_health_after_start(update_dir: &Path, version: &str) {
    use crate::shared_update_engine::EngineRuntime;
    use crate::shared_update_engine::{
        HealthProcessEvidence, HealthReportResult, report_health_result_with_process_in,
    };

    // Updater QA only (the `macos-qa` feature is never part of a distribution
    // build): a marker file in the per-user temporary directory makes the
    // relaunched app stay alive without reporting health, so the helper's
    // health timeout and rollback can be exercised on a real bundle.
    #[cfg(feature = "macos-qa")]
    if std::env::temp_dir().join("aum-qa-suppress-health").exists() {
        eprintln!("MACOS_UPDATE_QA_HEALTH: report suppressed by QA marker");
        return;
    }

    let Ok(runtime) = MacUpdateRuntime::open(update_dir) else {
        return;
    };
    if !runtime
        .read_journal()
        .ok()
        .flatten()
        .is_some_and(|journal| {
            journal.phase == JournalPhase::Installed && journal.to_version == version
        })
    {
        return;
    }

    let Ok(identity) = crate::macos_update_handoff::own_identity() else {
        return;
    };
    let Ok(executable) = std::env::current_exe().and_then(std::fs::canonicalize) else {
        return;
    };
    let Ok((bundle_id, team_id, designated_requirement, _)) = MacOps::trusted_self_code_identity()
    else {
        return;
    };
    let process = HealthProcessEvidence {
        pid: identity.pid,
        start_sec: identity.start_sec,
        start_usec: identity.start_usec,
        executable,
        bundle_id,
        team_id,
        designated_requirement,
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match report_health_result_with_process_in(&runtime, version, Some(process.clone())) {
            Ok(HealthReportResult::Recorded) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(200));
            }
            Ok(HealthReportResult::Deferred) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(200));
            }
            Ok(HealthReportResult::Finalized | HealthReportResult::Deferred) | Err(_) => return,
            Ok(HealthReportResult::Recorded) => return,
        }
    }
}

fn read_file_at(directory: &File, name: &str, max_bytes: u64) -> io::Result<Option<Vec<u8>>> {
    let name = c_name(name)?;
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(error)
        };
    }
    // SAFETY: openat returned a new owned descriptor.
    let file = unsafe { File::from_raw_fd(fd) };
    let metadata = file.metadata()?;
    if !is_private_file(&metadata) || metadata.len() > max_bytes {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(Some(bytes))
}

fn create_private_dir_at(parent: &File, name: &str) -> io::Result<File> {
    let name = c_name(name)?;
    let result = unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) };
    if result != 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error);
        }
    }
    let directory = open_dir_at(parent.as_raw_fd(), &name)?;
    let metadata = directory.metadata()?;
    if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(directory)
}

fn create_private_dir_exclusive_at(parent: &File, name: &str) -> io::Result<File> {
    let name = c_name(name)?;
    if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let directory = open_dir_at(parent.as_raw_fd(), &name)?;
    let metadata = directory.metadata()?;
    if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(directory)
}

fn write_file_at(directory: &File, name: &str, bytes: &[u8]) -> Result<(), String> {
    let _writer_lock = DirectoryWriteLock::acquire(directory).map_err(|error| error.to_string())?;
    let target = c_name(name).map_err(|error| error.to_string())?;
    let temp_name = format!(".aum-tmp-{}-{}", std::process::id(), monotonic_nonce());
    let temp = c_name(&temp_name).map_err(|error| error.to_string())?;
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            temp.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o600,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    // SAFETY: openat returned a new owned descriptor.
    let mut file = unsafe { File::from_raw_fd(fd) };
    let result = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        full_sync(&file)?;
        let metadata = file.metadata()?;
        if !is_private_file(&metadata) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        if unsafe {
            libc::renameat(
                directory.as_raw_fd(),
                temp.as_ptr(),
                directory.as_raw_fd(),
                target.as_ptr(),
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        full_sync(directory)?;
        Ok(())
    })();
    if result.is_err() {
        unsafe { libc::unlinkat(directory.as_raw_fd(), temp.as_ptr(), 0) };
    }
    result.map_err(|error| error.to_string())
}

fn monotonic_nonce() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

fn health_process_matches_launch(
    journal: &Journal,
    expected: &crate::shared_update_engine::HealthProcessEvidence,
    reported: &crate::shared_update_engine::HealthProcessEvidence,
) -> bool {
    expected == reported
        && reported.pid > 0
        && reported.start_sec > 0
        && reported.bundle_id == "com.valenticus.agent-usage-monitor"
        && !reported.executable.as_os_str().is_empty()
        && !reported.designated_requirement.is_empty()
        && journal.phase == JournalPhase::Installed
}

impl EngineRuntime for MacUpdateRuntime {
    fn read_journal(&self) -> Result<Option<Journal>, JournalError> {
        let Some(bytes) = self
            .read_file(JOURNAL, MAX_JOURNAL_BYTES)
            .map_err(|error| JournalError::Io(io::Error::other(error)))?
        else {
            return Ok(None);
        };
        let journal: Journal =
            serde_json::from_slice(&bytes).map_err(|_| JournalError::Malformed)?;
        journal.validate()?;
        Ok(Some(journal))
    }

    fn write_journal(&self, journal: &Journal) -> Result<(), JournalError> {
        journal.validate()?;
        let bytes = serde_json::to_vec(journal).map_err(|_| JournalError::Malformed)?;
        if bytes.len() as u64 > MAX_JOURNAL_BYTES {
            return Err(JournalError::TooLarge);
        }
        self.write_file(JOURNAL, &bytes)
            .map_err(|error| JournalError::Io(io::Error::other(error)))
    }

    fn lock_gate(&self, wait: Duration) -> Result<Box<dyn RuntimeLock + '_>, RuntimeError> {
        self.lock(GATE_LOCK, wait, false).map(|lock| {
            Box::new(lock.expect("blocking lock returns a guard")) as Box<dyn RuntimeLock>
        })
    }

    /// macOS has no separate helper lock: the helper owns the transaction by
    /// holding `update.lock`, the one ownership gate, for its whole life. The
    /// Engine's helper entry point uses [`Session::helper`] directly; this is
    /// the same non-blocking acquisition for any other caller.
    fn try_helper_lock(&self) -> Result<Option<Box<dyn RuntimeLock + '_>>, RuntimeError> {
        self.lock(GATE_LOCK, Duration::ZERO, true)
            .map(|lock| lock.map(|lock| Box::new(lock) as Box<dyn RuntimeLock>))
    }

    /// Advisory probe for a caller that does *not* own the gate: true while any
    /// owner (a live helper, or a brief writer) holds `update.lock`. A caller
    /// that owns the gate uses [`EngineRuntime::helper_alive_under`] instead
    /// (probing from inside would only see its own ownership).
    fn helper_alive(&self) -> Result<bool, RuntimeError> {
        Ok(self.try_helper_lock()?.is_none())
    }

    fn single_gate(&self) -> bool {
        true
    }

    fn helper_alive_under(&self, gate: &OwnedGate<'_>) -> Result<bool, RuntimeError> {
        if !gate.belongs_to(self) {
            return Err(RuntimeError::Io(io::ErrorKind::PermissionDenied));
        }
        // Holding the single gate proves no helper session holds it.
        Ok(false)
    }

    fn read_private_file(&self, name: &str, max_bytes: u64) -> Result<Option<Vec<u8>>, String> {
        self.read_file(name, max_bytes.min(MAX_PRIVATE_FILE))
    }

    fn write_private_file(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() as u64 > MAX_PRIVATE_FILE {
            return Err("private file exceeds size limit".into());
        }
        self.write_file(name, bytes)
    }

    fn remove_private_file(&self, name: &str) {
        let Ok(name) = c_name(name) else { return };
        let result = unsafe { libc::unlinkat(self.root.as_raw_fd(), name.as_ptr(), 0) };
        if result != 0 && io::Error::last_os_error().kind() != io::ErrorKind::NotFound {
            // Best-effort cleanup is retried by recovery; never walk a path.
        }
    }

    fn health_process_valid(
        &self,
        journal: &Journal,
        evidence: Option<&crate::shared_update_engine::HealthProcessEvidence>,
    ) -> bool {
        // The adapter lifecycle fixtures report through the legacy shared
        // Engine API with an in-process fake launcher. Process-bound behavior
        // is exercised separately through `MacRelauncher` and the handoff
        // protocol; this branch is compiled only into test binaries.
        #[cfg(test)]
        if evidence.is_none() {
            let _ = journal;
            return true;
        }
        let Some(evidence) = evidence else {
            return false;
        };
        let launch_name = format!("health-launch-{}.json", journal.tx_id.as_str());
        let expected = self
            .read_file(&launch_name, 4096)
            .ok()
            .flatten()
            .and_then(|bytes| {
                serde_json::from_slice::<crate::shared_update_engine::HealthProcessEvidence>(&bytes)
                    .ok()
            });
        if !expected
            .as_ref()
            .is_some_and(|expected| health_process_matches_launch(journal, expected, evidence))
        {
            return false;
        }
        let Ok(process) = crate::macos_update_handoff::AppProcess::of(evidence.pid) else {
            return false;
        };
        if process.identity.start_sec != evidence.start_sec
            || process.identity.start_usec != evidence.start_usec
            || process.executable != evidence.executable
        {
            return false;
        }
        let Some(bundle) = crate::update_channel::macos_bundle_root(&evidence.executable) else {
            return false;
        };
        MacOps::verify_bundle_identity(
            &bundle,
            &evidence.bundle_id,
            &evidence.team_id,
            &evidence.designated_requirement,
        )
        .is_ok()
            && plist_string(&bundle, "CFBundleShortVersionString")
                .ok()
                .as_deref()
                == Some(journal.to_version.as_str())
    }

    fn cleanup_terminal(
        &self,
        journal: &Journal,
        gate: &crate::shared_update_engine::OwnedGate<'_>,
    ) {
        if !gate.belongs_to(self) || !journal.phase.is_terminal() {
            return;
        }
        // These files are transaction-bound private records. Their safe cleanup
        // does not depend on the current executable being resolvable inside an
        // app bundle (for example during recovery tests or a damaged install).
        self.remove_private_file(&format!("health-{}.json", journal.tx_id.as_str()));
        self.remove_private_file(&format!("health-launch-{}.json", journal.tx_id.as_str()));
        self.remove_private_file(&format!("handoff-app-{}.json", journal.tx_id.as_str()));
        self.remove_private_file(&format!("handoff-ready-{}.json", journal.tx_id.as_str()));
        let bundle = std::env::current_exe()
            .ok()
            .and_then(|executable| std::fs::canonicalize(executable).ok())
            .and_then(|executable| {
                executable
                    .ancestors()
                    .find(|path| {
                        path.extension().is_some_and(|ext| ext == "app")
                            && path.join("Contents").is_dir()
                    })
                    .map(Path::to_path_buf)
            });
        let Some(bundle) = bundle else { return };
        let Some(parent) = bundle.parent() else {
            return;
        };
        let transaction_dir = parent.join(format!(".aum-{}", journal.tx_id.as_str()));
        match std::fs::symlink_metadata(&transaction_dir) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
                if let Ok(operations) =
                    MacChannelOps::for_recovery_scoped(journal, &transaction_dir)
                {
                    let _ = operations.cleanup_finished(journal);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => {}
        }
    }
}

/// F9.3/Core staging seam for macOS DMGs. It records the shared journal and
/// stores only metadata returned by the shared `VerifiedPackage` capability.
pub struct MacDmgStaging {
    runtime: std::sync::Arc<MacUpdateRuntime>,
    staging_dir: PathBuf,
    staging: File,
    channel: Channel,
    current: Mutex<Option<Journal>>,
    package: Mutex<Option<VerifiedDmgMetadata>>,
}

/// Application adapter for the existing F9.6 DMG staging and helper handoff.
pub struct MacInstallerAdapter {
    staging: std::sync::Arc<MacDmgStaging>,
    exit_app: std::sync::Arc<dyn Fn() + Send + Sync>,
}

impl MacInstallerAdapter {
    pub fn new(
        staging: std::sync::Arc<MacDmgStaging>,
        exit_app: std::sync::Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        Self { staging, exit_app }
    }

    fn installation_identity(&self) -> Option<MacInstallIdentity> {
        let settings_path = crate::settings::settings_path()?;
        let settings = crate::settings::load(&settings_path).ok()?;
        let consent = settings.macos_update_management_consent.as_ref()?;
        MacOps::fresh_consented_identity(consent).ok()
    }
}

impl InstallerAdapter for MacInstallerAdapter {
    fn is_ready(&self) -> bool {
        self.installation_identity().is_some()
    }

    fn install(
        &self,
        _offer: &OfferInfo,
        events: &mut dyn FnMut(InstallEvent),
    ) -> Result<(), InstallError> {
        events(InstallEvent::Preparing);
        let Some(identity) = self.installation_identity() else {
            return Err(InstallError::NotReady);
        };
        events(InstallEvent::Installing);
        match self.staging.prepare_and_handoff(identity) {
            Ok(_ready) => {
                #[cfg(feature = "macos-qa")]
                eprintln!("MACOS_UPDATE_QA_HANDOFF: ready; requesting app shutdown");
                events(InstallEvent::Restarting);
                (self.exit_app)();
                Ok(())
            }
            Err(HandoffFailure::Reverted(_error)) => {
                #[cfg(feature = "macos-qa")]
                eprintln!("MACOS_UPDATE_QA_HANDOFF: result={_error:?}");
                Err(InstallError::Reverted)
            }
            Err(HandoffFailure::Unconfirmed(_error)) => {
                #[cfg(feature = "macos-qa")]
                eprintln!("MACOS_UPDATE_QA_HANDOFF: result={_error:?}");
                Err(InstallError::Unconfirmed)
            }
        }
    }
}

#[derive(Debug)]
pub(crate) enum HandoffFailure {
    Reverted(String),
    Unconfirmed(String),
}

impl From<String> for HandoffFailure {
    fn from(error: String) -> Self {
        Self::Reverted(error)
    }
}

impl From<&str> for HandoffFailure {
    fn from(error: &str) -> Self {
        Self::Reverted(error.to_owned())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDmgMetadata {
    pub channel: Channel,
    pub tx_id: TxId,
    pub version: String,
    pub staged_name: TxName,
    pub release_name: TxName,
    pub size: u64,
    pub sha256: [u8; 32],
}

impl MacDmgStaging {
    pub fn create(update_dir: &Path, channel: Channel) -> io::Result<Self> {
        if !matches!(channel, Channel::MacDmgIntel | Channel::MacDmgArm64) {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let (runtime, staging_dir) = MacUpdateRuntime::create_update_tree(update_dir)?;
        let staging = open_private_root(&staging_dir)?;
        Ok(Self {
            runtime: std::sync::Arc::new(runtime),
            staging_dir,
            staging,
            channel,
            current: Mutex::new(None),
            package: Mutex::new(None),
        })
    }

    pub fn runtime(&self) -> &std::sync::Arc<MacUpdateRuntime> {
        &self.runtime
    }

    pub fn verified_dmg(&self) -> Option<VerifiedDmgMetadata> {
        self.package.lock().ok()?.clone()
    }

    pub fn staged_path(&self) -> Option<PathBuf> {
        let metadata = self.verified_dmg()?;
        Some(self.staging_dir.join(metadata.staged_name.as_str()))
    }

    /// Rebuilds the Core package capability from the transaction's private
    /// staged file and its four retained signed documents. This is the helper
    /// process path: no in-memory capability or caller-supplied path survives
    /// the handoff. The compiled production anchors and current TrustStore
    /// remain authoritative, so this stays refused while macOS activation is
    /// disabled or the publisher roots are empty.
    pub fn reauthorize_staged(
        update_dir: &Path,
        journal: &Journal,
    ) -> io::Result<VerifiedDmgMetadata> {
        journal
            .validate()
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        if !matches!(
            journal.phase,
            JournalPhase::Verified
                | JournalPhase::Prepared
                | JournalPhase::WaitingForExit
                | JournalPhase::Installing
        ) || !matches!(journal.channel, Channel::MacDmgIntel | Channel::MacDmgArm64)
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let expected_channel = if cfg!(target_arch = "aarch64") {
            Channel::MacDmgArm64
        } else {
            Channel::MacDmgIntel
        };
        if journal.channel != expected_channel {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }

        let runtime = MacUpdateRuntime::open(update_dir)?;
        let staging = open_dir_at(runtime.root.as_raw_fd(), &c_name("staging")?)?;
        if !is_private_dir(&staging.metadata()?) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let staged_name =
            expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        if journal.staged.as_ref() != Some(&staged_name) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let read_document = |suffix: &str| {
            read_file_at(
                &staging,
                &format!("{}.{}", staged_name.as_str(), suffix),
                256 * 1024,
            )?
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
        };
        let status = read_document("status")?;
        let status_signature = read_document("status.sig")?;
        let manifest = read_document("manifest")?;
        let manifest_signature = read_document("manifest.sig")?;
        let mut package = open_regular_at(staging.as_raw_fd(), staged_name.as_str())?;
        if !is_private_file(&package.metadata()?) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let store = agent_usage_monitor_core::update::TrustStore::open(&update_dir.join("trust"))
            .map_err(|error| io::Error::other(error.to_string()))?;
        let clock = agent_usage_monitor_core::update::SystemClock::new();
        let verified = agent_usage_monitor_core::update::reauthorize_staged_package(
            &store,
            &clock,
            &agent_usage_monitor_core::update::TrustAnchors::for_channel(
                journal.channel.trust_channel(),
            ),
            journal.channel,
            &journal.from_version,
            agent_usage_monitor_core::update::StagedReleaseDocuments {
                status: &status,
                status_signature: &status_signature,
                manifest: &manifest,
                manifest_signature: &manifest_signature,
            },
            &mut package,
        )
        .map_err(|error| io::Error::other(error.to_string()))?;
        if verified.channel() != journal.channel
            || verified.target().to_string() != journal.to_version
            || verified.artifact().key.platform != ArtifactPlatform::Macos
            || verified.artifact().key.distribution != Distribution::Dmg
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let expected_arch = if journal.channel == Channel::MacDmgArm64 {
            Arch::Arm64
        } else {
            Arch::X86_64
        };
        if verified.artifact().key.arch != expected_arch
            || verified.artifact().name.as_str()
                != agent_usage_monitor_core::update::expected_macos_dmg_name(
                    &journal.to_version,
                    expected_arch,
                )
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        Ok(VerifiedDmgMetadata {
            channel: journal.channel,
            tx_id: journal.tx_id.clone(),
            version: journal.to_version.clone(),
            staged_name,
            release_name: verified.artifact().name.clone(),
            size: verified.artifact().size,
            sha256: verified.artifact().sha256,
        })
    }

    /// Turns the Core-verified staged DMG and the current shared journal into
    /// channel operations. Process handoff and relaunch remain the later F
    /// adapter's responsibility.
    pub fn channel_ops(
        &self,
        identity: MacInstallIdentity,
        authorization: MacBoundaryAuthorizer,
    ) -> io::Result<MacChannelOps> {
        // Forward staging writes next to the installation: Homebrew wins.
        homebrew_allows_aum_write(&authorization.homebrew).map_err(denied)?;
        let metadata = self
            .verified_dmg()
            .ok_or_else(|| io::Error::from(io::ErrorKind::PermissionDenied))?;
        let journal = self
            .current_journal()
            .filter(|journal| {
                journal.phase == JournalPhase::Verified
                    && journal.tx_id == metadata.tx_id
                    && journal.to_version == metadata.version
            })
            .ok_or_else(|| io::Error::from(io::ErrorKind::Interrupted))?;
        let dmg_path = self
            .staged_path()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let prepared = MacOps::stage_verified_dmg(
            &metadata,
            &dmg_path,
            Path::new(identity.canonical_bundle_path()),
            &identity,
        )?;
        MacChannelOps::from_prepared(prepared, journal.from_version, identity, authorization)
    }

    fn current_journal(&self) -> Option<Journal> {
        self.current.lock().ok()?.clone()
    }

    fn cleanup_staged(&self, journal: &Journal) {
        if let Ok(name) = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
        {
            let _ = unlink_name(&self.staging, name.as_str());
            for suffix in ["manifest", "manifest.sig", "status", "status.sig"] {
                let _ = unlink_name(&self.staging, &format!("{}.{}", name.as_str(), suffix));
            }
        }
    }
}

/// Production application-side preparation and helper launch. A successful
/// return means the child acknowledged readiness; the caller must then exit so
/// the helper can prove the exact parent process has gone before any swap.
impl MacDmgStaging {
    pub(crate) fn prepare_and_handoff(
        &self,
        identity: MacInstallIdentity,
    ) -> Result<crate::macos_update_handoff::ReadyHelper, HandoffFailure> {
        use crate::macos_update_handoff::{
            AppHandoff, AppProcess, HelperPin, ProcessSpawner, ReadyHelper,
        };
        use crate::shared_update_engine::{Engine, Faults, Host, Outcome};
        use crate::update_orchestration::{HandoffEngine, HandoffError};

        struct AppHost;
        impl Host for AppHost {
            fn now_unix(&self) -> i64 {
                unix_now()
            }
            fn aum_running(&self) -> bool {
                false
            }
            fn sleep(&self, duration: Duration) {
                thread::sleep(duration);
            }
            fn staged_intact(&self) -> Fact {
                Fact::Yes
            }
        }

        #[derive(Debug)]
        enum CoordinatorError {
            Engine(TxError),
            Helper(crate::macos_update_handoff::HandoffError),
        }

        impl std::fmt::Display for CoordinatorError {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match self {
                    Self::Engine(error) => write!(formatter, "Engine handoff failed: {error:?}"),
                    Self::Helper(error) => write!(formatter, "helper launch failed: {error:?}"),
                }
            }
        }

        struct Coordinator<'a, 'e, 'r> {
            engine: &'a mut Engine<'e>,
            runtime: &'r MacUpdateRuntime,
            spawner: &'r dyn crate::macos_update_handoff::HelperSpawner,
            helper_authorizer: &'a mut dyn Authorizer,
            app: AppProcess,
            tx_id: TxId,
            ready: Option<ReadyHelper>,
        }

        impl HandoffEngine for Coordinator<'_, '_, '_> {
            type Outcome = Outcome;
            type Error = CoordinatorError;

            fn prepare(&mut self) -> Result<Self::Outcome, Self::Error> {
                self.engine.prepare().map_err(CoordinatorError::Engine)
            }

            fn prepared_outcome(&self) -> Self::Outcome {
                Outcome::Nothing
            }

            fn hand_over(&mut self) -> Result<(), Self::Error> {
                self.engine.hand_over().map_err(CoordinatorError::Engine)?;
                let mut handoff = AppHandoff {
                    area: self.runtime,
                    spawner: self.spawner,
                    auth: self.helper_authorizer,
                    ready_wait: crate::macos_update_handoff::HELPER_READY_WAIT,
                };
                self.ready = Some(
                    handoff
                        .launch_and_await_ready(&self.tx_id, &self.app)
                        .map_err(CoordinatorError::Helper)?,
                );
                Ok(())
            }
        }

        let stage_gate = acquire_gate(self.runtime.as_ref(), Duration::from_secs(3))
            .map_err(|error| format!("macOS update gate unavailable: {error:?}"))?;
        let journal = self
            .runtime
            .read_journal()
            .map_err(|error| format!("macOS update journal unavailable: {error:?}"))?
            .ok_or_else(|| "macOS update journal is missing".to_string())?;
        if journal.phase != JournalPhase::Verified || journal.channel != self.channel {
            return Err("macOS update is not at its Verified staging boundary".into());
        }
        let metadata = MacDmgStaging::reauthorize_staged(self.runtime.path(), &journal)
            .map_err(|error| error.to_string())?;
        if self.verified_dmg().as_ref() != Some(&metadata) {
            return Err("the in-memory package no longer matches retained staged evidence".into());
        }
        let (ops_identity, mut ops_authorization) =
            make_forward_authorizer(self.runtime.path(), &journal, &metadata)
                .map_err(|error| error.to_string())?;
        if ops_identity != identity {
            return Err("the staged installation identity changed".into());
        }
        ops_authorization.recheck()?;
        let ops = self
            .channel_ops(identity.clone(), ops_authorization)
            .map_err(|error| error.to_string())?;
        drop(stage_gate);

        let (engine_identity, engine_authorization) =
            make_forward_authorizer(self.runtime.path(), &journal, &metadata)
                .map_err(|error| error.to_string())?;
        let (helper_identity, helper_authorization) =
            make_forward_authorizer(self.runtime.path(), &journal, &metadata)
                .map_err(|error| error.to_string())?;
        if engine_identity != identity || helper_identity != identity {
            return Err("the installation identity changed before helper handoff".into());
        }
        let executable = std::env::current_exe()
            .and_then(std::fs::canonicalize)
            .map_err(|error| error.to_string())?;
        let app = AppProcess::of(std::process::id() as i32).map_err(|error| error.to_string())?;
        if app.executable != executable {
            return Err("the current process executable changed during handoff setup".into());
        }
        let pin = HelperPin::capture(&executable).map_err(|error| error.to_string())?;
        let spawner = ProcessSpawner::new(pin);
        let host = AppHost;
        let mut engine_authorization = engine_authorization;
        let mut launcher = crate::macos_update_handoff::MacRelauncher::new(
            self.runtime.as_ref(),
            journal.tx_id.clone(),
            PathBuf::from(identity.canonical_bundle_path()),
        );
        let mut faults = Faults::none();
        let mut engine = Engine {
            area: self.runtime.as_ref(),
            ops: Box::new(ops),
            auth: &mut engine_authorization,
            host: &host,
            launcher: &mut launcher,
            faults: &mut faults,
        };
        let mut helper_authorization = helper_authorization;
        let mut coordinator = Coordinator {
            engine: &mut engine,
            runtime: self.runtime.as_ref(),
            spawner: &spawner,
            helper_authorizer: &mut helper_authorization,
            app,
            tx_id: journal.tx_id.clone(),
            ready: None,
        };
        let result = crate::update_orchestration::prepare_and_hand_over(&mut coordinator);
        let ready = coordinator.ready.take();
        drop(coordinator);
        match result {
            Ok(()) => ready.ok_or_else(|| {
                HandoffFailure::Unconfirmed(
                    "helper handoff completed without readiness proof".into(),
                )
            }),
            Err(HandoffError::Prepare(error)) => {
                #[cfg(feature = "macos-qa")]
                eprintln!("MACOS_UPDATE_QA_HANDOFF: preparation failed: {error:?}");
                Err(HandoffFailure::Reverted(format!(
                    "update preparation failed: {error:?}"
                )))
            }
            Err(HandoffError::UnexpectedOutcome(outcome)) => {
                #[cfg(feature = "macos-qa")]
                eprintln!("MACOS_UPDATE_QA_HANDOFF: unexpected prepare outcome: {outcome:?}");
                Err(HandoffFailure::Unconfirmed(format!(
                    "unexpected update preparation outcome: {outcome:?}"
                )))
            }
            Err(HandoffError::Handoff(error)) => {
                let abort = engine.abort_handoff(&journal.tx_id);
                #[cfg(feature = "macos-qa")]
                eprintln!("MACOS_UPDATE_QA_HANDOFF: abort_handoff result={abort:?}");
                match abort {
                    Ok(Outcome::Failed(FailureKind::Prepare)) => {
                        #[cfg(feature = "macos-qa")]
                        eprintln!(
                            "MACOS_UPDATE_QA_HANDOFF: handoff failed after confirmed abort: {error:?}"
                        );
                        Err(HandoffFailure::Reverted(format!(
                            "update helper handoff failed after confirmed abort: {error:?}"
                        )))
                    }
                    result => {
                        #[cfg(feature = "macos-qa")]
                        eprintln!(
                            "MACOS_UPDATE_QA_HANDOFF: handoff state unconfirmed; error={error:?}; abort={result:?}"
                        );
                        Err(HandoffFailure::Unconfirmed(format!(
                            "update helper handoff failed: {error:?}; abort_handoff failed: {result:?}"
                        )))
                    }
                }
            }
        }
    }
}

impl StagingPolicy for MacDmgStaging {
    fn begin(&self, offer: &OfferInfo, installed: &str) -> Result<TxName, Failure> {
        let _lock = acquire_gate(self.runtime.as_ref(), Duration::from_secs(3))
            .map_err(|_| Failure::Busy)?;
        let previous = self.runtime.read_journal().map_err(|_| Failure::Storage)?;
        let journal = Journal::begin(
            previous.as_ref(),
            self.channel,
            installed,
            &offer.version,
            random_tx_id().map_err(|_| Failure::Storage)?,
            unix_now(),
        )
        .map_err(|error| match error {
            JournalError::UnfinishedTransaction => Failure::Busy,
            JournalError::RetryBlocked => Failure::Blocked,
            _ => Failure::Storage,
        })?;
        let staged = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
            .map_err(|_| Failure::Storage)?;
        if let Some(previous) = previous.filter(|journal| journal.phase.is_terminal()) {
            self.cleanup_staged(&previous);
        }
        self.runtime
            .write_journal(&journal)
            .map_err(|_| Failure::Storage)?;
        if let Ok(mut current) = self.current.lock() {
            *current = Some(journal);
        }
        if let Ok(mut package) = self.package.lock() {
            *package = None;
        }
        Ok(staged)
    }

    fn package_verified(&self, package: &VerifiedPackage) -> Result<(), Failure> {
        let journal = self.current_journal().ok_or(Failure::Storage)?;
        let staged_name =
            expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
                .map_err(|_| Failure::Storage)?;
        let artifact = package.artifact();
        let expected_arch = match self.channel {
            Channel::MacDmgIntel => Arch::X86_64,
            Channel::MacDmgArm64 => Arch::Arm64,
            _ => return Err(Failure::Blocked),
        };
        if package.channel() != self.channel
            || artifact.key.platform != ArtifactPlatform::Macos
            || artifact.key.arch != expected_arch
            || artifact.key.distribution != Distribution::Dmg
            || package.target().to_string() != journal.to_version
            || !entry_exists(&self.staging, staged_name.as_str()).map_err(|_| Failure::Storage)?
        {
            return Err(Failure::Unverified);
        }
        if let Ok(mut metadata) = self.package.lock() {
            *metadata = Some(VerifiedDmgMetadata {
                channel: self.channel,
                tx_id: journal.tx_id,
                version: journal.to_version,
                staged_name,
                release_name: artifact.name.clone(),
                size: artifact.size,
                sha256: artifact.sha256,
            });
        }
        Ok(())
    }

    fn verified(&self, bundle: &SignedBundle) -> Result<(), Failure> {
        let mut journal = self.current_journal().ok_or(Failure::Storage)?;
        if journal.phase != JournalPhase::Downloading {
            return Err(Failure::Blocked);
        }
        let staged = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
            .map_err(|_| Failure::Storage)?;
        if !entry_exists(&self.staging, staged.as_str()).map_err(|_| Failure::Storage)? {
            return Err(Failure::Storage);
        }
        for (suffix, bytes) in [
            ("manifest", bundle.manifest.as_slice()),
            ("manifest.sig", bundle.manifest_sig.as_slice()),
            ("status", bundle.status.as_slice()),
            ("status.sig", bundle.status_sig.as_slice()),
        ] {
            if bytes.len() > 256 * 1024 {
                return Err(Failure::Integrity);
            }
            write_file_at(
                &self.staging,
                &format!("{}.{}", staged.as_str(), suffix),
                bytes,
            )
            .map_err(|_| Failure::Storage)?;
        }
        let _lock = acquire_gate(self.runtime.as_ref(), Duration::from_secs(3))
            .map_err(|_| Failure::Busy)?;
        let Some(current) = self.runtime.read_journal().map_err(|_| Failure::Storage)? else {
            return Err(Failure::Storage);
        };
        if current.tx_id != journal.tx_id || current.phase != JournalPhase::Downloading {
            return Err(Failure::Blocked);
        }
        journal.record_staged().map_err(|_| Failure::Storage)?;
        journal
            .advance(JournalPhase::Verified, unix_now())
            .map_err(|_| Failure::Storage)?;
        self.runtime
            .write_journal(&journal)
            .map_err(|_| Failure::Storage)?;
        if let Ok(mut current) = self.current.lock() {
            *current = Some(journal);
        }
        Ok(())
    }

    fn failed(&self, failure: Failure) {
        let Some(mut journal) = self.current.lock().ok().and_then(|mut slot| slot.take()) else {
            return;
        };
        let Ok(_lock) = acquire_gate(self.runtime.as_ref(), Duration::from_secs(3)) else {
            return;
        };
        let Ok(Some(current)) = self.runtime.read_journal() else {
            return;
        };
        if current.tx_id != journal.tx_id || current.phase != JournalPhase::Downloading {
            return;
        }
        self.cleanup_staged(&journal);
        if let Ok(mut package) = self.package.lock() {
            *package = None;
        }
        if failure == Failure::Cancelled {
            self.runtime.remove_private_file(JOURNAL);
            return;
        }
        let kind = if matches!(failure, Failure::Integrity | Failure::Unverified) {
            FailureKind::Verify
        } else {
            FailureKind::Download
        };
        if journal.fail(kind, unix_now()).is_ok() {
            let _ = self.runtime.write_journal(&journal);
        }
    }
}

fn random_tx_id() -> io::Result<TxId> {
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    if bytes.iter().all(|byte| *byte == 0) {
        bytes[0] = 1;
    }
    TxId::from_bytes(bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

fn entry_exists(directory: &File, name: &str) -> io::Result<bool> {
    let name = c_name(name)?;
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    let result = unsafe {
        libc::fstatat(
            directory.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result == 0 {
        let stat = unsafe { stat.assume_init() };
        return Ok((stat.st_mode & libc::S_IFMT) == libc::S_IFREG);
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::NotFound {
        Ok(false)
    } else {
        Err(error)
    }
}

fn unlink_name(directory: &File, name: &str) -> io::Result<()> {
    let name = c_name(name)?;
    if unsafe { libc::unlinkat(directory.as_raw_fd(), name.as_ptr(), 0) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::NotFound {
        Ok(())
    } else {
        Err(error)
    }
}

/// Pinned parent-directory handles and names for one bundle swap. The caller
/// must complete signature, consent, authorization, bundle identity and content
/// checks before calling this method, and recheck those facts at the boundary.
pub struct MacOps {
    target_parent: File,
    staged_parent: File,
    target_name: CString,
    staged_name: CString,
    target_before: FileIdentity,
    staged_before: FileIdentity,
    swapped: bool,
}

/// A detached, copied bundle plus pinned parents. `into_ops` turns it into the
/// Engine channel operation while preserving the handles obtained during DMG
/// staging, instead of resolving their paths a second time.
pub struct PreparedBundle {
    target_parent: File,
    staged_parent: File,
    target_name: CString,
    staged_name: CString,
    target_bundle_path: PathBuf,
    transaction_dir: PathBuf,
    dmg_path: PathBuf,
    metadata: VerifiedDmgMetadata,
    quarantine: Option<Vec<u8>>,
    tx_id: TxId,
}

impl PreparedBundle {
    pub fn tx_id(&self) -> &TxId {
        &self.tx_id
    }

    pub fn into_ops(self) -> io::Result<MacOps> {
        MacOps::from_pinned(
            self.target_parent,
            self.staged_parent,
            self.target_name,
            self.staged_name,
        )
    }

    fn into_channel_ops(
        self,
        old_version: String,
        identity: MacInstallIdentity,
        authorization: MacBoundaryAuthorizer,
    ) -> io::Result<MacChannelOps> {
        let PreparedBundle {
            target_parent,
            staged_parent,
            target_name,
            staged_name,
            target_bundle_path,
            transaction_dir,
            dmg_path,
            metadata,
            quarantine,
            tx_id,
        } = self;
        let homebrew = authorization.homebrew.clone();
        let ops = MacOps::from_pinned(target_parent, staged_parent, target_name, staged_name)?;
        let work = open_private_transaction_root(&transaction_dir)?;
        Ok(MacChannelOps {
            ops,
            target_bundle_path,
            transaction_dir,
            work,
            dmg_path,
            metadata: Some(metadata),
            quarantine,
            tx_id,
            old_version,
            identity,
            authorization: Some(authorization),
            recovery_context: None,
            recovery_journal: None,
            homebrew,
        })
    }
}

/// Reads the signing identifier, the optional Team ID and the designated
/// requirement text of a code object through Security.framework. Every CF
/// object created here is owned by a `CfOwned` and released on every path;
/// values read out of the signing dictionary follow the CF "Get" rule and are
/// copied before the dictionary is released.
/// A macOS code signature establishes sealed bundle integrity. Publisher
/// authenticity is established separately by the updater's signed manifest
/// and SHA-256 package digest; Team ID presence is not a release trust anchor.
fn validate_bundle_requirement(
    bundle_id: &str,
    team_id: Option<&str>,
    requirement: &str,
) -> io::Result<()> {
    let identifier = format!("identifier \"{bundle_id}\"");
    let valid = match team_id {
        None => requirement == identifier,
        Some(team) => {
            !team.is_empty()
                && requirement.contains("anchor apple generic")
                && requirement.contains(&identifier)
                && requirement.contains(&format!("certificate leaf[subject.OU] = \"{team}\""))
        }
    };
    if valid {
        Ok(())
    } else {
        Err(io::Error::from(io::ErrorKind::PermissionDenied))
    }
}

fn signing_facts(code: &CfOwned) -> io::Result<(String, Option<String>, String, Vec<u8>)> {
    let mut requirement = std::ptr::null_mut();
    if unsafe {
        SecCodeCopyDesignatedRequirement(code.0 as *mut _, SEC_CS_DEFAULT_FLAGS, &mut requirement)
    } != 0
        || requirement.is_null()
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let requirement = CfOwned(requirement);
    let mut info = std::ptr::null_mut();
    if unsafe {
        SecCodeCopySigningInformation(code.0 as *mut _, SEC_CS_SIGNING_INFORMATION, &mut info)
    } != 0
        || info.is_null()
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let info = CfOwned(info);
    let identifier = unsafe { CFDictionaryGetValue(info.0, kSecCodeInfoIdentifier) };
    let team = unsafe { CFDictionaryGetValue(info.0, kSecCodeInfoTeamIdentifier) };
    let cdhash = unsafe { CFDictionaryGetValue(info.0, kSecCodeInfoUnique) };
    if identifier.is_null() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let identifier = cf_string(identifier)?;
    let team = if team.is_null() {
        None
    } else {
        Some(cf_string(team)?)
    };
    let cdhash =
        if cdhash.is_null() || unsafe { CFGetTypeID(cdhash) } != unsafe { CFDataGetTypeID() } {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        } else {
            let length = unsafe { CFDataGetLength(cdhash) };
            let bytes = unsafe { CFDataGetBytePtr(cdhash) };
            if !(20..=64).contains(&length) || bytes.is_null() {
                return Err(io::Error::from(io::ErrorKind::InvalidData));
            }
            unsafe { std::slice::from_raw_parts(bytes, length as usize) }.to_vec()
        };
    let mut requirement_text = std::ptr::null_mut();
    if unsafe {
        SecRequirementCopyString(
            requirement.0 as *mut _,
            SEC_CS_DEFAULT_FLAGS,
            &mut requirement_text,
        )
    } != 0
        || requirement_text.is_null()
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let requirement_text = CfOwned(requirement_text);
    Ok((identifier, team, cf_string(requirement_text.0)?, cdhash))
}

impl MacOps {
    /// Captures the current supported direct-download bundle before the user
    /// grants updater management consent. This snapshot binds consent to the
    /// signed bundle identity and its exact canonical location.
    pub fn current_install_identity() -> Result<MacInstallIdentity, String> {
        let (bundle_id, team_id, requirement) =
            Self::trusted_self_identity().map_err(|error| error.to_string())?;
        let executable = std::env::current_exe().map_err(|error| error.to_string())?;
        let bundle = crate::update_channel::macos_bundle_root(&executable)
            .ok_or_else(|| "the running executable is not in an AUM app bundle".to_string())?;
        let bundle = std::fs::canonicalize(bundle).map_err(|error| error.to_string())?;
        let info = bundle.join("Contents/Info.plist");
        let info = std::fs::read(info).map_err(|error| error.to_string())?;
        if crate::update_channel::plist_bundle_identifier(&info).as_deref()
            != Some(agent_usage_monitor_core::update::AUM_MACOS_BUNDLE_ID)
            || !info
                .windows(b"<string>direct-download</string>".len())
                .any(|window| window == b"<string>direct-download</string>")
            || bundle.to_string_lossy().contains("/AppTranslocation/")
            || bundle.starts_with("/Volumes/")
        {
            return Err("this installation is not a supported direct-download bundle".into());
        }
        let parent = bundle
            .parent()
            .ok_or_else(|| "the app bundle parent is unavailable".to_string())?;
        let probe = parent.join(format!(".aum-update-permission-{}", std::process::id()));
        let writable = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .map(|file| {
                drop(file);
                std::fs::remove_file(probe).is_ok()
            })
            .unwrap_or(false);
        if !writable {
            return Err("the direct-download app folder is not writable by this user".into());
        }
        Self::verify_bundle_identity(&bundle, &bundle_id, &team_id, &requirement)
            .map_err(|error| error.to_string())?;
        let install_id = agent_usage_monitor_core::update::generate_install_id(
            std::fs::File::open("/dev/urandom").map_err(|error| error.to_string())?,
        )
        .map_err(|error| format!("could not create installation identity: {error:?}"))?;
        MacInstallIdentity::new(
            install_id,
            bundle_id,
            bundle.to_string_lossy().into_owned(),
            requirement,
            team_id,
        )
        .map_err(|error| format!("invalid installation identity: {error:?}"))
    }

    /// Obtains the current process's signed identity from Security.framework.
    /// Release authenticity is checked by the signed update documents.
    pub fn trusted_self_identity() -> io::Result<(String, String, String)> {
        let (identifier, team, requirement, _) = Self::trusted_self_code_identity()?;
        Ok((identifier, team, requirement))
    }

    pub fn trusted_self_code_identity() -> io::Result<(String, String, String, Vec<u8>)> {
        #[cfg(test)]
        if let Some(identity) = test_support::running_identity() {
            return Ok(identity);
        }
        let mut code = std::ptr::null_mut();
        if unsafe { SecCodeCopySelf(SEC_CS_DEFAULT_FLAGS, &mut code) } != 0 || code.is_null() {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let code = CfOwned(code);
        let (identifier, team, system_requirement, cdhash) = signing_facts(&code)?;
        if identifier != agent_usage_monitor_core::update::AUM_MACOS_BUNDLE_ID {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        // Ad-hoc designated requirements are CDHash-pinned by macOS, so they
        // necessarily change with every release. For this signature type use
        // the stable exact bundle identifier as the identity requirement;
        // the signed manifest and package digest authorize release contents.
        let requirement = if team.is_some() {
            system_requirement
        } else {
            format!("identifier \"{identifier}\"")
        };
        validate_bundle_requirement(&identifier, team.as_deref(), &requirement)?;
        let canonical_text = CString::new(requirement.as_str())
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let requirement_text = CfOwned(unsafe {
            CFStringCreateWithCString(
                std::ptr::null(),
                canonical_text.as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            )
        });
        if requirement_text.0.is_null() {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let mut compiled = std::ptr::null_mut();
        if unsafe {
            SecRequirementCreateWithString(requirement_text.0, SEC_CS_DEFAULT_FLAGS, &mut compiled)
        } != 0
            || compiled.is_null()
        {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let compiled = CfOwned(compiled);
        if unsafe {
            SecCodeCheckValidity(code.0 as *mut _, SEC_CS_DEFAULT_FLAGS, compiled.0 as *mut _)
        } != 0
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        Ok((identifier, team.unwrap_or_default(), requirement, cdhash))
    }

    /// Uses Security.framework to compile and evaluate the stored designated
    /// requirement, then checks the signed identifier and Team ID from the
    /// signing information dictionary. Requirement text is never used as a
    /// string comparison or as standalone proof of trust.
    pub fn verify_bundle_identity(
        path: &Path,
        expected_bundle_id: &str,
        expected_team_id: &str,
        designated_requirement: &str,
    ) -> io::Result<()> {
        // The exact signed bundle identifier and signing identity are pinned
        // by the user's per-install consent. The release itself is authorized
        // by Ed25519-signed metadata and the verified package digest.
        #[cfg(test)]
        let ad_hoc = test_support::ad_hoc_trust();
        #[cfg(test)]
        let approved = if ad_hoc {
            None
        } else {
            Some(designated_requirement.to_owned())
        };
        #[cfg(test)]
        let fallback_requirement = format!("identifier \"{expected_bundle_id}\"");
        #[cfg(test)]
        let designated_requirement: &str = approved.as_deref().unwrap_or(&fallback_requirement);
        #[cfg(test)]
        let require_team = !ad_hoc;
        #[cfg(not(test))]
        let approved = designated_requirement.to_owned();
        #[cfg(not(test))]
        let designated_requirement: &str = &approved;
        #[cfg(not(test))]
        let require_team = !expected_team_id.is_empty();
        validate_bundle_requirement(
            expected_bundle_id,
            require_team.then_some(expected_team_id),
            designated_requirement,
        )?;
        let pinned = open_directory_no_follow(path)?;
        let before = identity(&pinned)?;
        let path_bytes = path.as_os_str().as_bytes();
        let requirement_bytes = CString::new(designated_requirement)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let bundle_id_bytes = CString::new(expected_bundle_id)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let team_id_bytes = CString::new(expected_team_id)
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;

        // SAFETY: inputs are valid byte strings; CoreFoundation retains copies.
        let url = CfOwned(unsafe {
            CFURLCreateFromFileSystemRepresentation(
                std::ptr::null(),
                path_bytes.as_ptr(),
                path_bytes.len() as isize,
                1,
            )
        });
        let requirement_text = CfOwned(unsafe {
            CFStringCreateWithCString(
                std::ptr::null(),
                requirement_bytes.as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            )
        });
        let expected_bundle_id = CfOwned(unsafe {
            CFStringCreateWithCString(
                std::ptr::null(),
                bundle_id_bytes.as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            )
        });
        let expected_team_id = CfOwned(unsafe {
            CFStringCreateWithCString(
                std::ptr::null(),
                team_id_bytes.as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            )
        });
        if url.0.is_null()
            || requirement_text.0.is_null()
            || expected_bundle_id.0.is_null()
            || expected_team_id.0.is_null()
        {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }

        let mut code = std::ptr::null_mut();
        if unsafe { SecStaticCodeCreateWithPath(url.0, 0, &mut code) } != 0 || code.is_null() {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let code = CfOwned(code);
        let mut requirement = std::ptr::null_mut();
        if unsafe { SecRequirementCreateWithString(requirement_text.0, 0, &mut requirement) } != 0
            || requirement.is_null()
        {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let requirement = CfOwned(requirement);
        let validation_flags =
            SEC_CS_STRICT_VALIDATE | SEC_CS_CHECK_NESTED_CODE | SEC_CS_CHECK_ALL_ARCHITECTURES;
        let validity = unsafe {
            SecStaticCodeCheckValidity(code.0 as *mut _, validation_flags, requirement.0 as *mut _)
        };
        if validity != 0 {
            return Err(denied(format!(
                "bundle signature check failed (OSStatus {validity})"
            )));
        }
        let mut signing_info = std::ptr::null_mut();
        if unsafe {
            SecCodeCopySigningInformation(
                code.0 as *mut _,
                SEC_CS_SIGNING_INFORMATION,
                &mut signing_info,
            )
        } != 0
            || signing_info.is_null()
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let signing_info = CfOwned(signing_info);
        let identifier = unsafe { CFDictionaryGetValue(signing_info.0, kSecCodeInfoIdentifier) };
        let team_id = unsafe { CFDictionaryGetValue(signing_info.0, kSecCodeInfoTeamIdentifier) };
        if identifier.is_null()
            || unsafe { CFEqual(identifier, expected_bundle_id.0) } == 0
            || (require_team
                && (team_id.is_null() || unsafe { CFEqual(team_id, expected_team_id.0) } == 0))
            || (!require_team && !team_id.is_null())
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }

        let after = open_directory_no_follow(path)?;
        if identity(&after)? != before {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        Ok(())
    }

    /// Freshly resolves the running bundle from its Mach-O executable and
    /// binds its current signed identity to the persisted, per-install consent.
    /// Translocated/moved copies and malformed or revoked consent fail closed.
    pub fn fresh_consented_identity(
        consent: &MacUpdateManagementConsent,
    ) -> Result<MacInstallIdentity, String> {
        if !consent.is_valid() || !consent.grants_for(consent.identity()) {
            return Err("macOS update consent is absent, revoked, or invalid".into());
        }
        let (trusted_bundle_id, trusted_team_id, trusted_requirement) =
            Self::trusted_self_identity().map_err(|error| error.to_string())?;
        if trusted_bundle_id != consent.identity().bundle_id()
            || trusted_team_id != consent.identity().team_id()
            || trusted_requirement != consent.identity().designated_requirement()
        {
            return Err("consent identity differs from Security.framework self identity".into());
        }
        let executable = std::env::current_exe().map_err(|error| error.to_string())?;
        let macos_dir = executable
            .parent()
            .filter(|path| path.file_name().is_some_and(|name| name == "MacOS"))
            .ok_or_else(|| "running executable is not inside a macOS app bundle".to_string())?;
        let contents = macos_dir
            .parent()
            .filter(|path| path.file_name().is_some_and(|name| name == "Contents"))
            .ok_or_else(|| "running executable has an unexpected bundle layout".to_string())?;
        let bundle = contents
            .parent()
            .ok_or_else(|| "running app bundle path is unavailable".to_string())?;
        let canonical = std::fs::canonicalize(bundle).map_err(|error| error.to_string())?;
        let canonical_text = canonical
            .to_str()
            .ok_or_else(|| "bundle path is not valid UTF-8".to_string())?;
        let stored = consent.identity();
        if canonical_text != stored.canonical_bundle_path() {
            return Err("running bundle moved or differs from the consented installation".into());
        }
        Self::verify_bundle_identity(
            &canonical,
            &trusted_bundle_id,
            &trusted_team_id,
            &trusted_requirement,
        )
        .map_err(|error| format!("running bundle signature check failed: {error}"))?;
        let current = MacInstallIdentity::new(
            stored.install_id().to_string(),
            stored.bundle_id().to_string(),
            canonical_text.to_string(),
            trusted_requirement,
            trusted_team_id,
        )
        .map_err(|error| format!("stored installation identity is invalid: {error:?}"))?;
        if !consent.grants_for(&current) {
            return Err("update consent does not match the running installation".into());
        }
        Ok(current)
    }

    /// Rechecks the Core-verified DMG bytes, mounts the copied image read-only,
    /// copies only the exact signed app bundle, verifies it again after copy,
    /// checks quarantine preservation, and detaches before returning.
    pub fn stage_verified_dmg(
        metadata: &VerifiedDmgMetadata,
        dmg_path: &Path,
        target_bundle: &Path,
        install_identity: &MacInstallIdentity,
    ) -> io::Result<PreparedBundle> {
        if !matches!(
            metadata.channel,
            Channel::MacDmgIntel | Channel::MacDmgArm64
        ) || metadata.size == 0
            || !dmg_path.is_absolute()
            || !target_bundle.is_absolute()
        {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let expected_arch = match metadata.channel {
            Channel::MacDmgIntel => Arch::X86_64,
            Channel::MacDmgArm64 => Arch::Arm64,
            _ => return Err(io::Error::from(io::ErrorKind::InvalidInput)),
        };
        let expected_staged =
            expected_staged_name(metadata.channel, &metadata.version, &metadata.tx_id)
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        if metadata.staged_name != expected_staged
            || metadata.release_name.as_str()
                != agent_usage_monitor_core::update::expected_macos_dmg_name(
                    &metadata.version,
                    expected_arch,
                )
            || dmg_path.file_name().and_then(|name| name.to_str())
                != Some(metadata.staged_name.as_str())
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let target_parent_path = target_bundle
            .parent()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let target_name = target_bundle
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        if target_name != "Agent Usage Monitor.app"
            || install_identity.canonical_bundle_path() != target_bundle.to_string_lossy()
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }

        let target_parent = open_private_root(target_parent_path)?;
        let target_before = open_private_root(target_bundle)?;
        let target_identity = identity(&target_before)?;
        MacOps::verify_bundle_identity(
            target_bundle,
            install_identity.bundle_id(),
            install_identity.team_id(),
            install_identity.designated_requirement(),
        )?;
        let transaction_name = format!(".aum-{}", metadata.tx_id.as_str());
        let transaction = create_private_dir_at(&target_parent, &transaction_name)?;
        // From here on a failure or panic removes this transaction's partial
        // staging (after the mount guard below has detached the image).
        let mut staging_cleanup = StagingCleanup {
            parent: target_parent_path,
            tx_id: &metadata.tx_id,
            armed: true,
        };
        let dmg_name = "verified.dmg";
        let (dmg_copy, private_dmg) = copy_verified_dmg(
            dmg_path,
            &transaction,
            &transaction_path(target_parent_path, &transaction_name, dmg_name),
            dmg_name,
            metadata.size,
            &metadata.sha256,
        )?;
        let tx_path = target_parent_path.join(&transaction_name);
        // Record the exact object that was just created (M4).
        ledger_register(&transaction, &metadata.tx_id, &tx_path, dmg_name)?;
        run_hdiutil(&["verify", dmg_copy.to_str().ok_or_else(invalid_path)?])?;
        verify_staged_dmg(&dmg_copy, metadata)?;

        let mount_name = "mount";
        let mount_dir = create_private_dir_at(&transaction, mount_name)?;
        ledger_register(&transaction, &metadata.tx_id, &tx_path, mount_name)?;
        let mount_path = transaction_path(target_parent_path, &transaction_name, mount_name);
        // L1: nothing between this check and the attach may have replaced or
        // rewritten the private copy.
        recheck_private_dmg(&transaction, dmg_name, &private_dmg, metadata)?;
        let mut mount =
            ReadOnlyDmgMount::attach(&mount_path, &dmg_copy, private_dmg.identity, &target_parent)?;
        let result = (|| {
            let mounted = open_dir_at(transaction.as_raw_fd(), &c_name(mount_name)?)?;
            if !mount.is_read_only_mount(&mounted)? {
                return Err(denied("mounted image is not a separate read-only volume"));
            }
            let source_bundle = select_exact_bundle(&mount_path)?;
            verify_bundle_contents(&source_bundle, install_identity, metadata)?;
            let source_digest = bundle_digest(&source_bundle)?;
            let source_quarantine = quarantine_xattr(&source_bundle)?;
            let stage_name = "Agent Usage Monitor.app";
            let stage_path = transaction_path(target_parent_path, &transaction_name, stage_name);
            copy_bundle_to_registered_root(
                &transaction,
                &metadata.tx_id,
                stage_name,
                &source_bundle,
                CopySourceValidation::MountedDirectory,
            )?;
            verify_bundle_contents(&stage_path, install_identity, metadata)?;
            if quarantine_xattr(&stage_path)? != source_quarantine
                || bundle_digest(&stage_path)? != source_digest
            {
                return Err(denied(
                    "staged copy differs from the mounted source (quarantine or digest)",
                ));
            }
            // The verified staged tree is what this transaction owns. After a
            // restore swap the rejected new bundle sits behind `restore.app`,
            // so the same tree is recorded under that name too.
            let staged = snapshot_variant(&stage_path)?;
            ledger_add(&transaction, &metadata.tx_id, stage_name, staged.clone())?;
            ledger_add(&transaction, &metadata.tx_id, RESTORE_BUNDLE_NAME, staged)?;
            Ok(source_quarantine)
        })();
        let detach_result = mount.detach();
        drop(mount_dir);
        match (result, detach_result) {
            (Ok(quarantine), Ok(())) => {
                let target_after = open_private_root(target_bundle)?;
                if identity(&target_after)? != target_identity {
                    return Err(io::Error::from(io::ErrorKind::Interrupted));
                }
                MacOps::verify_bundle_identity(
                    target_bundle,
                    install_identity.bundle_id(),
                    install_identity.team_id(),
                    install_identity.designated_requirement(),
                )?;
                let staged_parent =
                    open_dir_at(target_parent.as_raw_fd(), &c_name(&transaction_name)?)?;
                staging_cleanup.disarm();
                Ok(PreparedBundle {
                    target_parent,
                    staged_parent,
                    target_name: c_name(target_name)?,
                    staged_name: c_name("Agent Usage Monitor.app")?,
                    target_bundle_path: target_bundle.to_path_buf(),
                    transaction_dir: target_parent_path.join(&transaction_name),
                    dmg_path: dmg_copy,
                    metadata: metadata.clone(),
                    quarantine,
                    tx_id: metadata.tx_id.clone(),
                })
            }
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(error),
        }
    }

    pub fn prepare(
        target_parent: &Path,
        target_name: &str,
        staged_parent: &Path,
        staged_name: &str,
    ) -> io::Result<Self> {
        let target_parent = open_private_root(target_parent)?;
        let staged_parent = open_private_root(staged_parent)?;
        Self::from_pinned(
            target_parent,
            staged_parent,
            c_name(target_name)?,
            c_name(staged_name)?,
        )
    }

    fn from_pinned(
        target_parent: File,
        staged_parent: File,
        target_name: CString,
        staged_name: CString,
    ) -> io::Result<Self> {
        let staged_parent_metadata = staged_parent.metadata()?;
        if staged_parent_metadata.uid() != unsafe { libc::geteuid() }
            || staged_parent_metadata.mode() & 0o077 != 0
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let target = open_dir_at(target_parent.as_raw_fd(), &target_name)?;
        let staged = open_dir_at(staged_parent.as_raw_fd(), &staged_name)?;
        for directory in [&target, &staged] {
            let metadata = directory.metadata()?;
            if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
        }
        let target_before = identity(&target)?;
        let staged_before = identity(&staged)?;
        if target_before.device != staged_before.device {
            return Err(io::Error::from(io::ErrorKind::CrossesDevices));
        }
        Ok(Self {
            target_parent,
            staged_parent,
            target_name,
            staged_name,
            target_before,
            staged_before,
            swapped: false,
        })
    }

    /// Rechecks pinned object identities and volume support, then performs the
    /// single atomic exchange. There is deliberately no rename fallback.
    fn commit(
        &mut self,
        mut recheck_boundary: impl FnMut() -> Result<(), String>,
    ) -> io::Result<()> {
        if self.swapped {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        self.check_identity_and_volume()?;
        recheck_boundary().map_err(|_| io::Error::from(io::ErrorKind::PermissionDenied))?;
        self.check_identity_and_volume()?;
        self.exchange()?;
        let target_after = open_dir_at(self.target_parent.as_raw_fd(), &self.target_name)?;
        let staged_after = open_dir_at(self.staged_parent.as_raw_fd(), &self.staged_name)?;
        if identity(&target_after)? != self.staged_before
            || identity(&staged_after)? != self.target_before
        {
            self.swapped = true;
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        self.swapped = true;
        Ok(())
    }

    /// Exchange the retained old bundle back into the target name.
    pub fn rollback(&mut self) -> io::Result<()> {
        if !self.swapped {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let target = open_dir_at(self.target_parent.as_raw_fd(), &self.target_name)?;
        let staged = open_dir_at(self.staged_parent.as_raw_fd(), &self.staged_name)?;
        if identity(&target)? != self.staged_before || identity(&staged)? != self.target_before {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        self.check_volume_support()?;
        self.exchange()?;
        let target_after = open_dir_at(self.target_parent.as_raw_fd(), &self.target_name)?;
        let staged_after = open_dir_at(self.staged_parent.as_raw_fd(), &self.staged_name)?;
        if identity(&target_after)? != self.target_before
            || identity(&staged_after)? != self.staged_before
        {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        self.swapped = false;
        Ok(())
    }

    fn check_identity_and_volume(&self) -> io::Result<()> {
        let target = open_dir_at(self.target_parent.as_raw_fd(), &self.target_name)?;
        let staged = open_dir_at(self.staged_parent.as_raw_fd(), &self.staged_name)?;
        if identity(&target)? != self.target_before || identity(&staged)? != self.staged_before {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        self.check_volume_support()
    }

    fn check_volume_support(&self) -> io::Result<()> {
        if !volume_supports_swap(&self.target_parent)?
            || !volume_supports_swap(&self.staged_parent)?
            || identity(&self.target_parent)?.device != identity(&self.staged_parent)?.device
        {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }
        Ok(())
    }

    fn exchange(&self) -> io::Result<()> {
        let result = unsafe {
            renameatx_np(
                self.target_parent.as_raw_fd(),
                self.target_name.as_ptr(),
                self.staged_parent.as_raw_fd(),
                self.staged_name.as_ptr(),
                RENAME_SWAP,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// A fresh reading of the Homebrew ownership evidence for this installation
/// (`update_channel::homebrew_evidence`). Positive or unreadable evidence
/// always wins over any AUM write: only `Fact::No` lets a mutation continue.
pub type HomebrewProbe = std::sync::Arc<dyn Fn() -> Fact + Send + Sync>;

fn homebrew_allows_aum_write(probe: &HomebrewProbe) -> Result<(), String> {
    match probe() {
        Fact::No => Ok(()),
        Fact::Yes => Err("Homebrew owns this installation".into()),
        Fact::Unknown => Err("Homebrew ownership cannot be ruled out".into()),
    }
}

/// Where Homebrew evidence is read from: the Caskroom folders and the
/// settings folder that holds the install marker.
pub(crate) struct HomebrewEnvironment {
    pub roots: Vec<PathBuf>,
    pub marker_dir: Option<PathBuf>,
}

/// The production environment: the default Caskroom roots and the real
/// settings folder.
pub(crate) fn production_homebrew_environment() -> HomebrewEnvironment {
    HomebrewEnvironment {
        roots: crate::update_channel::default_caskroom_roots(),
        marker_dir: crate::settings::settings_directory(),
    }
}

/// A probe over `environment`, read afresh on every call. Without a settings
/// folder the marker cannot be read, which counts as unreadable (`Unknown`
/// unless a Caskroom shows Homebrew), never as "absent".
pub(crate) fn homebrew_probe_for(environment: HomebrewEnvironment) -> HomebrewProbe {
    std::sync::Arc::new(move || {
        let marker = match environment.marker_dir.as_deref() {
            Some(dir) => crate::update_channel::read_install_marker(Some(dir)),
            None => crate::update_channel::InstallMarker::Unreadable,
        };
        crate::update_channel::homebrew_evidence(&environment.roots, &marker)
    })
}

/// What every production constructor installs. There is no way to build the
/// forward authorizer or the channel operations without a probe. Test builds
/// read a per-thread environment (never the developer's machine).
fn default_homebrew_probe() -> HomebrewProbe {
    #[cfg(test)]
    {
        homebrew_probe_for(test_support::homebrew_environment())
    }
    #[cfg(not(test))]
    {
        homebrew_probe_for(production_homebrew_environment())
    }
}

/// Binds the shared Engine authorization port to a fresh settings consent read
/// and Security.framework identity validation at the exact filesystem boundary.
pub struct MacBoundaryAuthorizer {
    read_consent: Box<dyn Fn() -> Result<MacUpdateManagementConsent, String> + Send + Sync>,
    release_authorizer: Box<dyn Authorizer>,
    expected_identity: MacInstallIdentity,
    /// Resolves the fresh identity for a consent record. Production always
    /// uses `MacOps::fresh_consented_identity` (Security.framework self
    /// identity); only tests replace it, because a Developer ID signed test
    /// process cannot exist in CI.
    identity_source: fn(&MacUpdateManagementConsent) -> Result<MacInstallIdentity, String>,
    /// Forward authority: Homebrew evidence is read again at every boundary
    /// and wins over consent. Always present (see [`default_homebrew_probe`]).
    homebrew: HomebrewProbe,
}

impl MacBoundaryAuthorizer {
    /// Replaces the probe. Production code never calls this: the constructor
    /// already reads the real evidence.
    #[cfg(test)]
    pub fn with_homebrew_probe(mut self, probe: HomebrewProbe) -> Self {
        self.homebrew = probe;
        self
    }

    pub fn new(
        read_consent: Box<dyn Fn() -> Result<MacUpdateManagementConsent, String> + Send + Sync>,
        release_authorizer: Box<dyn Authorizer>,
        expected_identity: MacInstallIdentity,
    ) -> Self {
        Self {
            read_consent,
            release_authorizer,
            expected_identity,
            identity_source: MacOps::fresh_consented_identity,
            homebrew: default_homebrew_probe(),
        }
    }

    pub fn recheck(&mut self) -> Result<(), String> {
        homebrew_allows_aum_write(&self.homebrew)?;
        let consent = (self.read_consent)()?;
        let current = (self.identity_source)(&consent)?;
        if current != self.expected_identity {
            return Err("fresh macOS identity differs from the staged target".into());
        }
        self.release_authorizer.recheck()
    }
}

impl Authorizer for MacBoundaryAuthorizer {
    fn recheck(&mut self) -> Result<(), String> {
        MacBoundaryAuthorizer::recheck(self)
    }
}

/// Helper authorization placeholder for crash recovery. Recovery authority is
/// reconstructed independently from the transaction ledger and running helper
/// identity; it must never be reused for a forward install.
struct RecoveryOnlyAuthorizer;

impl Authorizer for RecoveryOnlyAuthorizer {
    fn recheck(&mut self) -> Result<(), String> {
        Err("forward update authorization is unavailable during recovery".into())
    }
}

struct StartupRecoveryAuthorizer {
    runtime: MacUpdateRuntime,
    tx_id: TxId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartupRecoveryAction {
    Proceed,
    KeepStaged,
    CleanupTerminal,
    ReportHealth,
    Handoff,
    Block,
}

fn startup_recovery_action(
    journal: Option<&Journal>,
    running_version: &str,
) -> StartupRecoveryAction {
    let Some(journal) = journal else {
        return StartupRecoveryAction::Proceed;
    };
    if journal.phase.is_terminal() {
        StartupRecoveryAction::CleanupTerminal
    } else if matches!(
        journal.phase,
        JournalPhase::Downloading | JournalPhase::Verified
    ) {
        // The application may start, but the unfinished journal continues to
        // block offers/new transactions. In particular, Verified belongs to
        // Assisted Update and cancellation must preserve its staged evidence.
        StartupRecoveryAction::KeepStaged
    } else if journal.phase == JournalPhase::Installed && journal.to_version == running_version {
        StartupRecoveryAction::ReportHealth
    } else if matches!(
        journal.phase,
        JournalPhase::Prepared
            | JournalPhase::WaitingForExit
            | JournalPhase::Installing
            | JournalPhase::Installed
            | JournalPhase::RollingBack
    ) {
        StartupRecoveryAction::Handoff
    } else {
        StartupRecoveryAction::Block
    }
}

impl Authorizer for StartupRecoveryAuthorizer {
    fn recheck(&mut self) -> Result<(), String> {
        let _gate = self
            .runtime
            .lock_gate(Duration::from_secs(3))
            .map_err(|error| format!("startup recovery gate unavailable: {error:?}"))?;
        let journal = self
            .runtime
            .read_journal()
            .map_err(|error| format!("startup recovery journal unavailable: {error:?}"))?
            .ok_or_else(|| "startup recovery journal disappeared".to_string())?;
        if journal.tx_id != self.tx_id
            || !matches!(
                journal.phase,
                JournalPhase::Prepared
                    | JournalPhase::WaitingForExit
                    | JournalPhase::Installing
                    | JournalPhase::Installed
                    | JournalPhase::RollingBack
            )
        {
            return Err("startup recovery transaction changed".into());
        }
        Ok(())
    }
}

/// Runs before normal updater/UI startup. An unfinished transaction is handed
/// to the verified helper and this app exits; malformed or ambiguous state
/// blocks startup automation. The shared `update.lock` is the only gate.
pub fn macos_startup_recovery_gate(update_dir: &Path, running_version: &str) -> bool {
    use crate::macos_update_handoff::{AppHandoff, AppProcess, HelperPin, ProcessSpawner};

    match std::fs::symlink_metadata(update_dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return true,
        Err(_) => return false,
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => return false,
        Ok(_) => {}
    }
    let Ok(runtime) = MacUpdateRuntime::open(update_dir) else {
        return false;
    };
    let journal = {
        let Ok(_gate) = runtime.lock_gate(Duration::from_secs(3)) else {
            return false;
        };
        match runtime.read_journal() {
            Ok(journal) => journal,
            Err(_) => return false,
        }
    };
    match startup_recovery_action(journal.as_ref(), running_version) {
        StartupRecoveryAction::Proceed
        | StartupRecoveryAction::KeepStaged
        | StartupRecoveryAction::ReportHealth => return true,
        StartupRecoveryAction::Block => return false,
        StartupRecoveryAction::CleanupTerminal | StartupRecoveryAction::Handoff => {}
    }
    let Some(journal) = journal else { return true };
    if journal.phase.is_terminal() {
        let Ok(_gate) = runtime.lock_gate(Duration::from_secs(3)) else {
            return false;
        };
        if !runtime
            .read_journal()
            .ok()
            .flatten()
            .is_some_and(|current| current == journal)
        {
            return false;
        }
        let bundle = std::env::current_exe()
            .ok()
            .and_then(|path| std::fs::canonicalize(path).ok())
            .and_then(|path| crate::update_channel::macos_bundle_root(&path));
        let transaction_dir = bundle.and_then(|bundle| {
            bundle
                .parent()
                .map(|parent| parent.join(format!(".aum-{}", journal.tx_id.as_str())))
        });
        if let Some(transaction_dir) = transaction_dir {
            match std::fs::symlink_metadata(&transaction_dir) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
                    let Ok(ops) = MacChannelOps::for_recovery_scoped(&journal, &transaction_dir)
                    else {
                        return false;
                    };
                    if !matches!(
                        ops.cleanup_finished(&journal),
                        Ok(CleanupOutcome::Removed | CleanupOutcome::NotPresent)
                    ) {
                        return false;
                    }
                }
                _ => return false,
            }
        } else {
            return false;
        }
        return true;
    }
    if !matches!(
        journal.phase,
        JournalPhase::Prepared
            | JournalPhase::WaitingForExit
            | JournalPhase::Installing
            | JournalPhase::Installed
            | JournalPhase::RollingBack
    ) {
        return false;
    }

    let Ok(executable) = std::env::current_exe().and_then(std::fs::canonicalize) else {
        return false;
    };
    let Ok(app) = AppProcess::of(std::process::id() as i32) else {
        return false;
    };
    let Ok(pin) = HelperPin::capture(&executable) else {
        return false;
    };
    let spawner = ProcessSpawner::new(pin);
    let mut authorization = StartupRecoveryAuthorizer {
        runtime: match MacUpdateRuntime::open(update_dir) {
            Ok(runtime) => runtime,
            Err(_) => return false,
        },
        tx_id: journal.tx_id.clone(),
    };
    let mut handoff = AppHandoff {
        area: &runtime,
        spawner: &spawner,
        auth: &mut authorization,
        ready_wait: crate::macos_update_handoff::HELPER_READY_WAIT,
    };
    let _ = handoff.launch_and_await_ready(&journal.tx_id, &app);
    false
}

/// Production entry for the macOS helper process. All transaction inputs are
/// reconstructed from the private journal, staged signed documents, consent,
/// and recovery ledger; the command line carries only the protocol and TxId.
pub fn run_macos_helper(args: &[String]) -> i32 {
    use crate::macos_update_handoff::{MacHost, parse_helper_args};
    use crate::shared_update_engine::{Engine, Faults, Host, Outcome};

    const EXIT_HEALTHY: i32 = 0;
    const EXIT_BAD_ARGS: i32 = 2;
    const EXIT_NOT_PREPARED: i32 = 3;
    const EXIT_ROLLED_BACK: i32 = 10;
    const EXIT_FAILED: i32 = 11;
    const EXIT_BROKEN: i32 = 12;
    const EXIT_OTHER: i32 = 13;

    let Ok(tx_id) = parse_helper_args(args) else {
        return EXIT_BAD_ARGS;
    };
    let Some(update_dir) =
        crate::settings::settings_directory().map(|directory| directory.join("update"))
    else {
        return EXIT_NOT_PREPARED;
    };
    let Ok(runtime) = MacUpdateRuntime::open(&update_dir) else {
        return EXIT_NOT_PREPARED;
    };
    let prepare_gate = match runtime.lock_gate(Duration::from_secs(3)) {
        Ok(gate) => gate,
        Err(_) => return EXIT_OTHER,
    };
    let journal = match runtime.read_journal() {
        Ok(Some(journal)) if journal.tx_id == tx_id => journal,
        _ => return EXIT_NOT_PREPARED,
    };
    if !matches!(journal.channel, Channel::MacDmgIntel | Channel::MacDmgArm64) {
        return EXIT_NOT_PREPARED;
    }
    let Some(running_executable) = std::env::current_exe()
        .ok()
        .and_then(|path| std::fs::canonicalize(path).ok())
    else {
        return EXIT_NOT_PREPARED;
    };
    let Some(bundle) = crate::update_channel::macos_bundle_root(&running_executable) else {
        return EXIT_NOT_PREPARED;
    };
    let transaction_dir = bundle
        .parent()
        .map(|parent| parent.join(format!(".aum-{}", tx_id.as_str())));
    let Some(transaction_dir) = transaction_dir else {
        return EXIT_NOT_PREPARED;
    };

    let (ops, mut authorization, staged) = match journal.phase {
        JournalPhase::WaitingForExit => {
            let Ok(metadata) = MacDmgStaging::reauthorize_staged(&update_dir, &journal) else {
                return EXIT_NOT_PREPARED;
            };
            let Ok((identity, ops_authorization)) =
                make_forward_authorizer(&update_dir, &journal, &metadata)
            else {
                return EXIT_NOT_PREPARED;
            };
            let Ok((engine_identity, engine_authorization)) =
                make_forward_authorizer(&update_dir, &journal, &metadata)
            else {
                return EXIT_NOT_PREPARED;
            };
            if engine_identity != identity {
                return EXIT_NOT_PREPARED;
            }
            // The app staged the signed bundle and its recovery ledger before
            // entering WaitingForExit. Rebuild the forward adapter around
            // those exact artifacts; staging the DMG again would overwrite
            // transaction-owned evidence after the handoff.
            let ops = match MacChannelOps::for_forward_handoff(
                &journal,
                &transaction_dir,
                metadata,
                identity.clone(),
                ops_authorization,
            ) {
                Ok(ops) => ops,
                Err(_) => return EXIT_NOT_PREPARED,
            };
            // Both the Engine and the channel adapter reauthorize independently
            // at their existing forward boundaries.
            (
                ops,
                Box::new(engine_authorization) as Box<dyn Authorizer>,
                Fact::Yes,
            )
        }
        JournalPhase::Prepared
        | JournalPhase::Installing
        | JournalPhase::Installed
        | JournalPhase::RollingBack => {
            let Ok(ops) = MacChannelOps::for_recovery_scoped(&journal, &transaction_dir) else {
                return EXIT_BROKEN;
            };
            (
                ops,
                Box::new(RecoveryOnlyAuthorizer) as Box<dyn Authorizer>,
                Fact::Unknown,
            )
        }
        _ => return EXIT_NOT_PREPARED,
    };

    let host = match MacHost::from_handoff(
        &runtime,
        &tx_id,
        bundle.clone(),
        Duration::from_secs(30),
        staged,
    ) {
        Ok(host) => host,
        Err(_) => return EXIT_OTHER,
    };
    drop(prepare_gate);
    let mut launcher = crate::macos_update_handoff::MacRelauncher::new(&runtime, tx_id, bundle);
    let mut faults = Faults::none();
    let mut engine = Engine {
        area: &runtime,
        ops: Box::new(ops),
        auth: authorization.as_mut(),
        host: &host,
        launcher: &mut launcher,
        faults: &mut faults,
    };
    let outcome = if journal.phase == JournalPhase::Prepared {
        let started = Instant::now();
        while host.aum_running() {
            if started.elapsed() >= Duration::from_secs(30) {
                return EXIT_OTHER;
            }
            host.sleep(Duration::from_millis(100));
        }
        engine.recover_on_start(false)
    } else {
        engine.run_helper()
    };
    #[cfg(feature = "macos-qa")]
    eprintln!("MACOS_UPDATE_QA_HELPER: {outcome:?}");
    match outcome {
        Ok(Outcome::Healthy) => EXIT_HEALTHY,
        Ok(Outcome::RolledBack) => EXIT_ROLLED_BACK,
        Ok(Outcome::Broken) => EXIT_BROKEN,
        Ok(Outcome::Failed(_)) => EXIT_FAILED,
        Ok(_) => EXIT_OTHER,
        Err(_) => EXIT_OTHER,
    }
}

/// Fresh Core re-authorization of the signed files and DMG retained in the
/// update staging directory. `MacBoundaryAuthorizer` calls this at each
/// forward boundary after separately checking per-install consent and
/// Security.framework bundle identity.
struct MacStagedPackageAuthorizer {
    update_dir: PathBuf,
    tx_id: TxId,
    expected: VerifiedDmgMetadata,
}

impl Authorizer for MacStagedPackageAuthorizer {
    fn recheck(&mut self) -> Result<(), String> {
        let runtime =
            MacUpdateRuntime::open(&self.update_dir).map_err(|error| error.to_string())?;
        let journal = runtime
            .read_journal()
            .map_err(|error| format!("cannot read update journal: {error:?}"))?
            .ok_or_else(|| "update journal is missing".to_string())?;
        if journal.tx_id != self.tx_id
            || !matches!(
                journal.phase,
                JournalPhase::Verified | JournalPhase::WaitingForExit | JournalPhase::Installing
            )
        {
            return Err("staged package no longer belongs to the active helper transaction".into());
        }
        let current = MacDmgStaging::reauthorize_staged(&self.update_dir, &journal)
            .map_err(|error| error.to_string())?;
        if current != self.expected {
            return Err("staged package metadata changed after handoff".into());
        }
        Ok(())
    }
}

fn read_management_consent() -> Result<MacUpdateManagementConsent, String> {
    let path =
        crate::settings::settings_path().ok_or_else(|| "settings path unavailable".to_string())?;
    let settings = crate::settings::load(&path).map_err(|error| error.to_string())?;
    settings
        .macos_update_management_consent
        .ok_or_else(|| "macOS update management consent is absent".to_string())
}

fn make_forward_authorizer(
    update_dir: &Path,
    journal: &Journal,
    metadata: &VerifiedDmgMetadata,
) -> io::Result<(MacInstallIdentity, MacBoundaryAuthorizer)> {
    let consent =
        read_management_consent().map_err(|_| io::Error::from(io::ErrorKind::PermissionDenied))?;
    let identity = MacOps::fresh_consented_identity(&consent)
        .map_err(|_| io::Error::from(io::ErrorKind::PermissionDenied))?;
    if metadata.tx_id != journal.tx_id
        || metadata.channel != journal.channel
        || metadata.version != journal.to_version
        || identity.bundle_id() != agent_usage_monitor_core::update::AUM_MACOS_BUNDLE_ID
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let read_consent: Box<dyn Fn() -> Result<MacUpdateManagementConsent, String> + Send + Sync> =
        Box::new(read_management_consent);
    let release_authorizer = Box::new(MacStagedPackageAuthorizer {
        update_dir: update_dir.to_path_buf(),
        tx_id: journal.tx_id.clone(),
        expected: metadata.clone(),
    });
    Ok((
        identity.clone(),
        MacBoundaryAuthorizer::new(read_consent, release_authorizer, identity),
    ))
}

struct CfOwned(*const c_void);

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

/// What one transaction-directory cleanup attempt did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupOutcome {
    /// Every owned entry and the directory itself were removed.
    Removed,
    /// There was nothing to clean (already gone).
    NotPresent,
    /// The journal is not terminal: the backup and staged bundle may still be
    /// needed by recovery, so nothing was touched.
    KeptNonTerminal,
    /// Owned entries were removed; something not owned by this transaction
    /// (or still in use) was left in place, and so was the directory.
    Kept,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CleanupScope {
    /// Terminal transaction: staging, backup and recovery artifacts go.
    Finished,
    /// Interrupted staging, no recovery state yet: the backup, its digest and
    /// the swap state are never removed.
    FailedStaging,
}

const MOUNT_DIR: &str = "mount";
const DMG_COPY: &str = "verified.dmg";
const STAGED_BUNDLE: &str = "Agent Usage Monitor.app";
/// Per-transaction record of every object this transaction created, with the
/// device/inode identity captured at creation time (M4).
const LEDGER_FILE: &str = "artifacts.ledger";
const MAX_LEDGER_BYTES: u64 = 4 << 20;
const MAX_TREE_NODES: usize = 200_000;

fn cleanup_deferred(tx_id: &TxId, reason: &'static str) {
    eprintln!(
        "MAC_UPDATE_RECOVERY cleanup_deferred tx_id={} reason={reason}",
        tx_id.as_str()
    );
    #[cfg(test)]
    test_support::record_cleanup_diagnostic(reason);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
enum NodeKind {
    File,
    Dir,
    Link,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FileIdentity {
    device: u64,
    inode: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TreeNode {
    /// Path relative to the variant root, `/`-separated.
    path: String,
    kind: NodeKind,
    id: FileIdentity,
}

/// One recorded state of a named object: the identity of its root and, for a
/// directory, the identity of every object inside it at that moment. A name
/// can have several variants because a bundle swap exchanges the objects
/// behind two names wholesale (the nested identities travel with them).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Variant {
    kind: NodeKind,
    root: FileIdentity,
    tree: Vec<TreeNode>,
    /// A restore destination whose root was created and ledgered before ditto
    /// began. While set, descendants are confined to this pinned root and may
    /// be cleared after an interrupted copy; the root itself remains stable.
    #[serde(default)]
    root_owned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct LedgerEntry {
    name: String,
    variants: Vec<Variant>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Ledger {
    tx_id: String,
    /// Identity of the transaction directory the ledger belongs to.
    directory: FileIdentity,
    entries: Vec<LedgerEntry>,
}

fn node_kind(metadata: &std::fs::Metadata) -> io::Result<NodeKind> {
    let kind = metadata.file_type();
    if kind.is_symlink() {
        Ok(NodeKind::Link)
    } else if kind.is_dir() {
        Ok(NodeKind::Dir)
    } else if kind.is_file() {
        Ok(NodeKind::File)
    } else {
        Err(io::Error::from(io::ErrorKind::InvalidData))
    }
}

fn metadata_identity(metadata: &std::fs::Metadata) -> FileIdentity {
    FileIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
    }
}

fn snapshot_tree(base: &Path, relative: &str, nodes: &mut Vec<TreeNode>) -> io::Result<()> {
    let directory = if relative.is_empty() {
        base.to_path_buf()
    } else {
        base.join(relative)
    };
    for entry in std::fs::read_dir(&directory)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        let child = if relative.is_empty() {
            name
        } else {
            format!("{relative}/{name}")
        };
        let metadata = std::fs::symlink_metadata(base.join(&child))?;
        let kind = node_kind(&metadata)?;
        if nodes.len() >= MAX_TREE_NODES {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        nodes.push(TreeNode {
            path: child.clone(),
            kind,
            id: metadata_identity(&metadata),
        });
        if kind == NodeKind::Dir {
            snapshot_tree(base, &child, nodes)?;
        }
    }
    Ok(())
}

/// Records what is at `path` right now (never following a link).
fn snapshot_variant(path: &Path) -> io::Result<Variant> {
    let metadata = std::fs::symlink_metadata(path)?;
    let kind = node_kind(&metadata)?;
    let mut tree = Vec::new();
    if kind == NodeKind::Dir {
        snapshot_tree(path, "", &mut tree)?;
        tree.sort_by(|a, b| a.path.cmp(&b.path));
    }
    Ok(Variant {
        kind,
        root: metadata_identity(&metadata),
        tree,
        root_owned: false,
    })
}

fn ledger_register_root_marker(
    tx: &File,
    tx_id: &TxId,
    name: &str,
    directory: &File,
) -> io::Result<()> {
    if !directory.metadata()?.is_dir() {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    ledger_add(
        tx,
        tx_id,
        name,
        Variant {
            kind: NodeKind::Dir,
            root: identity(directory)?,
            tree: Vec::new(),
            root_owned: true,
        },
    )
}

fn ledger_read(tx: &File) -> io::Result<Option<Ledger>> {
    let Some(bytes) = read_file_at(tx, LEDGER_FILE, MAX_LEDGER_BYTES)? else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
}

/// Reads the cleanup ledger only when its transaction binding and the identity
/// of the directory held by `tx` both match the caller's authority. Call this
/// before every mutation whose authority comes from the ledger.
fn ledger_read_bound(tx: &File, tx_id: &TxId) -> io::Result<Option<Ledger>> {
    let directory = identity(tx)?;
    let Some(ledger) = ledger_read(tx)? else {
        return Ok(None);
    };
    if ledger.tx_id != tx_id.as_str() || ledger.directory != directory {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(Some(ledger))
}

/// Adds (or refreshes) a recorded variant of `name` in this transaction's
/// ledger. The ledger is bound to the transaction id and to the identity of
/// the transaction directory; a mismatch refuses to record anything.
fn ledger_add(tx: &File, tx_id: &TxId, name: &str, variant: Variant) -> io::Result<()> {
    let directory = identity(tx)?;
    let mut ledger = ledger_read_bound(tx, tx_id)?.unwrap_or_else(|| Ledger {
        tx_id: tx_id.as_str().to_string(),
        directory,
        entries: Vec::new(),
    });
    let position = match ledger.entries.iter().position(|entry| entry.name == name) {
        Some(position) => position,
        None => {
            ledger.entries.push(LedgerEntry {
                name: name.to_string(),
                variants: Vec::new(),
            });
            ledger.entries.len() - 1
        }
    };
    let variants = &mut ledger.entries[position].variants;
    match variants.iter_mut().find(|known| known.root == variant.root) {
        Some(known) => *known = variant,
        None => variants.push(variant),
    }
    let bytes =
        serde_json::to_vec(&ledger).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    write_file_at(tx, LEDGER_FILE, &bytes).map_err(io::Error::other)
}

/// Records the object currently named `name` inside the transaction directory.
fn ledger_register(tx: &File, tx_id: &TxId, tx_path: &Path, name: &str) -> io::Result<()> {
    let variant = snapshot_variant(&tx_path.join(name))?;
    ledger_add(tx, tx_id, name, variant)
}

/// Whether `name` may be removed at all in this scope. The ledger decides
/// *which object* may go; this decides *which phase* may remove it.
fn is_owned_entry(name: &str, backup_bundle: Option<&str>, scope: CleanupScope) -> bool {
    let staging = matches!(name, DMG_COPY | STAGED_BUNDLE | MOUNT_DIR);
    let finished = matches!(
        name,
        BACKUP_DIGEST_FILE | SWAP_STATE_FILE | RESTORE_BUNDLE_NAME | RECOVERY_IDENTITY_FILE
    ) || backup_bundle == Some(name);
    staging || (scope == CleanupScope::Finished && finished)
}

/// Removes this transaction's recorded artifacts and nothing else. An object
/// is removed only when its current identity (and, inside a bundle, the
/// identity of each nested object) equals what the transaction recorded when
/// it created it. Anything else — a foreign file, a substituted same-named
/// object, an unknown nested file, a missing or mismatching ledger — is left
/// untouched and reported as `Kept`.
fn cleanup_transaction_dir(
    target_parent: &Path,
    tx_id: &TxId,
    backup_bundle: Option<&str>,
    scope: CleanupScope,
) -> io::Result<CleanupOutcome> {
    let parent = open_private_root(target_parent)?;
    let parent_device = identity(&parent)?.device;
    let name = format!(".aum-{}", tx_id.as_str());
    let c_tx = c_name(&name)?;
    let tx = match open_dir_at(parent.as_raw_fd(), &c_tx) {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(CleanupOutcome::NotPresent);
        }
        Err(error) => return Err(error),
    };
    let metadata = tx.metadata()?;
    let tx_identity = identity(&tx)?;
    if metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
        || tx_identity.device != parent_device
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let tx_path = target_parent.join(&name);
    if identity(&open_directory_no_follow(&tx_path)?)? != tx_identity {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    let mut names = Vec::new();
    let mut kept = false;
    for entry in std::fs::read_dir(&tx_path)? {
        match entry?.file_name().into_string() {
            Ok(entry) => names.push(entry),
            Err(_) => kept = true,
        }
    }
    // The ledger binds every removal to this transaction. Without a valid one
    // nothing can be proven to belong to it, so nothing is removed.
    let ledger = match ledger_read_bound(&tx, tx_id) {
        Ok(Some(ledger)) if ledger.tx_id == tx_id.as_str() && ledger.directory == tx_identity => {
            Some(ledger)
        }
        Ok(None) => None,
        Ok(Some(_)) | Err(_) => {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
    };
    let swept_temps = if let Some(ledger) = ledger.as_ref() {
        sweep_orphan_temps(&tx, ledger)?
    } else {
        std::collections::HashSet::new()
    };
    names.retain(|name| !swept_temps.contains(name));
    // The mount goes first: its ownership is proven through the DMG copy.
    names.sort_by_key(|entry| {
        if entry == MOUNT_DIR {
            0
        } else if entry.starts_with(".aum-quarantine-restore.app-") {
            1
        } else {
            2
        }
    });
    let mut first_error = None;
    for entry in names {
        if entry == LEDGER_FILE {
            continue;
        }
        let recorded = ledger
            .as_ref()
            .and_then(|ledger| ledger.entries.iter().find(|known| known.name == entry));
        let result = match recorded {
            Some(recorded)
                if is_owned_entry(&entry, backup_bundle, scope)
                    || (scope == CleanupScope::Finished
                        && recorded.variants.iter().any(|variant| {
                            variant.root_owned
                                && entry == root_quarantine_name(RESTORE_BUNDLE_NAME, variant.root)
                        })) =>
            {
                let quarantine_variant = if scope == CleanupScope::Finished {
                    recorded.variants.iter().find(|variant| {
                        variant.root_owned
                            && entry == root_quarantine_name(RESTORE_BUNDLE_NAME, variant.root)
                    })
                } else {
                    None
                };
                if let Some(variant) = quarantine_variant {
                    resume_root_quarantine(&tx, tx_id, &entry, variant.root)
                } else if entry == MOUNT_DIR {
                    let dmg = ledger
                        .as_ref()
                        .and_then(|ledger| ledger.entries.iter().find(|e| e.name == DMG_COPY));
                    remove_mount_dir(&tx, tx_id, &tx_path, tx_identity.device, recorded, dmg)
                } else {
                    remove_recorded_entry(&tx, tx_id, &entry, recorded)
                }
            }
            _ => Ok(false),
        };
        match result {
            Ok(true) => {}
            Ok(false) => kept = true,
            Err(error) => {
                kept = true;
                first_error.get_or_insert(error);
            }
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    if kept {
        return Ok(CleanupOutcome::Kept);
    }
    remove_ledger(&tx, tx_id, tx_identity)?;
    if identity(&open_directory_no_follow(&tx_path)?)? != tx_identity {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    if unsafe { libc::unlinkat(parent.as_raw_fd(), c_tx.as_ptr(), libc::AT_REMOVEDIR) } != 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ENOTEMPTY) => Ok(CleanupOutcome::Kept),
            Some(libc::ENOENT) => Ok(CleanupOutcome::NotPresent),
            _ => Err(error),
        };
    }
    Ok(CleanupOutcome::Removed)
}

fn is_exact_aum_temp_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(".aum-tmp-") else {
        return false;
    };
    let Some((pid, nonce)) = rest.split_once('-') else {
        return false;
    };
    if nonce.contains('-') {
        return false;
    }
    let (Ok(pid_number), Ok(nonce_number)) = (pid.parse::<u32>(), nonce.parse::<u128>()) else {
        return false;
    };
    pid_number > 0
        && nonce_number > 0
        && pid_number.to_string() == pid
        && nonce_number.to_string() == nonce
}

/// Sweeps only abandoned atomic-write temps. The transaction directory's
/// advisory lock is shared with `write_file_at`; its acquisition time is the
/// lock epoch, so no writer can have an eligible temp while this lock is held.
fn sweep_orphan_temps(tx: &File, ledger: &Ledger) -> io::Result<std::collections::HashSet<String>> {
    sweep_orphan_temps_owned_by(tx, ledger, unsafe { libc::geteuid() })
}

fn sweep_orphan_temps_owned_by(
    tx: &File,
    ledger: &Ledger,
    owner: libc::uid_t,
) -> io::Result<std::collections::HashSet<String>> {
    if identity(tx)? != ledger.directory {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let _lock = DirectoryWriteLock::acquire(tx)?;
    let lock_epoch = SystemTime::now();
    let mut removed = std::collections::HashSet::new();
    for name in read_directory_names(tx)? {
        if !is_exact_aum_temp_name(&name) {
            continue;
        }
        let c_name = c_name(&name)?;
        let fd = unsafe {
            libc::openat(
                tx.as_raw_fd(),
                c_name.as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            continue;
        }
        let file = unsafe { File::from_raw_fd(fd) };
        let metadata = file.metadata()?;
        if !is_private_file_owned_by(&metadata, owner)
            || metadata.dev() != ledger.directory.device
            || metadata
                .modified()
                .map_or(true, |modified| modified >= lock_epoch)
        {
            continue;
        }
        let expected = metadata_identity(&metadata);
        drop(file);
        if stat_at(tx.as_raw_fd(), &c_name)? != Some((NodeKind::File, expected)) {
            continue;
        }
        if unsafe { libc::unlinkat(tx.as_raw_fd(), c_name.as_ptr(), 0) } == 0 {
            removed.insert(name);
        }
    }
    if !removed.is_empty() {
        full_sync(tx)?;
    }
    Ok(removed)
}

/// The ledger is removed last, and only while it is still the user's own
/// single-link regular file inside this very directory.
fn remove_ledger(tx: &File, tx_id: &TxId, tx_identity: FileIdentity) -> io::Result<()> {
    let ledger =
        ledger_read_bound(tx, tx_id)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if ledger.directory != tx_identity {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    if identity(tx)? != tx_identity {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    let name = c_name(LEDGER_FILE)?;
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    let result = unsafe {
        libc::fstatat(
            tx.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result != 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::NotFound {
            Ok(())
        } else {
            Err(error)
        };
    }
    let stat = unsafe { stat.assume_init() };
    if stat.st_mode & libc::S_IFMT != libc::S_IFREG
        || stat.st_uid != unsafe { libc::geteuid() }
        || stat.st_nlink != 1
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    unlink_name(tx, LEDGER_FILE)
}

fn stat_at(directory: RawFd, name: &CString) -> io::Result<Option<(NodeKind, FileIdentity)>> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    let result = unsafe {
        libc::fstatat(
            directory,
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result != 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let stat = unsafe { stat.assume_init() };
    let kind = match stat.st_mode & libc::S_IFMT {
        libc::S_IFREG => NodeKind::File,
        libc::S_IFDIR => NodeKind::Dir,
        libc::S_IFLNK => NodeKind::Link,
        _ => return Ok(None),
    };
    Ok(Some((
        kind,
        FileIdentity {
            device: stat.st_dev as u64,
            inode: stat.st_ino,
        },
    )))
}

/// `Ok(true)` when the object is gone, `Ok(false)` when something that is not
/// exactly what the transaction recorded (or anything unrecorded inside it)
/// was deliberately left.
fn remove_recorded_entry(
    tx: &File,
    tx_id: &TxId,
    name: &str,
    recorded: &LedgerEntry,
) -> io::Result<bool> {
    let tx_identity = identity(tx)?;
    let ledger =
        ledger_read_bound(tx, tx_id)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let Some(current_entry) = ledger.entries.iter().find(|entry| entry.name == name) else {
        return Ok(false);
    };
    if current_entry != recorded {
        return Ok(false);
    }
    let c_entry = c_name(name)?;
    let on_disk = stat_at(tx.as_raw_fd(), &c_entry)?;
    // Choose the root-owned variant from the inode actually named on disk.
    // Ledger ordering is not evidence that a stale variant is authoritative.
    if let Some((NodeKind::Dir, actual)) = on_disk {
        if let Some(variant) = recorded.variants.iter().find(|variant| {
            variant.root_owned && variant.kind == NodeKind::Dir && variant.root == actual
        }) {
            let quarantine_name = root_quarantine_name(name, variant.root);
            if ledger_read_bound(tx, tx_id)?.is_some_and(|ledger| {
                ledger.entries.iter().any(|entry| {
                    entry.name == quarantine_name
                        && entry.variants.iter().any(|item| {
                            item.kind == NodeKind::Dir
                                && item.root == variant.root
                                && item.root_owned
                        })
                })
            }) {
                if !resume_root_quarantine(tx, tx_id, &quarantine_name, variant.root)? {
                    return Ok(false);
                }
                return remove_stale_root_variants(tx, tx_id, name, variant.root);
            }
        }
    } else if on_disk.is_none() {
        // After a crash between quarantine rename and resume, identify the
        // live object through the deterministic quarantined name itself.
        for variant in recorded
            .variants
            .iter()
            .filter(|variant| variant.root_owned && variant.kind == NodeKind::Dir)
        {
            let quarantine_name = root_quarantine_name(name, variant.root);
            let quarantine = c_name(&quarantine_name)?;
            if stat_at(tx.as_raw_fd(), &quarantine)? != Some((NodeKind::Dir, variant.root)) {
                continue;
            }
            let ledgered = ledger_read_bound(tx, tx_id)?.is_some_and(|ledger| {
                ledger.entries.iter().any(|entry| {
                    entry.name == quarantine_name
                        && entry.variants.iter().any(|item| {
                            item.kind == NodeKind::Dir
                                && item.root == variant.root
                                && item.root_owned
                        })
                })
            });
            if ledgered {
                if !resume_root_quarantine(tx, tx_id, &quarantine_name, variant.root)? {
                    return Ok(false);
                }
                return remove_stale_root_variants(tx, tx_id, name, variant.root);
            }
        }
    }
    let Some((kind, id)) = stat_at(tx.as_raw_fd(), &c_entry)? else {
        // A registered restore root missing at its recorded name is ambiguous
        // (it may have been renamed by a same-UID process). Keep the ledger and
        // transaction directory for review instead of claiming cleanup success.
        return Ok(!recorded.variants.iter().any(|variant| variant.root_owned));
    };
    let Some(variant) = recorded
        .variants
        .iter()
        .find(|variant| variant.kind == kind && variant.root == id)
    else {
        // Same name, different object: substituted. Never ours to delete.
        return Ok(false);
    };
    match kind {
        NodeKind::File | NodeKind::Link => {
            unlink_matching(tx.as_raw_fd(), &c_entry, kind, id)?;
            Ok(true)
        }
        NodeKind::Dir => {
            let directory = open_dir_at(tx.as_raw_fd(), &c_entry)?;
            if identity(&directory)? != id {
                return Ok(false);
            }
            if variant.root_owned {
                fence_orphan_copiers(&directory, id)?;
                // Refuse a bounded/ownership/immutable violation before the
                // same-parent rename changes even the root's transaction name.
                if !preflight_registered_root(&directory, id, id.device, 0, unsafe {
                    libc::geteuid()
                })? {
                    return Ok(false);
                }
                // Persist the quarantine authorization before moving the name.
                // Recovery can then distinguish a crash after rename from an
                // unknown transaction artifact and resume by inode.
                let quarantine_name = root_quarantine_name(name, id);
                let quarantine = c_name(&quarantine_name)?;
                ledger_add(tx, tx_id, &quarantine_name, variant.clone())?;
                // A crash may occur after the ledger write but before rename.
                // The original root is still present in that state; only move
                // it after revalidating its name and opened identity.
                if identity(tx)? != tx_identity {
                    return Ok(false);
                }
                match stat_at(tx.as_raw_fd(), &c_entry)? {
                    Some((NodeKind::Dir, current)) if current == id => {}
                    _ => return Ok(false),
                }
                #[cfg(test)]
                test_support::run_root_rename_hook();
                if unsafe {
                    renameatx_np(
                        tx.as_raw_fd(),
                        c_entry.as_ptr(),
                        tx.as_raw_fd(),
                        quarantine.as_ptr(),
                        RENAME_EXCL,
                    )
                } != 0
                {
                    return Err(io::Error::last_os_error());
                }
                tx.sync_all()?;
                #[cfg(test)]
                test_support::run_root_after_rename_hook();
                let quarantined = open_dir_at(tx.as_raw_fd(), &quarantine)?;
                if identity(tx)? != tx_identity || identity(&quarantined)? != id {
                    #[cfg(test)]
                    test_support::record_root_rename_mismatch();
                    // This is the exact rename race: the name changed after
                    // the identity check. Put the moved substitution back only
                    // if the original name is still vacant, and never delete it.
                    drop(quarantined);
                    let returned = unsafe {
                        renameatx_np(
                            tx.as_raw_fd(),
                            quarantine.as_ptr(),
                            tx.as_raw_fd(),
                            c_entry.as_ptr(),
                            RENAME_EXCL,
                        )
                    };
                    if returned == 0 {
                        ledger_remove_entry(tx, tx_id, &quarantine_name)?;
                        tx.sync_all()?;
                    }
                    return Ok(false);
                }
                drop(quarantined);
                if resume_root_quarantine(tx, tx_id, &quarantine_name, id)? {
                    return remove_stale_root_variants(tx, tx_id, name, id);
                }
                return Ok(false);
            }
            let known: std::collections::HashMap<&str, &TreeNode> = variant
                .tree
                .iter()
                .map(|node| (node.path.as_str(), node))
                .collect();
            if !recorded_children_are_safe(&directory, "", &known)? {
                return Ok(false);
            }
            let emptied = remove_recorded_children(&directory, "", &known)?;
            drop(directory);
            if !emptied {
                return Ok(false);
            }
            // Re-check the root still is the recorded object before removal.
            match stat_at(tx.as_raw_fd(), &c_entry)? {
                Some((NodeKind::Dir, current)) if current == id => {}
                None => return Ok(true),
                _ => return Ok(false),
            }
            if unsafe { libc::unlinkat(tx.as_raw_fd(), c_entry.as_ptr(), libc::AT_REMOVEDIR) } != 0
            {
                let error = io::Error::last_os_error();
                return match error.raw_os_error() {
                    Some(libc::ENOTEMPTY) => Ok(false),
                    Some(libc::ENOENT) => Ok(true),
                    _ => Err(error),
                };
            }
            Ok(true)
        }
    }
}

fn remove_stale_root_variants(
    tx: &File,
    tx_id: &TxId,
    name: &str,
    removed_root: FileIdentity,
) -> io::Result<bool> {
    let original = c_name(name)?;
    if stat_at(tx.as_raw_fd(), &original)?.is_some() {
        return Ok(false);
    }
    let mut present_roots = std::collections::HashSet::new();
    for candidate in read_directory_names(tx)? {
        let candidate = c_name(&candidate)?;
        if let Some((NodeKind::Dir, id)) = stat_at(tx.as_raw_fd(), &candidate)? {
            present_roots.insert(id);
        }
    }
    if present_roots.contains(&removed_root) {
        return Ok(false);
    }
    let mut ledger =
        ledger_read_bound(tx, tx_id)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if let Some(entry) = ledger.entries.iter_mut().find(|entry| entry.name == name) {
        entry
            .variants
            .retain(|variant| !variant.root_owned || present_roots.contains(&variant.root));
        let bytes =
            serde_json::to_vec(&ledger).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        write_file_at(tx, LEDGER_FILE, &bytes).map_err(io::Error::other)?;
    }
    Ok(true)
}

fn remove_backup_with_ledger(tx: &File, tx_id: &TxId, backup_name: &str) -> io::Result<bool> {
    let ledger =
        ledger_read_bound(tx, tx_id)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let Some(backup) = ledger
        .entries
        .iter()
        .find(|entry| entry.name == backup_name)
    else {
        return Ok(false);
    };
    if !remove_recorded_entry(tx, tx_id, backup_name, backup)? {
        return Ok(false);
    }
    let ledger =
        ledger_read_bound(tx, tx_id)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    match ledger
        .entries
        .iter()
        .find(|entry| entry.name == BACKUP_DIGEST_FILE)
    {
        Some(digest) => remove_recorded_entry(tx, tx_id, BACKUP_DIGEST_FILE, digest),
        None => Ok(stat_at(tx.as_raw_fd(), &c_name(BACKUP_DIGEST_FILE)?)?.is_none()),
    }
}

fn root_quarantine_name(name: &str, id: FileIdentity) -> String {
    format!(".aum-quarantine-{name}-{}-{}", id.device, id.inode)
}

fn unlink_matching_directory(parent: RawFd, name: &CString, id: FileIdentity) -> io::Result<()> {
    match stat_at(parent, name)? {
        Some((NodeKind::Dir, current)) if current == id => {}
        _ => return Err(io::Error::from(io::ErrorKind::Interrupted)),
    }
    if unsafe { libc::unlinkat(parent, name.as_ptr(), libc::AT_REMOVEDIR) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn ledger_remove_entry(tx: &File, tx_id: &TxId, name: &str) -> io::Result<()> {
    let mut ledger =
        ledger_read_bound(tx, tx_id)?.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
    let position = ledger
        .entries
        .iter()
        .position(|entry| entry.name == name)
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
    ledger.entries.remove(position);
    write_file_at(
        tx,
        LEDGER_FILE,
        &serde_json::to_vec(&ledger).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?,
    )
    .map_err(io::Error::other)
}

/// Resumes cleanup after a crash between same-parent quarantine and removal.
fn resume_root_quarantine(
    tx: &File,
    tx_id: &TxId,
    quarantine_name: &str,
    expected: FileIdentity,
) -> io::Result<bool> {
    let ledger =
        ledger_read_bound(tx, tx_id)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if !ledger.entries.iter().any(|entry| {
        entry.name == quarantine_name
            && entry.variants.iter().any(|variant| {
                variant.kind == NodeKind::Dir && variant.root_owned && variant.root == expected
            })
    }) {
        return Ok(false);
    }
    let quarantine = c_name(quarantine_name)?;
    match stat_at(tx.as_raw_fd(), &quarantine)? {
        None => {
            ledger_remove_entry(tx, tx_id, quarantine_name)?;
            return Ok(true);
        }
        Some((NodeKind::Dir, id)) if id == expected => {}
        _ => return Ok(false),
    }
    let pinned = open_dir_at(tx.as_raw_fd(), &quarantine)?;
    if identity(&pinned)? != expected || !clear_registered_root(&pinned, expected)? {
        return Ok(false);
    }
    drop(pinned);
    unlink_matching_directory(tx.as_raw_fd(), &quarantine, expected)?;
    tx.sync_all()?;
    ledger_remove_entry(tx, tx_id, quarantine_name)?;
    Ok(true)
}

/// Clears descendants only below a root that was created by this transaction
/// and durably registered before the external copier ran. Traversal is
/// descriptor-relative and never follows links; unknown special files,
/// cross-device entries, or a root substitution fail closed.
const MAX_REGISTERED_ROOT_DEPTH: usize = 64;

fn clear_registered_root(directory: &File, root: FileIdentity) -> io::Result<bool> {
    fence_orphan_copiers(directory, root).map_err(|error| {
        io::Error::new(error.kind(), format!("orphan copier fence failed: {error}"))
    })?;
    if !preflight_registered_root(directory, root, root.device, 0, unsafe { libc::geteuid() })? {
        return Ok(false);
    }
    clear_registered_root_inner(directory, root)
}

#[derive(Clone, Copy)]
enum CopySourceValidation {
    MountedDirectory,
    PrivateRoot,
}

fn open_copy_source(source: &Path, validation: CopySourceValidation) -> io::Result<File> {
    match validation {
        CopySourceValidation::MountedDirectory => open_directory_no_follow(source),
        CopySourceValidation::PrivateRoot => open_private_root(source),
    }
}

fn copy_bundle_to_registered_root(
    transaction: &File,
    tx_id: &TxId,
    destination_name: &str,
    source: &Path,
    source_validation: CopySourceValidation,
) -> io::Result<()> {
    let source_dir = open_copy_source(source, source_validation)?;
    let destination_dir = create_private_dir_exclusive_at(transaction, destination_name)?;
    let destination_id = identity(&destination_dir)?;
    #[cfg(test)]
    if test_support::take_copy_root_marker_crash(destination_name) {
        return Err(io::Error::other(
            "injected crash after destination mkdirat before root_owned marker",
        ));
    }
    ledger_register_root_marker(transaction, tx_id, destination_name, &destination_dir)?;
    let tx_path = fd_path(transaction)?;
    let tx_path = tx_path
        .to_str()
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    let destination_path = Path::new(tx_path).join(destination_name);
    copy_bundle_descriptor_bound(
        source,
        &source_dir,
        source_validation,
        &destination_path,
        &destination_dir,
        destination_id,
    )?;
    Ok(())
}

fn copy_bundle_descriptor_bound(
    source: &Path,
    source_dir: &File,
    source_validation: CopySourceValidation,
    destination_path: &Path,
    destination_dir: &File,
    expected_root: FileIdentity,
) -> io::Result<()> {
    let source_id = identity(source_dir)?;
    if identity(destination_dir)? != expected_root {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    run_ditto_into_directory(source, destination_path, destination_dir)?;
    if unsafe {
        libc::fcopyfile(
            source_dir.as_raw_fd(),
            destination_dir.as_raw_fd(),
            std::ptr::null_mut(),
            libc::COPYFILE_METADATA,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    if identity(destination_dir)? != expected_root
        || identity(&open_copy_source(source, source_validation)?)? != source_id
        || identity(&open_private_root(destination_path)?)? != expected_root
    {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    Ok(())
}

fn copy_private_bundle_into_registered_root(
    source: &Path,
    destination: &Path,
    expected_root: FileIdentity,
) -> io::Result<()> {
    let destination_dir = open_private_root(destination)?;
    if identity(&destination_dir)? != expected_root {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let source_dir = open_private_root(source)?;
    copy_bundle_descriptor_bound(
        source,
        &source_dir,
        CopySourceValidation::PrivateRoot,
        destination,
        &destination_dir,
        expected_root,
    )
}

fn preflight_registered_root(
    directory: &File,
    root: FileIdentity,
    device: u64,
    depth: usize,
    owner: libc::uid_t,
) -> io::Result<bool> {
    if depth > MAX_REGISTERED_ROOT_DEPTH
        || identity(directory)? != root
        || root.device != device
        || directory.metadata()?.uid() != owner
        || has_immutable_flags(directory.as_raw_fd())?
    {
        return Ok(false);
    }
    for name in read_directory_names(directory)? {
        let child = c_name(&name)?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        if unsafe {
            libc::fstatat(
                directory.as_raw_fd(),
                child.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let stat = unsafe { stat.assume_init() };
        if stat.st_dev as u64 != device
            || stat.st_uid != owner
            || stat.st_flags & (libc::UF_IMMUTABLE | libc::SF_IMMUTABLE) != 0
        {
            return Ok(false);
        }
        match stat.st_mode & libc::S_IFMT {
            libc::S_IFREG | libc::S_IFLNK => {}
            libc::S_IFDIR => {
                let nested = open_dir_at(directory.as_raw_fd(), &child)?;
                let child_id = FileIdentity {
                    device,
                    inode: stat.st_ino,
                };
                if !preflight_registered_root(&nested, child_id, device, depth + 1, owner)? {
                    return Ok(false);
                }
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

fn has_immutable_flags(fd: RawFd) -> io::Result<bool> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let stat = unsafe { stat.assume_init() };
    Ok(stat.st_flags & (libc::UF_IMMUTABLE | libc::SF_IMMUTABLE) != 0)
}

fn read_directory_names(directory: &File) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    let duplicate = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            c".".as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        )
    };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    let stream = unsafe { libc::fdopendir(duplicate) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        unsafe { libc::close(duplicate) };
        return Err(error);
    }
    let stream = DirStream(stream);
    loop {
        unsafe { *libc::__error() = 0 };
        let entry = unsafe { libc::readdir(stream.0) };
        if entry.is_null() {
            let error = unsafe { *libc::__error() };
            if error != 0 {
                return Err(io::Error::from_raw_os_error(error));
            }
            break;
        }
        let raw = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        if raw.to_bytes() != b"." && raw.to_bytes() != b".." {
            names.push(
                std::str::from_utf8(raw.to_bytes())
                    .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?
                    .to_owned(),
            );
        }
    }
    Ok(names)
}

fn clear_registered_root_inner(directory: &File, root: FileIdentity) -> io::Result<bool> {
    if identity(directory)? != root {
        return Ok(false);
    }
    let metadata = directory.metadata()?;
    if metadata.mode() & 0o700 != 0o700
        && unsafe {
            libc::fchmod(
                directory.as_raw_fd(),
                ((metadata.mode() & 0o7777) | 0o700) as libc::mode_t,
            )
        } != 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut names = Vec::new();
    let duplicate = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            c".".as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        )
    };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    let stream = unsafe { libc::fdopendir(duplicate) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        unsafe { libc::close(duplicate) };
        return Err(error);
    }
    let stream = DirStream(stream);
    loop {
        unsafe { *libc::__error() = 0 };
        let entry = unsafe { libc::readdir(stream.0) };
        if entry.is_null() {
            let error = unsafe { *libc::__error() };
            if error != 0 {
                return Err(io::Error::from_raw_os_error(error));
            }
            break;
        }
        let raw = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        if raw.to_bytes() != b"." && raw.to_bytes() != b".." {
            let Ok(name) = std::str::from_utf8(raw.to_bytes()) else {
                return Ok(false);
            };
            names.push(name.to_owned());
        }
    }
    drop(stream);
    for name in names {
        let child = c_name(&name)?;
        let Some((kind, child_id)) = stat_at(directory.as_raw_fd(), &child)? else {
            return Ok(false);
        };
        if child_id.device != root.device {
            return Ok(false);
        }
        match kind {
            NodeKind::File | NodeKind::Link => {
                unlink_matching(directory.as_raw_fd(), &child, kind, child_id)?;
            }
            NodeKind::Dir => {
                let nested = open_dir_at(directory.as_raw_fd(), &child)?;
                if identity(&nested)? != child_id
                    || !clear_registered_root_inner(&nested, child_id)?
                {
                    return Ok(false);
                }
                drop(nested);
                match stat_at(directory.as_raw_fd(), &child)? {
                    Some((NodeKind::Dir, current)) if current == child_id => {}
                    _ => return Ok(false),
                }
                if unsafe {
                    libc::unlinkat(directory.as_raw_fd(), child.as_ptr(), libc::AT_REMOVEDIR)
                } != 0
                {
                    return Err(io::Error::last_os_error());
                }
            }
        }
    }
    directory.sync_all()?;
    Ok(identity(directory)? == root)
}

/// Unlinks `name` only if it still has the recorded kind and identity.
fn unlink_matching(
    directory: RawFd,
    name: &CString,
    kind: NodeKind,
    id: FileIdentity,
) -> io::Result<()> {
    match stat_at(directory, name)? {
        Some((current_kind, current)) if current_kind == kind && current == id => {}
        None => return Ok(()),
        _ => return Err(io::Error::from(io::ErrorKind::Interrupted)),
    }
    if unsafe { libc::unlinkat(directory, name.as_ptr(), 0) } != 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::NotFound {
            return Err(error);
        }
    }
    Ok(())
}

/// Removes, below `directory`, exactly the children whose path and identity
/// were recorded. Returns `false` when anything unrecorded or substituted was
/// left (so the parent directory is left too).
fn remove_recorded_children(
    directory: &File,
    relative: &str,
    known: &std::collections::HashMap<&str, &TreeNode>,
) -> io::Result<bool> {
    let mut names = Vec::new();
    let duplicate = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            c".".as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        )
    };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: dup returned a new owned descriptor.
    let stream = unsafe { libc::fdopendir(duplicate) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        unsafe { libc::close(duplicate) };
        return Err(error);
    }
    let stream = DirStream(stream);
    loop {
        unsafe { *libc::__error() = 0 };
        let entry = unsafe { libc::readdir(stream.0) };
        if entry.is_null() {
            if unsafe { *libc::__error() } != 0 {
                return Err(io::Error::last_os_error());
            }
            break;
        }
        let raw = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        let bytes = raw.to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        names.push(String::from_utf8(bytes.to_vec()).ok());
    }
    drop(stream);
    let mut complete = true;
    for name in names {
        let Some(name) = name else {
            complete = false;
            continue;
        };
        let path = if relative.is_empty() {
            name.clone()
        } else {
            format!("{relative}/{name}")
        };
        let c_child = c_name(&name)?;
        let Some(node) = known.get(path.as_str()) else {
            complete = false;
            continue;
        };
        let Some((kind, id)) = stat_at(directory.as_raw_fd(), &c_child)? else {
            continue;
        };
        if kind != node.kind || id != node.id {
            complete = false;
            continue;
        }
        match kind {
            NodeKind::File | NodeKind::Link => {
                unlink_matching(directory.as_raw_fd(), &c_child, kind, id)?
            }
            NodeKind::Dir => {
                let child = open_dir_at(directory.as_raw_fd(), &c_child)?;
                if identity(&child)? != id {
                    complete = false;
                    continue;
                }
                let emptied = remove_recorded_children(&child, &path, known)?;
                drop(child);
                if !emptied {
                    complete = false;
                    continue;
                }
                match stat_at(directory.as_raw_fd(), &c_child)? {
                    Some((NodeKind::Dir, current)) if current == id => {}
                    None => continue,
                    _ => {
                        complete = false;
                        continue;
                    }
                }
                if unsafe {
                    libc::unlinkat(directory.as_raw_fd(), c_child.as_ptr(), libc::AT_REMOVEDIR)
                } != 0
                {
                    let error = io::Error::last_os_error();
                    match error.raw_os_error() {
                        Some(libc::ENOTEMPTY) => complete = false,
                        Some(libc::ENOENT) => {}
                        _ => return Err(error),
                    }
                }
            }
        }
    }
    Ok(complete)
}

/// Preflights a recorded directory tree before deleting any child. This keeps
/// a backup intact when an unknown or substituted object is already present;
/// deletion still revalidates every component to remain safe against races.
fn recorded_children_are_safe(
    directory: &File,
    relative: &str,
    known: &std::collections::HashMap<&str, &TreeNode>,
) -> io::Result<bool> {
    let duplicate = unsafe { libc::dup(directory.as_raw_fd()) };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    let stream = unsafe { libc::fdopendir(duplicate) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        unsafe { libc::close(duplicate) };
        return Err(error);
    }
    let stream = DirStream(stream);
    let mut names = Vec::new();
    loop {
        unsafe { *libc::__error() = 0 };
        let entry = unsafe { libc::readdir(stream.0) };
        if entry.is_null() {
            let error = unsafe { *libc::__error() };
            if error != 0 {
                return Err(io::Error::from_raw_os_error(error));
            }
            break;
        }
        let raw = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        if raw.to_bytes() != b"." && raw.to_bytes() != b".." {
            let Ok(name) = std::str::from_utf8(raw.to_bytes()) else {
                return Ok(false);
            };
            names.push(name.to_owned());
        }
    }
    drop(stream);
    for name in names {
        let path = if relative.is_empty() {
            name.clone()
        } else {
            format!("{relative}/{name}")
        };
        let Some(node) = known.get(path.as_str()) else {
            return Ok(false);
        };
        let Some((kind, id)) = stat_at(directory.as_raw_fd(), &c_name(&name)?)? else {
            continue;
        };
        if kind != node.kind || id != node.id {
            return Ok(false);
        }
        if kind == NodeKind::Dir {
            let child = open_dir_at(directory.as_raw_fd(), &c_name(&name)?)?;
            if identity(&child)? != id || !recorded_children_are_safe(&child, &path, known)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// What was observed about one mounted image of this transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MountBinding {
    /// Device node the kernel reports as the mount source (`/dev/diskNsM`).
    device_node: Vec<u8>,
    /// Device and root inode of the mounted volume at the mountpoint.
    volume: FileIdentity,
}

/// Proves that `mountpoint` is, right now, the mounted root of THIS
/// transaction's own private DMG copy: the file at `dmg` still has the
/// recorded identity, the kernel names `mountpoint` as the mount location,
/// `hdiutil info` attributes that very device node and mountpoint to the
/// image file `dmg`, the mount is on another device than the transaction
/// directory, and (when given) it is the same mount that was observed before.
/// Any doubt is an error: the caller must then not detach.
fn prove_mount(
    dmg: &Path,
    dmg_identity: FileIdentity,
    mountpoint: &Path,
    tx_device: u64,
    expected: Option<&MountBinding>,
) -> io::Result<MountBinding> {
    let image = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(dmg)?;
    if identity(&image)? != dmg_identity || !is_private_file(&image.metadata()?) {
        return Err(denied("mount proof: DMG copy identity or privacy changed"));
    }
    let mounted = open_directory_no_follow(mountpoint)?;
    let volume = identity(&mounted)?;
    if volume.device == tx_device {
        return Err(denied("mount proof: mountpoint is not a separate volume"));
    }
    let (from, on) = mount_names(&mounted)?;
    if on != mountpoint.as_os_str().as_bytes() {
        return Err(denied(
            "mount proof: kernel mount name differs from the mountpoint",
        ));
    }
    let info = run_capture(std::process::Command::new("/usr/bin/hdiutil").arg("info"))?;
    let info = String::from_utf8_lossy(&info);
    let from_text = String::from_utf8_lossy(&from);
    let on_text = mountpoint.to_string_lossy();
    if !image_mounts(&info, dmg)
        .iter()
        .any(|(device, point)| *device == from_text && *point == on_text)
    {
        return Err(denied(
            "mount proof: hdiutil info does not attribute this mount to the DMG copy",
        ));
    }
    // The image file must not have been swapped while we asked.
    if identity(&image)? != dmg_identity
        || identity(&open_directory_no_follow(mountpoint)?)? != volume
    {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    let binding = MountBinding {
        device_node: from,
        volume,
    };
    if expected.is_some_and(|expected| *expected != binding) {
        return Err(denied(
            "mount proof: mount differs from the one observed before",
        ));
    }
    Ok(binding)
}

/// `Ok(true)` when the mount directory is gone, `Ok(false)` when it was
/// deliberately left (not provably ours, or not the recorded directory).
fn remove_mount_dir(
    tx: &File,
    tx_id: &TxId,
    tx_path: &Path,
    tx_device: u64,
    recorded: &LedgerEntry,
    dmg: Option<&LedgerEntry>,
) -> io::Result<bool> {
    let ledger =
        ledger_read_bound(tx, tx_id)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if !ledger
        .entries
        .iter()
        .any(|entry| entry.name == MOUNT_DIR && entry == recorded)
        || dmg.is_some_and(|expected| !ledger.entries.iter().any(|entry| entry == expected))
    {
        return Ok(false);
    }
    let path = tx_path.join(MOUNT_DIR);
    let c_mount = c_name(MOUNT_DIR)?;
    let Some((kind, _)) = stat_at(tx.as_raw_fd(), &c_mount)? else {
        return Ok(true);
    };
    if kind != NodeKind::Dir {
        return Ok(false);
    }
    let mounted = open_dir_at(tx.as_raw_fd(), &c_mount)?;
    let opened = identity(&mounted)?;
    drop(mounted);
    if opened.device != tx_device {
        // Something is mounted here. Detach it only when it is proven to be
        // the image of this transaction's own recorded DMG copy.
        let Some(dmg) = dmg.and_then(|entry| {
            entry
                .variants
                .iter()
                .find(|variant| variant.kind == NodeKind::File)
        }) else {
            return Ok(false);
        };
        let first = match prove_mount(&tx_path.join(DMG_COPY), dmg.root, &path, tx_device, None) {
            Ok(binding) => binding,
            // Not provably this transaction's image: never detached.
            Err(_) => return Ok(false),
        };
        run_detach(&path, false, || {
            let current = ledger_read_bound(tx, tx_id)?
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
            if !current
                .entries
                .iter()
                .any(|entry| entry.name == MOUNT_DIR && entry == recorded)
                || !current.entries.iter().any(|entry| {
                    entry.name == DMG_COPY
                        && entry.variants.iter().any(|variant| {
                            variant.kind == NodeKind::File && variant.root == dmg.root
                        })
                })
            {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            prove_mount(
                &tx_path.join(DMG_COPY),
                dmg.root,
                &path,
                tx_device,
                Some(&first),
            )
            .map(|_| ())
        })?;
        match stat_at(tx.as_raw_fd(), &c_mount)? {
            Some((NodeKind::Dir, after)) if after.device == tx_device => {}
            _ => return Err(io::Error::from(io::ErrorKind::Interrupted)),
        }
        return finish_mount_dir(tx, tx_id, &c_mount, recorded);
    }
    finish_mount_dir(tx, tx_id, &c_mount, recorded)
}

fn finish_mount_dir(
    tx: &File,
    tx_id: &TxId,
    c_mount: &CString,
    recorded: &LedgerEntry,
) -> io::Result<bool> {
    let ledger =
        ledger_read_bound(tx, tx_id)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if !ledger
        .entries
        .iter()
        .any(|entry| entry.name == MOUNT_DIR && entry == recorded)
    {
        return Ok(false);
    }
    // The plain directory must be exactly the one this transaction created.
    match stat_at(tx.as_raw_fd(), c_mount)? {
        Some((NodeKind::Dir, id))
            if recorded
                .variants
                .iter()
                .any(|variant| variant.kind == NodeKind::Dir && variant.root == id) => {}
        None => return Ok(true),
        _ => return Ok(false),
    }
    if unsafe { libc::unlinkat(tx.as_raw_fd(), c_mount.as_ptr(), libc::AT_REMOVEDIR) } != 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ENOTEMPTY) => Ok(false),
            Some(libc::ENOENT) => Ok(true),
            _ => Err(error),
        };
    }
    Ok(true)
}

/// Detaches `mountpoint` only after `reprove` has just succeeded; `-force`
/// is subject to the same fresh proof. A failed proof means no detach at all.
fn run_detach(
    mountpoint: &Path,
    force: bool,
    reprove: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    reprove()?;
    let mut command = std::process::Command::new("/usr/bin/hdiutil");
    command.arg("detach");
    if force {
        command.arg("-force");
    }
    run_bounded_command(command.arg(mountpoint))
}

/// Cleans the transaction directory of a **terminal** journal (`Healthy`,
/// `RolledBack` or `Failed`). Safe to repeat: a failed or partial attempt is
/// simply retried by the next call. A non-terminal journal keeps everything,
/// including the backup recovery needs.
pub fn cleanup_finished_transaction(
    target_bundle: &Path,
    journal: &Journal,
) -> io::Result<CleanupOutcome> {
    if !journal.phase.is_terminal() {
        return Ok(CleanupOutcome::KeptNonTerminal);
    }
    if !matches!(journal.channel, Channel::MacDmgIntel | Channel::MacDmgArm64)
        || target_bundle
            .file_name()
            .is_none_or(|name| name != STAGED_BUNDLE)
    {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let parent = target_bundle
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let backup = expected_backup_name(journal.channel, &journal.from_version, &journal.tx_id)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    cleanup_transaction_dir(
        parent,
        &journal.tx_id,
        Some(&format!("{}.app", backup.as_str())),
        CleanupScope::Finished,
    )
}

/// Removes the partial artifacts of a staging that failed or was interrupted
/// in this process, whatever the way it ended (error or unwinding panic).
struct StagingCleanup<'a> {
    parent: &'a Path,
    tx_id: &'a TxId,
    armed: bool,
}

impl StagingCleanup<'_> {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagingCleanup<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ =
                cleanup_transaction_dir(self.parent, self.tx_id, None, CleanupScope::FailedStaging);
        }
    }
}

/// A refusal that keeps the `PermissionDenied` kind but names its reason, so a
/// rare failure is diagnosable from a CI log.
fn denied(reason: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, reason)
}

fn invalid_path() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidInput)
}

fn transaction_path(parent: &Path, transaction: &str, child: &str) -> PathBuf {
    parent.join(transaction).join(child)
}

fn copy_verified_dmg(
    source_path: &Path,
    destination_dir: &File,
    destination_path: &Path,
    name: &str,
    expected_size: u64,
    expected_sha256: &[u8; 32],
) -> io::Result<(PathBuf, PrivateDmg)> {
    let source_parent_path = source_path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let source_parent = open_private_root(source_parent_path)?;
    let source_parent_identity = identity(&source_parent)?;
    let source_name = source_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let source_name = c_name(source_name)?;
    let source_fd = unsafe {
        libc::openat(
            source_parent.as_raw_fd(),
            source_name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if source_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new owned descriptor.
    let mut source = unsafe { File::from_raw_fd(source_fd) };
    let before_metadata = source.metadata()?;
    if !before_metadata.is_file()
        || before_metadata.uid() != unsafe { libc::geteuid() }
        || before_metadata.mode() & 0o022 != 0
        || before_metadata.len() != expected_size
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let before = identity(&source)?;
    let name = c_name(name)?;
    let fd = unsafe {
        libc::openat(
            destination_dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o600,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new owned descriptor.
    let mut destination = unsafe { File::from_raw_fd(fd) };
    let copied = (|| -> io::Result<PrivateDmg> {
        let mut hasher = Sha256::new();
        let mut copied = 0u64;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = source.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            copied = copied
                .checked_add(read as u64)
                .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
            if copied > expected_size {
                return Err(io::Error::from(io::ErrorKind::InvalidData));
            }
            hasher.update(&buffer[..read]);
            destination.write_all(&buffer[..read])?;
        }
        destination.sync_all()?;
        if copied != expected_size || hasher.finalize().as_slice() != expected_sha256 {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let after_metadata = source.metadata()?;
        if identity(&source)? != before
            || after_metadata.len() != expected_size
            || after_metadata.modified().ok() != before_metadata.modified().ok()
            || identity(&open_private_root(source_parent_path)?)? != source_parent_identity
        {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        destination_dir.sync_all()?;
        Ok(PrivateDmg {
            identity: identity(&destination)?,
            modified: destination.metadata()?.modified().ok(),
        })
    })();
    match copied {
        Ok(private) => Ok((destination_path.to_path_buf(), private)),
        Err(error) => {
            // The file was created exclusively by this call: remove it, but
            // only while the name still is that very object.
            if let Ok(created) = identity(&destination) {
                let _ =
                    unlink_matching(destination_dir.as_raw_fd(), &name, NodeKind::File, created);
            }
            Err(error)
        }
    }
}

fn verify_staged_dmg(path: &Path, metadata: &VerifiedDmgMetadata) -> io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(path)?;
    let stat = file.metadata()?;
    if !is_private_file(&stat) || stat.len() != metadata.size {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    hash_matches(&mut file, metadata)
}

/// The private DMG copy as it was when the copy was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PrivateDmg {
    identity: FileIdentity,
    modified: Option<std::time::SystemTime>,
}

/// Runs immediately before `hdiutil attach`: the object named in the private
/// transaction directory must still be the very file that was copied and
/// verified (same inode, mtime, size, owner, mode, single link), and its bytes
/// are hashed again through the descriptor that was just checked.
fn recheck_private_dmg(
    directory: &File,
    name: &str,
    expected: &PrivateDmg,
    metadata: &VerifiedDmgMetadata,
) -> io::Result<()> {
    let name = c_name(name)?;
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new owned descriptor.
    let mut file = unsafe { File::from_raw_fd(fd) };
    let stat = file.metadata()?;
    if !is_private_file(&stat)
        || stat.len() != metadata.size
        || identity(&file)? != expected.identity
        || stat.modified().ok() != expected.modified
    {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    hash_matches(&mut file, metadata)
}

fn hash_matches(file: &mut File, metadata: &VerifiedDmgMetadata) -> io::Result<()> {
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        size = size
            .checked_add(read as u64)
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
        hasher.update(&buffer[..read]);
    }
    if size != metadata.size || hasher.finalize().as_slice() != metadata.sha256 {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(())
}

/// The deadline of every external tool call (`hdiutil`, `ditto`). Tests may
/// shorten it on their own thread to exercise the timeout path.
fn command_timeout() -> Duration {
    #[cfg(test)]
    if let Some(timeout) = test_support::timeout_override() {
        return timeout;
    }
    COMMAND_TIMEOUT
}

fn run_hdiutil(args: &[&str]) -> io::Result<()> {
    run_bounded_command(std::process::Command::new("/usr/bin/hdiutil").args(args))
}

/// Identifies one unreaped child and its isolated process group. The unreaped
/// `Child` handle pins the PID until all group signals have been sent.
#[derive(Debug, Clone)]
struct ChildProcessIdentity {
    pid: u32,
    process_group: libc::pid_t,
    cleanup_state: std::sync::Arc<std::sync::atomic::AtomicU8>,
}

fn spawn_isolated_child(
    command: &mut std::process::Command,
) -> io::Result<(std::process::Child, ChildProcessIdentity)> {
    command.process_group(0);
    let child = command.spawn()?;
    let pid = child.id();
    let identity = ChildProcessIdentity {
        pid,
        process_group: pid as libc::pid_t,
        cleanup_state: std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0)),
    };
    let actual_group = unsafe { libc::getpgid(pid as libc::pid_t) };
    if actual_group >= 0 && actual_group != identity.process_group {
        let mut child = child;
        let _ = child.kill();
        let _ = child.wait();
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    Ok((child, identity))
}

/// Terminates every process remaining in this child's private process group,
/// then reaps the direct child. It never signals by numeric PID after the
/// child has been waited/reaped, preventing PID/PGID reuse from targeting a
/// later process.
fn terminate_child_group(
    child: &mut std::process::Child,
    identity: &ChildProcessIdentity,
) -> io::Result<std::process::ExitStatus> {
    if child.id() != identity.pid {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    match identity
        .cleanup_state
        .load(std::sync::atomic::Ordering::Acquire)
    {
        1 => return child.wait(),
        2 => {
            return Err(io::Error::other(
                "process group cleanup previously failed; group is no longer pinned",
            ));
        }
        _ => {}
    }
    let current_group = unsafe { libc::getpgid(identity.pid as libc::pid_t) };
    if current_group >= 0 && current_group != identity.process_group {
        // The direct child is still available through its owned Child handle,
        // but no group signal is safe once it has escaped its assigned group.
        let _ = child.kill();
        let wait_result = child.wait();
        identity
            .cleanup_state
            .store(2, std::sync::atomic::Ordering::Release);
        wait_result?;
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    // Keep the leader unreaped while signaling. Its PID therefore cannot be
    // recycled into an unrelated process group during this sequence. On
    // Darwin, killpg reports EPERM when the group contains only zombies; probe
    // membership so EPERM is accepted only when no live member remains.
    let cleanup = (|| {
        let members = process_group_members(identity.process_group)?;
        if members.is_empty() {
            return Ok(());
        }
        signal_live_group(identity, libc::SIGTERM)?;
        let grace_deadline = Instant::now() + Duration::from_millis(100);
        loop {
            let members = process_group_members(identity.process_group)?;
            if members.is_empty() {
                return Ok(());
            }
            if Instant::now() >= grace_deadline {
                signal_live_group(identity, libc::SIGKILL)?;
                let reap_deadline = Instant::now() + Duration::from_secs(2);
                loop {
                    if process_group_members(identity.process_group)?.is_empty() {
                        return Ok(());
                    }
                    if Instant::now() >= reap_deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "process group descendants did not exit after SIGKILL",
                        ));
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
    })();
    // Even when inspection or signalling fails, force the private group down
    // while the leader still pins its numeric identity, then always reap it.
    if cleanup.is_err() {
        let _ = unsafe { libc::kill(-identity.process_group, libc::SIGKILL) };
    }
    let status = child.wait()?;
    let cleanup_succeeded = cleanup.is_ok();
    identity.cleanup_state.store(
        if cleanup_succeeded { 1 } else { 2 },
        std::sync::atomic::Ordering::Release,
    );
    cleanup?;
    Ok(status)
}

/// A group signal can race the last descendant exiting. Accept Darwin's
/// EPERM/ESRCH only after a fresh membership scan proves that no live process
/// other than the still-pinned leader remains.
fn signal_live_group(identity: &ChildProcessIdentity, signal: libc::c_int) -> io::Result<()> {
    if unsafe { libc::kill(-identity.process_group, signal) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if matches!(error.raw_os_error(), Some(libc::EPERM) | Some(libc::ESRCH))
        && process_group_members(identity.process_group)?.is_empty()
    {
        return Ok(());
    }
    Err(error)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct OrphanCopier {
    pid: libc::pid_t,
    process_group: libc::pid_t,
    start_seconds: u64,
    start_microseconds: u64,
}

/// Stops only same-user `/usr/bin/ditto` processes whose cwd is the registered
/// root. Any other same-user process with that cwd makes cleanup fail closed.
fn fd_path(directory: &File) -> io::Result<std::ffi::CString> {
    const F_GETPATH: libc::c_int = 50;
    let mut path = [0i8; 1024];
    if unsafe { libc::fcntl(directory.as_raw_fd(), F_GETPATH, path.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let path = unsafe { std::ffi::CStr::from_ptr(path.as_ptr()) };
    Ok(path.to_owned())
}

fn fence_orphan_copiers(directory: &File, root: FileIdentity) -> io::Result<()> {
    const DEADLINE: Duration = Duration::from_secs(3);
    let deadline = Instant::now() + DEADLINE;
    let root_path = fd_path(directory)?;
    let matches = scan_registered_root_processes(root, &root_path)?;
    if matches.is_empty() {
        return Ok(());
    }
    for copier in matches {
        let current = scan_registered_root_processes(root, &root_path)?;
        if !current.contains(&copier) {
            continue;
        }
        if unsafe { libc::kill(-copier.process_group, libc::SIGTERM) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
    }
    let grace = (Instant::now() + Duration::from_millis(100)).min(deadline);
    while Instant::now() < grace {
        if scan_registered_root_processes(root, &root_path)?.is_empty() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(5));
    }
    for copier in scan_registered_root_processes(root, &root_path)? {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "orphan copier remained after termination grace period",
            ));
        }
        if unsafe { libc::kill(-copier.process_group, libc::SIGKILL) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
    }
    while Instant::now() < deadline {
        if scan_registered_root_processes(root, &root_path)?.is_empty() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(5));
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "orphan copier remained in the process table",
    ))
}

fn scan_registered_root_processes(
    root: FileIdentity,
    root_path: &std::ffi::CStr,
) -> io::Result<Vec<OrphanCopier>> {
    const MAX_PIDS: usize = 1_048_576;
    let current_uid = unsafe { libc::geteuid() };
    let mut capacity = 256usize;
    let pids = loop {
        let mut pids = vec![0 as libc::pid_t; capacity];
        let bytes = unsafe {
            libc::proc_listpids(
                4, // PROC_UID_ONLY
                current_uid,
                pids.as_mut_ptr().cast(),
                std::mem::size_of_val(pids.as_slice()) as libc::c_int,
            )
        };
        if bytes < 0 {
            return Err(io::Error::last_os_error());
        }
        let count = bytes as usize / std::mem::size_of::<libc::pid_t>();
        if count < capacity {
            pids.truncate(count);
            break pids;
        }
        if capacity >= MAX_PIDS {
            return Err(io::Error::other("process list reached its safety bound"));
        }
        capacity = (capacity * 2).min(MAX_PIDS);
    };
    let mut matches = Vec::new();
    for pid in pids.into_iter().filter(|pid| *pid > 0) {
        let mut bsd = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        let bsd_len = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                bsd.as_mut_ptr().cast(),
                std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int,
            )
        };
        if bsd_len == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                continue;
            }
            return Err(io::Error::new(
                error.kind(),
                format!("cannot inspect PID {pid} during copier fence: {error}"),
            ));
        }
        if bsd_len != std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int {
            return Err(io::Error::other(
                "incomplete process identity during copier scan",
            ));
        }
        let bsd = unsafe { bsd.assume_init() };
        if bsd.pbi_uid != current_uid || bsd.pbi_status == libc::SZOMB {
            continue;
        }
        let mut vnode = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
        let vnode_len = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                vnode.as_mut_ptr().cast(),
                std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int,
            )
        };
        if vnode_len == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                continue;
            }
            return Err(error);
        }
        if vnode_len != std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int {
            return Err(io::Error::other(
                "incomplete process cwd during copier scan",
            ));
        }
        let vnode = unsafe { vnode.assume_init() };
        let cwd = &vnode.pvi_cdir.vip_vi.vi_stat;
        if !vnode_device_matches_root(cwd.vst_dev as u64, root.device) {
            continue;
        }
        let cwd_path = unsafe { std::ffi::CStr::from_ptr(vnode.pvi_cdir.vip_path.as_ptr().cast()) };
        let root_path_bytes = root_path.to_bytes();
        let cwd_path_bytes = cwd_path.to_bytes();
        let cwd_is_root = cwd.vst_ino == root.inode;
        let cwd_is_descendant = cwd_path_bytes.starts_with(root_path_bytes)
            && cwd_path_bytes.get(root_path_bytes.len()) == Some(&b'/');
        if !cwd_is_root && !cwd_is_descendant {
            continue;
        }
        let mut path = vec![0i8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let path_len =
            unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
        if path_len <= 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                continue;
            }
            return Err(error);
        }
        let executable = unsafe { std::ffi::CStr::from_ptr(path.as_ptr()) }.to_bytes();
        if executable != b"/usr/bin/ditto" {
            return Err(io::Error::other(
                "unrelated same-user process has the registered root as cwd",
            ));
        }
        if bsd.pbi_pgid as libc::pid_t != pid || bsd.pbi_pid as libc::pid_t != pid {
            return Err(io::Error::other("invalid orphan copier process group"));
        }
        matches.push(OrphanCopier {
            pid,
            process_group: bsd.pbi_pgid as libc::pid_t,
            start_seconds: bsd.pbi_start_tvsec,
            start_microseconds: bsd.pbi_start_tvusec,
        });
    }
    Ok(matches)
}

fn vnode_device_matches_root(vnode_device: u64, root_device: u64) -> bool {
    vnode_device as u32 == root_device as u32
}

/// Returns live processes in a private group. `proc_listpgrppids` includes
/// zombies; `proc_pidinfo` returns no BSD info for a zombie, which is safe to
/// ignore only for the pinned, unreaped leader. An uninspectable descendant
/// makes the result fail closed rather than treating EPERM as success.
fn process_group_members(process_group: libc::pid_t) -> io::Result<Vec<libc::pid_t>> {
    const MAX_GROUP_MEMBERS: usize = 65_536;
    let mut capacity = 64;
    let pids = loop {
        let mut pids = vec![0 as libc::pid_t; capacity];
        let count = unsafe {
            libc::proc_listpgrppids(
                process_group,
                pids.as_mut_ptr().cast(),
                std::mem::size_of_val(pids.as_slice()) as libc::c_int,
            )
        };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        let count = count as usize;
        if count > pids.len() {
            return Err(io::Error::other("process group membership list truncated"));
        }
        if count == capacity {
            if capacity == MAX_GROUP_MEMBERS {
                return Err(io::Error::other("process group membership limit reached"));
            }
            capacity = (capacity * 2).min(MAX_GROUP_MEMBERS);
            continue;
        }
        pids.truncate(count);
        break pids;
    };
    let mut live = Vec::with_capacity(pids.len());
    for pid in pids {
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        unsafe { *libc::__error() = 0 };
        #[cfg(test)]
        let result = if let Some(error) = test_support::proc_pidinfo_override(pid) {
            unsafe { *libc::__error() = error };
            0
        } else {
            unsafe {
                libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDTBSDINFO,
                    0,
                    info.as_mut_ptr().cast(),
                    std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int,
                )
            }
        };
        #[cfg(not(test))]
        let result = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int,
            )
        };
        if result == 0 {
            let error = unsafe { *libc::__error() };
            if error == libc::ESRCH {
                continue;
            }
            return Err(if error == 0 {
                io::Error::other("proc_pidinfo returned no process information without errno")
            } else {
                io::Error::from_raw_os_error(error)
            });
        }
        if result != std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int {
            return Err(if result < 0 {
                io::Error::last_os_error()
            } else {
                io::Error::other("incomplete process group member information")
            });
        }
        let info = unsafe { info.assume_init() };
        if info.pbi_pgid as libc::pid_t != process_group {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        if info.pbi_status != libc::SZOMB {
            live.push(pid);
        }
    }
    Ok(live)
}

/// Peeks at the direct child exit while leaving it unreaped, so its PID stays
/// reserved while the caller terminates any orphaned group members.
fn child_exit_pending_reap(identity: &ChildProcessIdentity) -> io::Result<bool> {
    let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
    if unsafe {
        libc::waitid(
            libc::P_PID,
            identity.pid as libc::id_t,
            info.as_mut_ptr(),
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    let info = unsafe { info.assume_init() };
    Ok(unsafe { info.si_pid() } == identity.pid as libc::pid_t)
}

fn run_bounded_command(command: &mut std::process::Command) -> io::Result<()> {
    // Test builds may script a failure for one named tool invocation; every
    // other invocation (and every production build) runs the real tool.
    #[cfg(test)]
    {
        let key = test_support::command_key(command);
        match test_support::take_command_fault(&key) {
            Some(test_support::FaultMode::FailBeforeRun) => {
                return Err(io::Error::other(format!("injected {key} failure")));
            }
            Some(test_support::FaultMode::FailAfterRun) => {
                let _ = run_bounded_command_real(command);
                return Err(io::Error::other(format!(
                    "injected {key} failure after the tool ran"
                )));
            }
            Some(test_support::FaultMode::Panic) => panic!("injected {key} interruption"),
            Some(test_support::FaultMode::InterruptDittoChild) => {
                return run_ditto_child_with_fault(command, false);
            }
            Some(test_support::FaultMode::AbandonDittoChild) => {
                return run_ditto_child_with_fault(command, true);
            }
            None => {}
        }
    }
    run_bounded_command_real(command)
}

#[cfg(test)]
#[allow(clippy::zombie_processes)] // The abandon mode deliberately drops the Child handle.
fn run_ditto_child_with_fault(
    command: &mut std::process::Command,
    abandon: bool,
) -> io::Result<()> {
    use std::process::Stdio;

    let (destination, expected_payload_files) = test_support::ditto_watch_destination()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let (mut child, identity) = spawn_isolated_child(
        command
            .env_clear()
            .stdout(Stdio::null())
            .stderr(Stdio::null()),
    )?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut observed_copy = false;
    loop {
        if child_exit_pending_reap(&identity)? {
            let status = terminate_child_group(&mut child, &identity)?;
            return Err(io::Error::other(format!(
                "ditto exited before interruption with {status}"
            )));
        }
        // In the Engine recovery fixture, wait until at least one but fewer
        // than all signed payload files have arrived. The standalone FD race
        // fixture has no payload set and uses the first copied bundle entry.
        let resources = destination.join("Contents/Resources");
        if expected_payload_files > 0 {
            let copied = std::fs::read_dir(&resources)
                .map(|entries| {
                    entries
                        .flatten()
                        .filter(|entry| {
                            entry.file_name().to_string_lossy().starts_with("aum-copy-")
                        })
                        .count()
                })
                .unwrap_or_default();
            observed_copy = copied > 0 && copied < expected_payload_files;
        } else if let Ok(entries) = std::fs::read_dir(&destination) {
            observed_copy = entries
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().starts_with("Contents"));
        }
        if observed_copy {
            if abandon {
                let pid = child.id() as libc::pid_t;
                if unsafe { libc::kill(pid, libc::SIGSTOP) } != 0 {
                    let error = io::Error::last_os_error();
                    let _ = terminate_child_group(&mut child, &identity);
                    return Err(error);
                }
                test_support::record_abandoned_ditto_pid(pid);
                // Keep the real production-launched copier alive and stopped
                // after this call returns. Recovery must discover and fence it.
                drop(child);
                return Err(io::Error::other("injected abandonment of real ditto child"));
            }
            terminate_child_group(&mut child, &identity)?;
            return Err(io::Error::other("injected termination of real ditto child"));
        }
        if Instant::now() >= deadline {
            let _ = terminate_child_group(&mut child, &identity);
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "ditto did not produce observable output before test deadline",
            ));
        }
        thread::sleep(Duration::from_micros(200));
    }
}

/// Operation name for diagnostics: the tool and, for `hdiutil`, its verb.
fn command_label(command: &std::process::Command) -> String {
    let program = Path::new(command.get_program())
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    match command.get_args().next() {
        Some(first) if program == "hdiutil" => format!("hdiutil {}", first.to_string_lossy()),
        _ => program,
    }
}

/// Captured tail of a child's stderr: the first 4 KiB, the rest is drained so a
/// noisy tool can never block on a full pipe.
struct StderrCapture {
    buffer: std::sync::Arc<Mutex<Vec<u8>>>,
    reader: thread::JoinHandle<()>,
}

impl StderrCapture {
    fn start(mut stderr: std::process::ChildStderr) -> Self {
        let buffer = std::sync::Arc::new(Mutex::new(Vec::new()));
        let shared = std::sync::Arc::clone(&buffer);
        let reader = thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(read) = stderr.read(&mut chunk) {
                if read == 0 {
                    break;
                }
                if let Ok(mut kept) = shared.lock() {
                    let room = 4096usize.saturating_sub(kept.len());
                    kept.extend_from_slice(&chunk[..read.min(room)]);
                }
            }
        });
        Self { buffer, reader }
    }

    /// A daemon started by the tool may keep the pipe open after the tool has
    /// exited, so the reader is given a short grace period and never joined
    /// unconditionally.
    fn text(self) -> String {
        let deadline = Instant::now() + Duration::from_millis(300);
        while !self.reader.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let bytes = self
            .buffer
            .lock()
            .map(|kept| kept.clone())
            .unwrap_or_default();
        String::from_utf8_lossy(&bytes)
            .trim()
            .replace(['\n', '\r'], " | ")
    }
}

fn run_bounded_command_real(command: &mut std::process::Command) -> io::Result<()> {
    let label = command_label(command);
    let (mut child, identity) = spawn_isolated_child(
        command
            .env_clear()
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped()),
    )?;
    let capture = child.stderr.take().map(StderrCapture::start);
    let deadline = Instant::now() + command_timeout();
    let status = loop {
        match child_exit_pending_reap(&identity) {
            Ok(true) => break terminate_child_group(&mut child, &identity)?,
            Ok(false) => {}
            Err(error) => {
                let _ = terminate_child_group(&mut child, &identity);
                return Err(error);
            }
        }
        if Instant::now() >= deadline {
            let _ = terminate_child_group(&mut child, &identity);
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("macOS update command timed out: {label}"),
            ));
        }
        thread::sleep(Duration::from_millis(50));
    };
    if status.success() {
        Ok(())
    } else {
        let stderr = capture.map(StderrCapture::text).unwrap_or_default();
        Err(io::Error::other(format!(
            "macOS update command failed: {label}, {status}, stderr: [{stderr}]"
        )))
    }
}

struct ReadOnlyDmgMount {
    mountpoint: PathBuf,
    /// This transaction's private DMG copy and the identity recorded for it.
    dmg: PathBuf,
    dmg_identity: FileIdentity,
    parent_fsid: u64,
    /// The mount observed right after a successful attach; every later detach
    /// must still find exactly this mount.
    binding: Option<MountBinding>,
    attached: bool,
}

impl ReadOnlyDmgMount {
    fn attach(
        mountpoint: &Path,
        dmg: &Path,
        dmg_identity: FileIdentity,
        parent: &File,
    ) -> io::Result<Self> {
        let (parent_fsid, _) = fs_info(parent)?;
        let attached = run_bounded_command(
            std::process::Command::new("/usr/bin/hdiutil")
                .args([
                    "attach",
                    "-readonly",
                    "-nobrowse",
                    "-noautoopen",
                    "-mountpoint",
                ])
                .arg(mountpoint)
                .arg(dmg),
        );
        if let Err(error) = attached {
            // `hdiutil` may have mounted the image and still reported failure
            // (timeout, late error). Only an image proven to be this
            // transaction's own copy, mounted at this transaction's own
            // mountpoint, is detached; nothing else is ever touched.
            Self::reclaim_failed_attach(mountpoint, dmg, dmg_identity, parent_fsid);
            return Err(error);
        }
        let mut mount = Self {
            mountpoint: mountpoint.to_path_buf(),
            dmg: dmg.to_path_buf(),
            dmg_identity,
            parent_fsid,
            binding: None,
            attached: true,
        };
        // If the mount cannot be proven to be this transaction's image it is
        // left alone (Drop re-proves and refuses as well).
        mount.binding = Some(mount.prove(None)?);
        let mounted = open_directory_no_follow(mountpoint)?;
        if !mount.is_read_only_mount(&mounted)? {
            return Err(denied("mounted image is not a separate read-only volume"));
        }
        Ok(mount)
    }

    fn reclaim_failed_attach(
        mountpoint: &Path,
        dmg: &Path,
        dmg_identity: FileIdentity,
        parent_fsid: u64,
    ) {
        let Ok(mounted) = open_directory_no_follow(mountpoint) else {
            return;
        };
        match fs_info(&mounted) {
            Ok((fsid, _)) if fsid != parent_fsid => {}
            _ => return,
        }
        let mut mount = Self {
            mountpoint: mountpoint.to_path_buf(),
            dmg: dmg.to_path_buf(),
            dmg_identity,
            parent_fsid,
            binding: None,
            attached: true,
        };
        // `detach` proves the mount first and refuses anything else.
        if mount.prove(None).is_err() {
            mount.attached = false;
            return;
        }
        // A failed detach is retried (then forced) by `Drop`.
        let _ = mount.detach();
    }

    fn prove(&self, expected: Option<&MountBinding>) -> io::Result<MountBinding> {
        prove_mount(
            &self.dmg,
            self.dmg_identity,
            &self.mountpoint,
            self.parent_fsid,
            expected,
        )
    }

    fn is_read_only_mount(&self, mounted: &File) -> io::Result<bool> {
        let (fsid, read_only) = fs_info(mounted)?;
        Ok(fsid != self.parent_fsid && read_only)
    }

    fn detach(&mut self) -> io::Result<()> {
        if !self.attached {
            return Ok(());
        }
        // Fresh proof of identity immediately before the detach.
        run_detach(&self.mountpoint, false, || {
            self.prove(self.binding.as_ref()).map(|_| ())
        })?;
        let after = open_directory_no_follow(&self.mountpoint)?;
        let (fsid, read_only) = fs_info(&after)?;
        if fsid != self.parent_fsid || read_only {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        self.attached = false;
        Ok(())
    }
}

impl Drop for ReadOnlyDmgMount {
    fn drop(&mut self) {
        if self.attached && self.detach().is_err() {
            // Last resort, but only after a fresh identity proof of this
            // transaction's own mount; unproven mounts are never forced.
            let _ = run_detach(&self.mountpoint, true, || {
                self.prove(self.binding.as_ref()).map(|_| ())
            });
        }
    }
}

/// Source and mountpoint the kernel reports for the filesystem `file` lives on.
fn mount_names(file: &File) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let mut raw = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::fstatfs(file.as_raw_fd(), raw.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let raw = unsafe { raw.assume_init() };
    let name = |bytes: &[c_char]| {
        let bytes: Vec<u8> = bytes
            .iter()
            .take_while(|byte| **byte != 0)
            .map(|byte| *byte as u8)
            .collect();
        bytes
    };
    Ok((name(&raw.f_mntfromname), name(&raw.f_mntonname)))
}

/// Runs a tool with a bounded runtime and returns at most 1 MiB of stdout.
fn run_capture(command: &mut std::process::Command) -> io::Result<Vec<u8>> {
    let label = command_label(command);
    let (mut child, identity) = spawn_isolated_child(
        command
            .env_clear()
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null()),
    )?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::from(io::ErrorKind::BrokenPipe))?;
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = (&mut stdout).take(1 << 20).read_to_end(&mut bytes);
        bytes
    });
    let deadline = Instant::now() + command_timeout();
    let status = loop {
        match child_exit_pending_reap(&identity) {
            Ok(true) => break terminate_child_group(&mut child, &identity)?,
            Ok(false) => {}
            Err(error) => {
                let _ = terminate_child_group(&mut child, &identity);
                let _ = reader.join();
                return Err(error);
            }
        }
        if Instant::now() >= deadline {
            let _ = terminate_child_group(&mut child, &identity);
            let _ = reader.join();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("macOS update command timed out: {label}"),
            ));
        }
        thread::sleep(Duration::from_millis(50));
    };
    let bytes = reader
        .join()
        .map_err(|_| io::Error::other("macOS update command output reader failed"))?;
    if status.success() {
        Ok(bytes)
    } else {
        Err(io::Error::other(format!(
            "macOS update command failed: {label}, {status}"
        )))
    }
}

/// `(device, mountpoint)` pairs `hdiutil info` lists for the image whose
/// backing file is exactly `dmg`.
fn image_mounts(info: &str, dmg: &Path) -> Vec<(String, String)> {
    let dmg = dmg.to_string_lossy();
    let mut mounts = Vec::new();
    let mut current_matches = false;
    for line in info.lines() {
        if line.starts_with("====") {
            current_matches = false;
        } else if let Some(rest) = line.strip_prefix("image-path") {
            current_matches = rest
                .trim_start()
                .strip_prefix(':')
                .is_some_and(|path| path.trim() == dmg);
        } else if current_matches && line.starts_with("/dev/") {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() >= 3 && !fields[2].trim().is_empty() {
                mounts.push((fields[0].trim().to_string(), fields[2].trim().to_string()));
            }
        }
    }
    mounts
}

fn fs_info(file: &File) -> io::Result<(u64, bool)> {
    let mut raw = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::fstatfs(file.as_raw_fd(), raw.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let raw = unsafe { raw.assume_init() };
    // `fsid_t` is intentionally opaque in libc's Apple bindings. The open
    // descriptor's device identity is sufficient to distinguish the mounted
    // disk image from the destination volume without inspecting private ABI.
    let device = file.metadata()?.dev();
    Ok((device, raw.f_flags & libc::MNT_RDONLY as u32 != 0))
}

fn select_exact_bundle(mountpoint: &Path) -> io::Result<PathBuf> {
    let mut app_names = Vec::new();
    for entry in std::fs::read_dir(mountpoint)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().ends_with(".app") {
            let metadata = std::fs::symlink_metadata(entry.path())?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(io::Error::from(io::ErrorKind::InvalidData));
            }
            app_names.push(name);
        }
    }
    if app_names.len() != 1 || app_names[0] != "Agent Usage Monitor.app" {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(mountpoint.join("Agent Usage Monitor.app"))
}

/// Reads `com.apple.quarantine` without following links. The updater only ever
/// *compares* it: it never removes, rewrites or adds the attribute, and it does
/// not assess Gatekeeper, notarization or App Translocation (the OS does that
/// at launch). Guarantee: the staged bundle carries exactly the quarantine state
/// the verified source presented (checked after the copy and again at the commit
/// boundary), and `ditto --qtn` preserves it in backup and restore copies.
fn quarantine_xattr(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let name = c"com.apple.quarantine";
    let size = unsafe {
        libc::getxattr(
            path.as_ptr(),
            name.as_ptr(),
            std::ptr::null_mut(),
            0,
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if size < 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ENOATTR) {
            return Ok(None);
        }
        return Err(error);
    }
    if size > 4096 {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut value = vec![0u8; size as usize];
    let read = unsafe {
        libc::getxattr(
            path.as_ptr(),
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            value.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if read < 0 || read as usize != value.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(Some(value))
}

fn plist_string(bundle: &Path, key: &str) -> io::Result<String> {
    let bundle_dir = open_directory_no_follow(bundle)?;
    let contents = open_dir_at(bundle_dir.as_raw_fd(), &c_name("Contents")?)?;
    let info_name = c_name("Info.plist")?;
    let fd = unsafe {
        libc::openat(
            contents.as_raw_fd(),
            info_name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new owned descriptor.
    let mut info = unsafe { File::from_raw_fd(fd) };
    let metadata = info.metadata()?;
    if !metadata.is_file() || metadata.len() > 128 * 1024 {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    info.read_to_end(&mut bytes)?;
    let data =
        CfOwned(unsafe { CFDataCreate(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize) });
    if data.0.is_null() {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut parse_error = std::ptr::null_mut();
    let plist = CfOwned(unsafe {
        CFPropertyListCreateWithData(
            std::ptr::null(),
            data.0,
            0,
            std::ptr::null_mut(),
            &mut parse_error,
        )
    });
    if !parse_error.is_null() {
        unsafe { CFRelease(parse_error) };
    }
    if plist.0.is_null() || unsafe { CFGetTypeID(plist.0) } != unsafe { CFDictionaryGetTypeID() } {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let key = CString::new(key).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let key = CfOwned(unsafe {
        CFStringCreateWithCString(std::ptr::null(), key.as_ptr(), K_CF_STRING_ENCODING_UTF8)
    });
    if key.0.is_null() {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let value = unsafe { CFDictionaryGetValue(plist.0, key.0) };
    if value.is_null() || unsafe { CFGetTypeID(value) } != unsafe { CFStringGetTypeID() } {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut buffer = [0i8; 4096];
    if unsafe {
        CFStringGetCString(
            value,
            buffer.as_mut_ptr(),
            buffer.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
        )
    } == 0
    {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let value = unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) };
    value
        .to_str()
        .map(str::to_owned)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
}

fn cf_string(value: *const c_void) -> io::Result<String> {
    if value.is_null() || unsafe { CFGetTypeID(value) } != unsafe { CFStringGetTypeID() } {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut buffer = [0i8; 4096];
    if unsafe {
        CFStringGetCString(
            value,
            buffer.as_mut_ptr(),
            buffer.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
        )
    } == 0
    {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }
        .to_str()
        .map(str::to_owned)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
}

/// The project supports exactly macOS 14.0 as its minimum.
const REQUIRED_MINIMUM_MACOS: (u32, u32, u32) = (14, 0, 0);

/// Parses `major[.minor[.patch]]` (digits only, no signs or blanks).
fn parse_macos_version(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = [0u32; 3];
    for (index, part) in text.split('.').enumerate() {
        if index == 3
            || part.is_empty()
            || part.len() > 6
            || !part.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        parts[index] = part.parse().ok()?;
    }
    Some((parts[0], parts[1], parts[2]))
}

/// A bundle is accepted when its declared `LSMinimumSystemVersion` is
/// numerically the project minimum (so `14`, `14.0` and `14.0.0` are the same)
/// and the running system satisfies it, i.e. the staged app can launch here.
fn minimum_system_version_accepted(declared: &str, running: (u32, u32, u32)) -> bool {
    parse_macos_version(declared) == Some(REQUIRED_MINIMUM_MACOS)
        && running >= REQUIRED_MINIMUM_MACOS
}

/// The running macOS version from `kern.osproductversion`.
fn running_macos_version() -> io::Result<(u32, u32, u32)> {
    let mut buffer = [0u8; 64];
    let mut length = buffer.len();
    let result = unsafe {
        libc::sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    let text = std::str::from_utf8(&buffer[..length])
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?
        .trim_end_matches('\0');
    parse_macos_version(text).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
}

fn verify_bundle_contents(
    bundle: &Path,
    identity: &MacInstallIdentity,
    metadata: &VerifiedDmgMetadata,
) -> io::Result<()> {
    if bundle
        .file_name()
        .is_none_or(|name| name != "Agent Usage Monitor.app")
    {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let bundle_root = open_private_root(bundle)?;
    let info = open_regular_at(bundle_root.as_raw_fd(), "Contents/Info.plist")?;
    let info_metadata = info.metadata()?;
    if info_metadata.mode() & 0o022 != 0 || info_metadata.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    MacOps::verify_bundle_identity(
        bundle,
        identity.bundle_id(),
        identity.team_id(),
        identity.designated_requirement(),
    )?;
    if plist_string(bundle, "CFBundleIdentifier")? != identity.bundle_id()
        || plist_string(bundle, "CFBundleShortVersionString")? != metadata.version
        || plist_string(bundle, "CFBundleExecutable")? != "agent-usage-monitor"
        || !minimum_system_version_accepted(
            &plist_string(bundle, "LSMinimumSystemVersion")?,
            running_macos_version()?,
        )
    {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let expected_arch = match metadata.channel {
        Channel::MacDmgIntel => "x86_64",
        Channel::MacDmgArm64 => "arm64",
        _ => return Err(io::Error::from(io::ErrorKind::InvalidInput)),
    };
    for relative in [
        "Contents/MacOS/agent-usage-monitor",
        "Contents/Helpers/agent-usage-monitor-claude-bridge",
    ] {
        let mut executable = open_bundle_executable(&bundle_root, relative)?;
        let slices = crate::macos_discovery::macho_architectures_from(&mut executable)?;
        if !slices.contains(&expected_arch) {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
    }
    Ok(())
}

/// Opens one executable component of a bundle through descriptors only: every
/// path component (directories included) is opened with `O_NOFOLLOW` relative
/// to the pinned bundle root, so a symlink anywhere on the way is refused, and
/// the returned descriptor is the object that is then inspected (never a path
/// resolved a second time). It must be a single-link regular file of this user
/// that is executable and not writable by group or other.
fn open_bundle_executable(bundle_root: &File, relative: &str) -> io::Result<File> {
    let mut current: Option<File> = None;
    for component in Path::new(relative).components() {
        let Component::Normal(name) = component else {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        };
        let component_name = c_name(name.to_str().ok_or_else(invalid_path)?)?;
        let base = current
            .as_ref()
            .map_or(bundle_root.as_raw_fd(), AsRawFd::as_raw_fd);
        let child_fd = unsafe {
            libc::openat(
                base,
                component_name.as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if child_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat returned a new owned descriptor.
        current = Some(unsafe { File::from_raw_fd(child_fd) });
    }
    let file = current.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o022 != 0
        || metadata.mode() & 0o100 == 0
    {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(file)
}

/// Capture the updater helper only from the transaction's verified to-version
/// bundle, either in its journal-derived staging slot or after swap at the
/// installation path. No handoff argument or serialized path is authoritative.
/// Native evidence is created only inside the capture module after signature,
/// metadata and no-follow descriptor checks. Sibling modules can pass this
/// opaque value to RecoveryContext but cannot fabricate its fields.
pub(super) struct VerifiedHelperFacts {
    bundle_id: String,
    team_id: String,
    designated_requirement: String,
    version: String,
    architecture: String,
    device: u64,
    inode: u64,
    sha256: [u8; 32],
    cdhash: Vec<u8>,
}

impl VerifiedHelperFacts {
    pub(super) fn bundle_id(&self) -> &str {
        &self.bundle_id
    }
    pub(super) fn team_id(&self) -> &str {
        &self.team_id
    }
    pub(super) fn designated_requirement(&self) -> &str {
        &self.designated_requirement
    }
    pub(super) fn version(&self) -> &str {
        &self.version
    }
    pub(super) fn architecture(&self) -> &str {
        &self.architecture
    }
    pub(super) fn device(&self) -> u64 {
        self.device
    }
    pub(super) fn inode(&self) -> u64 {
        self.inode
    }
    pub(super) fn sha256(&self) -> &[u8; 32] {
        &self.sha256
    }
    pub(super) fn cdhash(&self) -> &[u8] {
        &self.cdhash
    }
}

fn capture_recovery_helper(
    journal: &Journal,
    installation: &MacInstallIdentity,
    bundle_path: &Path,
) -> io::Result<(VerifiedHelperIdentity, FileIdentity, PathBuf)> {
    let target_bundle_path = Path::new(installation.canonical_bundle_path());
    let transaction_dir = target_bundle_path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
        .join(format!(".aum-{}", journal.tx_id.as_str()));
    let stage_bundle_path = transaction_dir.join(STAGED_BUNDLE);
    let restore_bundle_path = transaction_dir.join(RESTORE_BUNDLE_NAME);
    if bundle_path != target_bundle_path
        && bundle_path != stage_bundle_path
        && bundle_path != restore_bundle_path
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    MacOps::verify_bundle_identity(
        bundle_path,
        installation.bundle_id(),
        installation.team_id(),
        installation.designated_requirement(),
    )?;
    let verified_root = open_directory_no_follow(bundle_path)?;
    let verified_root_id = identity(&verified_root)?;
    if plist_string(bundle_path, "CFBundleIdentifier")? != installation.bundle_id() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    if plist_string(bundle_path, "CFBundleExecutable")? != "agent-usage-monitor" {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let version = plist_string(bundle_path, "CFBundleShortVersionString")?;
    // Either stable object can occupy either authorized slot after a swap.
    // The slot's persisted old/new record and CDHash disambiguate its role.
    let version_is_valid = version == journal.from_version || version == journal.to_version;
    if !version_is_valid {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let architecture = match journal.channel {
        Channel::MacDmgIntel => "x86_64",
        Channel::MacDmgArm64 => "arm64",
        _ => return Err(io::Error::from(io::ErrorKind::InvalidInput)),
    };
    let root = open_directory_no_follow(bundle_path)?;
    let mut executable = open_bundle_executable(&root, VerifiedHelperIdentity::RELATIVE_PATH)?;
    if !crate::macos_discovery::macho_architectures_from(&mut executable)?.contains(&architecture) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    executable.rewind()?;
    let mut digest = Sha256::new();
    let mut buffer = [0; 32 * 1024];
    loop {
        let count = executable.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    let digest: [u8; 32] = digest.finalize().into();
    let metadata = executable.metadata()?;
    let file_id = identity(&executable)?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o022 != 0
        || metadata.mode() & 0o100 == 0
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    if identity(&open_directory_no_follow(bundle_path)?)? != verified_root_id {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    let static_code = static_code_for_path(bundle_path)?;
    let (_, _, _, cdhash) = signing_facts(&static_code)?;
    // Security.framework must describe the exact no-follow executable bytes
    // captured above. Re-read through the same pinned bundle root and compare
    // descriptor identity and SHA-256 around the path-based code query.
    let mut executable_after = open_bundle_executable(
        &open_directory_no_follow(bundle_path)?,
        VerifiedHelperIdentity::RELATIVE_PATH,
    )?;
    let metadata_after = executable_after.metadata()?;
    let id_after = identity(&executable_after)?;
    executable_after.rewind()?;
    let mut digest_after = Sha256::new();
    io::copy(&mut executable_after, &mut digest_after)?;
    let digest_after: [u8; 32] = digest_after.finalize().into();
    if id_after != file_id
        || digest_after != digest
        || metadata_after.len() != metadata.len()
        || identity(&open_directory_no_follow(bundle_path)?)? != verified_root_id
    {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    Ok((
        VerifiedHelperIdentity::verified(VerifiedHelperFacts {
            bundle_id: installation.bundle_id().to_owned(),
            team_id: installation.team_id().to_owned(),
            designated_requirement: installation.designated_requirement().to_owned(),
            version,
            architecture: architecture.to_owned(),
            device: file_id.device,
            inode: file_id.inode,
            sha256: digest,
            cdhash,
        }),
        verified_root_id,
        bundle_path.to_path_buf(),
    ))
}

fn static_code_for_path(path: &Path) -> io::Result<CfOwned> {
    let bytes = path.as_os_str().as_bytes();
    let url = CfOwned(unsafe {
        CFURLCreateFromFileSystemRepresentation(
            std::ptr::null(),
            bytes.as_ptr(),
            bytes.len() as isize,
            1,
        )
    });
    if url.0.is_null() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let mut code = std::ptr::null_mut();
    if unsafe { SecStaticCodeCreateWithPath(url.0, 0, &mut code) } != 0 || code.is_null() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(CfOwned(code))
}

fn derive_running_helper_slot<'a>(
    journal: &Journal,
    target: &Path,
    work: &File,
    record: &'a PersistedRecoveryIdentity,
    state: &RecoverySwapState,
    running_cdhash: &[u8],
) -> io::Result<(PathBuf, &'a PersistedHelperIdentity, bool)> {
    if read_recovery_swap_state(work, journal)? != state.clone() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let target_id = identity(&open_directory_no_follow(target)?)?;
    let staged_id = identity(&open_dir_at(work.as_raw_fd(), &c_name(STAGED_BUNDLE)?)?)?;
    validate_swap_slots(journal, target, work, record, target_id, staged_id)?;
    let target_has_new = target_id == record.staged_bundle;
    let target_has_old = target_id == record.old_bundle;
    let restored_old_copy = !target_has_new
        && !target_has_old
        && staged_id == record.old_bundle
        && matches!(
            journal.phase,
            JournalPhase::RollingBack | JournalPhase::RolledBack
        );
    let (target_helper, staged_helper) = match (target_has_new, target_has_old) {
        (true, false) => (&record.new_helper, &record.old_helper),
        (false, true) => (&record.old_helper, &record.new_helper),
        _ if restored_old_copy => (&record.old_helper, &record.old_helper),
        _ => return Err(io::Error::from(io::ErrorKind::PermissionDenied)),
    };
    let staged_path = target
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
        .join(format!(".aum-{}", journal.tx_id.as_str()))
        .join(STAGED_BUNDLE);
    if restored_old_copy {
        if record.old_helper.cdhash == record.new_helper.cdhash {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let restore_path = target
            .parent()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
            .join(format!(".aum-{}", journal.tx_id.as_str()))
            .join(RESTORE_BUNDLE_NAME);
        if record.new_helper.cdhash.as_slice() == running_cdhash {
            return Ok((restore_path, &record.new_helper, false));
        }
        if record.old_helper.cdhash.as_slice() == running_cdhash {
            // Both the installed copy and original transaction-slot object
            // contain the same verified old code identity. CDHash identifies
            // that code; the restored target is the installed candidate.
            return Ok((std::fs::canonicalize(target)?, &record.old_helper, true));
        }
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let target_match = target_helper.cdhash.as_slice() == running_cdhash;
    let staged_match = staged_helper.cdhash.as_slice() == running_cdhash;
    match (target_match, staged_match) {
        (true, false) => Ok((
            std::fs::canonicalize(target)?,
            target_helper,
            restored_old_copy,
        )),
        (false, true) => Ok((
            std::fs::canonicalize(&staged_path)?,
            staged_helper,
            restored_old_copy,
        )),
        // CDHash ambiguity cannot identify which immutable helper is running.
        _ => Err(io::Error::from(io::ErrorKind::PermissionDenied)),
    }
}

fn context_error(error: ContextError) -> io::Error {
    let kind = match error {
        ContextError::InvalidJournal => io::ErrorKind::InvalidData,
        ContextError::InvalidTransactionIdentity => io::ErrorKind::InvalidData,
        ContextError::InvalidHelperRecord => io::ErrorKind::InvalidData,
        ContextError::WrongChannel => io::ErrorKind::InvalidInput,
        ContextError::JournalChanged
        | ContextError::TransactionReplaced
        | ContextError::InstallationChanged
        | ContextError::HelperMismatch
        | ContextError::OperationDenied => io::ErrorKind::PermissionDenied,
    };
    io::Error::new(kind, format!("macOS recovery context rejected: {error:?}"))
}

/// The macOS channel's filesystem operations. Transaction ordering, journal
/// phases, retry limits and recovery decisions remain in the shared Engine.
/// This adapter keeps the old signed bundle as a verified backup and uses the
/// same-volume swap primitive for both commit and restore.
pub struct MacChannelOps {
    ops: MacOps,
    target_bundle_path: PathBuf,
    transaction_dir: PathBuf,
    work: File,
    dmg_path: PathBuf,
    metadata: Option<VerifiedDmgMetadata>,
    quarantine: Option<Vec<u8>>,
    tx_id: TxId,
    old_version: String,
    identity: MacInstallIdentity,
    authorization: Option<MacBoundaryAuthorizer>,
    recovery_context: Option<RecoveryContext>,
    recovery_journal: Option<Journal>,
    /// Positive or unreadable Homebrew evidence forbids every AUM write over
    /// the installation: staging, backup, swap and restore (no mutation; the
    /// Engine reports `Broken` for a restore and the evidence is kept).
    /// Always present (see [`default_homebrew_probe`]).
    homebrew: HomebrewProbe,
}

const BACKUP_DIGEST_FILE: &str = "backup.sha256";
const SWAP_STATE_FILE: &str = "swap-state.json";
const RESTORE_BUNDLE_NAME: &str = "restore.app";
const RECOVERY_IDENTITY_FILE: &str = "recovery-identity.json";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RecoverySwapState {
    schema: u32,
    tx_id: String,
    old: FileIdentity,
    staged: FileIdentity,
    backup_digest: [u8; 32],
}

fn recovery_swap_fingerprint(state: &RecoverySwapState) -> io::Result<[u8; 32]> {
    let bytes =
        serde_json::to_vec(state).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    Ok(Sha256::digest(bytes).into())
}

fn read_recovery_swap_state(work: &File, journal: &Journal) -> io::Result<RecoverySwapState> {
    let bytes = read_file_at(work, SWAP_STATE_FILE, 1024)?
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let state: RecoverySwapState =
        serde_json::from_slice(&bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    if state.schema != 2
        || state.tx_id != journal.tx_id.as_str()
        || state.old.device == 0
        || state.old.inode == 0
        || state.staged.device == 0
        || state.staged.inode == 0
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(state)
}

fn parse_backup_digest(bytes: &[u8]) -> io::Result<[u8; 32]> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut digest = [0; 32];
    for (index, pair) in text.as_bytes().chunks_exact(2).enumerate() {
        digest[index] = u8::from_str_radix(
            std::str::from_utf8(pair).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?,
            16,
        )
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    }
    Ok(digest)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedRecoveryIdentity {
    schema: u32,
    tx_id: String,
    transaction: FileIdentity,
    installation: MacInstallIdentity,
    old_bundle: FileIdentity,
    staged_bundle: FileIdentity,
    old_helper: PersistedHelperIdentity,
    new_helper: PersistedHelperIdentity,
}

fn write_recovery_identity(
    work: &File,
    tx_id: &TxId,
    installation: &MacInstallIdentity,
    old_bundle: FileIdentity,
    staged_bundle: FileIdentity,
    old_helper: &VerifiedHelperIdentity,
    new_helper: &VerifiedHelperIdentity,
) -> io::Result<()> {
    let record = PersistedRecoveryIdentity {
        schema: 2,
        tx_id: tx_id.as_str().to_owned(),
        transaction: identity(work)?,
        installation: installation.clone(),
        old_bundle,
        staged_bundle,
        old_helper: old_helper.to_persisted(),
        new_helper: new_helper.to_persisted(),
    };
    let bytes =
        serde_json::to_vec(&record).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    write_file_at(work, RECOVERY_IDENTITY_FILE, &bytes).map_err(io::Error::other)
}

fn read_recovery_identity(work: &File, journal: &Journal) -> io::Result<PersistedRecoveryIdentity> {
    let bytes = read_file_at(work, RECOVERY_IDENTITY_FILE, MAX_PRIVATE_FILE)?
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let record: PersistedRecoveryIdentity =
        serde_json::from_slice(&bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    if record.schema != 2
        || record.tx_id != journal.tx_id.as_str()
        || record.transaction != identity(work)?
        || record.installation.canonical_bundle_path().is_empty()
        || record.transaction.device == 0
        || record.transaction.inode == 0
        || record.old_bundle.device == 0
        || record.old_bundle.inode == 0
        || record.staged_bundle.device == 0
        || record.staged_bundle.inode == 0
        || (!journal.backup_complete()
            && !(journal.phase == JournalPhase::Healthy && journal.backup.is_none()))
        || journal.staged.is_none()
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    validate_persisted_record_consistency(journal, &record)?;
    Ok(record)
}

fn validate_persisted_record_consistency(
    journal: &Journal,
    record: &PersistedRecoveryIdentity,
) -> io::Result<()> {
    let install = &record.installation;
    let validated_installation = MacInstallIdentity::new(
        install.install_id().to_owned(),
        install.bundle_id().to_owned(),
        install.canonical_bundle_path().to_owned(),
        install.designated_requirement().to_owned(),
        install.team_id().to_owned(),
    )
    .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    if validated_installation != record.installation {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    if record.installation.bundle_id() != "com.valenticus.agent-usage-monitor"
        || record.installation.designated_requirement().is_empty()
        || record.old_helper.version != journal.from_version
        || record.new_helper.version != journal.to_version
        || record.old_helper.bundle_id != record.installation.bundle_id()
        || record.new_helper.bundle_id != record.installation.bundle_id()
        || record.old_helper.team_id != record.installation.team_id()
        || record.new_helper.team_id != record.installation.team_id()
        || record.old_helper.designated_requirement != record.installation.designated_requirement()
        || record.new_helper.designated_requirement != record.installation.designated_requirement()
        || record.old_helper.architecture != record.new_helper.architecture
        || record.old_helper.device != record.old_bundle.device
        || record.new_helper.device != record.staged_bundle.device
    {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let expected_arch = match journal.channel {
        Channel::MacDmgIntel => "x86_64",
        Channel::MacDmgArm64 => "arm64",
        _ => return Err(io::Error::from(io::ErrorKind::InvalidData)),
    };
    if record.old_helper.architecture != expected_arch
        || record.new_helper.architecture != expected_arch
    {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    record.old_helper.validate().map_err(context_error)?;
    record.new_helper.validate().map_err(context_error)?;
    let expected = expected_backup_name(journal.channel, &journal.from_version, &journal.tx_id)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    if journal
        .backup
        .as_ref()
        .is_some_and(|backup| backup.location != expected || !backup.complete)
        || (journal.backup.is_none() && journal.phase != JournalPhase::Healthy)
    {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    Ok(())
}

fn validate_recorded_bundle_pair(
    work: &File,
    journal: &Journal,
    target_bundle: &Path,
    record: &PersistedRecoveryIdentity,
) -> io::Result<()> {
    let bytes = read_file_at(work, SWAP_STATE_FILE, 1024)?
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let state: RecoverySwapState =
        serde_json::from_slice(&bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    if state.schema != 2
        || state.tx_id != journal.tx_id.as_str()
        || state.old != record.old_bundle
        || state.staged != record.staged_bundle
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let target_id = identity(&open_directory_no_follow(target_bundle)?)?;
    let stage_id = identity(&open_dir_at(work.as_raw_fd(), &c_name(STAGED_BUNDLE)?)?)?;
    validate_swap_slots(journal, target_bundle, work, record, target_id, stage_id)
}

fn ledger_contains_identity(
    work: &File,
    tx_id: &TxId,
    name: &str,
    kind: NodeKind,
    root: FileIdentity,
) -> io::Result<bool> {
    let Some(ledger) = ledger_read_bound(work, tx_id)? else {
        return Ok(false);
    };
    Ok(ledger
        .entries
        .iter()
        .find(|entry| entry.name == name)
        .is_some_and(|entry| {
            entry
                .variants
                .iter()
                .any(|variant| variant.kind == kind && variant.root == root)
        }))
}

fn validate_swap_slots(
    journal: &Journal,
    target_bundle: &Path,
    work: &File,
    record: &PersistedRecoveryIdentity,
    target_id: FileIdentity,
    stage_id: FileIdentity,
) -> io::Result<()> {
    let transaction_dir = target_bundle
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
        .join(format!(".aum-{}", journal.tx_id.as_str()));
    let restore_path = transaction_dir.join(RESTORE_BUNDLE_NAME);
    let restore_stat = stat_at(work.as_raw_fd(), &c_name(RESTORE_BUNDLE_NAME)?)?;
    if restore_stat.is_some_and(|(kind, _)| kind != NodeKind::Dir) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let restore_id = restore_stat.map(|(_, id)| id);
    let restored_old_copy = target_id != record.old_bundle
        && target_id != record.staged_bundle
        && stage_id == record.old_bundle
        && restore_id == Some(record.staged_bundle)
        && matches!(
            journal.phase,
            JournalPhase::RollingBack | JournalPhase::RolledBack
        );
    let unswapped = target_id == record.old_bundle && stage_id == record.staged_bundle;
    let forward_swapped = target_id == record.staged_bundle && stage_id == record.old_bundle;
    if unswapped {
        if target_bundle != Path::new(record.installation.canonical_bundle_path())
            || !matches!(
                journal.phase,
                JournalPhase::Prepared
                    | JournalPhase::WaitingForExit
                    | JournalPhase::Installing
                    | JournalPhase::RollingBack
                    | JournalPhase::RolledBack
                    | JournalPhase::Failed
            )
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
    } else if forward_swapped {
        // After the forward exchange, the stable objects move between names.
        if target_bundle != Path::new(record.installation.canonical_bundle_path())
            || !matches!(
                journal.phase,
                JournalPhase::Installing
                    | JournalPhase::Installed
                    | JournalPhase::RollingBack
                    | JournalPhase::Healthy
                    | JournalPhase::RolledBack
            )
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
    } else if restored_old_copy {
        // After the reverse exchange, target is the verified backup copy,
        // the transaction slot retains the original old object, and
        // restore.app holds the original staged/new object.
        if target_bundle != Path::new(record.installation.canonical_bundle_path()) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
    } else {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    if unswapped || forward_swapped {
        let (target_expected, stage_expected) = if unswapped {
            (&record.old_helper, &record.new_helper)
        } else {
            (&record.new_helper, &record.old_helper)
        };
        let target_capture = capture_recovery_helper(journal, &record.installation, target_bundle)?;
        let stage_path = transaction_dir.join(STAGED_BUNDLE);
        let stage_capture = capture_recovery_helper(journal, &record.installation, &stage_path)?;
        if target_capture.1 != target_id
            || !target_capture.0.same_executable(target_expected)
            || stage_capture.1 != stage_id
            || !stage_capture.0.same_executable(stage_expected)
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        if let Some((_, id)) = restore_stat {
            if !ledger_contains_identity(
                work,
                &journal.tx_id,
                RESTORE_BUNDLE_NAME,
                NodeKind::Dir,
                id,
            )? {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
        }
    }
    // The complete old backup is derived from the validated journal name and
    // must retain the transaction's recorded content digest before use.
    let backup_name = expected_backup_name(journal.channel, &journal.from_version, &journal.tx_id)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    let backup_name = format!("{}.app", backup_name.as_str());
    let backup_path = transaction_dir.join(&backup_name);
    let backup_stat = stat_at(work.as_raw_fd(), &c_name(&backup_name)?)?;
    if backup_stat.is_some_and(|(kind, _)| kind != NodeKind::Dir) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let backup_id = backup_stat.map(|(_, id)| id);
    let swap = read_recovery_swap_state(work, journal)?;
    let digest_bytes = read_file_at(work, BACKUP_DIGEST_FILE, 64)?;
    let artifact_digest = digest_bytes
        .as_ref()
        .map(|bytes| parse_backup_digest(bytes))
        .transpose()?;
    if artifact_digest.is_some_and(|digest| digest != swap.backup_digest) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let cleanup_phase = journal.phase == JournalPhase::Healthy;
    let backup_digest = if cleanup_phase {
        match (journal.backup.is_some(), backup_id, digest_bytes.is_some()) {
            // Engine cleanup can be interrupted after removing either object.
            // An extant backup must still be a ledger-owned object; when the
            // digest file is absent, a complete copy is checked against the
            // digest embedded in the transaction swap record.
            (true, None, _) => swap.backup_digest,
            (true, Some(id), _) | (false, Some(id), _) => {
                if !ledger_contains_identity(work, &journal.tx_id, &backup_name, NodeKind::Dir, id)?
                {
                    return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                }
                if let Some(bytes) = digest_bytes.as_ref() {
                    let digest = parse_backup_digest(bytes)?;
                    if digest != swap.backup_digest {
                        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                    }
                }
                swap.backup_digest
            }
            (false, None, false) => swap.backup_digest,
            (false, None, true) => {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
        }
    } else {
        if journal.backup.is_none() || backup_id.is_none() || digest_bytes.is_none() {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let id = backup_id.expect("checked above");
        if !ledger_contains_identity(work, &journal.tx_id, &backup_name, NodeKind::Dir, id)? {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        parse_backup_digest(digest_bytes.as_ref().expect("checked above"))?
    };
    if backup_id.is_some() {
        let actual = bundle_digest(&backup_path);
        if journal.phase != JournalPhase::Healthy
            && actual.as_ref().is_ok_and(|digest| *digest != backup_digest)
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        // If the digest artifact was already removed, only a complete backup
        // that still matches the stable swap-state digest is acceptable. A
        // partially removed bundle can resume only while its digest record is
        // still present and the ledger proves every remaining object.
        if cleanup_phase
            && digest_bytes.is_none()
            && !actual.is_ok_and(|digest| digest == backup_digest)
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
    }
    if !cleanup_phase && journal.backup.is_none() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    if cleanup_phase && journal.backup.is_none() && (backup_id.is_some() || digest_bytes.is_some())
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    if swap.old != record.old_bundle
        || swap.staged != record.staged_bundle
        || swap.backup_digest != backup_digest
        || (backup_id.is_some()
            && journal.phase != JournalPhase::Healthy
            && bundle_digest(&backup_path)? != backup_digest)
        || (restored_old_copy && bundle_digest(target_bundle)? != backup_digest)
        || backup_id == Some(record.old_bundle)
        || record.transaction != identity(work)?
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    if restored_old_copy {
        let target_old = capture_recovery_helper(journal, &record.installation, target_bundle)?;
        if !target_old.0.same_code_identity(&record.old_helper) || target_old.1 == record.old_bundle
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let stage_path = transaction_dir.join(STAGED_BUNDLE);
        let stage_old = capture_recovery_helper(journal, &record.installation, &stage_path)?;
        if stage_old.1 != record.old_bundle || !stage_old.0.same_executable(&record.old_helper) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let restore_new = capture_recovery_helper(journal, &record.installation, &restore_path)?;
        if restore_new.1 != record.staged_bundle
            || !restore_new.0.same_executable(&record.new_helper)
            || !ledger_contains_identity(
                work,
                &journal.tx_id,
                RESTORE_BUNDLE_NAME,
                NodeKind::Dir,
                record.staged_bundle,
            )?
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
    } else if restore_id == Some(record.staged_bundle) {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(())
}

impl MacChannelOps {
    fn authorize_recovery_operation(
        &self,
        journal: &Journal,
        operation: RecoveryOperation,
    ) -> io::Result<()> {
        let Some(context) = &self.recovery_context else {
            return Ok(());
        };
        let (bundle_id, team_id, requirement, running_cdhash) =
            MacOps::trusted_self_code_identity()?;
        if bundle_id != self.identity.bundle_id()
            || team_id != self.identity.team_id()
            || requirement != self.identity.designated_requirement()
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let persisted = read_recovery_identity(&self.work, journal)?;
        let state = read_recovery_swap_state(&self.work, journal)?;
        validate_recorded_bundle_pair(&self.work, journal, &self.target_bundle_path, &persisted)?;
        let (helper_bundle, expected_helper_record, restored_old_copy) =
            derive_running_helper_slot(
                journal,
                &self.target_bundle_path,
                &self.work,
                &persisted,
                &state,
                &running_cdhash,
            )?;
        let (helper, root_id, captured_bundle_path) =
            capture_recovery_helper(journal, &self.identity, &helper_bundle)?;
        if captured_bundle_path != helper_bundle
            || identity(&open_directory_no_follow(&helper_bundle)?)? != root_id
        {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        if !(if restored_old_copy {
            helper.same_code_identity(expected_helper_record)
        } else {
            helper.same_executable(expected_helper_record)
        }) || running_cdhash != helper.to_persisted().cdhash
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let work_id = identity(&self.work)?;
        let swap_fingerprint = recovery_swap_fingerprint(&state)?;
        let terminal_cleanup =
            operation == RecoveryOperation::Cleanup && journal.phase.is_terminal();
        if persisted.installation != self.identity
            || swap_fingerprint == [0; 32]
            || (swap_fingerprint != context.swap_fingerprint() && !terminal_cleanup)
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        context
            .authorize_operation(
                journal,
                work_id.device,
                work_id.inode,
                &self.identity,
                &helper,
                helper.version(),
                operation,
                if terminal_cleanup {
                    context.swap_fingerprint()
                } else {
                    swap_fingerprint
                },
            )
            .map_err(context_error)
    }

    fn from_prepared(
        prepared: PreparedBundle,
        old_version: String,
        identity: MacInstallIdentity,
        authorization: MacBoundaryAuthorizer,
    ) -> io::Result<Self> {
        if authorization.expected_identity != identity {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        prepared.into_channel_ops(old_version, identity, authorization)
    }

    /// Reconstructs the forward adapter after the app has staged the verified
    /// bundle and durable recovery ledger and handed the transaction to its
    /// helper. This validates the owned artifacts in place and never stages
    /// or replaces them a second time.
    fn for_forward_handoff(
        journal: &Journal,
        transaction_dir: &Path,
        metadata: VerifiedDmgMetadata,
        identity: MacInstallIdentity,
        authorization: MacBoundaryAuthorizer,
    ) -> io::Result<Self> {
        if journal.phase != JournalPhase::WaitingForExit
            || journal.tx_id != metadata.tx_id
            || journal.channel != metadata.channel
            || journal.to_version != metadata.version
            || authorization.expected_identity != identity
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let expected_dir = Path::new(identity.canonical_bundle_path())
            .parent()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?
            .join(format!(".aum-{}", journal.tx_id.as_str()));
        if transaction_dir != expected_dir {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let staged = transaction_dir.join("Agent Usage Monitor.app");
        let dmg = transaction_dir.join("verified.dmg");
        verify_bundle_contents(&staged, &identity, &metadata)?;
        verify_staged_dmg(&dmg, &metadata)?;
        let quarantine = quarantine_xattr(&staged)?;
        let mut operations = Self::build_for_recovery(journal, identity, Some(authorization))?;
        operations.metadata = Some(metadata);
        operations.quarantine = quarantine;
        operations.recovery_journal = Some(journal.clone());
        Ok(operations)
    }

    /// Reconstructs the channel operations around an interrupted journal so
    /// the shared Engine's existing `recover_on_start` policy can decide
    /// whether to discard, restore or mark the transaction broken.
    #[cfg(test)]
    pub fn for_recovery(
        journal: &Journal,
        identity: MacInstallIdentity,
        authorization: MacBoundaryAuthorizer,
    ) -> io::Result<Self> {
        Self::build_for_recovery(journal, identity, Some(authorization))
    }

    fn build_for_recovery(
        journal: &Journal,
        identity: MacInstallIdentity,
        authorization: Option<MacBoundaryAuthorizer>,
    ) -> io::Result<Self> {
        journal
            .validate()
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        if !matches!(journal.channel, Channel::MacDmgIntel | Channel::MacDmgArm64)
            || identity.canonical_bundle_path().is_empty()
            || authorization
                .as_ref()
                .is_some_and(|authorization| authorization.expected_identity != identity)
        {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let target_bundle_path = PathBuf::from(identity.canonical_bundle_path());
        let target_parent = target_bundle_path
            .parent()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let transaction_dir = target_parent.join(format!(".aum-{}", journal.tx_id.as_str()));
        let work = open_private_transaction_root(&transaction_dir)?;
        // The pre-F1 test/legacy recovery entry point can encounter a Healthy
        // terminal journal created before `recovery-identity.json` existed.
        // It may still construct the Engine adapter, but cleanup below will
        // retain the backup unless the record and ledger independently prove
        // ownership. Scoped production recovery never takes this exception.
        let legacy_healthy = authorization.is_some() && journal.phase == JournalPhase::Healthy;
        let identity_check = read_recovery_identity(&work, journal).and_then(|persisted| {
            if persisted.installation != identity {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            validate_recorded_bundle_pair(&work, journal, &target_bundle_path, &persisted)
        });
        if let Err(error) = identity_check
            && !legacy_healthy
        {
            return Err(error);
        }
        let authorization_homebrew = authorization
            .as_ref()
            .map(|authorization| authorization.homebrew.clone())
            .unwrap_or_else(default_homebrew_probe);
        let staged_parent = work.try_clone()?;
        let ops = MacOps::from_pinned(
            open_private_root(target_parent)?,
            staged_parent,
            c_name("Agent Usage Monitor.app")?,
            c_name("Agent Usage Monitor.app")?,
        )?;
        Ok(Self {
            ops,
            target_bundle_path,
            dmg_path: transaction_dir.join("verified.dmg"),
            transaction_dir,
            work,
            metadata: None,
            quarantine: None,
            tx_id: journal.tx_id.clone(),
            old_version: journal.from_version.clone(),
            identity,
            authorization,
            recovery_context: None,
            recovery_journal: Some(journal.clone()),
            homebrew: authorization_homebrew,
        })
    }

    /// Builds recovery operations only when the invoking executable is the
    /// fixed, strictly verified executable in this installation bundle and
    /// the journal, transaction directory and helper identities agree.
    pub fn for_recovery_scoped(journal: &Journal, transaction_dir: &Path) -> io::Result<Self> {
        journal
            .validate()
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        let work = open_private_transaction_root(transaction_dir)?;
        let persisted = read_recovery_identity(&work, journal)?;
        let installation = persisted.installation.clone();
        let target_bundle_path = PathBuf::from(installation.canonical_bundle_path());
        let target_parent = target_bundle_path
            .parent()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let expected_transaction_dir =
            target_parent.join(format!(".aum-{}", journal.tx_id.as_str()));
        if transaction_dir != expected_transaction_dir {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let (bundle_id, team_id, requirement, running_cdhash) =
            MacOps::trusted_self_code_identity()?;
        if bundle_id != installation.bundle_id()
            || team_id != installation.team_id()
            || requirement != installation.designated_requirement()
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let state = read_recovery_swap_state(&work, journal)?;
        validate_recorded_bundle_pair(&work, journal, &target_bundle_path, &persisted)
            .map_err(|_| io::Error::from(io::ErrorKind::PermissionDenied))?;
        let (helper_bundle, expected_helper_record, restored_old_copy) =
            derive_running_helper_slot(
                journal,
                &target_bundle_path,
                &work,
                &persisted,
                &state,
                &running_cdhash,
            )?;
        let (helper, root_id, captured_bundle_path) =
            capture_recovery_helper(journal, &installation, &helper_bundle)?;
        if captured_bundle_path != helper_bundle
            || identity(&open_directory_no_follow(&helper_bundle)?)? != root_id
            || !(if restored_old_copy {
                helper.same_code_identity(expected_helper_record)
            } else {
                helper.same_executable(expected_helper_record)
            })
            || running_cdhash != helper.to_persisted().cdhash
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let work_id = identity(&work)?;
        let swap_fingerprint = recovery_swap_fingerprint(&state)?;
        if persisted.installation != installation {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let context = RecoveryContext::reconstruct_for_transaction(
            journal,
            work_id.device,
            work_id.inode,
            installation.clone(),
            helper.clone(),
            persisted.old_helper,
            persisted.new_helper,
            swap_fingerprint,
            helper.version().to_owned(),
            RecoveryFileIdentity {
                device: helper.device(),
                inode: helper.inode(),
            },
        )
        .map_err(context_error)?;
        context
            .authorize_resume(
                journal,
                work_id.device,
                work_id.inode,
                &installation,
                &helper,
                swap_fingerprint,
            )
            .map_err(context_error)?;

        let mut operations = Self::build_for_recovery(journal, installation, None)?;
        operations.recovery_context = Some(context);
        operations.recovery_journal = Some(journal.clone());
        Ok(operations)
    }

    /// Cleans this transaction's directory once its journal is terminal
    /// (after `Healthy`, `RolledBack` or `Failed`). Repeatable; a non-terminal
    /// journal keeps the backup recovery needs.
    pub fn cleanup_finished(&self, journal: &Journal) -> io::Result<CleanupOutcome> {
        if journal.tx_id != self.tx_id {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        // A prior successful cleanup has already removed the transaction
        // directory. The operation is idempotent and need not reconstruct
        // authority from artifacts that no longer exist.
        match std::fs::symlink_metadata(&self.transaction_dir) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(CleanupOutcome::NotPresent);
            }
            Err(error) => return Err(error),
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            Ok(_) => {}
        }
        self.authorize_recovery_operation(journal, RecoveryOperation::Cleanup)?;
        cleanup_finished_transaction(&self.target_bundle_path, journal)
    }

    fn backup_name(&self, journal: &Journal) -> Result<TxName, TxError> {
        if journal.tx_id != self.tx_id
            || journal.from_version != self.old_version
            || self.metadata.as_ref().is_some_and(|metadata| {
                metadata.tx_id != journal.tx_id || metadata.channel != journal.channel
            })
        {
            return Err(TxError::WrongPhase(journal.phase));
        }
        expected_backup_name(journal.channel, &journal.from_version, &journal.tx_id)
            .map_err(|error| TxError::Journal(JournalError::Path(error)))
    }

    fn backup_path(&self, journal: &Journal) -> Result<PathBuf, TxError> {
        // Security.framework recognizes a bundle by its `.app` extension, so
        // the backup is kept under the journal-derived name plus that suffix.
        Ok(self
            .transaction_dir
            .join(format!("{}.app", self.backup_name(journal)?.as_str())))
    }

    fn verify_signed_bundle(&self, path: &Path, version: &str) -> io::Result<()> {
        MacOps::verify_bundle_identity(
            path,
            self.identity.bundle_id(),
            self.identity.team_id(),
            self.identity.designated_requirement(),
        )?;
        if plist_string(path, "CFBundleIdentifier")? != self.identity.bundle_id()
            || plist_string(path, "CFBundleShortVersionString")? != version
            || plist_string(path, "CFBundleExecutable")? != "agent-usage-monitor"
        {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(())
    }

    fn backup_digest(&self) -> io::Result<Option<[u8; 32]>> {
        let Some(bytes) = read_file_at(&self.work, BACKUP_DIGEST_FILE, 64)? else {
            return Ok(None);
        };
        let text =
            std::str::from_utf8(&bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let mut digest = [0u8; 32];
        for (index, pair) in text.as_bytes().chunks_exact(2).enumerate() {
            let pair = std::str::from_utf8(pair)
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
            digest[index] = u8::from_str_radix(pair, 16)
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        }
        Ok(Some(digest))
    }

    fn copy_bundle(&self, source: &Path, destination: &Path) -> io::Result<()> {
        if destination.parent() != Some(self.transaction_dir.as_path()) {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let name = destination
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        copy_bundle_to_registered_root(
            &self.work,
            &self.tx_id,
            name,
            source,
            CopySourceValidation::PrivateRoot,
        )
    }

    fn copy_bundle_into_registered_root(
        &self,
        source: &Path,
        destination: &Path,
        expected_root: FileIdentity,
    ) -> io::Result<()> {
        copy_private_bundle_into_registered_root(source, destination, expected_root)
    }
}

fn run_ditto_into_directory(
    source: &Path,
    _destination: &Path,
    directory: &File,
) -> io::Result<()> {
    // `ditto` resolves its destination argument after process launch. Give it
    // the already-open directory as cwd and use `.` so replacing the pathname
    // cannot redirect writes to a different tree. fchdir runs in the child
    // after fork and before exec; the parent keeps the FD alive until wait.
    let destination_fd = directory.as_raw_fd();
    let mut command = std::process::Command::new("/usr/bin/ditto");
    command
        .args(["--rsrc", "--extattr", "--acl", "--qtn"])
        .arg(source)
        .arg(".");
    #[cfg(test)]
    let expected_payload_files = std::fs::read_dir(source.join("Contents/Resources"))
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with("aum-copy-"))
                .count()
        })
        .unwrap_or_default();
    #[cfg(test)]
    let _watch_destination = test_support::DittoWatchDestination::set(
        _destination.to_path_buf(),
        expected_payload_files,
    );
    // SAFETY: fchdir is async-signal-safe and the borrowed descriptor stays
    // open for the entire synchronous spawn/wait operation.
    unsafe {
        command.pre_exec(move || {
            if libc::fchdir(destination_fd) == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        });
    }
    run_bounded_command(&mut command)
}

impl MacChannelOps {
    /// Reads the Homebrew evidence before every restore mutation (see
    /// [`HomebrewProbe`]). Rollback needs no forward consent, but it must
    /// never overwrite an installation Homebrew now owns.
    #[cfg(test)]
    pub fn with_homebrew_probe(mut self, probe: HomebrewProbe) -> Self {
        self.homebrew = probe;
        self
    }

    /// True only while the target and the staged slot still hold the objects
    /// recorded before the swap (installed old bundle, verified new bundle).
    fn pair_is_unswapped(&self) -> bool {
        let Ok(Some(bytes)) = read_file_at(&self.work, SWAP_STATE_FILE, 1024) else {
            return false;
        };
        let Ok(state) = serde_json::from_slice::<RecoverySwapState>(&bytes) else {
            return false;
        };
        let current = |parent: &File, name: &CString| {
            open_dir_at(parent.as_raw_fd(), name)
                .and_then(|directory| identity(&directory))
                .ok()
        };
        state.schema == 2
            && state.tx_id == self.tx_id.as_str()
            && swap_pair_is_unswapped(
                (state.old, state.staged),
                current(&self.ops.target_parent, &self.ops.target_name),
                current(&self.ops.staged_parent, &self.ops.staged_name),
            )
    }
}

impl ChannelOps for MacChannelOps {
    fn app_present(&self) -> bool {
        MacOps::verify_bundle_identity(
            &self.target_bundle_path,
            self.identity.bundle_id(),
            self.identity.team_id(),
            self.identity.designated_requirement(),
        )
        .is_ok()
    }

    fn installed_version(&self) -> Result<Option<String>, TxError> {
        if self.recovery_context.is_some() {
            let journal = self
                .recovery_journal
                .as_ref()
                .ok_or_else(|| TxError::Backup("scoped recovery journal missing".into()))?;
            self.authorize_recovery_operation(journal, RecoveryOperation::Inspect)
                .map_err(|error| TxError::Backup(error.to_string()))?;
        }
        match plist_string(&self.target_bundle_path, "CFBundleShortVersionString") {
            Ok(version) => {
                self.verify_signed_bundle(&self.target_bundle_path, &version)
                    .map_err(|error| TxError::Backup(error.to_string()))?;
                Ok(Some(version))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(TxError::Backup(error.to_string())),
        }
    }

    fn create_backup(&mut self, journal: &Journal, faults: &mut Faults) -> Result<(), TxError> {
        faults.point()?;
        homebrew_allows_aum_write(&self.homebrew).map_err(TxError::NotAuthorized)?;
        let backup = self.backup_path(journal)?;
        let staged_name = c_name("Agent Usage Monitor.app")
            .map_err(|error| TxError::Backup(error.to_string()))?;
        let initial_target = identity(
            &open_directory_no_follow(&self.target_bundle_path)
                .map_err(|e| TxError::Backup(e.to_string()))?,
        )
        .map_err(|e| TxError::Backup(e.to_string()))?;
        let staged_identity = identity(
            &open_dir_at(self.work.as_raw_fd(), &staged_name)
                .map_err(|e| TxError::Backup(e.to_string()))?,
        )
        .map_err(|e| TxError::Backup(e.to_string()))?;
        if self.installed_version()?.as_deref() != Some(self.old_version.as_str()) {
            return Err(TxError::VersionRefused);
        }
        self.verify_signed_bundle(&self.target_bundle_path, &self.old_version)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        let source_digest = bundle_digest(&self.target_bundle_path)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        self.copy_bundle(&self.target_bundle_path, &backup)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        self.verify_signed_bundle(&backup, &self.old_version)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        if bundle_digest(&backup).map_err(|error| TxError::Backup(error.to_string()))?
            != source_digest
        {
            return Err(TxError::Backup("bundle backup did not match source".into()));
        }
        // Record what this transaction created (M4): the backup tree, and the
        // installed tree that a later swap moves behind the staged name.
        let tx_id = journal.tx_id.clone();
        let backup_file = backup
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| TxError::Backup("backup name is invalid".into()))?
            .to_string();
        let record = |name: &str, variant: Variant| {
            ledger_add(&self.work, &tx_id, name, variant)
                .map_err(|error| TxError::Backup(error.to_string()))
        };
        record(
            &backup_file,
            snapshot_variant(&backup).map_err(|error| TxError::Backup(error.to_string()))?,
        )?;
        let installed = snapshot_variant(&self.target_bundle_path)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        if installed.root != initial_target {
            return Err(TxError::Backup(
                "installed bundle changed during backup".into(),
            ));
        }
        record("Agent Usage Monitor.app", installed)?;
        let state = RecoverySwapState {
            schema: 2,
            tx_id: journal.tx_id.as_str().to_owned(),
            old: initial_target,
            staged: staged_identity,
            backup_digest: source_digest,
        };
        let swap_bytes =
            serde_json::to_vec(&state).map_err(|error| TxError::Backup(error.to_string()))?;
        write_file_at(&self.work, SWAP_STATE_FILE, &swap_bytes)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        write_file_at(
            &self.work,
            BACKUP_DIGEST_FILE,
            hex_digest(&source_digest).as_bytes(),
        )
        .map_err(|error| TxError::Backup(error.to_string()))?;
        for name in [SWAP_STATE_FILE, BACKUP_DIGEST_FILE] {
            ledger_register(&self.work, &tx_id, &self.transaction_dir, name)
                .map_err(|error| TxError::Backup(error.to_string()))?;
        }
        let (old_helper, old_root_id, _) =
            capture_recovery_helper(journal, &self.identity, &self.target_bundle_path)
                .map_err(|error| TxError::Backup(error.to_string()))?;
        let new_bundle = self.transaction_dir.join(STAGED_BUNDLE);
        let (new_helper, new_root_id, _) =
            capture_recovery_helper(journal, &self.identity, &new_bundle)
                .map_err(|error| TxError::Backup(error.to_string()))?;
        if old_root_id != initial_target || new_root_id != staged_identity {
            return Err(TxError::Backup(
                "bundle identity changed while capturing recovery provenance".into(),
            ));
        }
        write_recovery_identity(
            &self.work,
            &tx_id,
            &self.identity,
            initial_target,
            staged_identity,
            &old_helper,
            &new_helper,
        )
        .map_err(|error| TxError::Backup(error.to_string()))?;
        ledger_register(
            &self.work,
            &tx_id,
            &self.transaction_dir,
            RECOVERY_IDENTITY_FILE,
        )
        .map_err(|error| TxError::Backup(error.to_string()))?;
        faults.point()?;
        Ok(())
    }

    fn remove_backup(&self, journal: &Journal) {
        // `remove_backup` is also used by the shared Engine for failed
        // preparation, where its established contract is best effort. Healthy
        // recovery uses `remove_backup_checked` below and does not advance the
        // journal if cleanup cannot be proven complete.
        if self.recovery_context.is_some() || journal.phase == JournalPhase::Healthy {
            let _ = self.remove_backup_checked(journal);
            return;
        }
        if self
            .authorize_recovery_operation(journal, RecoveryOperation::RemoveBackup)
            .is_err()
        {
            return;
        }
        if let Ok(path) = self.backup_path(journal) {
            let backup_name = path.file_name().and_then(|name| name.to_str());
            let Some(backup_name) = backup_name else {
                return;
            };
            if !matches!(
                remove_backup_with_ledger(&self.work, &journal.tx_id, backup_name),
                Ok(true)
            ) {
                cleanup_deferred(&journal.tx_id, "backup_removal_deferred");
            }
        }
    }

    fn remove_backup_checked(&self, journal: &Journal) -> Result<bool, TxError> {
        if journal.phase != JournalPhase::Healthy || journal.tx_id != self.tx_id {
            return Err(TxError::WrongPhase(journal.phase));
        }
        self.authorize_recovery_operation(journal, RecoveryOperation::RemoveBackup)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        let strict_scoped = self.recovery_context.is_some();
        let persisted = match read_recovery_identity(&self.work, journal) {
            Ok(persisted) => persisted,
            Err(error) if !strict_scoped => {
                cleanup_deferred(
                    &journal.tx_id,
                    match error.kind() {
                        io::ErrorKind::NotFound => "recovery_identity_missing",
                        io::ErrorKind::InvalidData => "recovery_identity_malformed",
                        _ => "recovery_identity_unreadable_or_foreign",
                    },
                );
                return Ok(false);
            }
            Err(error) => return Err(TxError::Backup(error.to_string())),
        };

        let ledger = match ledger_read_bound(&self.work, &journal.tx_id) {
            Ok(Some(ledger)) => ledger,
            Ok(None) if !strict_scoped => {
                cleanup_deferred(&journal.tx_id, "ledger_missing");
                return Ok(false);
            }
            Err(error) if !strict_scoped => {
                let ledger_is_private =
                    std::fs::symlink_metadata(self.transaction_dir.join(LEDGER_FILE))
                        .is_ok_and(|metadata| is_private_file(&metadata));
                cleanup_deferred(
                    &journal.tx_id,
                    match error.kind() {
                        io::ErrorKind::InvalidData => "ledger_malformed",
                        io::ErrorKind::PermissionDenied if ledger_is_private => "ledger_foreign",
                        _ => "ledger_unreadable",
                    },
                );
                return Ok(false);
            }
            Ok(None) => {
                return Err(TxError::Backup(
                    "transaction cleanup ledger is missing".into(),
                ));
            }
            Err(error) => return Err(TxError::Backup(error.to_string())),
        };

        if let Err(error) =
            validate_recorded_bundle_pair(&self.work, journal, &self.target_bundle_path, &persisted)
        {
            if !strict_scoped {
                // Legacy Healthy transactions may predate the identity record
                // or ledger. Keep their artifacts, leave journal metadata
                // intact, and let the terminal journal admit later updates.
                cleanup_deferred(&journal.tx_id, "bundle_pair_validation_failed");
                return Ok(false);
            }
            return Err(TxError::Backup(error.to_string()));
        }

        let backup_name = format!("{}.app", self.backup_name(journal)?.as_str());
        let backup_stat = stat_at(
            self.work.as_raw_fd(),
            &c_name(&backup_name).map_err(|error| TxError::Backup(error.to_string()))?,
        )
        .map_err(|error| TxError::Backup(error.to_string()))?;
        let digest_stat = stat_at(
            self.work.as_raw_fd(),
            &c_name(BACKUP_DIGEST_FILE).map_err(|error| TxError::Backup(error.to_string()))?,
        )
        .map_err(|error| TxError::Backup(error.to_string()))?;

        // A None record is only valid after both artifacts are gone. This
        // prevents cleanup authority from adopting a leftover/substituted tree.
        if journal.backup.is_none() && (backup_stat.is_some() || digest_stat.is_some()) {
            return Err(TxError::Backup(
                "Healthy backup=None has residual cleanup artifacts".into(),
            ));
        }

        if let Some((kind, _)) = backup_stat {
            if kind != NodeKind::Dir {
                return Err(TxError::Backup(
                    "backup artifact is not the recorded directory".into(),
                ));
            }
            let entry = ledger
                .entries
                .iter()
                .find(|entry| entry.name == backup_name)
                .ok_or_else(|| {
                    TxError::Backup("backup is absent from transaction ledger".into())
                })?;
            if !remove_recorded_entry(&self.work, &journal.tx_id, &backup_name, entry)
                .map_err(|error| TxError::Backup(error.to_string()))?
            {
                return Err(TxError::Backup(
                    "backup contains an unknown or substituted object".into(),
                ));
            }
        }

        if let Some((kind, _)) = digest_stat {
            if kind != NodeKind::File {
                return Err(TxError::Backup(
                    "backup digest is not the recorded regular file".into(),
                ));
            }
            let entry = ledger
                .entries
                .iter()
                .find(|entry| entry.name == BACKUP_DIGEST_FILE)
                .ok_or_else(|| {
                    TxError::Backup("backup digest is absent from transaction ledger".into())
                })?;
            if !remove_recorded_entry(&self.work, &journal.tx_id, BACKUP_DIGEST_FILE, entry)
                .map_err(|error| TxError::Backup(error.to_string()))?
            {
                return Err(TxError::Backup(
                    "backup digest is substituted or not transaction-owned".into(),
                ));
            }
        }
        Ok(true)
    }

    fn backup_loadable(&self, journal: &Journal) -> Result<bool, TxError> {
        self.authorize_recovery_operation(journal, RecoveryOperation::Inspect)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        let Ok(backup) = self.backup_path(journal) else {
            return Ok(false);
        };
        let expected = match self.backup_digest() {
            Ok(Some(digest)) => digest,
            Ok(None) | Err(_) => return Ok(false),
        };
        if self
            .verify_signed_bundle(&backup, &journal.from_version)
            .is_err()
        {
            return Ok(false);
        }
        // A crash after the recovery swap but before the terminal journal
        // write leaves a fresh restore inode. Its verified bundle fingerprint
        // is the idempotent completion signal; no further swap is needed.
        match self.matches_backup(journal) {
            Ok(true) => {
                return Ok(bundle_digest(&backup).is_ok_and(|actual| actual == expected));
            }
            Ok(false) | Err(TxError::Backup(_)) => {}
            Err(error) => return Err(error),
        }
        let state = read_recovery_swap_state(&self.work, journal)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        let old_identity = state.old;
        let staged_identity = state.staged;
        let target_file = match open_directory_no_follow(&self.target_bundle_path) {
            Ok(file) => file,
            Err(_) => return Ok(false),
        };
        let target_id = match identity(&target_file) {
            Ok(id) => id,
            Err(_) => return Ok(false),
        };
        let slot = match open_dir_at(
            self.work.as_raw_fd(),
            &c_name("Agent Usage Monitor.app")
                .map_err(|error| TxError::Backup(error.to_string()))?,
        ) {
            Ok(file) => file,
            Err(_) => return Ok(false),
        };
        let slot_id = match identity(&slot) {
            Ok(id) => id,
            Err(_) => return Ok(false),
        };
        if !((target_id == old_identity && slot_id == staged_identity)
            || (target_id == staged_identity && slot_id == old_identity))
        {
            return Ok(false);
        }
        Ok(bundle_digest(&backup).is_ok_and(|actual| actual == expected))
    }

    fn restore_backup(&mut self, journal: &Journal, faults: &mut Faults) -> Result<(), TxError> {
        self.authorize_recovery_operation(journal, RecoveryOperation::Restore)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        faults.point()?;
        // Validate the full target/stage/restore topology before touching any
        // transaction object. In particular, a completed reverse exchange is
        // identified by stable IDs plus the verified backup digest and ledger,
        // not merely by the presence of restore.app.
        if self.matches_backup(journal)? {
            return Ok(());
        }
        // The restore is about to write: Homebrew ownership wins, no mutation.
        homebrew_allows_aum_write(&self.homebrew).map_err(TxError::Backup)?;
        if !self.backup_loadable(journal)? {
            return Err(TxError::Backup(
                "macOS bundle backup is not loadable".into(),
            ));
        }
        let persisted = read_recovery_identity(&self.work, journal)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        validate_recorded_bundle_pair(&self.work, journal, &self.target_bundle_path, &persisted)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        let state = read_recovery_swap_state(&self.work, journal)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        let target = open_directory_no_follow(&self.target_bundle_path)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        let target_identity =
            identity(&target).map_err(|error| TxError::Backup(error.to_string()))?;
        let staged_slot = open_dir_at(
            self.work.as_raw_fd(),
            &c_name(STAGED_BUNDLE).map_err(|error| TxError::Backup(error.to_string()))?,
        )
        .map_err(|error| TxError::Backup(error.to_string()))?;
        let slot_identity =
            identity(&staged_slot).map_err(|error| TxError::Backup(error.to_string()))?;
        if target_identity != state.staged || slot_identity != state.old {
            return Err(TxError::Backup(
                "target and transaction slot are not the verified forward-swapped pair".into(),
            ));
        }

        let backup = self.backup_path(journal)?;
        let restore = self.transaction_dir.join(RESTORE_BUNDLE_NAME);
        let mut restore_stat = stat_at(
            self.work.as_raw_fd(),
            &c_name(RESTORE_BUNDLE_NAME).map_err(|error| TxError::Backup(error.to_string()))?,
        )
        .map_err(|error| TxError::Backup(error.to_string()))?;
        // Resume an interrupted same-parent quarantine before creating or
        // trusting a restore root. The ledger maps the deterministic quarantine
        // name to the same root inode and transaction directory identity.
        if let Some(ledger) = ledger_read_bound(&self.work, &journal.tx_id)
            .map_err(|error| TxError::Backup(error.to_string()))?
        {
            for entry in &ledger.entries {
                if let Some(variant) = entry.variants.iter().find(|variant| {
                    variant.root_owned
                        && entry.name == root_quarantine_name(RESTORE_BUNDLE_NAME, variant.root)
                }) {
                    if !resume_root_quarantine(
                        &self.work,
                        &journal.tx_id,
                        &entry.name,
                        variant.root,
                    )
                    .map_err(|error| TxError::Backup(error.to_string()))?
                    {
                        return Err(TxError::Backup(
                            "registered restore quarantine is substituted or unsafe".into(),
                        ));
                    }
                }
            }
            restore_stat = stat_at(
                self.work.as_raw_fd(),
                &c_name(RESTORE_BUNDLE_NAME).map_err(|error| TxError::Backup(error.to_string()))?,
            )
            .map_err(|error| TxError::Backup(error.to_string()))?;
        }
        let mut verified_existing_restore = false;
        if let Some((kind, root_id)) = restore_stat {
            if kind != NodeKind::Dir {
                return Err(TxError::Backup("restore object is not a directory".into()));
            }
            let ledger = ledger_read_bound(&self.work, &journal.tx_id)
                .map_err(|error| TxError::Backup(error.to_string()))?
                .ok_or_else(|| TxError::Backup("transaction cleanup ledger is missing".into()))?;
            if identity(&self.work).map_err(|error| TxError::Backup(error.to_string()))?
                != ledger.directory
            {
                return Err(TxError::Backup(
                    "transaction root identity changed during recovery".into(),
                ));
            }
            if ledger.tx_id != journal.tx_id.as_str()
                || ledger.directory
                    != identity(&self.work).map_err(|error| TxError::Backup(error.to_string()))?
            {
                return Err(TxError::Backup(
                    "transaction cleanup ledger identity mismatch".into(),
                ));
            }
            let entry = ledger
                .entries
                .iter()
                .find(|entry| entry.name == RESTORE_BUNDLE_NAME)
                .ok_or_else(|| {
                    TxError::Backup("restore object is absent from transaction ledger".into())
                })?;
            let variant = entry
                .variants
                .iter()
                .find(|variant| variant.kind == NodeKind::Dir && variant.root == root_id)
                .ok_or_else(|| TxError::Backup("restore root is substituted".into()))?;
            let quarantine_name = root_quarantine_name(RESTORE_BUNDLE_NAME, root_id);
            let quarantined = ledger.entries.iter().any(|entry| {
                entry.name == quarantine_name
                    && entry.variants.iter().any(|known| {
                        known.kind == NodeKind::Dir && known.root == root_id && known.root_owned
                    })
            });
            if quarantined {
                if !resume_root_quarantine(&self.work, &journal.tx_id, &quarantine_name, root_id)
                    .map_err(|error| TxError::Backup(error.to_string()))?
                {
                    return Err(TxError::Backup(
                        "registered restore quarantine is substituted or unsafe".into(),
                    ));
                }
                return Err(TxError::Backup(
                    "restore root was quarantined; retry recovery to recreate it".into(),
                ));
            }
            let restore_dir = open_dir_at(
                self.work.as_raw_fd(),
                &c_name(RESTORE_BUNDLE_NAME).map_err(|error| TxError::Backup(error.to_string()))?,
            )
            .map_err(|error| TxError::Backup(error.to_string()))?;
            if identity(&restore_dir).map_err(|error| TxError::Backup(error.to_string()))?
                != root_id
            {
                return Err(TxError::Backup(
                    "restore root changed during recovery".into(),
                ));
            }
            if variant.root_owned {
                if !clear_registered_root(&restore_dir, root_id)
                    .map_err(|error| TxError::Backup(error.to_string()))?
                {
                    return Err(TxError::Backup(
                        "registered partial restore contains an unsafe entry".into(),
                    ));
                }
            } else {
                let expected = self
                    .backup_digest()
                    .map_err(|error| TxError::Backup(error.to_string()))?
                    .ok_or_else(|| TxError::Backup("backup digest is missing".into()))?;
                let verified = self
                    .verify_signed_bundle(&restore, &journal.from_version)
                    .and_then(|()| {
                        if bundle_digest(&restore)? != expected {
                            return Err(io::Error::from(io::ErrorKind::InvalidData));
                        }
                        let (helper, captured_root, _) =
                            capture_recovery_helper(journal, &self.identity, &restore)?;
                        if captured_root != root_id
                            || !helper.same_code_identity(&persisted.old_helper)
                        {
                            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
                        }
                        Ok(())
                    });
                if verified.is_ok() {
                    verified_existing_restore = true;
                } else if !remove_recorded_entry(
                    &self.work,
                    &journal.tx_id,
                    RESTORE_BUNDLE_NAME,
                    entry,
                )
                .map_err(|error| TxError::Backup(error.to_string()))?
                {
                    return Err(TxError::Backup(
                        "restore object is unverified and cannot be safely removed".into(),
                    ));
                }
            }
        }
        if !verified_existing_restore {
            let root = match stat_at(
                self.work.as_raw_fd(),
                &c_name(RESTORE_BUNDLE_NAME).map_err(|error| TxError::Backup(error.to_string()))?,
            )
            .map_err(|error| TxError::Backup(error.to_string()))?
            {
                Some((NodeKind::Dir, id)) => id,
                Some(_) => {
                    return Err(TxError::Backup("restore root is not a directory".into()));
                }
                None => {
                    faults.point()?; // crash boundary A: before mkdirat
                    let created = create_private_dir_exclusive_at(&self.work, RESTORE_BUNDLE_NAME)
                        .map_err(|error| TxError::Backup(error.to_string()))?;
                    let id =
                        identity(&created).map_err(|error| TxError::Backup(error.to_string()))?;
                    faults.point()?; // boundary B: created, not yet ledgered
                    ledger_register_root_marker(
                        &self.work,
                        &journal.tx_id,
                        RESTORE_BUNDLE_NAME,
                        &created,
                    )
                    .map_err(|error| TxError::Backup(error.to_string()))?;
                    faults.point()?; // boundary C: marker durable, ditto not started
                    id
                }
            };
            self.copy_bundle_into_registered_root(&backup, &restore, root)
                .map_err(|error| TxError::Backup(error.to_string()))?;
            // E: complete copy, marker still makes an interrupted verify
            // restart deterministic; recovery clears and recopies it.
            faults.point()?;
        }
        self.verify_signed_bundle(&restore, &journal.from_version)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        let expected = self
            .backup_digest()
            .map_err(|error| TxError::Backup(error.to_string()))?
            .ok_or_else(|| TxError::Backup("macOS bundle backup digest is missing".into()))?;
        if bundle_digest(&restore).map_err(|error| TxError::Backup(error.to_string()))? != expected
        {
            return Err(TxError::Backup("restore copy differs from backup".into()));
        }
        let restore_root = identity(
            &open_dir_at(
                self.work.as_raw_fd(),
                &c_name(RESTORE_BUNDLE_NAME).map_err(|error| TxError::Backup(error.to_string()))?,
            )
            .map_err(|error| TxError::Backup(error.to_string()))?,
        )
        .map_err(|error| TxError::Backup(error.to_string()))?;
        let (restore_helper, captured_root, _) =
            capture_recovery_helper(journal, &self.identity, &restore)
                .map_err(|error| TxError::Backup(error.to_string()))?;
        if captured_root != restore_root
            || !restore_helper.same_code_identity(&persisted.old_helper)
        {
            return Err(TxError::Backup(
                "restore copy does not match the recorded old executable provenance".into(),
            ));
        }
        ledger_register(
            &self.work,
            &journal.tx_id,
            &self.transaction_dir,
            RESTORE_BUNDLE_NAME,
        )
        .map_err(|error| TxError::Backup(error.to_string()))?;
        faults.point()?; // F: copied, verified and fully snapshotted in ledger
        validate_recorded_bundle_pair(&self.work, journal, &self.target_bundle_path, &persisted)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        let target_parent = self
            .target_bundle_path
            .parent()
            .ok_or_else(|| TxError::Backup("target parent is missing".into()))?;
        // Record the exact new bundle object under its post-exchange name
        // before the rename. Recovery can then prove restore.app after a
        // crash immediately following RENAME_SWAP.
        let future_restore = snapshot_variant(&self.target_bundle_path)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        if future_restore.root != state.staged {
            return Err(TxError::Backup(
                "new target changed before reverse swap preparation".into(),
            ));
        }
        ledger_add(
            &self.work,
            &journal.tx_id,
            RESTORE_BUNDLE_NAME,
            future_restore,
        )
        .map_err(|error| TxError::Backup(error.to_string()))?;
        let mut restore_ops = MacOps::prepare(
            target_parent,
            "Agent Usage Monitor.app",
            &self.transaction_dir,
            RESTORE_BUNDLE_NAME,
        )
        .map_err(|error| TxError::Backup(error.to_string()))?;
        faults.point()?;
        restore_ops
            .commit(|| Ok(()))
            .map_err(|error| TxError::Backup(error.to_string()))?;
        faults.point()?;
        Ok(())
    }

    fn matches_backup(&self, journal: &Journal) -> Result<bool, TxError> {
        self.authorize_recovery_operation(journal, RecoveryOperation::Inspect)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        let persisted = read_recovery_identity(&self.work, journal)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        validate_recorded_bundle_pair(&self.work, journal, &self.target_bundle_path, &persisted)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        let Some(expected) = self
            .backup_digest()
            .map_err(|error| TxError::Backup(error.to_string()))?
        else {
            return Ok(false);
        };
        let backup = self.backup_path(journal)?;
        if self
            .verify_signed_bundle(&backup, &journal.from_version)
            .is_err()
            || !bundle_digest(&backup).is_ok_and(|actual| actual == expected)
        {
            return Ok(false);
        }
        if self
            .verify_signed_bundle(&self.target_bundle_path, &journal.from_version)
            .is_err()
        {
            return Ok(false);
        }
        Ok(bundle_digest(&self.target_bundle_path).is_ok_and(|actual| actual == expected))
    }

    fn installed_matches_old(&self, journal: &Journal) -> Fact {
        match self.matches_backup(journal) {
            Ok(true) => Fact::Yes,
            Ok(false) => Fact::No,
            Err(_) => Fact::Unknown,
        }
    }

    fn run_install(&mut self, request: &SetupRequest, faults: &mut Faults) -> Result<i32, TxError> {
        if self.recovery_context.is_some() {
            return Ok(1);
        }
        if request.tx_id != self.tx_id
            || request.from_version != self.old_version
            || self.metadata.as_ref().is_none_or(|metadata| {
                metadata.tx_id != request.tx_id || metadata.version != request.to_version
            })
        {
            return Ok(1);
        }
        let metadata = self.metadata.as_ref().expect("validated above");
        let staged = self.transaction_dir.join("Agent Usage Monitor.app");
        if verify_bundle_contents(&staged, &self.identity, metadata).is_err()
            || verify_staged_dmg(&self.dmg_path, metadata).is_err()
            || quarantine_xattr(&staged).ok() != Some(self.quarantine.clone())
        {
            return Ok(1);
        }
        let expected_old = match self.backup_digest() {
            Ok(Some(digest)) => digest,
            _ => return Ok(1),
        };
        // A helper restarted after the exchange pins the already reversed pair;
        // only the recorded pre-swap pair may ever be exchanged (no retry swap).
        if !self.pair_is_unswapped() {
            return Ok(1);
        }
        if homebrew_allows_aum_write(&self.homebrew).is_err() {
            return Ok(1);
        }
        let Some(authorization) = &mut self.authorization else {
            return Ok(1);
        };
        let identity = &self.identity;
        let target = &self.target_bundle_path;
        let old_version = &self.old_version;
        faults.point()?;
        let committed = self.ops.commit(|| {
            authorization.recheck()?;
            MacOps::verify_bundle_identity(
                target,
                identity.bundle_id(),
                identity.team_id(),
                identity.designated_requirement(),
            )
            .map_err(|error| error.to_string())?;
            if plist_string(target, "CFBundleShortVersionString")
                .map_err(|error| error.to_string())?
                != *old_version
                || bundle_digest(target).map_err(|error| error.to_string())? != expected_old
            {
                return Err("installed bundle changed after backup".into());
            }
            Ok(())
        });
        if committed.is_err() {
            return Ok(1);
        }
        faults.point()?;
        Ok(0)
    }

    fn cleanup_finished(&self, journal: &Journal) -> Result<(), TxError> {
        MacChannelOps::cleanup_finished(self, journal)
            .map(|_| ())
            .map_err(|error| TxError::Backup(error.to_string()))
    }

    fn install_retry_allowed(&self) -> bool {
        false
    }
}

/// The recorded pre-swap pair `(old target, staged)` against what the target
/// and the staged slot hold now; anything else (reversed, replaced, missing)
/// must never be exchanged again.
fn swap_pair_is_unswapped(
    recorded: (FileIdentity, FileIdentity),
    target: Option<FileIdentity>,
    slot: Option<FileIdentity>,
) -> bool {
    target == Some(recorded.0) && slot == Some(recorded.1)
}

fn hex_digest(digest: &[u8; 32]) -> String {
    let mut text = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

fn bundle_digest(bundle: &Path) -> io::Result<[u8; 32]> {
    let root = open_directory_no_follow(bundle)?;
    let root_identity = identity(&root)?;
    let mut digest = Sha256::new();
    digest.update(b"D");
    digest.update(root.metadata()?.mode().to_be_bytes());
    digest_xattrs(&root, &mut digest)?;
    digest_acl(&root, &mut digest)?;
    digest_directory(&root, b"", &mut digest)?;
    digest.update(*b"E");
    let after = open_directory_no_follow(bundle)?;
    if identity(&after)? != root_identity {
        return Err(io::Error::from(io::ErrorKind::Interrupted));
    }
    Ok(digest.finalize().into())
}

struct DirStream(*mut libc::DIR);

impl Drop for DirStream {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { libc::closedir(self.0) };
        }
    }
}

fn digest_directory(directory: &File, relative: &[u8], digest: &mut Sha256) -> io::Result<()> {
    let fd = unsafe { libc::dup(directory.as_raw_fd()) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        unsafe { libc::close(fd) };
        return Err(io::Error::last_os_error());
    }
    let stream = DirStream(stream);
    let mut names = Vec::new();
    loop {
        unsafe { *libc::__error() = 0 };
        let entry = unsafe { libc::readdir(stream.0) };
        if entry.is_null() {
            let error = unsafe { *libc::__error() };
            if error != 0 {
                return Err(io::Error::from_raw_os_error(error));
            }
            break;
        }
        let entry = unsafe { &*entry };
        let name = unsafe {
            std::slice::from_raw_parts(entry.d_name.as_ptr().cast::<u8>(), entry.d_namlen as usize)
        };
        if name != b"." && name != b".." {
            names.push(name.to_vec());
        }
    }
    names.sort();
    for name in names {
        let c_name = CString::new(name.as_slice())
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        if unsafe {
            libc::fstatat(
                directory.as_raw_fd(),
                c_name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let stat = unsafe { stat.assume_init() };
        let mut child_relative = relative.to_vec();
        if !child_relative.is_empty() {
            child_relative.push(b'/');
        }
        child_relative.extend_from_slice(&name);
        digest.update((child_relative.len() as u64).to_be_bytes());
        digest.update(&child_relative);
        digest.update((stat.st_mode & 0o7777).to_be_bytes());
        match stat.st_mode & libc::S_IFMT {
            libc::S_IFDIR => {
                digest.update(*b"D");
                let child_fd = unsafe {
                    libc::openat(
                        directory.as_raw_fd(),
                        c_name.as_ptr(),
                        libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECTORY | libc::O_NOFOLLOW,
                    )
                };
                if child_fd < 0 {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: openat returned a new owned descriptor.
                let child = unsafe { File::from_raw_fd(child_fd) };
                let opened = child.metadata()?;
                if opened.dev() != stat.st_dev as u64 || opened.ino() != stat.st_ino {
                    return Err(io::Error::from(io::ErrorKind::Interrupted));
                }
                digest_xattrs(&child, digest)?;
                digest_acl(&child, digest)?;
                digest_directory(&child, &child_relative, digest)?;
                digest.update(*b"E");
            }
            libc::S_IFREG => {
                digest.update(*b"F");
                let child_fd = unsafe {
                    libc::openat(
                        directory.as_raw_fd(),
                        c_name.as_ptr(),
                        libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
                    )
                };
                if child_fd < 0 {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: openat returned a new owned descriptor.
                let mut file = unsafe { File::from_raw_fd(child_fd) };
                let before = file.metadata()?;
                if before.dev() != stat.st_dev as u64 || before.ino() != stat.st_ino {
                    return Err(io::Error::from(io::ErrorKind::Interrupted));
                }
                digest_xattrs(&file, digest)?;
                digest_acl(&file, digest)?;
                digest.update(before.len().to_be_bytes());
                let mut buffer = [0u8; 64 * 1024];
                loop {
                    let read = file.read(&mut buffer)?;
                    if read == 0 {
                        break;
                    }
                    digest.update(&buffer[..read]);
                }
                let after = file.metadata()?;
                if before.dev() != after.dev()
                    || before.ino() != after.ino()
                    || before.len() != after.len()
                    || before.modified().ok() != after.modified().ok()
                {
                    return Err(io::Error::from(io::ErrorKind::Interrupted));
                }
            }
            libc::S_IFLNK => {
                digest.update(*b"L");
                let mut target = [0u8; 4096];
                let size = unsafe {
                    libc::readlinkat(
                        directory.as_raw_fd(),
                        c_name.as_ptr(),
                        target.as_mut_ptr().cast(),
                        target.len(),
                    )
                };
                if size < 0 {
                    return Err(io::Error::last_os_error());
                }
                if size as usize == target.len() {
                    return Err(io::Error::from(io::ErrorKind::InvalidData));
                }
                digest.update((size as u64).to_be_bytes());
                digest.update(&target[..size as usize]);
            }
            _ => return Err(io::Error::from(io::ErrorKind::InvalidData)),
        }
    }
    Ok(())
}

fn digest_xattrs(file: &File, digest: &mut Sha256) -> io::Result<()> {
    const MAX_XATTR_NAMES: usize = 64 * 1024;
    const MAX_XATTR_VALUE: usize = 1024 * 1024;
    let size = unsafe { libc::flistxattr(file.as_raw_fd(), std::ptr::null_mut(), 0, 0) };
    if size < 0 {
        return Err(io::Error::last_os_error());
    }
    if size as usize > MAX_XATTR_NAMES {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut names = vec![0u8; size as usize];
    let read =
        unsafe { libc::flistxattr(file.as_raw_fd(), names.as_mut_ptr().cast(), names.len(), 0) };
    if read < 0 || read as usize != names.len() {
        return Err(io::Error::last_os_error());
    }
    if !names.is_empty() && names.last() != Some(&0) {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let mut names = names
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        // macOS may rewrite its system-managed provenance record during a
        // copy. It is not quarantine; all other xattrs, including
        // `com.apple.quarantine`, remain part of the equality check.
        .filter(|name| *name != b"com.apple.provenance")
        .map(<[u8]>::to_vec)
        .collect::<Vec<_>>();
    names.sort();
    digest.update((names.len() as u64).to_be_bytes());
    for name in names {
        let c_name = CString::new(name.as_slice())
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        let size = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                c_name.as_ptr(),
                std::ptr::null_mut(),
                0,
                0,
                0,
            )
        };
        if size < 0 {
            return Err(io::Error::last_os_error());
        }
        if size as usize > MAX_XATTR_VALUE {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let mut value = vec![0u8; size as usize];
        let read = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                c_name.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
                0,
                0,
            )
        };
        if read < 0 || read as usize != value.len() {
            return Err(io::Error::last_os_error());
        }
        digest.update((name.len() as u64).to_be_bytes());
        digest.update(&name);
        digest.update((value.len() as u64).to_be_bytes());
        digest.update(&value);
    }
    Ok(())
}

fn digest_acl(file: &File, digest: &mut Sha256) -> io::Result<()> {
    unsafe { *libc::__error() = 0 };
    let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        let error = unsafe { *libc::__error() };
        if error == libc::ENOENT {
            digest.update(b"A-");
            return Ok(());
        }
        return Err(io::Error::from_raw_os_error(error));
    }
    let mut length = 0isize;
    let text = unsafe { acl_to_text(acl, &mut length) };
    if text.is_null() {
        unsafe { acl_free(acl) };
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    if !(0..=64 * 1024).contains(&length) {
        unsafe {
            acl_free(text.cast());
            acl_free(acl);
        }
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    let bytes = unsafe { std::slice::from_raw_parts(text.cast::<u8>(), length as usize) };
    digest.update(b"A+");
    digest.update((bytes.len() as u64).to_be_bytes());
    digest.update(bytes);
    unsafe {
        acl_free(text.cast());
        acl_free(acl);
    }
    Ok(())
}

fn volume_supports_swap(directory: &File) -> io::Result<bool> {
    let mut attrs = AttrList {
        bitmapcount: 5,
        reserved: 0,
        commonattr: 0,
        volattr: ATTR_VOL_INFO | ATTR_VOL_CAPABILITIES,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut buffer = [0u64; 8];
    let result = unsafe {
        fgetattrlist(
            directory.as_raw_fd(),
            &mut attrs,
            buffer.as_mut_ptr().cast(),
            std::mem::size_of_val(&buffer),
            0,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    let words = buffer.as_ptr().cast::<u32>();
    // Leading u32 is the total reply length (itself included); it must cover
    // the length word plus the 32-byte vol_capabilities_attr_t before any
    // capability word is read.
    let reply_length = unsafe { *words } as usize;
    if reply_length < 4 + VOL_CAPABILITIES_ATTR_SIZE
        || reply_length > std::mem::size_of_val(&buffer)
    {
        return Err(io::Error::from(io::ErrorKind::InvalidData));
    }
    // getattrlist returns a length followed by four capability words and
    // four validity words. The interfaces capability is element 1 in each
    // array; missing validity is not evidence of support.
    let interfaces = unsafe { *words.add(2) };
    let valid_interfaces = unsafe { *words.add(6) };
    Ok(
        valid_interfaces & VOL_CAP_INT_RENAME_SWAP != 0
            && interfaces & VOL_CAP_INT_RENAME_SWAP != 0,
    )
}

/// Test-only seams. Nothing here is compiled into a release binary.
#[cfg(test)]
mod test_support {
    use std::cell::{Cell, RefCell};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    pub(super) const BUNDLE_ID: &str = "com.valenticus.agent-usage-monitor";
    pub(super) const TEAM_ID: &str = "TESTTEAM42";
    pub(super) const DESIGNATED_REQUIREMENT: &str = "anchor apple generic and identifier \"com.valenticus.agent-usage-monitor\" and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"TESTTEAM42\"";

    /// macOS `TMPDIR` lives under the `/var` symlink, which the production code
    /// (correctly) refuses to traverse; tests therefore use the real path.
    pub(super) struct CanonicalTemp {
        _dir: tempfile::TempDir,
        path: PathBuf,
    }

    impl CanonicalTemp {
        pub(super) fn path(&self) -> &Path {
            &self.path
        }
    }

    thread_local! {
        static NATIVE_HELD: Cell<u32> = const { Cell::new(0) };
    }

    thread_local! {
        static RUNNING_IDENTITY: RefCell<Option<InjectedRunningIdentity>> = const { RefCell::new(None) };
    }

    thread_local! {
        static PROC_PIDINFO_OVERRIDE: Cell<Option<(libc::pid_t, libc::c_int)>> = const { Cell::new(None) };
    }

    pub(super) struct ProcPidInfoOverride;

    impl ProcPidInfoOverride {
        pub(super) fn set(pid: libc::pid_t, error: libc::c_int) -> Self {
            PROC_PIDINFO_OVERRIDE.with(|slot| slot.set(Some((pid, error))));
            Self
        }
    }

    impl Drop for ProcPidInfoOverride {
        fn drop(&mut self) {
            PROC_PIDINFO_OVERRIDE.with(|slot| slot.set(None));
        }
    }

    pub(super) fn proc_pidinfo_override(pid: libc::pid_t) -> Option<libc::c_int> {
        PROC_PIDINFO_OVERRIDE.with(|slot| {
            slot.get()
                .and_then(|(target, error)| (target == pid).then_some(error))
        })
    }

    struct InjectedRunningIdentity {
        identifier: String,
        team: String,
        requirement: String,
        cdhash: Vec<u8>,
    }

    /// Deterministic process-signing evidence for scoped recovery fixtures.
    /// Compiled only in unit tests; production always captures SecCodeCopySelf.
    pub(super) struct RunningIdentityEvidence;

    impl RunningIdentityEvidence {
        pub(super) fn set(identifier: &str, team: &str, requirement: &str, cdhash: &[u8]) -> Self {
            RUNNING_IDENTITY.with(|slot| {
                *slot.borrow_mut() = Some(InjectedRunningIdentity {
                    identifier: identifier.to_owned(),
                    team: team.to_owned(),
                    requirement: requirement.to_owned(),
                    cdhash: cdhash.to_vec(),
                });
            });
            Self
        }
    }

    impl Drop for RunningIdentityEvidence {
        fn drop(&mut self) {
            RUNNING_IDENTITY.with(|slot| *slot.borrow_mut() = None);
        }
    }

    pub(super) fn running_identity() -> Option<(String, String, String, Vec<u8>)> {
        RUNNING_IDENTITY.with(|slot| {
            slot.borrow().as_ref().map(|identity| {
                (
                    identity.identifier.clone(),
                    identity.team.clone(),
                    identity.requirement.clone(),
                    identity.cdhash.clone(),
                )
            })
        })
    }

    static NATIVE_TOOLS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Serialises the tests that drive `hdiutil`, `ditto`, mounts or the
    /// Security daemons. Those tools share machine-global state (the disk image
    /// daemon, `hdiutil info`, Spotlight/xattr activity), and the production
    /// mount proof reads that global view, so two native tests must not overlap.
    /// Re-entrant per thread (a test may build two fixtures).
    pub(super) struct NativeToolsLock {
        _guard: Option<std::sync::MutexGuard<'static, ()>>,
    }

    pub(super) fn serialize_native_tools() -> NativeToolsLock {
        let first = NATIVE_HELD.with(|held| {
            held.set(held.get() + 1);
            held.get() == 1
        });
        let guard = first.then(|| {
            NATIVE_TOOLS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        NativeToolsLock { _guard: guard }
    }

    impl Drop for NativeToolsLock {
        fn drop(&mut self) {
            NATIVE_HELD.with(|held| held.set(held.get() - 1));
        }
    }

    thread_local! {
        static HOMEBREW_ENVIRONMENT: std::cell::RefCell<Option<(Vec<PathBuf>, Option<PathBuf>)>> =
            const { std::cell::RefCell::new(None) };
    }

    /// The Homebrew environment production constructors read in test builds:
    /// by default empty Caskroom roots and a settings folder without a marker
    /// (no evidence), never the developer's real machine.
    pub(super) fn homebrew_environment() -> super::HomebrewEnvironment {
        HOMEBREW_ENVIRONMENT.with(|slot| match slot.borrow().as_ref() {
            Some((roots, marker_dir)) => super::HomebrewEnvironment {
                roots: roots.clone(),
                marker_dir: marker_dir.clone(),
            },
            None => super::HomebrewEnvironment {
                roots: Vec::new(),
                marker_dir: Some(PathBuf::from("/nonexistent-aum-test-settings")),
            },
        })
    }

    /// Sets this thread's environment for constructors built afterwards.
    pub(super) fn set_homebrew_environment(roots: Vec<PathBuf>, marker_dir: Option<PathBuf>) {
        HOMEBREW_ENVIRONMENT.with(|slot| *slot.borrow_mut() = Some((roots, marker_dir)));
    }

    pub(super) fn canonical_tempdir() -> CanonicalTemp {
        let dir = tempfile::tempdir().unwrap();
        // `tempdir()` honours the umask (0755 here); a private root must be 0700.
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = std::fs::canonicalize(dir.path()).unwrap();
        CanonicalTemp { _dir: dir, path }
    }

    thread_local! {
        static AD_HOC: Cell<u32> = const { Cell::new(0) };
        static SCRIPT: RefCell<Vec<Scripted>> = const { RefCell::new(Vec::new()) };
        static ROOT_RENAME_HOOK: RefCell<Option<Box<dyn FnOnce() + Send>>> = const { RefCell::new(None) };
        static ROOT_AFTER_RENAME_HOOK: RefCell<Option<Box<dyn FnOnce() + Send>>> = const { RefCell::new(None) };
        static ROOT_RENAME_MISMATCH_SEEN: Cell<bool> = const { Cell::new(false) };
        static DITTO_WATCH_DESTINATION: RefCell<Option<(PathBuf, usize)>> = const { RefCell::new(None) };
        static COPY_ROOT_MARKER_CRASH: Cell<Option<&'static str>> = const { Cell::new(None) };
        static ABANDONED_DITTO_PID: Cell<Option<libc::pid_t>> = const { Cell::new(None) };
    }

    pub(super) struct CopyRootMarkerCrashGuard;

    impl CopyRootMarkerCrashGuard {
        pub(super) fn set(destination_name: &'static str) -> Self {
            COPY_ROOT_MARKER_CRASH.with(|slot| slot.set(Some(destination_name)));
            Self
        }
    }

    impl Drop for CopyRootMarkerCrashGuard {
        fn drop(&mut self) {
            COPY_ROOT_MARKER_CRASH.with(|slot| slot.set(None));
        }
    }

    pub(super) fn take_copy_root_marker_crash(destination_name: &str) -> bool {
        COPY_ROOT_MARKER_CRASH.with(|slot| {
            if slot.get() == Some(destination_name) {
                slot.set(None);
                true
            } else {
                false
            }
        })
    }

    pub(super) fn record_abandoned_ditto_pid(pid: libc::pid_t) {
        ABANDONED_DITTO_PID.with(|slot| slot.set(Some(pid)));
    }

    pub(super) fn take_abandoned_ditto_pid() -> Option<libc::pid_t> {
        ABANDONED_DITTO_PID.with(|slot| slot.take())
    }

    pub(super) struct DittoWatchDestination(Option<(PathBuf, usize)>);

    impl DittoWatchDestination {
        pub(super) fn set(path: PathBuf, expected_payload_files: usize) -> Self {
            let previous = DITTO_WATCH_DESTINATION
                .with(|slot| slot.replace(Some((path, expected_payload_files))));
            Self(previous)
        }
    }

    impl Drop for DittoWatchDestination {
        fn drop(&mut self) {
            DITTO_WATCH_DESTINATION.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }

    pub(super) fn ditto_watch_destination() -> Option<(PathBuf, usize)> {
        DITTO_WATCH_DESTINATION.with(|slot| slot.borrow().clone())
    }

    pub(super) fn set_root_rename_hook(hook: impl FnOnce() + Send + 'static) {
        ROOT_RENAME_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn set_root_after_rename_hook(hook: impl FnOnce() + Send + 'static) {
        ROOT_AFTER_RENAME_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }

    pub(super) fn reset_root_rename_mismatch() {
        ROOT_RENAME_MISMATCH_SEEN.with(|slot| slot.set(false));
    }

    pub(super) fn record_root_rename_mismatch() {
        ROOT_RENAME_MISMATCH_SEEN.with(|slot| slot.set(true));
    }

    pub(super) fn root_rename_mismatch_seen() -> bool {
        ROOT_RENAME_MISMATCH_SEEN.with(Cell::get)
    }

    pub(super) fn run_root_rename_hook() {
        ROOT_RENAME_HOOK.with(|slot| {
            if let Some(hook) = slot.borrow_mut().take() {
                hook();
            }
        });
    }

    pub(super) fn run_root_after_rename_hook() {
        ROOT_AFTER_RENAME_HOOK.with(|slot| {
            if let Some(hook) = slot.borrow_mut().take() {
                hook();
            }
        });
    }

    /// While alive on this thread, bundle identity checks accept a real ad-hoc
    /// signature against an identifier-only requirement (CI has no Developer
    /// ID certificate). Production code never enables it.
    pub(super) struct AdHocTrust;

    impl AdHocTrust {
        pub(super) fn enable() -> Self {
            AD_HOC.with(|count| count.set(count.get() + 1));
            Self
        }
    }

    impl Drop for AdHocTrust {
        fn drop(&mut self) {
            AD_HOC.with(|count| count.set(count.get() - 1));
        }
    }

    thread_local! {
        static TIMEOUT: Cell<Option<std::time::Duration>> = const { Cell::new(None) };
    }

    /// Shortens the command deadline on this thread while alive.
    pub(super) struct ShortTimeout;

    impl ShortTimeout {
        pub(super) fn set(timeout: std::time::Duration) -> Self {
            TIMEOUT.with(|slot| slot.set(Some(timeout)));
            Self
        }
    }

    impl Drop for ShortTimeout {
        fn drop(&mut self) {
            TIMEOUT.with(|slot| slot.set(None));
        }
    }

    pub(super) fn timeout_override() -> Option<std::time::Duration> {
        TIMEOUT.with(Cell::get)
    }

    pub(super) fn ad_hoc_trust() -> bool {
        AD_HOC.with(|count| count.get() > 0)
    }

    thread_local! {
        static CLEANUP_DIAGNOSTIC: Cell<Option<&'static str>> = const { Cell::new(None) };
        static FULL_SYNC_KINDS: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn record_full_sync(is_directory: bool) {
        FULL_SYNC_KINDS.with(|calls| calls.borrow_mut().push(is_directory));
    }

    pub(super) fn take_full_sync_kinds() -> Vec<bool> {
        FULL_SYNC_KINDS.with(|calls| std::mem::take(&mut *calls.borrow_mut()))
    }

    pub(super) fn record_cleanup_diagnostic(reason: &'static str) {
        CLEANUP_DIAGNOSTIC.with(|slot| slot.set(Some(reason)));
    }

    pub(super) fn take_cleanup_diagnostic() -> Option<&'static str> {
        CLEANUP_DIAGNOSTIC.with(|slot| slot.replace(None))
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum FaultMode {
        /// The tool is not started and the call fails.
        FailBeforeRun,
        /// The tool really runs (its side effect happens), then the call fails.
        FailAfterRun,
        /// The calling thread panics instead of running the tool.
        Panic,
        /// Starts the real ditto executable and kills the child after output
        /// appears in its descriptor-bound destination directory.
        InterruptDittoChild,
        /// Starts production ditto and leaves it stopped with partial output,
        /// simulating a copier abandoned by a process that lost its handle.
        AbandonDittoChild,
    }

    struct Scripted {
        key: &'static str,
        skip: u32,
        mode: FaultMode,
        persistent: bool,
    }

    /// Clears every scripted command fault of this thread when dropped.
    pub(super) struct FaultGuard;

    impl Drop for FaultGuard {
        fn drop(&mut self) {
            SCRIPT.with(|script| script.borrow_mut().clear());
        }
    }

    /// Scripts a failure for the `skip + 1`-th invocation of `key` (the tool's
    /// file name, plus the first argument for `hdiutil`). A persistent fault
    /// fails every invocation from then on.
    pub(super) fn script_fault(
        key: &'static str,
        skip: u32,
        mode: FaultMode,
        persistent: bool,
    ) -> FaultGuard {
        SCRIPT.with(|script| {
            script.borrow_mut().push(Scripted {
                key,
                skip,
                mode,
                persistent,
            });
        });
        FaultGuard
    }

    pub(super) fn pending_faults() -> usize {
        SCRIPT.with(|script| script.borrow().len())
    }

    pub(super) fn command_key(command: &Command) -> String {
        let program = Path::new(command.get_program())
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if program == "hdiutil"
            && let Some(first) = command.get_args().next()
        {
            return format!("hdiutil {}", first.to_string_lossy());
        }
        program
    }

    pub(super) fn take_command_fault(key: &str) -> Option<FaultMode> {
        SCRIPT.with(|script| {
            let mut script = script.borrow_mut();
            let index = script.iter().position(|fault| fault.key == key)?;
            if script[index].skip > 0 {
                script[index].skip -= 1;
                return None;
            }
            let mode = script[index].mode;
            if !script[index].persistent {
                script.remove(index);
            }
            Some(mode)
        })
    }

    fn codesign(path: &Path, identifier: &str) {
        let output = Command::new("/usr/bin/codesign")
            .args([
                "--force",
                "--sign",
                "-",
                "--timestamp=none",
                "--identifier",
                identifier,
            ])
            .arg(path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "ad-hoc test signing failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// The observable window of a partial copy is (files x per-file cost), so
    /// it is made long by the number of entries, not by their size: on a fast
    /// APFS disk (native arm64 CI) a few large files can be cloned in under a
    /// polling interval, hundreds of entries cannot. Total size stays 16 MiB.
    pub(super) const INTERRUPTED_COPY_FILES: usize = 512;

    /// Adds enough sealed, regular resource entries to give a native ditto
    /// child a stable interval in which the test can observe partial output.
    pub(super) fn add_interruption_payload(bundle: &Path) {
        let resources = bundle.join("Contents/Resources");
        let bytes = vec![0x6d; 32 * 1024];
        for index in 0..INTERRUPTED_COPY_FILES {
            std::fs::write(resources.join(format!("aum-copy-{index:04}.bin")), &bytes).unwrap();
        }
        codesign(bundle, BUNDLE_ID);
    }

    /// Builds a minimal but structurally complete, really ad-hoc signed
    /// `Agent Usage Monitor.app` (the layout `build-app.sh` produces: signed
    /// helper first, then the bundle). `marker` is sealed into the bundle so
    /// two builds differ in content as well as in version.
    pub(super) fn build_test_app(bundle: &Path, version: &str, marker: &str) {
        let contents = bundle.join("Contents");
        for directory in ["MacOS", "Helpers", "Resources"] {
            std::fs::create_dir_all(contents.join(directory)).unwrap();
        }
        let plist = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\"><dict>\n\
             <key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>\n\
             <key>CFBundleExecutable</key><string>agent-usage-monitor</string>\n\
             <key>CFBundleName</key><string>Agent Usage Monitor</string>\n\
             <key>CFBundlePackageType</key><string>APPL</string>\n\
             <key>CFBundleShortVersionString</key><string>{version}</string>\n\
             <key>CFBundleVersion</key><string>{version}</string>\n\
             <key>LSMinimumSystemVersion</key><string>14.0</string>\n\
             </dict></plist>\n"
        );
        std::fs::write(contents.join("Info.plist"), plist).unwrap();
        // A small system Mach-O stands in for the real executables: it has a
        // slice for the host architecture, which is all the staging check reads.
        // Distinct host Mach-O images give old/new fixture records distinct
        // Security.framework CDHashes, so caller selection is testable.
        let machine_code = std::fs::read(if marker == "old" {
            "/usr/bin/false"
        } else {
            "/usr/bin/true"
        })
        .unwrap();
        for relative in [
            "MacOS/agent-usage-monitor",
            "Helpers/agent-usage-monitor-claude-bridge",
        ] {
            let path = contents.join(relative);
            std::fs::write(&path, &machine_code).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(contents.join("Resources/marker.txt"), marker).unwrap();
        codesign(
            &contents.join("Helpers/agent-usage-monitor-claude-bridge"),
            "com.valenticus.agent-usage-monitor.claude-bridge",
        );
        codesign(bundle, BUNDLE_ID);
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{
        AdHocTrust, BUNDLE_ID, DESIGNATED_REQUIREMENT, TEAM_ID, build_test_app, canonical_tempdir,
    };
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn test_identity() -> MacInstallIdentity {
        MacInstallIdentity::new(
            "123e4567-e89b-42d3-a456-426614174000".into(),
            "com.valenticus.agent-usage-monitor".into(),
            "/Applications/Agent Usage Monitor.app".into(),
            "anchor apple generic and identifier \"com.valenticus.agent-usage-monitor\" and certificate leaf[subject.OU] = \"TESTTEAM42\"".into(),
            "TESTTEAM42".into(),
        )
        .unwrap()
    }

    #[test]
    fn private_component_names_reject_path_traversal() {
        for name in ["", ".", "..", "a/b", "a\0b"] {
            assert!(c_name(name).is_err(), "accepted {name:?}");
        }
        assert!(c_name("journal.json").is_ok());
    }

    #[test]
    fn invalid_bundle_signature_or_requirement_fails_closed() {
        let temp = canonical_tempdir();
        std::fs::create_dir(temp.path().join("Untrusted.app")).unwrap();
        assert!(MacOps::verify_bundle_identity(
            &temp.path().join("Untrusted.app"),
            "com.valenticus.agent-usage-monitor",
            "TESTTEAM42",
            "identifier \"com.valenticus.agent-usage-monitor\" and anchor apple generic and certificate leaf[subject.OU] = \"TESTTEAM42\"",
        )
        .is_err());
        assert!(
            MacOps::verify_bundle_identity(
                &temp.path().join("missing.app"),
                "com.valenticus.agent-usage-monitor",
                "TESTTEAM42",
                "true",
            )
            .is_err()
        );
    }

    #[test]
    fn security_framework_accepts_and_rejects_real_test_signatures() {
        let temp = canonical_tempdir();
        let bundle = temp.path().join("Signed.app");
        build_test_app(&bundle, "0.4.1", "signed");
        // A no-Team-ID signature must fail a Developer ID-specific identity.
        assert!(
            MacOps::verify_bundle_identity(&bundle, BUNDLE_ID, TEAM_ID, DESIGNATED_REQUIREMENT)
                .is_err()
        );
        let _trust = AdHocTrust::enable();
        let identifier_only = "identifier \"com.valenticus.agent-usage-monitor\"";
        assert!(MacOps::verify_bundle_identity(&bundle, BUNDLE_ID, "", identifier_only).is_ok());
        let next_version = temp.path().join("Signed-Next.app");
        build_test_app(&next_version, "0.4.2", "different signed payload");
        assert!(
            MacOps::verify_bundle_identity(&next_version, BUNDLE_ID, "", identifier_only).is_ok()
        );
        assert!(
            MacOps::verify_bundle_identity(
                &bundle,
                "com.valenticus.wrong",
                "",
                "identifier \"com.valenticus.wrong\""
            )
            .is_err()
        );
        // A sealed resource changed after signing invalidates the bundle.
        std::fs::write(bundle.join("Contents/Resources/marker.txt"), b"changed").unwrap();
        assert!(MacOps::verify_bundle_identity(&bundle, BUNDLE_ID, "", identifier_only).is_err());
    }

    #[test]
    fn recovery_helper_identity_comes_from_the_strictly_verified_bundle_executable() {
        use super::capture_recovery_helper;

        let _trust = AdHocTrust::enable();
        let temp = canonical_tempdir();
        let bundle = temp.path().join("Agent Usage Monitor.app");
        build_test_app(&bundle, "0.4.2", "verified helper fixture");
        let install = MacInstallIdentity::new(
            "123e4567-e89b-42d3-a456-426614174000".into(),
            BUNDLE_ID.into(),
            bundle.to_string_lossy().into_owned(),
            DESIGNATED_REQUIREMENT.into(),
            TEAM_ID.into(),
        )
        .unwrap();
        #[cfg(target_arch = "x86_64")]
        let channel = Channel::MacDmgIntel;
        #[cfg(target_arch = "aarch64")]
        let channel = Channel::MacDmgArm64;
        let journal = Journal::new(
            channel,
            "0.4.1",
            "0.4.2",
            TxId::new("123e4567e89b42d3a456426614174000").unwrap(),
            1_800_000_000,
        )
        .unwrap();

        let (captured, _, captured_path) =
            capture_recovery_helper(&journal, &install, &bundle).unwrap();
        assert_eq!(captured_path, bundle);
        assert_eq!(captured.version(), "0.4.2");
        assert_eq!(
            captured.to_persisted().architecture,
            channel_architecture(channel)
        );
        assert_ne!(captured.to_persisted().sha256, [0; 32]);

        // The in-memory identity captured for recovery must not remain valid
        // after the executable at its fixed path has been replaced.
        let context =
            RecoveryContext::reconstruct(&journal, 4, 9, install.clone(), captured.clone())
                .unwrap();
        let executable = bundle.join(VerifiedHelperIdentity::RELATIVE_PATH);
        let before = std::fs::read(&executable).unwrap();
        std::fs::write(&executable, b"replaced helper").unwrap();
        let recaptured = capture_recovery_helper(&journal, &install, &bundle);
        assert!(recaptured.is_err());
        assert!(
            context
                .authorize_resume(&journal, 4, 9, &install, &captured, [9; 32],)
                .is_err()
        );

        // Restore the fixture so test cleanup observes the original object.
        std::fs::write(&executable, before).unwrap();
    }

    fn channel_architecture(channel: Channel) -> &'static str {
        match channel {
            Channel::MacDmgIntel => "x86_64",
            Channel::MacDmgArm64 => "arm64",
            _ => panic!("expected a macOS DMG channel"),
        }
    }

    #[test]
    fn revoked_consent_stops_before_release_authorization() {
        struct CountAuthorizer(Arc<AtomicBool>);
        impl Authorizer for CountAuthorizer {
            fn recheck(&mut self) -> Result<(), String> {
                self.0.store(true, Ordering::SeqCst);
                Ok(())
            }
        }

        let identity = test_identity();
        let consent = MacUpdateManagementConsent::record(identity.clone(), false);
        let release_called = Arc::new(AtomicBool::new(false));
        let mut authorizer = MacBoundaryAuthorizer::new(
            Box::new(move || Ok(consent.clone())),
            Box::new(CountAuthorizer(release_called.clone())),
            identity,
        );
        assert!(authorizer.recheck().is_err());
        assert!(!release_called.load(Ordering::SeqCst));
    }

    #[test]
    fn swap_preparation_rejects_missing_and_linked_objects() {
        let temp = canonical_tempdir();
        let root = temp.path();
        std::fs::create_dir(root.join("target")).unwrap();
        std::fs::set_permissions(
            root.join("target"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        std::fs::create_dir(root.join("stage")).unwrap();
        std::fs::set_permissions(
            root.join("stage"),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        assert!(MacOps::prepare(root, "target", root, "missing").is_err());
        std::fs::set_permissions(
            root.join("stage"),
            std::os::unix::fs::PermissionsExt::from_mode(0o775),
        )
        .unwrap();
        assert!(MacOps::prepare(root, "target", root, "stage").is_err());
        std::fs::set_permissions(
            root.join("stage"),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("target"), root.join("linked")).unwrap();
            assert!(MacOps::prepare(root, "linked", root, "stage").is_err());
        }
        assert!(MacOps::prepare(root, "target", root, "stage").is_ok());
    }

    #[test]
    fn runtime_reads_and_writes_bounded_private_files_and_locks() {
        let temp = canonical_tempdir();
        let runtime = MacUpdateRuntime::open(temp.path()).unwrap();
        assert_eq!(runtime.read_private_file("absent", 32).unwrap(), None);
        runtime.write_private_file("state.json", b"safe").unwrap();
        assert_eq!(
            runtime.read_private_file("state.json", 32).unwrap(),
            Some(b"safe".to_vec())
        );
        assert!(runtime.read_private_file("state.json", 3).is_err());

        // `update.lock` is the single ownership gate: there is no separate
        // helper lock, so a held gate also refuses a "helper" and reports one.
        let lock = runtime.lock_gate(Duration::ZERO).unwrap();
        assert!(matches!(runtime.try_helper_lock(), Ok(None)));
        assert!(runtime.helper_alive().unwrap());
        assert!(matches!(
            runtime.lock_gate(Duration::ZERO),
            Err(RuntimeError::Busy)
        ));
        drop(lock);
        assert!(!runtime.helper_alive().unwrap());
        assert!(
            !temp.path().join("helper.lock").exists(),
            "no separate helper lock file may exist"
        );

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(temp.path().join("state.json"), temp.path().join("linked"))
                .unwrap();
            assert!(runtime.read_private_file("linked", 32).is_err());
        }
    }

    #[test]
    fn bundle_digest_tracks_entries_without_following_symlinks() {
        let temp = canonical_tempdir();
        let bundle = temp.path().join("Example.app");
        std::fs::create_dir(&bundle).unwrap();
        std::fs::create_dir(bundle.join("Contents")).unwrap();
        std::fs::write(bundle.join("Contents/main"), b"one").unwrap();
        let outside = temp.path().join("outside");
        std::fs::write(&outside, b"outside-one").unwrap();
        std::os::unix::fs::symlink(&outside, bundle.join("Contents/external")).unwrap();

        let first = bundle_digest(&bundle).unwrap();
        std::fs::write(&outside, b"outside-two").unwrap();
        assert_eq!(bundle_digest(&bundle).unwrap(), first);
        std::fs::write(bundle.join("Contents/main"), b"two").unwrap();
        assert_ne!(bundle_digest(&bundle).unwrap(), first);

        let before_quarantine = bundle_digest(&bundle).unwrap();
        let bundle_c = CString::new(bundle.as_os_str().as_bytes()).unwrap();
        let quarantine = c"com.apple.quarantine";
        assert_eq!(
            unsafe {
                libc::setxattr(
                    bundle_c.as_ptr(),
                    quarantine.as_ptr(),
                    b"test-quarantine".as_ptr().cast(),
                    b"test-quarantine".len(),
                    0,
                    libc::XATTR_NOFOLLOW,
                )
            },
            0
        );
        let with_quarantine = bundle_digest(&bundle).unwrap();
        assert_ne!(with_quarantine, before_quarantine);
    }

    #[test]
    fn swap_revalidates_before_commit_and_exchanges_only_with_swap_support() {
        let temp = canonical_tempdir();
        let root = temp.path();
        std::fs::create_dir(root.join("target")).unwrap();
        std::fs::set_permissions(
            root.join("target"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        std::fs::create_dir(root.join("stage")).unwrap();
        std::fs::set_permissions(
            root.join("stage"),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        std::fs::write(root.join("target/version"), b"old").unwrap();
        std::fs::write(root.join("stage/version"), b"new").unwrap();

        let mut swap = MacOps::prepare(root, "target", root, "stage").unwrap();
        assert!(swap.commit(|| Err("revoked consent".into())).is_err());
        assert_eq!(std::fs::read(root.join("target/version")).unwrap(), b"old");
        std::fs::rename(root.join("stage"), root.join("moved")).unwrap();
        assert!(swap.commit(|| Ok(())).is_err());
        assert_eq!(std::fs::read(root.join("target/version")).unwrap(), b"old");

        std::fs::rename(root.join("moved"), root.join("stage")).unwrap();
        let mut swap = MacOps::prepare(root, "target", root, "stage").unwrap();
        swap.commit(|| Ok(()))
            .expect("CI transaction volume must support RENAME_SWAP");
        assert_eq!(std::fs::read(root.join("target/version")).unwrap(), b"new");
        assert_eq!(std::fs::read(root.join("stage/version")).unwrap(), b"old");
        swap.rollback().unwrap();
        assert_eq!(std::fs::read(root.join("target/version")).unwrap(), b"old");
        assert_eq!(std::fs::read(root.join("stage/version")).unwrap(), b"new");
    }

    #[test]
    fn rollback_refuses_a_replaced_target_without_touching_foreign_data() {
        let temp = canonical_tempdir();
        let root = temp.path();
        for name in ["target", "stage"] {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        std::fs::set_permissions(
            root.join("stage"),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        std::fs::write(root.join("target/value"), b"old").unwrap();
        std::fs::write(root.join("stage/value"), b"new").unwrap();
        let mut swap = MacOps::prepare(root, "target", root, "stage").unwrap();
        swap.commit(|| Ok(())).unwrap();
        std::fs::rename(root.join("target"), root.join("displaced-new")).unwrap();
        std::fs::create_dir(root.join("target")).unwrap();
        std::fs::set_permissions(
            root.join("target"),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        std::fs::write(root.join("target/value"), b"foreign").unwrap();
        assert!(swap.rollback().is_err());
        assert_eq!(
            std::fs::read(root.join("target/value")).unwrap(),
            b"foreign"
        );
        assert_eq!(
            std::fs::read(root.join("displaced-new/value")).unwrap(),
            b"new"
        );
        assert_eq!(std::fs::read(root.join("stage/value")).unwrap(), b"old");
    }

    #[test]
    fn crash_after_swap_leaves_reversed_identity_pair_and_no_retry_swap() {
        let temp = canonical_tempdir();
        let root = temp.path();
        for name in ["target", "stage"] {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        std::fs::set_permissions(
            root.join("stage"),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        std::fs::write(root.join("target/value"), b"old").unwrap();
        std::fs::write(root.join("stage/value"), b"new").unwrap();
        let old_id = identity(&open_directory_no_follow(&root.join("target")).unwrap()).unwrap();
        let new_id = identity(&open_directory_no_follow(&root.join("stage")).unwrap()).unwrap();
        let mut swap = MacOps::prepare(root, "target", root, "stage").unwrap();
        swap.commit(|| Ok(())).unwrap();
        drop(swap); // Simulate process death before the journal write.
        assert_eq!(
            identity(&open_directory_no_follow(&root.join("target")).unwrap()).unwrap(),
            new_id
        );
        assert_eq!(
            identity(&open_directory_no_follow(&root.join("stage")).unwrap()).unwrap(),
            old_id
        );
        // A fresh primitive pins whatever it finds, so it cannot know a swap
        // already happened; the refusal lives in the recorded pair that
        // `run_install` checks before it may exchange anything.
        let recorded = (old_id, new_id);
        let current =
            |name: &str| identity(&open_directory_no_follow(&root.join(name)).unwrap()).unwrap();
        assert!(!swap_pair_is_unswapped(
            recorded,
            Some(current("target")),
            Some(current("stage"))
        ));
        assert!(swap_pair_is_unswapped(recorded, Some(old_id), Some(new_id)));
        assert!(!swap_pair_is_unswapped(recorded, None, Some(new_id)));
        assert!(!swap_pair_is_unswapped(recorded, Some(old_id), None));
        assert_eq!(std::fs::read(root.join("target/value")).unwrap(), b"new");
        assert_eq!(std::fs::read(root.join("stage/value")).unwrap(), b"old");
    }
}

/// B4: the real `MacChannelOps` driven through the shared Engine, over real
/// bundles, a real DMG and real `hdiutil`/`ditto`/Security.framework calls.
/// Only the identity source of the consent check and the ad-hoc trust of the
/// signature check are seamed (see `test_support`); no filesystem operation is
/// mocked. These tests run only on native macOS CI.
#[cfg(test)]
mod integration_tests {
    use super::test_support::{
        AdHocTrust, BUNDLE_ID, CanonicalTemp, DESIGNATED_REQUIREMENT, FaultMode,
        INTERRUPTED_COPY_FILES, NativeToolsLock, RunningIdentityEvidence, TEAM_ID,
        add_interruption_payload, build_test_app, canonical_tempdir, pending_faults, script_fault,
        serialize_native_tools,
    };
    use super::*;
    use crate::shared_update_engine::{
        Engine, Host, Outcome, Relauncher, recovery_marked_broken, report_health_in,
    };
    use std::cell::{Cell, RefCell};
    use std::os::unix::fs::PermissionsExt;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock};

    const OLD_VERSION: &str = "0.4.1";
    const NEW_VERSION: &str = "0.4.2";
    const TX: &str = "123e4567e89b42d3a456426614174000";
    const NOW: i64 = 1_800_000_000;
    /// The helper starts the install at `NOW + 3` (see `Fixture::helper`).
    const INSTALL_AT: i64 = NOW + 3;
    const WITHIN_HEALTH_WINDOW: i64 = INSTALL_AT + 10;
    const AFTER_HEALTH_WINDOW: i64 = INSTALL_AT + 100;

    struct Allow;

    impl Authorizer for Allow {
        fn recheck(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    struct TestHost {
        now: Cell<i64>,
    }

    impl Host for TestHost {
        fn now_unix(&self) -> i64 {
            self.now.get()
        }
        fn aum_running(&self) -> bool {
            false
        }
        fn sleep(&self, _: Duration) {}
        fn staged_intact(&self) -> Fact {
            Fact::Yes
        }
        fn exit_wait(&self) -> Duration {
            Duration::ZERO
        }
    }

    /// Stands in for the freshly started new application: it reports health
    /// through the real runtime exactly as the new version would.
    struct HealthyLauncher<'a> {
        area: &'a MacUpdateRuntime,
    }

    impl Relauncher for HealthyLauncher<'_> {
        fn launch(&mut self) -> Result<(), String> {
            let _ = report_health_in(self.area, NEW_VERSION);
            Ok(())
        }
        fn alive(&mut self) -> bool {
            true
        }
        fn stop(&mut self) {}
    }

    /// Shares one `MacChannelOps` between the prepare, hand-over and helper
    /// engines of a single (simulated) process, like the F9.6-F adapter will.
    #[derive(Clone)]
    struct SharedOps(Rc<RefCell<MacChannelOps>>, bool);

    impl SharedOps {
        fn with_terminal_cleanup(self) -> Self {
            Self(self.0, true)
        }
    }

    impl ChannelOps for SharedOps {
        fn app_present(&self) -> bool {
            self.0.borrow().app_present()
        }
        fn installed_version(&self) -> Result<Option<String>, TxError> {
            self.0.borrow().installed_version()
        }
        fn create_backup(&mut self, journal: &Journal, faults: &mut Faults) -> Result<(), TxError> {
            self.0.borrow_mut().create_backup(journal, faults)
        }
        fn remove_backup(&self, journal: &Journal) {
            self.0.borrow().remove_backup(journal);
        }
        fn remove_backup_checked(&self, journal: &Journal) -> Result<bool, TxError> {
            self.0.borrow().remove_backup_checked(journal)
        }
        fn cleanup_finished(&self, journal: &Journal) -> Result<(), TxError> {
            if !self.1 {
                return Ok(());
            }
            self.0
                .borrow()
                .cleanup_finished(journal)
                .map(|_| ())
                .map_err(|error| TxError::Backup(error.to_string()))
        }
        fn backup_loadable(&self, journal: &Journal) -> Result<bool, TxError> {
            self.0.borrow().backup_loadable(journal)
        }
        fn restore_backup(
            &mut self,
            journal: &Journal,
            faults: &mut Faults,
        ) -> Result<(), TxError> {
            self.0.borrow_mut().restore_backup(journal, faults)
        }
        fn matches_backup(&self, journal: &Journal) -> Result<bool, TxError> {
            self.0.borrow().matches_backup(journal)
        }
        fn installed_matches_old(&self, journal: &Journal) -> Fact {
            self.0.borrow().installed_matches_old(journal)
        }
        fn run_install(
            &mut self,
            request: &SetupRequest,
            faults: &mut Faults,
        ) -> Result<i32, TxError> {
            self.0.borrow_mut().run_install(request, faults)
        }
        fn install_retry_allowed(&self) -> bool {
            self.0.borrow().install_retry_allowed()
        }
    }

    /// Captures the channel error that Engine normally folds into a bounded
    /// retry and eventual `Broken` outcome. Test-only so diagnostics do not
    /// affect the production recovery policy or error surface.
    struct RecoveryDiagnosticOps {
        inner: Box<dyn ChannelOps>,
        restore_errors: Rc<RefCell<Vec<String>>>,
        stop_after_restore_error: bool,
        forward_terminal_cleanup: bool,
    }

    impl ChannelOps for RecoveryDiagnosticOps {
        fn app_present(&self) -> bool {
            self.inner.app_present()
        }
        fn installed_version(&self) -> Result<Option<String>, TxError> {
            self.inner.installed_version()
        }
        fn create_backup(&mut self, journal: &Journal, faults: &mut Faults) -> Result<(), TxError> {
            self.inner.create_backup(journal, faults)
        }
        fn remove_backup(&self, journal: &Journal) {
            self.inner.remove_backup(journal)
        }
        fn remove_backup_checked(&self, journal: &Journal) -> Result<bool, TxError> {
            self.inner.remove_backup_checked(journal)
        }
        fn cleanup_finished(&self, journal: &Journal) -> Result<(), TxError> {
            if self.forward_terminal_cleanup {
                self.inner.cleanup_finished(journal)
            } else {
                Ok(())
            }
        }
        fn backup_loadable(&self, journal: &Journal) -> Result<bool, TxError> {
            self.inner.backup_loadable(journal)
        }
        fn restore_backup(
            &mut self,
            journal: &Journal,
            faults: &mut Faults,
        ) -> Result<(), TxError> {
            let result = self.inner.restore_backup(journal, faults);
            if let Err(error) = &result {
                self.restore_errors.borrow_mut().push(format!("{error:?}"));
                if self.stop_after_restore_error {
                    return Err(TxError::Crashed);
                }
            }
            result
        }
        fn matches_backup(&self, journal: &Journal) -> Result<bool, TxError> {
            self.inner.matches_backup(journal)
        }
        fn installed_matches_old(&self, journal: &Journal) -> Fact {
            self.inner.installed_matches_old(journal)
        }
        fn run_install(
            &mut self,
            request: &SetupRequest,
            faults: &mut Faults,
        ) -> Result<i32, TxError> {
            self.inner.run_install(request, faults)
        }
        fn install_retry_allowed(&self) -> bool {
            self.inner.install_retry_allowed()
        }
    }

    /// The Engine does not call channel operations for Verified or terminal
    /// recovery states. These old fixtures use this inert adapter so they do
    /// not manufacture recovery authority for phases that need none.
    struct InertRecoveryOps;

    impl ChannelOps for InertRecoveryOps {
        fn app_present(&self) -> bool {
            false
        }
        fn installed_version(&self) -> Result<Option<String>, TxError> {
            Ok(None)
        }
        fn create_backup(&mut self, _: &Journal, _: &mut Faults) -> Result<(), TxError> {
            Err(TxError::Broken)
        }
        fn remove_backup(&self, _: &Journal) {}
        fn backup_loadable(&self, _: &Journal) -> Result<bool, TxError> {
            Ok(false)
        }
        fn restore_backup(&mut self, _: &Journal, _: &mut Faults) -> Result<(), TxError> {
            Err(TxError::Broken)
        }
        fn matches_backup(&self, _: &Journal) -> Result<bool, TxError> {
            Ok(false)
        }
        fn installed_matches_old(&self, _: &Journal) -> Fact {
            Fact::Unknown
        }
        fn run_install(&mut self, _: &SetupRequest, _: &mut Faults) -> Result<i32, TxError> {
            Err(TxError::Broken)
        }
    }

    /// Production resolves the fresh identity from the running process's own
    /// Security.framework identity. A Developer ID signed test process cannot
    /// exist in CI, so tests keep only the consent half of that check.
    fn consented_test_identity(
        consent: &MacUpdateManagementConsent,
    ) -> Result<MacInstallIdentity, String> {
        if consent.is_valid() && consent.grants_for(consent.identity()) {
            Ok(consent.identity().clone())
        } else {
            Err("macOS update consent is absent, revoked, or invalid".into())
        }
    }

    fn base_dmg() -> &'static Path {
        static BASE: OnceLock<PathBuf> = OnceLock::new();
        BASE.get_or_init(|| {
            let temp = canonical_tempdir();
            let root = temp.path().to_path_buf();
            // Kept for the whole test process; it holds one small image.
            std::mem::forget(temp);
            let source = root.join("source");
            std::fs::create_dir(&source).unwrap();
            build_test_app(&source.join("Agent Usage Monitor.app"), NEW_VERSION, "new");
            let dmg = root.join("base.dmg");
            let output = std::process::Command::new("/usr/bin/hdiutil")
                .args(["create", "-srcfolder"])
                .arg(&source)
                .args([
                    "-format", "UDZO", "-fs", "HFS+", "-volname", "AUM Test", "-ov",
                ])
                .arg(&dmg)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "hdiutil create failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            dmg
        })
    }

    fn marker(bundle: &Path) -> String {
        std::fs::read_to_string(bundle.join("Contents/Resources/marker.txt")).unwrap()
    }

    fn digest(bundle: &Path) -> [u8; 32] {
        bundle_digest(bundle)
            .unwrap_or_else(|error| panic!("could not digest test bundle {bundle:?}: {error}"))
    }

    fn open_descriptors_under(root: &Path) -> Vec<PathBuf> {
        std::fs::read_dir("/dev/fd")
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|entry| std::fs::read_link(entry.path()).ok())
            .filter(|target| target.starts_with(root))
            .collect()
    }

    fn ditto_copy(source: &Path, destination: &Path) {
        let status = std::process::Command::new("/usr/bin/ditto")
            .args(["--rsrc", "--extattr", "--acl", "--qtn"])
            .arg(source)
            .arg(destination)
            .status()
            .unwrap();
        assert!(status.success());
    }

    fn is_mount_point(path: &Path, parent: &Path) -> bool {
        let (Ok(mounted), Ok(parent)) = (
            open_directory_no_follow(path),
            open_directory_no_follow(parent),
        ) else {
            return false;
        };
        match (fs_info(&mounted), fs_info(&parent)) {
            (Ok(mounted), Ok(parent)) => mounted.0 != parent.0,
            _ => false,
        }
    }

    /// Detaches a leaked image even when an assertion panics first.
    struct ForceDetach(PathBuf);

    impl Drop for ForceDetach {
        fn drop(&mut self) {
            let _ = std::process::Command::new("/usr/bin/hdiutil")
                .args(["detach", "-force"])
                .arg(&self.0)
                .output();
        }
    }

    struct Fixture {
        _trust: AdHocTrust,
        temp: CanonicalTemp,
        apps: PathBuf,
        target: PathBuf,
        update: PathBuf,
        profile_settings: PathBuf,
        profile_settings_bytes: Vec<u8>,
        profile_provider_state: PathBuf,
        profile_provider_state_bytes: Vec<u8>,
        staging: PathBuf,
        channel: Channel,
        arch: Arch,
        tx: TxId,
        identity: MacInstallIdentity,
        original_digest: [u8; 32],
        consent: Arc<AtomicBool>,
        authorizer_available: Arc<AtomicBool>,
        consent_corrupted: Arc<AtomicBool>,
        /// Homebrew evidence the probes read: 0 = No, 1 = Yes, 2 = Unknown.
        homebrew: Arc<std::sync::atomic::AtomicU8>,
        // Declared last: released after the temp tree and mounts are gone.
        _serial: NativeToolsLock,
    }

    impl Fixture {
        fn new() -> Self {
            let serial = serialize_native_tools();
            let trust = AdHocTrust::enable();
            let temp = canonical_tempdir();
            let apps = temp.path().join("apps");
            std::fs::create_dir(&apps).unwrap();
            std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o700)).unwrap();
            let target = apps.join("Agent Usage Monitor.app");
            build_test_app(&target, OLD_VERSION, "old");
            let update = temp.path().join("update");
            let (runtime, staging) = MacUpdateRuntime::create_update_tree(&update).unwrap();
            let (channel, arch) = if cfg!(target_arch = "aarch64") {
                (Channel::MacDmgArm64, Arch::Arm64)
            } else {
                (Channel::MacDmgIntel, Arch::X86_64)
            };
            let tx = TxId::new(TX).unwrap();
            let mut journal =
                Journal::new(channel, OLD_VERSION, NEW_VERSION, tx.clone(), NOW).unwrap();
            journal.record_staged().unwrap();
            journal.advance(JournalPhase::Verified, NOW).unwrap();
            runtime.write_journal(&journal).unwrap();
            let staged = staging.join(
                expected_staged_name(channel, NEW_VERSION, &tx)
                    .unwrap()
                    .as_str(),
            );
            std::fs::write(&staged, std::fs::read(base_dmg()).unwrap()).unwrap();
            std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o600)).unwrap();
            let identity = MacInstallIdentity::new(
                "123e4567-e89b-42d3-a456-426614174000".into(),
                BUNDLE_ID.into(),
                target.to_string_lossy().into_owned(),
                DESIGNATED_REQUIREMENT.into(),
                TEAM_ID.into(),
            )
            .unwrap();
            let profile = temp.path().join("profile");
            std::fs::create_dir(&profile).unwrap();
            let profile_settings = crate::settings::AppSettings {
                language: crate::settings::Language::Polish,
                macos_appearance: Some(crate::settings::MacosAppearance::Dark),
                alerts_enabled: false,
                codex_enabled: false,
                claude_enabled: true,
                launch_at_startup: true,
                exe_claude_bridge_enabled: Some(true),
                claude_bridge_listener_enabled: false,
                macos_claude_bridge_enabled: true,
                macos_update_management_consent: Some(MacUpdateManagementConsent::record(
                    identity.clone(),
                    true,
                )),
                ..crate::settings::AppSettings::default()
            };
            let profile_settings_path = profile.join("settings.json");
            let profile_settings_bytes = serde_json::to_vec(&profile_settings).unwrap();
            std::fs::write(&profile_settings_path, &profile_settings_bytes).unwrap();
            let profile_provider_state = profile.join("provider-cache.json");
            let profile_provider_state_bytes =
                br#"{"account":"local-user-state","revision":7}"#.to_vec();
            std::fs::write(&profile_provider_state, &profile_provider_state_bytes).unwrap();
            let original_digest = digest(&target);
            Self {
                _trust: trust,
                _serial: serial,
                temp,
                apps,
                target,
                update,
                profile_settings: profile_settings_path,
                profile_settings_bytes,
                profile_provider_state,
                profile_provider_state_bytes,
                staging,
                channel,
                arch,
                tx,
                identity,
                original_digest,
                consent: Arc::new(AtomicBool::new(true)),
                authorizer_available: Arc::new(AtomicBool::new(true)),
                consent_corrupted: Arc::new(AtomicBool::new(false)),
                homebrew: Arc::new(std::sync::atomic::AtomicU8::new(0)),
            }
        }

        fn homebrew_probe(&self) -> HomebrewProbe {
            let evidence = self.homebrew.clone();
            std::sync::Arc::new(move || match evidence.load(Ordering::SeqCst) {
                0 => Fact::No,
                1 => Fact::Yes,
                _ => Fact::Unknown,
            })
        }

        fn set_homebrew(&self, fact: Fact) {
            let value = match fact {
                Fact::No => 0,
                Fact::Yes => 1,
                Fact::Unknown => 2,
            };
            self.homebrew.store(value, Ordering::SeqCst);
        }

        fn assert_profile_unchanged(&self, label: &str) {
            let bytes = std::fs::read(&self.profile_settings).unwrap();
            assert_eq!(
                bytes, self.profile_settings_bytes,
                "{label}: settings bytes"
            );
            let settings: crate::settings::AppSettings = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                settings.language,
                crate::settings::Language::Polish,
                "{label}: saved language"
            );
            assert_eq!(
                settings.macos_appearance,
                Some(crate::settings::MacosAppearance::Dark),
                "{label}: saved appearance"
            );
            assert!(!settings.alerts_enabled, "{label}: alert preference");
            assert!(!settings.codex_enabled, "{label}: Codex choice");
            assert!(settings.claude_enabled, "{label}: Claude choice");
            assert!(settings.launch_at_startup, "{label}: login item preference");
            assert_eq!(
                settings.exe_claude_bridge_enabled,
                Some(true),
                "{label}: EXE bridge choice"
            );
            assert!(
                !settings.claude_bridge_listener_enabled,
                "{label}: Store bridge choice"
            );
            assert!(
                settings.macos_claude_bridge_enabled,
                "{label}: Claude Bridge opt-in"
            );
            assert_eq!(
                std::fs::read(&self.profile_provider_state).unwrap(),
                self.profile_provider_state_bytes,
                "{label}: unrelated per-user file"
            );
        }

        fn root(&self) -> &Path {
            self.temp.path()
        }

        fn tx_dir(&self) -> PathBuf {
            self.apps.join(format!(".aum-{TX}"))
        }

        fn slot(&self) -> PathBuf {
            self.tx_dir().join("Agent Usage Monitor.app")
        }

        fn backup(&self) -> PathBuf {
            let name = expected_backup_name(self.channel, OLD_VERSION, &self.tx).unwrap();
            self.tx_dir().join(format!("{}.app", name.as_str()))
        }

        fn staged_path(&self) -> PathBuf {
            let name = expected_staged_name(self.channel, NEW_VERSION, &self.tx).unwrap();
            self.staging.join(name.as_str())
        }

        fn metadata(&self) -> VerifiedDmgMetadata {
            let bytes = std::fs::read(self.staged_path()).unwrap();
            VerifiedDmgMetadata {
                channel: self.channel,
                tx_id: self.tx.clone(),
                version: NEW_VERSION.into(),
                staged_name: expected_staged_name(self.channel, NEW_VERSION, &self.tx).unwrap(),
                release_name: TxName::new(
                    &agent_usage_monitor_core::update::expected_macos_dmg_name(
                        NEW_VERSION,
                        self.arch,
                    ),
                )
                .unwrap(),
                size: bytes.len() as u64,
                sha256: Sha256::digest(&bytes).as_slice().try_into().unwrap(),
            }
        }

        /// The authorizer with the probe of the production constructor.
        fn authorizer(&self) -> MacBoundaryAuthorizer {
            self.authorizer_base()
                .with_homebrew_probe(self.homebrew_probe())
        }

        /// Exactly what production builds: no probe override.
        fn authorizer_base(&self) -> MacBoundaryAuthorizer {
            let consent = self.consent.clone();
            let available = self.authorizer_available.clone();
            let corrupted = self.consent_corrupted.clone();
            let identity = self.identity.clone();
            let mut authorizer = MacBoundaryAuthorizer::new(
                Box::new(move || {
                    if !available.load(Ordering::SeqCst) {
                        return Err("forward authorizer unavailable".into());
                    }
                    let record = MacUpdateManagementConsent::record(
                        identity.clone(),
                        consent.load(Ordering::SeqCst),
                    );
                    if corrupted.load(Ordering::SeqCst) {
                        let mut value =
                            serde_json::to_value(record).map_err(|error| error.to_string())?;
                        value["schema"] = serde_json::Value::from(0);
                        return serde_json::from_value(value).map_err(|error| error.to_string());
                    }
                    Ok(record)
                }),
                Box::new(Allow),
                self.identity.clone(),
            );
            authorizer.identity_source = consented_test_identity;
            authorizer
        }

        /// Real DMG staging: verify, read-only mount, copy, re-verify, detach.
        fn try_stage(&self) -> io::Result<SharedOps> {
            let prepared = MacOps::stage_verified_dmg(
                &self.metadata(),
                &self.staged_path(),
                &self.target,
                &self.identity,
            )?;
            let ops = MacChannelOps::from_prepared(
                prepared,
                OLD_VERSION.into(),
                self.identity.clone(),
                self.authorizer(),
            )?;
            Ok(SharedOps(Rc::new(RefCell::new(ops)), false))
        }

        fn stage_with_production_authorizer(&self) -> SharedOps {
            let prepared = MacOps::stage_verified_dmg(
                &self.metadata(),
                &self.staged_path(),
                &self.target,
                &self.identity,
            )
            .unwrap();
            let ops = MacChannelOps::from_prepared(
                prepared,
                OLD_VERSION.into(),
                self.identity.clone(),
                self.authorizer_base(),
            )
            .unwrap();
            SharedOps(Rc::new(RefCell::new(ops)), false)
        }

        fn stage(&self) -> SharedOps {
            self.try_stage().expect("DMG staging must succeed")
        }

        fn runtime(&self) -> MacUpdateRuntime {
            MacUpdateRuntime::open(&self.update).unwrap()
        }

        fn journal(&self) -> Journal {
            self.runtime().read_journal().unwrap().unwrap()
        }

        fn run<R>(
            &self,
            ops: Box<dyn ChannelOps>,
            mut faults: Faults,
            now: i64,
            action: impl FnOnce(&mut Engine<'_>) -> R,
        ) -> R {
            let runtime = self.runtime();
            let host = TestHost {
                now: Cell::new(now),
            };
            let mut launcher = HealthyLauncher { area: &runtime };
            let mut auth = Allow;
            let mut engine = Engine {
                area: &runtime,
                ops,
                auth: &mut auth,
                host: &host,
                launcher: &mut launcher,
                faults: &mut faults,
            };
            action(&mut engine)
        }

        fn prepare(&self, ops: &SharedOps, faults: Faults) -> Result<Outcome, TxError> {
            self.run(Box::new(ops.clone()), faults, NOW + 1, |engine| {
                engine.prepare()
            })
        }

        fn prepare_and_hand_over(
            &self,
            ops: &SharedOps,
        ) -> Result<(), crate::update_orchestration::HandoffError<Outcome, TxError>> {
            self.run(Box::new(ops.clone()), Faults::none(), NOW + 1, |engine| {
                engine.prepare_and_hand_over()
            })
        }

        fn helper(&self, ops: &SharedOps, faults: Faults) -> Result<Outcome, TxError> {
            self.run(Box::new(ops.clone()), faults, INSTALL_AT, |engine| {
                engine.run_helper()
            })
        }

        /// A new process: fresh runtime, fresh `for_recovery` operations.
        fn recovery_ops(&self) -> Box<dyn ChannelOps> {
            let journal = self.journal();
            if (journal.phase == JournalPhase::Healthy && !self.tx_dir().exists())
                || journal.phase == JournalPhase::Verified
                || (journal.phase.is_terminal() && journal.phase != JournalPhase::Healthy)
            {
                return Box::new(InertRecoveryOps);
            }
            Box::new(self.trusted_recovery_ops())
        }

        fn trusted_recovery_ops(&self) -> SharedOps {
            let journal = self.journal();
            SharedOps(
                Rc::new(RefCell::new(
                    MacChannelOps::for_recovery(&journal, self.identity.clone(), self.authorizer())
                        .expect("recovery operations"),
                )),
                false,
            )
        }

        fn recover(&self, faults: Faults, now: i64) -> Result<Outcome, TxError> {
            self.run_recovery(self.recovery_ops(), faults, now, |engine| {
                engine.recover_on_start(false)
            })
        }

        fn run_recovery(
            &self,
            ops: Box<dyn ChannelOps>,
            faults: Faults,
            now: i64,
            action: impl FnOnce(&mut Engine<'_>) -> Result<Outcome, TxError>,
        ) -> Result<Outcome, TxError> {
            self.run_recovery_with_cleanup(ops, faults, now, false, action)
        }

        fn run_recovery_with_cleanup(
            &self,
            ops: Box<dyn ChannelOps>,
            faults: Faults,
            now: i64,
            forward_terminal_cleanup: bool,
            action: impl FnOnce(&mut Engine<'_>) -> Result<Outcome, TxError>,
        ) -> Result<Outcome, TxError> {
            let restore_errors = Rc::new(RefCell::new(Vec::new()));
            let diagnostic_ops = Box::new(RecoveryDiagnosticOps {
                inner: ops,
                restore_errors: Rc::clone(&restore_errors),
                stop_after_restore_error: false,
                forward_terminal_cleanup,
            });
            let outcome = self.run(diagnostic_ops, faults, now, action);
            if matches!(&outcome, Ok(Outcome::Broken) | Err(_)) {
                let state = std::fs::read(
                    self.update
                        .join(format!("recovery-{}.json", self.tx.as_str())),
                )
                .ok()
                .and_then(|bytes| {
                    serde_json::from_slice::<crate::shared_update_engine::RecoveryState>(&bytes)
                        .ok()
                });
                eprintln!(
                    "recovery diagnostic: outcome={outcome:?}, restore_errors={:?}, recovery_state={state:?}",
                    restore_errors.borrow()
                );
            }
            outcome
        }

        fn resume_helper(&self, now: i64) -> Result<Outcome, TxError> {
            self.run(self.recovery_ops(), Faults::none(), now, |engine| {
                engine.run_helper()
            })
        }

        /// Staged, backed up (`Prepared`) and handed over (`WaitingForExit`).
        fn waiting_for_exit(&self) -> SharedOps {
            let ops = self.stage();
            assert_eq!(digest(&self.target), self.original_digest);
            self.prepare_and_hand_over(&ops).unwrap();
            assert_eq!(self.journal().phase, JournalPhase::WaitingForExit);
            ops
        }

        /// A helper killed at fault point `point`; the "process" is gone.
        fn crashed_helper(&self, point: u32) {
            let ops = self.waiting_for_exit();
            self.crashed_helper_with_ops(&ops, point);
        }

        fn crashed_helper_with_ops(&self, ops: &SharedOps, point: u32) {
            let result = self.helper(ops, Faults::crash_at(point));
            assert!(
                matches!(result, Err(TxError::Crashed)),
                "helper point {point}: {result:?}"
            );
        }

        fn healthy(&self) -> Journal {
            let ops = self.waiting_for_exit();
            assert!(matches!(
                self.helper(&ops, Faults::crash_at(6)),
                Err(TxError::Crashed)
            ));
            let mut journal = self.journal();
            assert_eq!(journal.phase, JournalPhase::Installed);
            journal
                .advance(JournalPhase::Healthy, journal.updated_unix + 1)
                .unwrap();
            self.runtime().write_journal(&journal).unwrap();
            journal
        }

        fn assert_original(&self, label: &str) {
            assert_eq!(
                digest(&self.target),
                self.original_digest,
                "{label}: the original bundle changed"
            );
            assert_eq!(marker(&self.target), "old", "{label}");
            assert_eq!(
                plist_string(&self.target, "CFBundleShortVersionString").unwrap(),
                OLD_VERSION,
                "{label}"
            );
        }

        fn assert_new_installed(&self, label: &str) {
            assert_eq!(marker(&self.target), "new", "{label}");
            assert_eq!(
                plist_string(&self.target, "CFBundleShortVersionString").unwrap(),
                NEW_VERSION,
                "{label}"
            );
        }
    }

    fn scoped_recover(
        fx: &Fixture,
        journal: &Journal,
        caller_is_new: bool,
        now: i64,
    ) -> Result<Outcome, TxError> {
        scoped_recover_with_faults(fx, journal, caller_is_new, Faults::none(), now)
    }

    fn scoped_recover_with_terminal_cleanup(
        fx: &Fixture,
        journal: &Journal,
        caller_is_new: bool,
        now: i64,
    ) -> Result<Outcome, TxError> {
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, journal).unwrap();
        let running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            if caller_is_new {
                &record.new_helper.cdhash
            } else {
                &record.old_helper.cdhash
            },
        );
        let scoped = MacChannelOps::for_recovery_scoped(journal, &fx.tx_dir()).unwrap();
        let outcome =
            fx.run_recovery_with_cleanup(Box::new(scoped), Faults::none(), now, true, |engine| {
                engine.recover_on_start(caller_is_new)
            });
        drop(running);
        outcome
    }

    #[test]
    fn forward_helper_reuses_the_app_staged_bundle_and_dmg() {
        let fx = Fixture::new();
        let _app_ops = fx.waiting_for_exit();
        let journal = fx.journal();
        let staged = fx.slot();
        let dmg = fx.tx_dir().join("verified.dmg");
        let staged_before = digest(&staged);
        let dmg_before = std::fs::read(&dmg).unwrap();

        let operations = MacChannelOps::for_forward_handoff(
            &journal,
            &fx.tx_dir(),
            fx.metadata(),
            fx.identity.clone(),
            fx.authorizer(),
        )
        .expect("helper should reopen the app's prepared artifacts");

        assert_eq!(operations.metadata.as_ref(), Some(&fx.metadata()));
        assert!(operations.recovery_context.is_none());
        assert_eq!(digest(&staged), staged_before);
        assert_eq!(std::fs::read(&dmg).unwrap(), dmg_before);
    }

    fn scoped_recover_with_faults(
        fx: &Fixture,
        journal: &Journal,
        caller_is_new: bool,
        faults: Faults,
        now: i64,
    ) -> Result<Outcome, TxError> {
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, journal).unwrap();
        let running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            if caller_is_new {
                &record.new_helper.cdhash
            } else {
                &record.old_helper.cdhash
            },
        );
        let scoped = MacChannelOps::for_recovery_scoped(journal, &fx.tx_dir()).unwrap();
        let outcome = fx.run_recovery(Box::new(scoped), faults, now, |engine| {
            engine.recover_on_start(caller_is_new)
        });
        drop(running);
        outcome
    }

    fn assert_live_artifacts_unchanged(
        fx: &Fixture,
        target_before: [u8; 32],
        backup_before: [u8; 32],
        journal_before: &[u8],
        reason: &str,
    ) {
        assert_eq!(
            digest(&fx.target),
            target_before,
            "{reason}: target changed"
        );
        assert_eq!(
            digest(&fx.backup()),
            backup_before,
            "{reason}: backup changed"
        );
        assert_eq!(
            std::fs::read(fx.update.join(JOURNAL)).unwrap(),
            journal_before,
            "{reason}: journal changed"
        );
    }

    #[test]
    fn engine_integration_prepare_refuses_untrusted_target_and_preserves_it() {
        let fx = Fixture::new();
        let ops = fx.stage();
        let executable = fx.target.join("Contents/MacOS/agent-usage-monitor");
        std::fs::write(&executable, b"untrusted replacement").unwrap();
        let untrusted_target = digest(&fx.target);

        let outcome = fx.prepare(&ops, Faults::none()).unwrap();
        assert_eq!(outcome, Outcome::Failed(FailureKind::Prepare));
        assert_eq!(fx.journal().phase, JournalPhase::Failed);
        assert_eq!(digest(&fx.target), untrusted_target);
        assert!(!fx.backup().exists());
    }

    #[test]
    fn recovery_identity_record_binds_installation_and_swap_objects() {
        let fx = Fixture::new();
        let _ops = fx.waiting_for_exit();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let journal = fx.journal();
        let record = read_recovery_identity(&work, &journal).unwrap();
        assert_eq!(record.tx_id, journal.tx_id.as_str());
        assert_eq!(record.installation, fx.identity);
        assert_eq!(record.old_helper.version, OLD_VERSION);
        assert_eq!(record.new_helper.version, NEW_VERSION);
        validate_recorded_bundle_pair(&work, &journal, &fx.target, &record).unwrap();

        let mut foreign = journal.clone();
        foreign.tx_id = TxId::new("223e4567e89b42d3a456426614174000").unwrap();
        assert!(read_recovery_identity(&work, &foreign).is_err());
    }

    #[test]
    fn scoped_recovery_reconstructs_without_forward_consent() {
        let fx = Fixture::new();
        let _ops = fx.waiting_for_exit();
        // The persisted transaction identity and live ad-hoc signing evidence
        // are sufficient for recovery. Current forward authorization is revoked.
        fx.consent.store(false, Ordering::SeqCst);
        let journal = fx.journal();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &journal).unwrap();
        assert_ne!(
            record.old_helper.cdhash, record.new_helper.cdhash,
            "native old/new helper fixtures must have distinct code identities"
        );
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.old_helper.cdhash,
        );
        let ops = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).unwrap();
        assert!(ops.authorization.is_none());
        assert!(ops.recovery_context.is_some());
        assert!(
            ops.authorize_recovery_operation(&journal, RecoveryOperation::Inspect)
                .is_ok()
        );
    }

    #[test]
    fn scoped_prepared_recovery_runs_engine_inspection_and_records_expected_outcome() {
        let fx = Fixture::new();
        let ops = fx.stage();
        assert_eq!(fx.prepare(&ops, Faults::none()).unwrap(), Outcome::Nothing);
        let journal = fx.journal();
        assert_eq!(journal.phase, JournalPhase::Prepared);
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &journal).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.old_helper.cdhash,
        );
        let scoped = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).unwrap();
        assert!(
            scoped
                .authorize_recovery_operation(&journal, RecoveryOperation::Inspect)
                .is_ok()
        );
        let denied = scoped
            .authorize_recovery_operation(&journal, RecoveryOperation::Restore)
            .unwrap_err();
        assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
        assert!(denied.to_string().contains("OperationDenied"));

        let outcome = fx.run_recovery(Box::new(scoped), Faults::none(), NOW + 2, |engine| {
            engine.recover_on_start(false)
        });
        assert_eq!(outcome.unwrap(), Outcome::Failed(FailureKind::Prepare));
        assert_eq!(fx.journal().phase, JournalPhase::Failed);
        fx.assert_original("Prepared recovery inspection");

        // Failed is terminal in Engine: it returns Nothing, then permits only
        // terminal cleanup under a newly reconstructed scoped context.
        let failed = fx.journal();
        let terminal = MacChannelOps::for_recovery_scoped(&failed, &fx.tx_dir()).unwrap();
        let terminal_outcome =
            fx.run_recovery(Box::new(terminal), Faults::none(), NOW + 3, |engine| {
                engine.recover_on_start(false)
            });
        assert_eq!(terminal_outcome.unwrap(), Outcome::Nothing);
        let terminal = MacChannelOps::for_recovery_scoped(&failed, &fx.tx_dir()).unwrap();
        assert_eq!(
            terminal.cleanup_finished(&failed).unwrap(),
            CleanupOutcome::Removed
        );
    }

    #[test]
    fn scoped_waiting_for_exit_recovery_records_fresh_confirmation_outcome() {
        let fx = Fixture::new();
        let _prepared = fx.waiting_for_exit();
        let journal = fx.journal();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &journal).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.old_helper.cdhash,
        );
        let scoped = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).unwrap();
        let outcome = fx.run_recovery(Box::new(scoped), Faults::none(), NOW + 2, |engine| {
            engine.recover_on_start(false)
        });
        assert_eq!(outcome.unwrap(), Outcome::Failed(FailureKind::Prepare));
        assert_eq!(fx.journal().phase, JournalPhase::Failed);
        fx.assert_original("WaitingForExit scoped recovery");
    }

    #[test]
    fn scoped_installing_before_swap_records_rollback_without_changing_old_bytes() {
        let fx = Fixture::new();
        let _prepared = fx.waiting_for_exit();
        let mut journal = fx.journal();
        journal
            .advance(JournalPhase::Installing, journal.updated_unix + 1)
            .unwrap();
        fx.runtime().write_journal(&journal).unwrap();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &journal).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.old_helper.cdhash,
        );
        let scoped = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).unwrap();
        let outcome = fx.run_recovery(Box::new(scoped), Faults::none(), NOW + 2, |engine| {
            engine.recover_on_start(false)
        });
        assert_eq!(outcome.unwrap(), Outcome::RolledBack);
        assert_eq!(fx.journal().phase, JournalPhase::RolledBack);
        fx.assert_original("Installing before swap");
    }

    #[test]
    fn scoped_installed_new_caller_waits_for_health_inside_deadline() {
        let fx = Fixture::new();
        let prepared = fx.waiting_for_exit();
        fx.crashed_helper_with_ops(&prepared, 6);
        let journal = fx.journal();
        assert_eq!(journal.phase, JournalPhase::Installed);
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &journal).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.new_helper.cdhash,
        );
        let scoped = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).unwrap();
        let outcome = fx.run(
            Box::new(scoped),
            Faults::none(),
            WITHIN_HEALTH_WINDOW,
            |engine| engine.recover_on_start(true),
        );
        assert_eq!(outcome.unwrap(), Outcome::AwaitHealth);
        assert_eq!(fx.journal().phase, JournalPhase::Installed);
        fx.assert_new_installed("Installed health wait");
    }

    #[test]
    fn scoped_interrupted_reverse_swap_resumes_to_rolled_back() {
        let fx = Fixture::new();
        let prepared = fx.waiting_for_exit();
        fx.crashed_helper_with_ops(&prepared, 4);
        let mut journal = fx.journal();
        journal
            .fail(FailureKind::Install, journal.updated_unix + 1)
            .unwrap();
        fx.runtime().write_journal(&journal).unwrap();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &journal).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.old_helper.cdhash,
        );
        let scoped = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).unwrap();
        let interrupted = fx.run(
            Box::new(scoped),
            // Point 3 intentionally leaves an unregistered mkdir and is
            // rejected by recovery; point 4 leaves the root durably ledgered.
            Faults::crash_at(4),
            AFTER_HEALTH_WINDOW,
            |engine| engine.recover_on_start(false),
        );
        assert!(matches!(interrupted, Err(TxError::Crashed)));
        assert_eq!(fx.journal().phase, JournalPhase::RollingBack);
        fx.assert_new_installed("interrupted reverse swap before exchange");

        let journal = fx.journal();
        let scoped = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).unwrap();
        let resumed = fx.run_recovery(
            Box::new(scoped),
            Faults::none(),
            AFTER_HEALTH_WINDOW + 1,
            |engine| engine.recover_on_start(false),
        );
        assert_eq!(resumed.unwrap(), Outcome::RolledBack);
        assert_eq!(fx.journal().phase, JournalPhase::RolledBack);
        fx.assert_original("resumed reverse swap");

        let journal = fx.journal();
        let terminal = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).unwrap();
        let terminal_outcome = fx.run(Box::new(terminal), Faults::none(), NOW + 200, |engine| {
            engine.recover_on_start(false)
        });
        assert_eq!(terminal_outcome.unwrap(), Outcome::Nothing);
    }

    #[test]
    fn one_scoped_old_caller_rolls_back_across_forward_and_reverse_swaps() {
        let fx = Fixture::new();
        let prepared = fx.waiting_for_exit();
        let before_swap = fx.journal();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let before_record = read_recovery_identity(&work, &before_swap).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &before_record.old_helper.cdhash,
        );
        let scoped_before = MacChannelOps::for_recovery_scoped(&before_swap, &fx.tx_dir()).unwrap();
        assert!(
            scoped_before
                .authorize_recovery_operation(&before_swap, RecoveryOperation::Inspect)
                .is_ok()
        );

        let interrupted = fx.helper(&prepared, Faults::crash_at(4));
        assert!(matches!(interrupted, Err(TxError::Crashed)));
        assert_eq!(fx.journal().phase, JournalPhase::Installing);
        assert_eq!(marker(&fx.target), "new");
        assert_eq!(marker(&fx.slot()), "old");

        let journal = fx.journal();
        let record = read_recovery_identity(&work, &journal).unwrap();
        assert_eq!(record.old_helper.cdhash, before_record.old_helper.cdhash);
        // The same injected old caller is now in the staged slot after swap.
        let scoped = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).unwrap();
        let outcome = fx.run_recovery(
            Box::new(scoped),
            Faults::none(),
            AFTER_HEALTH_WINDOW,
            |engine| engine.recover_on_start(false),
        );
        assert_eq!(outcome.unwrap(), Outcome::RolledBack);
        assert_eq!(fx.journal().phase, JournalPhase::RolledBack);
        fx.assert_original("same scoped caller after reverse swap");
        let rolled_back = fx.journal();
        let record = read_recovery_identity(&work, &rolled_back).unwrap();
        assert_ne!(
            identity(&open_directory_no_follow(&fx.target).unwrap()).unwrap(),
            record.old_bundle
        );
        assert_eq!(
            identity(&open_dir_at(work.as_raw_fd(), &c_name(STAGED_BUNDLE).unwrap()).unwrap())
                .unwrap(),
            record.old_bundle
        );
        assert_eq!(
            identity(
                &open_dir_at(work.as_raw_fd(), &c_name(RESTORE_BUNDLE_NAME).unwrap()).unwrap()
            )
            .unwrap(),
            record.staged_bundle
        );
        validate_recorded_bundle_pair(&work, &rolled_back, &fx.target, &record).unwrap();
        // Engine calls matches_backup after restore; it ran under the same
        // scoped caller and therefore had to resolve old helper at target.
    }

    #[test]
    fn scoped_reverse_swap_crash_resume_is_idempotent_for_the_same_old_caller() {
        // Restore boundaries 1, 2, 4-8 are resumed below. Point 3 deliberately
        // leaves an unregistered root and is tested as a denial separately.
        for point in [1, 2, 4, 5, 6, 7, 8] {
            let fx = Fixture::new();
            fx.crashed_helper(4); // forward swap; leave Installing journal
            let interrupted = scoped_recover_with_faults(
                &fx,
                &fx.journal(),
                false,
                Faults::crash_at(point),
                AFTER_HEALTH_WINDOW,
            );
            assert!(
                matches!(interrupted, Err(TxError::Crashed)),
                "restore fault {point}: {interrupted:?}"
            );
            let rolling_back = fx.journal();
            assert_eq!(rolling_back.phase, JournalPhase::RollingBack);

            let work = open_private_root(&fx.tx_dir()).unwrap();
            let record = read_recovery_identity(&work, &rolling_back).unwrap();
            let target_before_resume =
                identity(&open_directory_no_follow(&fx.target).unwrap()).unwrap();
            assert!(
                fx.backup().exists(),
                "restore fault {point}: backup vanished before resume; phase={:?}, backup={:?}, tx entries={:?}",
                rolling_back.phase,
                rolling_back.backup,
                std::fs::read_dir(fx.tx_dir())
                    .unwrap()
                    .filter_map(Result::ok)
                    .map(|entry| entry.file_name())
                    .collect::<Vec<_>>(),
            );
            let _backup_digest_before_resume = bundle_digest(&fx.backup()).unwrap();
            if let Some((NodeKind::Dir, restore_root)) =
                stat_at(work.as_raw_fd(), &c_name(RESTORE_BUNDLE_NAME).unwrap()).unwrap()
            {
                assert!(
                    ledger_contains_identity(
                        &work,
                        &rolling_back.tx_id,
                        RESTORE_BUNDLE_NAME,
                        NodeKind::Dir,
                        restore_root
                    )
                    .unwrap()
                );
                let ledger = ledger_read(&work).unwrap().unwrap();
                let marker = ledger
                    .entries
                    .iter()
                    .find(|entry| entry.name == RESTORE_BUNDLE_NAME)
                    .unwrap()
                    .variants
                    .iter()
                    .find(|variant| variant.root == restore_root)
                    .unwrap();
                assert_eq!(marker.root_owned, point == 4 || point == 5);
            }
            if point == 8 {
                // RENAME_SWAP completed. The old helper is still the caller;
                // the reverse topology must validate without replacing any
                // of its objects on resume.
                assert_ne!(
                    identity(&open_directory_no_follow(&fx.target).unwrap()).unwrap(),
                    record.old_bundle
                );
                assert_eq!(
                    identity(
                        &open_dir_at(work.as_raw_fd(), &c_name(STAGED_BUNDLE).unwrap()).unwrap()
                    )
                    .unwrap(),
                    record.old_bundle
                );
                assert_eq!(
                    identity(
                        &open_dir_at(work.as_raw_fd(), &c_name(RESTORE_BUNDLE_NAME).unwrap())
                            .unwrap()
                    )
                    .unwrap(),
                    record.staged_bundle
                );
                assert!(
                    validate_recorded_bundle_pair(&work, &rolling_back, &fx.target, &record)
                        .is_ok()
                );
                let _running = RunningIdentityEvidence::set(
                    BUNDLE_ID,
                    TEAM_ID,
                    DESIGNATED_REQUIREMENT,
                    &record.old_helper.cdhash,
                );
                let completed =
                    MacChannelOps::for_recovery_scoped(&rolling_back, &fx.tx_dir()).unwrap();
                assert!(completed.matches_backup(&rolling_back).unwrap());
            }

            let resumed = scoped_recover_with_terminal_cleanup(
                &fx,
                &rolling_back,
                false,
                AFTER_HEALTH_WINDOW + 1,
            );
            assert_eq!(
                resumed.unwrap(),
                Outcome::RolledBack,
                "resume restore fault {point}"
            );
            let rolled_back = fx.journal();
            assert_eq!(rolled_back.phase, JournalPhase::RolledBack);
            fx.assert_original(&format!("scoped resume after restore fault {point}"));
            if point != 8 {
                assert_ne!(
                    target_before_resume,
                    identity(&open_directory_no_follow(&fx.target).unwrap()).unwrap()
                );
            } else {
                assert_eq!(
                    target_before_resume,
                    identity(&open_directory_no_follow(&fx.target).unwrap()).unwrap()
                );
            }
            let target_bytes = digest(&fx.target);
            let journal_bytes = std::fs::read(fx.update.join(JOURNAL)).unwrap();
            assert!(
                !fx.backup().exists(),
                "restore fault {point}: terminal rollback cleanup retained its backup"
            );
            assert!(
                !fx.tx_dir().exists(),
                "restore fault {point}: terminal rollback cleanup retained its transaction"
            );
            // A second startup sees the terminal journal without any leftover
            // transaction context. Recovery must remain idempotent and leave
            // the restored bundle and journal untouched.
            let terminal_ops = fx.recovery_ops();
            assert_eq!(
                fx.run(
                    terminal_ops,
                    Faults::none(),
                    AFTER_HEALTH_WINDOW + 2,
                    |engine| engine.recover_on_start(false)
                )
                .unwrap(),
                Outcome::Nothing
            );
            assert_eq!(digest(&fx.target), target_bytes);
            assert_eq!(
                std::fs::read(fx.update.join(JOURNAL)).unwrap(),
                journal_bytes
            );
            assert!(!fx.tx_dir().exists());
        }
    }

    #[test]
    fn scoped_recovery_rejects_unregistered_restore_root_and_resumes_real_partial_ditto() {
        let _native = test_support::serialize_native_tools();
        // B: the directory exists but the ledger marker was not committed.
        let fx = Fixture::new();
        fx.crashed_helper(4);
        let denied = scoped_recover_with_faults(
            &fx,
            &fx.journal(),
            false,
            Faults::crash_at(3),
            AFTER_HEALTH_WINDOW,
        );
        assert!(matches!(denied, Err(TxError::Crashed)));
        let rolling = fx.journal();
        assert_eq!(rolling.phase, JournalPhase::RollingBack);
        let before_target = digest(&fx.target);
        let before_backup = digest(&fx.backup());
        let before_journal = std::fs::read(fx.update.join(JOURNAL)).unwrap();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let unregistered_id = identity(
            &open_dir_at(work.as_raw_fd(), &c_name(RESTORE_BUNDLE_NAME).unwrap()).unwrap(),
        )
        .unwrap();
        assert!(
            !ledger_contains_identity(
                &work,
                &rolling.tx_id,
                RESTORE_BUNDLE_NAME,
                NodeKind::Dir,
                unregistered_id,
            )
            .unwrap()
        );
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &read_recovery_identity(&work, &rolling)
                .unwrap()
                .old_helper
                .cdhash,
        );
        let error = MacChannelOps::for_recovery_scoped(&rolling, &fx.tx_dir())
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(digest(&fx.target), before_target);
        assert_eq!(digest(&fx.backup()), before_backup);
        assert_eq!(
            std::fs::read(fx.update.join(JOURNAL)).unwrap(),
            before_journal
        );

        // D/M-1: the real production-launched ditto is deliberately abandoned
        // after partial output; recovery must fence it, clear its root, recopy,
        // verify, and complete rollback.
        let mut fx = Fixture::new();
        add_interruption_payload(&fx.target);
        fx.original_digest = digest(&fx.target);
        fx.crashed_helper(4);
        let guard = script_fault("ditto", 0, FaultMode::AbandonDittoChild, false);
        let rolling = fx.journal();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &rolling).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.old_helper.cdhash,
        );
        let scoped = MacChannelOps::for_recovery_scoped(&rolling, &fx.tx_dir()).unwrap();
        let restore_errors = Rc::new(RefCell::new(Vec::new()));
        let interrupted = fx.run(
            Box::new(RecoveryDiagnosticOps {
                inner: Box::new(scoped),
                restore_errors: Rc::clone(&restore_errors),
                stop_after_restore_error: true,
                forward_terminal_cleanup: false,
            }),
            Faults::none(),
            AFTER_HEALTH_WINDOW,
            |engine| engine.recover_on_start(false),
        );
        drop(guard);
        let mut abandoned = AbandonedCopierGuard(test_support::take_abandoned_ditto_pid());
        assert!(
            matches!(interrupted, Err(TxError::Crashed)),
            "partial ditto interruption: {interrupted:?}"
        );
        assert_eq!(
            restore_errors.borrow().as_slice(),
            &["Backup(\"injected abandonment of real ditto child\")".to_owned()]
        );
        let rolling = fx.journal();
        assert_eq!(rolling.phase, JournalPhase::RollingBack);
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &rolling).unwrap();
        let restore_dir =
            open_dir_at(work.as_raw_fd(), &c_name(RESTORE_BUNDLE_NAME).unwrap()).unwrap();
        let restore_id = identity(&restore_dir).unwrap();
        let root_path = fd_path(&restore_dir).unwrap();
        // T2 mutation: replacing the real child interruption with a synthetic
        // error must fail because there is no real partial payload/process.
        let orphan = scan_registered_root_processes(restore_id, &root_path)
            .unwrap()
            .into_iter()
            .next()
            .expect("abandoned production ditto must still use the registered root");
        let orphan_pid = orphan.pid;
        assert_eq!(abandoned.0, Some(orphan_pid));
        let cleanup_sentinel = fx
            .tx_dir()
            .join(RESTORE_BUNDLE_NAME)
            .join("Contents/Resources/aum-m1-cleanup-sentinel");
        std::fs::write(&cleanup_sentinel, b"must be removed before recopy").unwrap();
        let partial_items = std::fs::read_dir(
            fx.tx_dir()
                .join(RESTORE_BUNDLE_NAME)
                .join("Contents/Resources"),
        )
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("aum-copy-"))
        .count();
        assert!(partial_items > 0 && partial_items < INTERRUPTED_COPY_FILES);
        assert!(
            ledger_contains_identity(
                &work,
                &rolling.tx_id,
                RESTORE_BUNDLE_NAME,
                NodeKind::Dir,
                restore_id,
            )
            .unwrap()
        );
        let ledger = ledger_read(&work).unwrap().unwrap();
        assert!(
            ledger
                .entries
                .iter()
                .find(|entry| entry.name == RESTORE_BUNDLE_NAME)
                .unwrap()
                .variants
                .iter()
                .find(|variant| variant.root == restore_id)
                .unwrap()
                .root_owned
        );
        assert_ne!(
            identity(&open_directory_no_follow(&fx.target).unwrap()).unwrap(),
            record.old_bundle
        );
        assert_eq!(
            bundle_digest(&fx.backup()).unwrap(),
            read_recovery_swap_state(&work, &rolling)
                .unwrap()
                .backup_digest
        );

        assert_eq!(
            scoped_recover(&fx, &rolling, false, AFTER_HEALTH_WINDOW + 1).unwrap(),
            Outcome::RolledBack
        );
        assert_eq!(fx.journal().phase, JournalPhase::RolledBack);
        assert!(
            !cleanup_sentinel.exists(),
            "partial root was not cleared before recopy"
        );
        assert!(
            scan_registered_root_processes(restore_id, &root_path)
                .unwrap()
                .is_empty(),
            "recovery did not fence the abandoned production ditto"
        );
        let orphan_status = abandoned.reap();
        assert!(libc::WIFSIGNALED(orphan_status));
        assert!(matches!(
            libc::WTERMSIG(orphan_status),
            libc::SIGTERM | libc::SIGKILL
        ));
        fx.assert_original("resume after partial ditto");
        let target_id = identity(&open_directory_no_follow(&fx.target).unwrap()).unwrap();
        let restore_id = identity(
            &open_dir_at(work.as_raw_fd(), &c_name(RESTORE_BUNDLE_NAME).unwrap()).unwrap(),
        )
        .unwrap();
        let journal_bytes = std::fs::read(fx.update.join(JOURNAL)).unwrap();
        assert_eq!(
            scoped_recover(&fx, &fx.journal(), false, AFTER_HEALTH_WINDOW + 2).unwrap(),
            Outcome::Nothing
        );
        assert_eq!(
            identity(&open_directory_no_follow(&fx.target).unwrap()).unwrap(),
            target_id
        );
        assert_eq!(
            identity(
                &open_dir_at(work.as_raw_fd(), &c_name(RESTORE_BUNDLE_NAME).unwrap()).unwrap()
            )
            .unwrap(),
            restore_id
        );
        assert_eq!(
            std::fs::read(fx.update.join(JOURNAL)).unwrap(),
            journal_bytes
        );
    }

    fn lightweight_transaction() -> (CanonicalTemp, PathBuf, File, TxId) {
        let temp = canonical_tempdir();
        let parent = temp.path().join("apps");
        std::fs::create_dir(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        let tx_path = parent.join(format!(".aum-{TX}"));
        std::fs::create_dir(&tx_path).unwrap();
        std::fs::set_permissions(&tx_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let tx = open_private_root(&tx_path).unwrap();
        let tx_id = TxId::new(TX).unwrap();
        let ledger = Ledger {
            tx_id: tx_id.as_str().to_owned(),
            directory: identity(&tx).unwrap(),
            entries: Vec::new(),
        };
        write_file_at(&tx, LEDGER_FILE, &serde_json::to_vec(&ledger).unwrap()).unwrap();
        (temp, parent, tx, tx_id)
    }

    fn root_owned_variant(path: &Path) -> Variant {
        Variant {
            kind: NodeKind::Dir,
            root: identity(&open_private_root(path).unwrap()).unwrap(),
            tree: Vec::new(),
            root_owned: true,
        }
    }

    struct KillAndReapOnDrop(std::process::Child);

    impl Drop for KillAndReapOnDrop {
        fn drop(&mut self) {
            if !matches!(self.0.try_wait(), Ok(Some(_))) {
                let _ = self.0.kill();
            }
            let _ = self.0.wait();
        }
    }

    struct AbandonedCopierGuard(Option<libc::pid_t>);

    impl AbandonedCopierGuard {
        fn reap(&mut self) -> libc::c_int {
            let pid = self.0.take().expect("copier guard already disarmed");
            let mut status = 0;
            assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
            status
        }
    }

    impl Drop for AbandonedCopierGuard {
        fn drop(&mut self) {
            if let Some(pid) = self.0.take() {
                unsafe { libc::kill(-pid, libc::SIGKILL) };
                let mut status = 0;
                unsafe { libc::waitpid(pid, &mut status, 0) };
            }
        }
    }

    fn test_ditto_source(path: &Path) {
        std::fs::create_dir_all(path.join("Contents/Resources")).unwrap();
        for index in 0..96 {
            std::fs::write(
                path.join(format!("Contents/Resources/payload-{index:03}")),
                vec![index as u8; 256 * 1024],
            )
            .unwrap();
        }
    }

    #[allow(clippy::zombie_processes)] // The fixture intentionally abandons the child to exercise recovery.
    fn spawn_abandoned_test_ditto(source: &Path, destination: &File) -> libc::pid_t {
        use std::os::unix::process::CommandExt;
        let destination_fd = destination.as_raw_fd();
        let mut command = std::process::Command::new("/usr/bin/ditto");
        command
            .args(["--rsrc", "--extattr", "--acl", "--qtn"])
            .arg(source)
            .arg(".");
        // D1(a) mutation: removing this descriptor-bound chdir means the
        // process scanner will not attribute this writer to the registered root.
        unsafe {
            command.pre_exec(move || {
                if libc::fchdir(destination_fd) == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            });
        }
        command.process_group(0);
        let child = command.spawn().unwrap();
        child.id() as libc::pid_t
    }

    fn wait_for_root_copier(directory: &File, root: FileIdentity) -> OrphanCopier {
        let path = fd_path(directory).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let matches = scan_registered_root_processes(root, &path).unwrap();
            if let Some(copier) = matches.first() {
                return *copier;
            }
            assert!(
                Instant::now() < deadline,
                "ditto did not enter the registered root"
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn d1_abandoned_ditto_is_fenced_before_registered_root_clear() {
        let _native = test_support::serialize_native_tools();
        let temp = canonical_tempdir();
        let source = temp.path().join("source.app");
        test_ditto_source(&source);
        let root_path = temp.path().join("registered.app");
        std::fs::create_dir(&root_path).unwrap();
        std::fs::set_permissions(&root_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let root = open_private_root(&root_path).unwrap();
        let root_id = identity(&root).unwrap();
        let pid = spawn_abandoned_test_ditto(&source, &root);
        let observed = wait_for_root_copier(&root, root_id);
        assert_eq!(observed.pid, pid);
        drop(root);
        let root_again = open_private_root(&root_path).unwrap();
        assert!(clear_registered_root(&root_again, root_id).unwrap());
        assert!(std::fs::read_dir(&root_path).unwrap().next().is_none());
        assert!(
            scan_registered_root_processes(root_id, &fd_path(&root_again).unwrap())
                .unwrap()
                .is_empty()
        );
        // The test remains the process parent after dropping the Child handle;
        // waitpid reaps it after the fence signals its isolated process group.
        let mut status = 0;
        assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
    }

    #[test]
    fn d1_stopped_abandoned_ditto_is_killed_and_rescanned() {
        let _native = test_support::serialize_native_tools();
        let temp = canonical_tempdir();
        let source = temp.path().join("source.app");
        test_ditto_source(&source);
        let root_path = temp.path().join("registered.app");
        std::fs::create_dir(&root_path).unwrap();
        std::fs::set_permissions(&root_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let root = open_private_root(&root_path).unwrap();
        let root_id = identity(&root).unwrap();
        let pid = spawn_abandoned_test_ditto(&source, &root);
        let observed = wait_for_root_copier(&root, root_id);
        assert_eq!(observed.pid, pid);
        assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
        drop(root);
        let root_again = open_private_root(&root_path).unwrap();
        let cleared = clear_registered_root(&root_again, root_id)
            .unwrap_or_else(|error| panic!("stopped orphan clear failed: {error:?}"));
        let remaining =
            scan_registered_root_processes(root_id, &fd_path(&root_again).unwrap()).unwrap();
        if !remaining.is_empty() {
            // Mutation-test cleanup: don't leak a deliberately unfenced
            // SIGSTOP'd process after the expected assertion.
            fence_orphan_copiers(&root_again, root_id).unwrap();
        }
        let mut status = 0;
        assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
        assert!(
            cleared && remaining.is_empty(),
            "stopped orphan escaped fence"
        );
    }

    #[test]
    fn d1_fence_preserves_unrelated_process_and_refuses_other_writer() {
        use std::os::unix::process::CommandExt;
        let _native = test_support::serialize_native_tools();
        let temp = canonical_tempdir();
        let root_path = temp.path().join("registered.app");
        std::fs::create_dir(&root_path).unwrap();
        std::fs::set_permissions(&root_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let root = open_private_root(&root_path).unwrap();
        let root_id = identity(&root).unwrap();
        let mut unrelated =
            spawn_isolated_child(std::process::Command::new("/bin/sleep").arg("60")).unwrap();
        let unrelated_pid = unrelated.0.id() as libc::pid_t;
        let unrelated_fence = fence_orphan_copiers(&root, root_id);
        let unrelated_alive = unsafe { libc::kill(unrelated_pid, 0) } == 0;
        let unrelated_reaped = terminate_child_group(&mut unrelated.0, &unrelated.1).is_ok();
        assert!(unrelated_fence.is_ok());
        assert!(unrelated_alive, "fence signaled an unrelated process");
        assert!(
            unrelated_reaped,
            "test cleanup failed to reap unrelated process"
        );

        let nested = root_path.join("nested");
        std::fs::create_dir(&nested).unwrap();
        let nested_dir = open_private_root(&nested).unwrap();
        let root_fd = nested_dir.as_raw_fd();
        let mut writer = std::process::Command::new("/bin/sleep");
        writer.arg("60");
        unsafe {
            writer.pre_exec(move || {
                if libc::fchdir(root_fd) == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            });
        }
        let writer = KillAndReapOnDrop(writer.spawn().unwrap());
        let refused = clear_registered_root(&root, root_id);
        let writer_alive = unsafe { libc::kill(writer.0.id() as libc::pid_t, 0) } == 0;
        let refusal_reason = refused.unwrap_err().to_string();
        assert!(
            writer_alive,
            "refusal unexpectedly signaled the unrelated writer"
        );
        // D1(c) mutation: accepting this non-ditto writer or changing the
        // fail-closed reason must make this exact diagnostic assertion fail.
        assert_eq!(
            refusal_reason,
            "orphan copier fence failed: unrelated same-user process has the registered root as cwd"
        );
        assert!(root_path.join("nested").is_dir());
    }

    #[test]
    fn l3_vnode_device_comparison_uses_u32_on_both_values() {
        let vnode_device = 0x42u64;
        let root_device = 0x1_0000_0042u64;
        assert!(vnode_device_matches_root(vnode_device, root_device));
        assert!(!vnode_device_matches_root(0x43u64, root_device));
    }

    #[test]
    fn d3_staging_and_backup_destinations_are_exclusive_and_fd_bound() {
        let _native = test_support::serialize_native_tools();
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let tx_path = parent.join(format!(".aum-{TX}"));
        let source = parent.join("source.app");
        std::fs::create_dir(&source).unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(source.join("payload"), b"same bytes").unwrap();
        let outside = parent.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("sentinel"), b"unchanged").unwrap();
        std::os::unix::fs::symlink(&outside, tx_path.join("stage.app")).unwrap();
        // Mutation: replacing exclusive mkdir with the permissive helper would
        // adopt this planted directory and the assertion below would fail.
        assert!(
            copy_bundle_to_registered_root(
                &tx,
                &tx_id,
                "stage.app",
                &source,
                CopySourceValidation::MountedDirectory,
            )
            .is_err()
        );
        assert_eq!(
            std::fs::read(outside.join("sentinel")).unwrap(),
            b"unchanged"
        );
        std::fs::create_dir(tx_path.join("backup.app")).unwrap();
        std::fs::set_permissions(
            tx_path.join("backup.app"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        assert!(
            copy_bundle_to_registered_root(
                &tx,
                &tx_id,
                "backup.app",
                &source,
                CopySourceValidation::PrivateRoot,
            )
            .is_err()
        );
        assert!(
            std::fs::read_dir(tx_path.join("backup.app"))
                .unwrap()
                .next()
                .is_none()
        );
        copy_bundle_to_registered_root(
            &tx,
            &tx_id,
            "backup-ok.app",
            &source,
            CopySourceValidation::PrivateRoot,
        )
        .unwrap();
        assert_eq!(
            std::fs::read(tx_path.join("backup-ok.app/payload")).unwrap(),
            b"same bytes"
        );
        let ledger = ledger_read_bound(&tx, &tx_id).unwrap().unwrap();
        assert!(ledger.entries.iter().any(|entry| {
            entry.name == "backup-ok.app" && entry.variants.iter().any(|variant| variant.root_owned)
        }));

        let partial_source = parent.join("partial-source.app");
        std::fs::create_dir_all(partial_source.join("Contents/Resources")).unwrap();
        for index in 0..4 {
            std::fs::write(
                partial_source.join(format!("Contents/Resources/aum-copy-{index}")),
                vec![index as u8; 2 * 1024 * 1024],
            )
            .unwrap();
        }
        let partial_destination = tx_path.join("partial.app");
        let guard = script_fault("ditto", 0, FaultMode::InterruptDittoChild, false);
        let interrupted = copy_bundle_to_registered_root(
            &tx,
            &tx_id,
            "partial.app",
            &partial_source,
            CopySourceValidation::PrivateRoot,
        );
        drop(guard);
        assert!(interrupted.is_err());
        let partial_entry = ledger_read_bound(&tx, &tx_id)
            .unwrap()
            .unwrap()
            .entries
            .into_iter()
            .find(|entry| entry.name == "partial.app")
            .unwrap();
        assert!(
            partial_entry
                .variants
                .iter()
                .any(|variant| variant.root_owned)
        );
        // D3(b) mutation: omitting the pre-copy marker leaves this interrupted
        // root absent from the ledger, so this lookup and cleanup must fail.
        assert!(remove_recorded_entry(&tx, &tx_id, "partial.app", &partial_entry).unwrap());
        assert!(!partial_destination.exists());
    }

    #[test]
    fn d3_stage_and_backup_mkdir_crashes_leave_unmarked_roots_unadopted() {
        let _native = test_support::serialize_native_tools();
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let source = parent.join("source.app");
        std::fs::create_dir(&source).unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(source.join("payload"), b"source").unwrap();

        for (name, source_validation) in [
            ("stage-crash.app", CopySourceValidation::MountedDirectory),
            ("backup-crash.app", CopySourceValidation::PrivateRoot),
        ] {
            let crash = test_support::CopyRootMarkerCrashGuard::set(name);
            let interrupted =
                copy_bundle_to_registered_root(&tx, &tx_id, name, &source, source_validation);
            drop(crash);
            assert_eq!(
                interrupted.unwrap_err().to_string(),
                "injected crash after destination mkdirat before root_owned marker"
            );

            let root_path = parent.join(format!(".aum-{TX}")).join(name);
            let root = open_private_root(&root_path).unwrap();
            let root_id = identity(&root).unwrap();
            let ledger = ledger_read_bound(&tx, &tx_id).unwrap().unwrap();
            assert!(!ledger.entries.iter().any(|entry| {
                entry.name == name
                    && entry
                        .variants
                        .iter()
                        .any(|variant| variant.root == root_id && variant.root_owned)
            }));
            assert!(std::fs::read_dir(&root_path).unwrap().next().is_none());

            // Mutation: moving root_owned registration before the crash seam
            // adopts this root; removing mkdirat exclusivity reuses it on retry.
            let retry =
                copy_bundle_to_registered_root(&tx, &tx_id, name, &source, source_validation);
            assert_eq!(retry.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
            assert!(std::fs::read_dir(&root_path).unwrap().next().is_none());
        }
    }

    #[test]
    fn backup_and_restore_copy_sources_require_private_root_validation() {
        let _native = test_support::serialize_native_tools();
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let source = parent.join("writable-source.app");
        std::fs::create_dir(&source).unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o777)).unwrap();
        std::fs::write(source.join("payload"), b"must not be copied").unwrap();

        // Backup path: reject before creating or registering its destination.
        let backup = copy_bundle_to_registered_root(
            &tx,
            &tx_id,
            "invalid-backup.app",
            &source,
            CopySourceValidation::PrivateRoot,
        )
        .unwrap_err();
        assert_eq!(backup.kind(), io::ErrorKind::PermissionDenied);
        assert!(
            !parent
                .join(format!(".aum-{TX}"))
                .join("invalid-backup.app")
                .exists()
        );

        // Restore path: the pre-registered destination remains unchanged when
        // the backup source violates open_private_root's owner/mode rule.
        let destination_path = parent.join(format!(".aum-{TX}/restore.app"));
        std::fs::create_dir(&destination_path).unwrap();
        std::fs::set_permissions(&destination_path, std::fs::Permissions::from_mode(0o700))
            .unwrap();
        let destination = open_private_root(&destination_path).unwrap();
        let destination_id = identity(&destination).unwrap();
        let restore =
            copy_private_bundle_into_registered_root(&source, &destination_path, destination_id)
                .unwrap_err();
        assert_eq!(restore.kind(), io::ErrorKind::PermissionDenied);
        assert!(
            std::fs::read_dir(&destination_path)
                .unwrap()
                .next()
                .is_none()
        );
    }

    #[test]
    fn d4_descriptor_copy_preserves_root_mode_and_extended_attributes() {
        let _native = test_support::serialize_native_tools();
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let source = parent.join("metadata-source.app");
        std::fs::create_dir(&source).unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o750)).unwrap();
        std::fs::write(source.join("payload"), b"metadata copy").unwrap();
        let source_c = CString::new(source.as_os_str().as_bytes()).unwrap();
        let attribute = c"com.example.aum.batch2";
        let value = b"root metadata";
        assert_eq!(
            unsafe {
                libc::setxattr(
                    source_c.as_ptr(),
                    attribute.as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                    0,
                )
            },
            0
        );
        let username = std::process::Command::new("/usr/bin/id")
            .arg("-un")
            .output()
            .unwrap();
        assert!(username.status.success());
        let username = String::from_utf8(username.stdout).unwrap();
        let acl = format!(
            "{} allow read,write,readattr,writeattr,readextattr,writeextattr,readsecurity",
            username.trim()
        );
        let acl_status = std::process::Command::new("/bin/chmod")
            .arg("+a")
            .arg(acl)
            .arg(&source)
            .status()
            .unwrap();
        assert!(
            acl_status.success(),
            "could not set test ACL on APFS fixture"
        );
        copy_bundle_to_registered_root(
            &tx,
            &tx_id,
            "metadata-copy.app",
            &source,
            CopySourceValidation::MountedDirectory,
        )
        .unwrap();
        let destination = parent.join(format!(".aum-{TX}/metadata-copy.app"));
        assert_eq!(
            bundle_digest(&destination).unwrap(),
            bundle_digest(&source).unwrap()
        );
        assert_eq!(
            std::fs::metadata(&destination).unwrap().mode() & 0o777,
            0o750
        );
        let destination_root = open_directory_no_follow(&destination).unwrap();
        let mut copied_xattr = vec![0u8; value.len()];
        let copied_size = unsafe {
            libc::fgetxattr(
                destination_root.as_raw_fd(),
                attribute.as_ptr(),
                copied_xattr.as_mut_ptr().cast(),
                copied_xattr.len(),
                0,
                0,
            )
        };
        // D4 mutation: dropping COPYFILE_METADATA loses this root xattr and
        // the ACL/mode checks below, so this native regression must fail.
        assert_eq!(copied_size, value.len() as isize);
        assert_eq!(copied_xattr, value);
        let acl_entries = |path: &Path| {
            let output = std::process::Command::new("/bin/ls")
                .args(["-lde"])
                .arg(path)
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .skip(1)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert!(!acl_entries(&source).is_empty());
        assert_eq!(acl_entries(&destination), acl_entries(&source));
    }

    fn age_test_file(path: &Path) {
        let earlier = SystemTime::now() - Duration::from_secs(5);
        let since_epoch = earlier.duration_since(std::time::UNIX_EPOCH).unwrap();
        let times = [
            libc::timeval {
                tv_sec: since_epoch.as_secs() as libc::time_t,
                tv_usec: 0,
            },
            libc::timeval {
                tv_sec: since_epoch.as_secs() as libc::time_t,
                tv_usec: 0,
            },
        ];
        let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::utimes(path.as_ptr(), times.as_ptr()) }, 0);
    }

    fn make_test_file_future(path: &Path) {
        let later = SystemTime::now() + Duration::from_secs(60);
        let since_epoch = later.duration_since(std::time::UNIX_EPOCH).unwrap();
        let times = [
            libc::timeval {
                tv_sec: since_epoch.as_secs() as libc::time_t,
                tv_usec: 0,
            },
            libc::timeval {
                tv_sec: since_epoch.as_secs() as libc::time_t,
                tv_usec: 0,
            },
        ];
        let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::utimes(path.as_ptr(), times.as_ptr()) }, 0);
    }

    #[test]
    fn r2_selects_quarantine_inode_and_prunes_stale_variants() {
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let name = RESTORE_BUNDLE_NAME;
        let stale = Variant {
            kind: NodeKind::Dir,
            root: FileIdentity {
                device: identity(&tx).unwrap().device,
                inode: u64::MAX - 1,
            },
            tree: Vec::new(),
            root_owned: true,
        };
        let quarantine_path = parent.join(format!(".aum-{TX}")).join("quarantine-root");
        std::fs::create_dir(&quarantine_path).unwrap();
        std::fs::set_permissions(&quarantine_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let actual = root_owned_variant(&quarantine_path);
        let quarantine_name = root_quarantine_name(name, actual.root);
        let final_quarantine = parent.join(format!(".aum-{TX}")).join(&quarantine_name);
        std::fs::rename(&quarantine_path, &final_quarantine).unwrap();
        ledger_add(&tx, &tx_id, name, stale.clone()).unwrap();
        ledger_add(&tx, &tx_id, name, actual.clone()).unwrap();
        ledger_add(&tx, &tx_id, &quarantine_name, actual).unwrap();
        let entry = ledger_read_bound(&tx, &tx_id)
            .unwrap()
            .unwrap()
            .entries
            .into_iter()
            .find(|entry| entry.name == name)
            .unwrap();
        assert!(remove_recorded_entry(&tx, &tx_id, name, &entry).unwrap());
        assert!(!final_quarantine.exists());
        let ledger = ledger_read_bound(&tx, &tx_id).unwrap().unwrap();
        assert!(
            !ledger
                .entries
                .iter()
                .any(|entry| entry.name == quarantine_name)
        );
        assert!(
            ledger
                .entries
                .iter()
                .find(|entry| entry.name == name)
                .unwrap()
                .variants
                .iter()
                .all(|variant| !variant.root_owned)
        );
    }

    #[test]
    fn r2_selects_named_inode_and_prunes_stale_variants() {
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let name = RESTORE_BUNDLE_NAME;
        let restore = parent.join(format!(".aum-{TX}")).join(name);
        std::fs::create_dir(&restore).unwrap();
        std::fs::set_permissions(&restore, std::fs::Permissions::from_mode(0o700)).unwrap();
        let actual = root_owned_variant(&restore);
        let stale = Variant {
            kind: NodeKind::Dir,
            root: FileIdentity {
                device: actual.root.device,
                inode: u64::MAX - 1,
            },
            tree: Vec::new(),
            root_owned: true,
        };
        ledger_add(&tx, &tx_id, name, stale).unwrap();
        ledger_add(&tx, &tx_id, name, actual).unwrap();
        let entry = ledger_read_bound(&tx, &tx_id)
            .unwrap()
            .unwrap()
            .entries
            .into_iter()
            .find(|entry| entry.name == name)
            .unwrap();
        assert!(remove_recorded_entry(&tx, &tx_id, name, &entry).unwrap());
        assert!(!restore.exists());
        assert!(
            ledger_read_bound(&tx, &tx_id)
                .unwrap()
                .unwrap()
                .entries
                .iter()
                .find(|entry| entry.name == name)
                .unwrap()
                .variants
                .iter()
                .all(|variant| !variant.root_owned)
        );
    }

    #[test]
    fn r3_depth_limit_refuses_before_mutation_and_leaks_no_descriptors() {
        // `/dev/fd` is process-wide. Other native fixtures open several
        // descriptors while running ditto/hdiutil, so serialize this exact
        // no-leak assertion with those fixtures.
        let _native = serialize_native_tools();
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let root_path = parent.join(format!(".aum-{TX}")).join(RESTORE_BUNDLE_NAME);
        std::fs::create_dir(&root_path).unwrap();
        std::fs::set_permissions(&root_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut path = root_path.clone();
        for index in 0..70 {
            path.push(format!("d{index}"));
            std::fs::create_dir(&path).unwrap();
        }
        std::fs::write(path.join("keep"), b"unchanged").unwrap();
        let variant = root_owned_variant(&root_path);
        ledger_add(&tx, &tx_id, RESTORE_BUNDLE_NAME, variant).unwrap();
        let entry = ledger_read_bound(&tx, &tx_id)
            .unwrap()
            .unwrap()
            .entries
            .into_iter()
            .find(|entry| entry.name == RESTORE_BUNDLE_NAME)
            .unwrap();
        let root_id_before = identity(&open_private_root(&root_path).unwrap()).unwrap();
        let descriptors_before = open_descriptors_under(&root_path);
        assert!(!remove_recorded_entry(&tx, &tx_id, RESTORE_BUNDLE_NAME, &entry).unwrap());
        let descriptors_after = open_descriptors_under(&root_path);
        assert_eq!(descriptors_after, descriptors_before);
        assert_eq!(
            identity(&open_private_root(&root_path).unwrap()).unwrap(),
            root_id_before
        );
        assert_eq!(std::fs::read(path.join("keep")).unwrap(), b"unchanged");
    }

    #[test]
    fn r3_descriptor_chmod_clears_same_owner_read_only_directory() {
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let root_path = parent.join(format!(".aum-{TX}")).join(RESTORE_BUNDLE_NAME);
        std::fs::create_dir(&root_path).unwrap();
        std::fs::set_permissions(&root_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let child = root_path.join("readonly");
        std::fs::create_dir(&child).unwrap();
        std::fs::write(child.join("payload"), b"owned").unwrap();
        std::fs::set_permissions(&child, std::fs::Permissions::from_mode(0o555)).unwrap();
        ledger_add(
            &tx,
            &tx_id,
            RESTORE_BUNDLE_NAME,
            root_owned_variant(&root_path),
        )
        .unwrap();
        let entry = ledger_read_bound(&tx, &tx_id)
            .unwrap()
            .unwrap()
            .entries
            .into_iter()
            .find(|entry| entry.name == RESTORE_BUNDLE_NAME)
            .unwrap();
        assert!(remove_recorded_entry(&tx, &tx_id, RESTORE_BUNDLE_NAME, &entry).unwrap());
        assert!(!root_path.exists());
    }

    #[test]
    fn r3_foreign_owner_and_immutable_roots_fail_closed() {
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let root_path = parent.join(format!(".aum-{TX}")).join(RESTORE_BUNDLE_NAME);
        std::fs::create_dir(&root_path).unwrap();
        std::fs::set_permissions(&root_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let child = root_path.join("guarded");
        std::fs::create_dir(&child).unwrap();
        std::fs::write(child.join("keep"), b"outside data").unwrap();
        let variant = root_owned_variant(&root_path);
        ledger_add(&tx, &tx_id, RESTORE_BUNDLE_NAME, variant).unwrap();
        let entry = ledger_read_bound(&tx, &tx_id)
            .unwrap()
            .unwrap()
            .entries
            .into_iter()
            .find(|entry| entry.name == RESTORE_BUNDLE_NAME)
            .unwrap();
        let opened_root = open_private_root(&root_path).unwrap();
        let foreign_uid = unsafe { libc::geteuid() }.wrapping_add(1);
        assert_eq!(opened_root.metadata().unwrap().uid(), unsafe {
            libc::geteuid()
        });
        assert!(
            !preflight_registered_root(
                &opened_root,
                identity(&opened_root).unwrap(),
                identity(&opened_root).unwrap().device,
                0,
                foreign_uid,
            )
            .unwrap()
        );
        // The injected foreign expected UID simulates a foreign-owned registered
        // root without requiring chown privileges.
        assert_eq!(std::fs::read(child.join("keep")).unwrap(), b"outside data");
        let flags_path = std::ffi::CString::new(child.as_os_str().as_bytes()).unwrap();
        let immutable_set = unsafe { libc::chflags(flags_path.as_ptr(), libc::UF_IMMUTABLE) } == 0;
        if immutable_set {
            assert!(!remove_recorded_entry(&tx, &tx_id, RESTORE_BUNDLE_NAME, &entry).unwrap());
            assert_eq!(std::fs::read(child.join("keep")).unwrap(), b"outside data");
            unsafe { libc::chflags(flags_path.as_ptr(), 0) };
        } else {
            eprintln!("SKIP immutable subcase: setting UF_IMMUTABLE is unavailable");
        }
    }

    #[test]
    fn r4_write_file_uses_full_sync_for_data_and_directory() {
        let temp = canonical_tempdir();
        let directory = open_private_root(temp.path()).unwrap();
        let _ = test_support::take_full_sync_kinds();
        write_file_at(&directory, "durable", b"data").unwrap();
        assert_eq!(test_support::take_full_sync_kinds(), vec![false, true]);
    }

    #[test]
    fn r4_cleanup_sweeps_only_exact_safe_orphan_temps() {
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let orphan = format!(".aum-tmp-{}-123", std::process::id());
        let orphan_path = parent.join(format!(".aum-{TX}")).join(&orphan);
        std::fs::write(&orphan_path, b"orphan").unwrap();
        std::fs::set_permissions(&orphan_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        age_test_file(&orphan_path);
        let hardlink = format!(".aum-tmp-{}-124", std::process::id());
        let hardlink_path = parent.join(format!(".aum-{TX}")).join(&hardlink);
        std::fs::write(&hardlink_path, b"linked").unwrap();
        std::fs::set_permissions(&hardlink_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        age_test_file(&hardlink_path);
        std::fs::hard_link(&hardlink_path, parent.join("outside-link")).unwrap();
        let malformed = ".aum-tmp-12x-125";
        let malformed_path = parent.join(format!(".aum-{TX}")).join(malformed);
        std::fs::write(&malformed_path, b"keep").unwrap();
        std::fs::set_permissions(&malformed_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        age_test_file(&malformed_path);
        let future = format!(".aum-tmp-{}-127", std::process::id());
        let future_path = parent.join(format!(".aum-{TX}")).join(&future);
        std::fs::write(&future_path, b"newer than lock epoch").unwrap();
        std::fs::set_permissions(&future_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        make_test_file_future(&future_path);
        let foreign = format!(".aum-tmp-{}-126", std::process::id());
        let foreign_path = parent.join(format!(".aum-{TX}")).join(&foreign);
        std::fs::write(&foreign_path, b"foreign").unwrap();
        std::fs::set_permissions(&foreign_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        age_test_file(&foreign_path);
        let foreign_uid = unsafe { libc::geteuid() }.wrapping_add(1);
        let foreign_metadata = std::fs::metadata(&foreign_path).unwrap();
        assert!(!is_private_file_owned_by(&foreign_metadata, foreign_uid));
        let outcome = sweep_orphan_temps_owned_by(
            &tx,
            &ledger_read_bound(&tx, &tx_id).unwrap().unwrap(),
            foreign_uid,
        )
        .unwrap();
        assert!(outcome.is_empty());
        assert!(foreign_path.exists());
        let outcome =
            cleanup_transaction_dir(&parent, &tx_id, None, CleanupScope::FailedStaging).unwrap();
        assert_eq!(outcome, CleanupOutcome::Kept);
        assert!(!parent.join(format!(".aum-{TX}")).join(&orphan).exists());
        assert!(hardlink_path.exists());
        assert!(parent.join(format!(".aum-{TX}")).join(malformed).exists());
        assert!(future_path.exists());
        assert_eq!(
            std::fs::read(parent.join("outside-link")).unwrap(),
            b"linked"
        );
        drop(tx);
    }

    #[test]
    fn r4_temp_sweep_requires_the_ledger_bound_transaction_directory() {
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let orphan = format!(".aum-tmp-{}-654321", std::process::id());
        let orphan_path = parent.join(format!(".aum-{TX}")).join(&orphan);
        std::fs::write(&orphan_path, b"orphan").unwrap();
        std::fs::set_permissions(&orphan_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        age_test_file(&orphan_path);
        let mut ledger = ledger_read_bound(&tx, &tx_id).unwrap().unwrap();
        ledger.directory.inode = ledger.directory.inode.wrapping_add(1);
        assert_eq!(
            sweep_orphan_temps(&tx, &ledger).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(orphan_path.exists());
    }

    #[test]
    fn r4_orphan_only_transaction_converges_to_removed() {
        let (_temp, parent, _tx, tx_id) = lightweight_transaction();
        let orphan = format!(".aum-tmp-{}-987654", std::process::id());
        let orphan_path = parent.join(format!(".aum-{TX}")).join(&orphan);
        std::fs::write(&orphan_path, b"orphan").unwrap();
        std::fs::set_permissions(&orphan_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        age_test_file(&orphan_path);
        assert_eq!(
            cleanup_transaction_dir(&parent, &tx_id, None, CleanupScope::FailedStaging).unwrap(),
            CleanupOutcome::Removed
        );
        assert!(!parent.join(format!(".aum-{TX}")).exists());
    }

    #[test]
    fn r4_active_writer_lock_prevents_temp_sweep_until_release() {
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let active = format!(".aum-tmp-{}-777", std::process::id());
        let path = parent.join(format!(".aum-{TX}")).join(&active);
        let _writer = DirectoryWriteLock::acquire(&tx).unwrap();
        std::fs::write(&path, b"active").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        age_test_file(&path);
        let ledger = ledger_read_bound(&tx, &tx_id).unwrap().unwrap();
        let tx_path = parent.join(format!(".aum-{TX}"));
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            let tx_worker = open_private_root(&tx_path).unwrap();
            let result = sweep_orphan_temps(&tx_worker, &ledger).unwrap();
            done_tx.send(result).unwrap();
        });
        started_rx.recv().unwrap();
        assert!(done_rx.recv_timeout(Duration::from_millis(100)).is_err());
        assert!(path.exists(), "active writer temp was removed");
        drop(_writer);
        assert!(
            done_rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .contains(&active)
        );
        worker.join().unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn r6_ledger_bound_backup_removal_deletes_digest_only_after_bundle() {
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let tx_path = parent.join(format!(".aum-{TX}"));
        let backup_name = "backup.app";
        let backup = tx_path.join(backup_name);
        std::fs::create_dir(&backup).unwrap();
        std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(backup.join("owned"), b"recorded").unwrap();
        let digest_path = tx_path.join(BACKUP_DIGEST_FILE);
        std::fs::write(&digest_path, b"digest").unwrap();
        ledger_add(&tx, &tx_id, backup_name, snapshot_variant(&backup).unwrap()).unwrap();
        ledger_register(&tx, &tx_id, &tx_path, BACKUP_DIGEST_FILE).unwrap();
        assert!(remove_backup_with_ledger(&tx, &tx_id, backup_name).unwrap());
        assert!(!backup.exists());
        assert!(!digest_path.exists());
    }

    #[test]
    fn r6_substituted_backup_is_kept_with_digest() {
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let tx_path = parent.join(format!(".aum-{TX}"));
        let backup_name = "backup.app";
        let backup = tx_path.join(backup_name);
        std::fs::create_dir(&backup).unwrap();
        std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(backup.join("original"), b"recorded").unwrap();
        let digest_path = tx_path.join(BACKUP_DIGEST_FILE);
        std::fs::write(&digest_path, b"digest").unwrap();
        ledger_add(&tx, &tx_id, backup_name, snapshot_variant(&backup).unwrap()).unwrap();
        ledger_register(&tx, &tx_id, &tx_path, BACKUP_DIGEST_FILE).unwrap();
        std::fs::rename(&backup, tx_path.join("displaced-backup")).unwrap();
        std::fs::create_dir(&backup).unwrap();
        std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(backup.join("foreign"), b"untouched").unwrap();
        assert!(!remove_backup_with_ledger(&tx, &tx_id, backup_name).unwrap());
        assert_eq!(std::fs::read(backup.join("foreign")).unwrap(), b"untouched");
        assert_eq!(std::fs::read(digest_path).unwrap(), b"digest");
    }

    #[test]
    fn r6_partial_backup_removal_failure_preserves_digest_and_bundle_root() {
        let (_temp, parent, tx, tx_id) = lightweight_transaction();
        let tx_path = parent.join(format!(".aum-{TX}"));
        let backup_name = "backup.app";
        let backup = tx_path.join(backup_name);
        std::fs::create_dir(&backup).unwrap();
        std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o700)).unwrap();
        let locked = backup.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(locked.join("keep"), b"backup evidence").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        let digest_path = tx_path.join(BACKUP_DIGEST_FILE);
        std::fs::write(&digest_path, b"digest").unwrap();
        ledger_add(&tx, &tx_id, backup_name, snapshot_variant(&backup).unwrap()).unwrap();
        ledger_register(&tx, &tx_id, &tx_path, BACKUP_DIGEST_FILE).unwrap();
        let result = remove_backup_with_ledger(&tx, &tx_id, backup_name);
        assert!(!matches!(result, Ok(true)));
        assert!(backup.exists());
        assert_eq!(std::fs::read(digest_path).unwrap(), b"digest");
    }

    #[test]
    fn registered_root_cleanup_quarantines_same_parent_and_resumes_after_rename_crash() {
        let fx = Fixture::new();
        fx.crashed_helper(4);
        assert!(matches!(
            scoped_recover_with_faults(
                &fx,
                &fx.journal(),
                false,
                Faults::crash_at(4),
                AFTER_HEALTH_WINDOW,
            ),
            Err(TxError::Crashed)
        ));
        let journal = fx.journal();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let restore_id = identity(
            &open_dir_at(work.as_raw_fd(), &c_name(RESTORE_BUNDLE_NAME).unwrap()).unwrap(),
        )
        .unwrap();
        let entry = ledger_read(&work)
            .unwrap()
            .unwrap()
            .entries
            .into_iter()
            .find(|entry| entry.name == RESTORE_BUNDLE_NAME)
            .unwrap();
        let root_variant = entry
            .variants
            .iter()
            .find(|variant| variant.root == restore_id && variant.root_owned)
            .unwrap()
            .clone();
        let quarantine_name = root_quarantine_name(RESTORE_BUNDLE_NAME, restore_id);
        ledger_add(&work, &journal.tx_id, &quarantine_name, root_variant).unwrap();
        let restore = c_name(RESTORE_BUNDLE_NAME).unwrap();
        let quarantine = c_name(&quarantine_name).unwrap();
        assert_eq!(
            unsafe {
                renameatx_np(
                    work.as_raw_fd(),
                    restore.as_ptr(),
                    work.as_raw_fd(),
                    quarantine.as_ptr(),
                    RENAME_EXCL,
                )
            },
            0
        );
        assert!(stat_at(work.as_raw_fd(), &restore).unwrap().is_none());
        assert!(
            resume_root_quarantine(&work, &journal.tx_id, &quarantine_name, restore_id).unwrap()
        );
        assert!(stat_at(work.as_raw_fd(), &quarantine).unwrap().is_none());
        assert!(
            !ledger_read(&work)
                .unwrap()
                .unwrap()
                .entries
                .iter()
                .any(|entry| entry.name == quarantine_name)
        );
        assert_eq!(
            scoped_recover(&fx, &journal, false, AFTER_HEALTH_WINDOW + 1).unwrap(),
            Outcome::RolledBack
        );
        fx.assert_original("resume after quarantined root cleanup");
    }

    #[test]
    fn root_rename_between_identity_check_and_quarantine_is_rejected() {
        let fx = Fixture::new();
        fx.crashed_helper(4);
        assert!(matches!(
            scoped_recover_with_faults(
                &fx,
                &fx.journal(),
                false,
                Faults::crash_at(4),
                AFTER_HEALTH_WINDOW,
            ),
            Err(TxError::Crashed)
        ));
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let restore = fx.tx_dir().join(RESTORE_BUNDLE_NAME);
        let moved = fx.tx_dir().join("restore-moved-by-racer.app");
        let substitute = fx.tx_dir().join("restore-substitute.app");
        let original_id = identity(&open_private_root(&restore).unwrap()).unwrap();
        let entry = ledger_read(&work)
            .unwrap()
            .unwrap()
            .entries
            .into_iter()
            .find(|entry| entry.name == RESTORE_BUNDLE_NAME)
            .unwrap();
        let raced_restore = restore.clone();
        let raced_moved = moved.clone();
        let raced_substitute = substitute.clone();
        test_support::reset_root_rename_mismatch();
        test_support::set_root_rename_hook(move || {
            std::fs::rename(&raced_restore, &raced_moved).unwrap();
            std::fs::create_dir(&raced_substitute).unwrap();
            std::fs::set_permissions(&raced_substitute, std::fs::Permissions::from_mode(0o700))
                .unwrap();
            std::fs::write(raced_substitute.join("marker"), b"substitute").unwrap();
            std::fs::rename(&raced_substitute, &raced_restore).unwrap();
        });
        assert!(!remove_recorded_entry(&work, &fx.tx, RESTORE_BUNDLE_NAME, &entry).unwrap());
        assert!(test_support::root_rename_mismatch_seen());
        assert_eq!(
            identity(&open_private_root(&moved).unwrap()).unwrap(),
            original_id
        );
        assert!(restore.is_dir());
        assert_eq!(
            std::fs::read(restore.join("marker")).unwrap(),
            b"substitute"
        );
        assert!(!remove_recorded_entry(&work, &fx.tx, RESTORE_BUNDLE_NAME, &entry).unwrap());
        let ledger = ledger_read_bound(&work, &fx.tx).unwrap().unwrap();
        assert!(
            !ledger.entries.iter().any(|entry| {
                entry.name == root_quarantine_name(RESTORE_BUNDLE_NAME, original_id)
            })
        );
        assert!(
            stat_at(
                work.as_raw_fd(),
                &c_name(&root_quarantine_name(RESTORE_BUNDLE_NAME, original_id)).unwrap()
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn root_rename_back_fails_safely_when_original_name_is_retaken() {
        let fx = Fixture::new();
        fx.crashed_helper(4);
        assert!(matches!(
            scoped_recover_with_faults(
                &fx,
                &fx.journal(),
                false,
                Faults::crash_at(4),
                AFTER_HEALTH_WINDOW,
            ),
            Err(TxError::Crashed)
        ));
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let restore = fx.tx_dir().join(RESTORE_BUNDLE_NAME);
        let moved = fx.tx_dir().join("restore-original-moved.app");
        let substitute = fx.tx_dir().join("restore-substitute-race.app");
        let retaken = fx.tx_dir().join("restore-retaken.app");
        let original_id = identity(&open_private_root(&restore).unwrap()).unwrap();
        let entry = ledger_read_bound(&work, &fx.tx)
            .unwrap()
            .unwrap()
            .entries
            .into_iter()
            .find(|entry| entry.name == RESTORE_BUNDLE_NAME)
            .unwrap();
        let restore_hook = restore.clone();
        let moved_hook = moved.clone();
        let substitute_hook = substitute.clone();
        test_support::reset_root_rename_mismatch();
        test_support::set_root_rename_hook(move || {
            std::fs::rename(&restore_hook, &moved_hook).unwrap();
            std::fs::create_dir(&substitute_hook).unwrap();
            std::fs::set_permissions(&substitute_hook, std::fs::Permissions::from_mode(0o700))
                .unwrap();
            std::fs::write(substitute_hook.join("marker"), b"quarantined substitute").unwrap();
            std::fs::rename(&substitute_hook, &restore_hook).unwrap();
        });
        let restore_after_rename = restore.clone();
        let retaken_hook = retaken.clone();
        test_support::set_root_after_rename_hook(move || {
            std::fs::create_dir(&retaken_hook).unwrap();
            std::fs::set_permissions(&retaken_hook, std::fs::Permissions::from_mode(0o700))
                .unwrap();
            std::fs::rename(&retaken_hook, &restore_after_rename).unwrap();
        });
        assert!(!remove_recorded_entry(&work, &fx.tx, RESTORE_BUNDLE_NAME, &entry).unwrap());
        assert!(test_support::root_rename_mismatch_seen());
        let quarantine = fx
            .tx_dir()
            .join(root_quarantine_name(RESTORE_BUNDLE_NAME, original_id));
        assert_eq!(
            std::fs::read(quarantine.join("marker")).unwrap(),
            b"quarantined substitute"
        );
        assert!(restore.is_dir());
        assert_eq!(std::fs::read_dir(&restore).unwrap().count(), 0);
        assert_eq!(
            identity(&open_private_root(&moved).unwrap()).unwrap(),
            original_id
        );
        assert!(!remove_recorded_entry(&work, &fx.tx, RESTORE_BUNDLE_NAME, &entry).unwrap());
        assert_eq!(
            std::fs::read(quarantine.join("marker")).unwrap(),
            b"quarantined substitute"
        );
        assert!(restore.is_dir());
        assert_eq!(std::fs::read_dir(&restore).unwrap().count(), 0);
    }

    #[test]
    fn registered_root_cleanup_rejects_symlink_hardlink_and_special_files() {
        for kind in ["symlink", "hardlink", "fifo"] {
            let fx = Fixture::new();
            fx.crashed_helper(4);
            assert!(matches!(
                scoped_recover_with_faults(
                    &fx,
                    &fx.journal(),
                    false,
                    Faults::crash_at(4),
                    AFTER_HEALTH_WINDOW,
                ),
                Err(TxError::Crashed)
            ));
            let work = open_private_root(&fx.tx_dir()).unwrap();
            let root =
                open_dir_at(work.as_raw_fd(), &c_name(RESTORE_BUNDLE_NAME).unwrap()).unwrap();
            let outside = fx.root().join("cleanup-outside");
            std::fs::create_dir(&outside).unwrap();
            std::fs::write(outside.join("keep"), b"untouched").unwrap();
            let path = fx
                .tx_dir()
                .join(RESTORE_BUNDLE_NAME)
                .join(format!("test-{kind}"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            match kind {
                "symlink" => std::os::unix::fs::symlink(&outside, &path).unwrap(),
                "hardlink" => std::fs::hard_link(outside.join("keep"), &path).unwrap(),
                "fifo" => {
                    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
                    assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
                }
                _ => unreachable!(),
            }
            let id = identity(&root).unwrap();
            let cleared = clear_registered_root(&root, id).unwrap();
            assert_eq!(std::fs::read(outside.join("keep")).unwrap(), b"untouched");
            match kind {
                "fifo" => {
                    assert!(!cleared, "special files are not traversed or removed");
                    assert!(std::fs::symlink_metadata(&path).is_ok());
                }
                _ => {
                    assert!(cleared, "{kind} is unlinked without following it");
                    assert!(std::fs::symlink_metadata(&path).is_err());
                }
            }
        }
    }

    #[test]
    fn real_ditto_child_is_interrupted_and_destination_substitution_stays_fd_bound() {
        use std::io::Write as _;

        let temp = canonical_tempdir();
        let source = temp.path().join("source.app");
        let resources = source.join("Contents/Resources");
        std::fs::create_dir_all(&resources).unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(
            source.join("Contents"),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        std::fs::set_permissions(&resources, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut large = std::fs::File::create(resources.join("aaa-large.bin")).unwrap();
        let block = vec![0x5a; 1024 * 1024];
        for _ in 0..32 {
            large.write_all(&block).unwrap();
        }
        large.sync_all().unwrap();

        // Negative control: the previous pathname-only form follows a
        // destination symlink and writes the copied tree into its target. This
        // establishes that the sentinel assertion below would catch removal
        // of the production fchdir binding.
        let control_outside = temp.path().join("control-outside.app");
        std::fs::create_dir(&control_outside).unwrap();
        std::fs::write(control_outside.join("sentinel"), b"control sentinel").unwrap();
        let control_destination = temp.path().join("control-restore.app");
        std::os::unix::fs::symlink(&control_outside, &control_destination).unwrap();
        run_bounded_command(
            std::process::Command::new("/usr/bin/ditto")
                .args(["--rsrc", "--extattr", "--acl", "--qtn"])
                .arg(&source)
                .arg(&control_destination),
        )
        .unwrap();
        assert!(
            control_outside
                .join("Contents/Resources/aaa-large.bin")
                .exists()
        );
        assert_eq!(
            std::fs::read(control_outside.join("sentinel")).unwrap(),
            b"control sentinel"
        );

        let destination = temp.path().join("restore.app");
        let displaced = temp.path().join("restore-pinned.app");
        let outside = temp.path().join("outside.app");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("sentinel"), b"must remain unchanged").unwrap();
        std::fs::create_dir(&destination).unwrap();
        std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o700)).unwrap();
        let pinned = open_private_root(&destination).unwrap();
        std::fs::rename(&destination, &displaced).unwrap();
        std::os::unix::fs::symlink(&outside, &destination).unwrap();

        let guard = script_fault("ditto", 0, FaultMode::InterruptDittoChild, false);
        let result = run_ditto_into_directory(&source, &displaced, &pinned);
        drop(guard);
        let error = result.expect_err("the fault injector must interrupt the real ditto child");
        assert!(
            error
                .to_string()
                .contains("injected termination of real ditto child"),
            "unexpected ditto interruption error: {error}"
        );
        assert!(displaced.join("Contents").exists());
        assert!(
            !outside.join("Contents").exists(),
            "substituted destination received writes (mutation: removing production fchdir must fail this control)"
        );
        assert_eq!(
            std::fs::read(outside.join("sentinel")).unwrap(),
            b"must remain unchanged"
        );
        assert!(
            std::fs::symlink_metadata(&destination)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn bounded_command_timeout_terminates_and_reaps_its_process_group() {
        let temp = canonical_tempdir();
        let leader_file = temp.path().join("leader-pid");
        let child_file = temp.path().join("grandchild-pid");
        // Give the shell enough time to publish both PIDs on slower native CI
        // runners before the bounded command deadline begins to expire.
        let _timeout = test_support::ShortTimeout::set(Duration::from_secs(3));
        let result = run_bounded_command_real(
            std::process::Command::new("/bin/sh")
                .args([
                    "-c",
                    "echo $$ > \"$1\"; sleep 60 & echo $! > \"$2\"; wait",
                    "aum-timeout-test",
                ])
                .arg(&leader_file)
                .arg(&child_file),
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        let leader: libc::pid_t = std::fs::read_to_string(&leader_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let grandchild: libc::pid_t = std::fs::read_to_string(&child_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(unsafe { libc::getpgid(leader) }, -1);
        assert_eq!(unsafe { libc::kill(grandchild, 0) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
    }

    #[test]
    fn short_lived_leaf_process_succeeds_and_reaps() {
        assert!(run_bounded_command(&mut std::process::Command::new("/usr/bin/true")).is_ok());
    }

    fn inspect_child_with_proc_pidinfo_error(
        errno: libc::c_int,
    ) -> (libc::pid_t, io::Result<Vec<libc::pid_t>>) {
        use super::test_support::ProcPidInfoOverride;

        let (mut child, identity) =
            spawn_isolated_child(std::process::Command::new("/bin/sleep").arg("60")).unwrap();
        let pid = child.id() as libc::pid_t;
        let _override = ProcPidInfoOverride::set(pid, errno);
        let inspected = process_group_members(identity.process_group);
        drop(_override);
        terminate_child_group(&mut child, &identity).unwrap();
        (pid, inspected)
    }

    #[test]
    fn proc_pidinfo_esrch_means_process_is_gone() {
        let (_, inspected) = inspect_child_with_proc_pidinfo_error(libc::ESRCH);
        assert_eq!(inspected.unwrap(), Vec::<libc::pid_t>::new());
    }

    #[test]
    fn proc_pidinfo_eperm_fails_closed() {
        let (_, inspected) = inspect_child_with_proc_pidinfo_error(libc::EPERM);
        assert!(
            matches!(&inspected, Err(error) if error.raw_os_error() == Some(libc::EPERM)),
            "an inaccessible live member must fail closed; got {inspected:?}"
        );
    }

    #[test]
    fn proc_pidinfo_eacces_fails_closed() {
        let (_, inspected) = inspect_child_with_proc_pidinfo_error(libc::EACCES);
        assert!(
            matches!(&inspected, Err(error) if error.raw_os_error() == Some(libc::EACCES)),
            "an inaccessible live member must fail closed; got {inspected:?}"
        );
    }

    #[test]
    fn proc_pidinfo_unexpected_errno_fails_closed() {
        let (_, inspected) = inspect_child_with_proc_pidinfo_error(libc::EIO);
        assert!(
            matches!(&inspected, Err(error) if error.raw_os_error() == Some(libc::EIO)),
            "unexpected proc_pidinfo errors must fail closed; got {inspected:?}"
        );
    }

    #[test]
    fn proc_pidinfo_zero_errno_fails_closed() {
        let (_, inspected) = inspect_child_with_proc_pidinfo_error(0);
        assert!(
            matches!(&inspected, Err(error) if error.raw_os_error().is_none()),
            "zero-result proc_pidinfo without errno must fail closed; got {inspected:?}"
        );
    }

    #[test]
    fn proc_pidinfo_success_returns_populated_member() {
        let (mut child, identity) =
            spawn_isolated_child(std::process::Command::new("/bin/sleep").arg("60")).unwrap();
        let pid = child.id() as libc::pid_t;
        let inspected = process_group_members(identity.process_group);
        terminate_child_group(&mut child, &identity).unwrap();
        assert!(
            inspected.is_ok_and(|members| members.contains(&pid)),
            "a successfully populated proc_bsdinfo must retain live members"
        );
    }

    #[test]
    fn completed_leader_with_live_descendant_is_cleaned() {
        let temp = canonical_tempdir();
        let child_pid_file = temp.path().join("descendant-pid");
        let script = format!(
            "sleep 60 & echo $! > '{}'; exit 0",
            child_pid_file.display()
        );
        let (mut child, identity) =
            spawn_isolated_child(std::process::Command::new("/bin/sh").arg("-c").arg(script))
                .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !child_exit_pending_reap(&identity).unwrap() {
            assert!(Instant::now() < deadline, "leader did not exit promptly");
            thread::sleep(Duration::from_millis(5));
        }
        let descendant: libc::pid_t = std::fs::read_to_string(&child_pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let status = terminate_child_group(&mut child, &identity).unwrap();
        assert!(status.success());
        let reap_deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if unsafe { libc::kill(descendant, 0) } == -1
                && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                break;
            }
            assert!(
                Instant::now() < reap_deadline,
                "descendant PID survived cleanup"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn repeated_cleanup_does_not_signal_reused_group_or_fail() {
        let (mut child, identity) =
            spawn_isolated_child(&mut std::process::Command::new("/usr/bin/true")).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !child_exit_pending_reap(&identity).unwrap() {
            assert!(Instant::now() < deadline, "true did not exit promptly");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            terminate_child_group(&mut child, &identity)
                .unwrap()
                .success()
        );
        // std::process::Child::wait is idempotent and returns the cached
        // status; the group was already cleaned while its leader was pinned.
        assert!(
            terminate_child_group(&mut child, &identity)
                .unwrap()
                .success()
        );
    }

    #[test]
    fn scoped_recovery_denies_substituted_registered_restore_root_without_mutation() {
        let fx = Fixture::new();
        fx.crashed_helper(4);
        assert!(matches!(
            scoped_recover_with_faults(
                &fx,
                &fx.journal(),
                false,
                Faults::crash_at(4),
                AFTER_HEALTH_WINDOW,
            ),
            Err(TxError::Crashed)
        ));
        let journal = fx.journal();
        assert_eq!(journal.phase, JournalPhase::RollingBack);
        let restore = fx.tx_dir().join(RESTORE_BUNDLE_NAME);
        let original_root = identity(&open_directory_no_follow(&restore).unwrap()).unwrap();
        let displaced = fx.tx_dir().join("restore-original.app");
        std::fs::rename(&restore, &displaced).unwrap();
        let outside = fx.root().join("outside-restore-substitution");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("keep"), b"outside data").unwrap();
        std::os::unix::fs::symlink(&outside, &restore).unwrap();

        let target_before = digest(&fx.target);
        let backup_before = digest(&fx.backup());
        let journal_before = std::fs::read(fx.update.join(JOURNAL)).unwrap();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &journal).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.old_helper.cdhash,
        );
        let error = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir())
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            std::fs::read(outside.join("keep")).unwrap(),
            b"outside data"
        );
        assert_eq!(
            identity(&open_directory_no_follow(&displaced).unwrap()).unwrap(),
            original_root
        );
        assert!(
            std::fs::symlink_metadata(&restore)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_live_artifacts_unchanged(
            &fx,
            target_before,
            backup_before,
            &journal_before,
            "substituted registered restore root",
        );
    }

    #[test]
    fn scoped_new_caller_recovers_post_forward_installing_topology() {
        let fx = Fixture::new();
        let waiting = fx.waiting_for_exit();
        assert!(matches!(
            fx.helper(&waiting, Faults::crash_at(4)),
            Err(TxError::Crashed)
        ));
        let journal = fx.journal();
        assert_eq!(journal.phase, JournalPhase::Installing);
        assert_eq!(marker(&fx.target), "new");
        assert_eq!(marker(&fx.slot()), "old");

        let outcome = scoped_recover(&fx, &journal, true, AFTER_HEALTH_WINDOW);
        assert_eq!(outcome.unwrap(), Outcome::RolledBack);
        assert_eq!(fx.journal().phase, JournalPhase::RolledBack);
        fx.assert_original("post-forward Installing with new caller");
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &fx.journal()).unwrap();
        assert_eq!(
            identity(&open_dir_at(work.as_raw_fd(), &c_name(STAGED_BUNDLE).unwrap()).unwrap())
                .unwrap(),
            record.old_bundle
        );
        assert_eq!(
            identity(
                &open_dir_at(work.as_raw_fd(), &c_name(RESTORE_BUNDLE_NAME).unwrap()).unwrap()
            )
            .unwrap(),
            record.staged_bundle
        );
    }

    #[test]
    fn scoped_terminal_rolledback_engine_outcome_is_nothing() {
        let fx = Fixture::new();
        fx.crashed_helper(6);
        let journal = fx.journal();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &journal).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.new_helper.cdhash,
        );
        let outcome = scoped_recover(&fx, &journal, true, AFTER_HEALTH_WINDOW);
        assert_eq!(outcome.unwrap(), Outcome::RolledBack);
        let rolled_back = fx.journal();
        assert_eq!(rolled_back.phase, JournalPhase::RolledBack);
        fx.assert_original("terminal RolledBack fixture");
        assert_eq!(
            fx.run(
                Box::new(InertRecoveryOps),
                Faults::none(),
                AFTER_HEALTH_WINDOW + 1,
                |engine| engine.recover_on_start(false)
            )
            .unwrap(),
            Outcome::Nothing
        );
        assert_eq!(fx.journal(), rolled_back);
    }

    fn scoped_recover_with_homebrew(
        fx: &Fixture,
        journal: &Journal,
        now: i64,
    ) -> Result<Outcome, TxError> {
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, journal).unwrap();
        let running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.new_helper.cdhash,
        );
        let scoped = MacChannelOps::for_recovery_scoped(journal, &fx.tx_dir())
            .unwrap()
            .with_homebrew_probe(fx.homebrew_probe());
        let outcome = fx.run_recovery(Box::new(scoped), Faults::none(), now, |engine| {
            engine.recover_on_start(true)
        });
        drop(running);
        outcome
    }

    /// F4: positive (or unreadable) Homebrew evidence wins over a valid
    /// consent at every forward re-check, and each fact change between two
    /// boundaries is seen by the next one.
    #[test]
    fn homebrew_evidence_wins_over_consent_at_every_forward_recheck() {
        let fx = Fixture::new();
        let mut authorizer = fx.authorizer();
        assert!(authorizer.recheck().is_ok(), "consent valid, no Homebrew");
        for (fact, wording) in [
            (Fact::Yes, "Homebrew owns"),
            (Fact::Unknown, "cannot be ruled out"),
        ] {
            fx.set_homebrew(fact);
            let error = authorizer.recheck().unwrap_err();
            assert!(error.contains(wording), "{error}");
            // Consent is still perfectly valid; Homebrew alone refuses.
            assert!(fx.consent.load(Ordering::SeqCst));
            fx.set_homebrew(Fact::No);
            assert!(authorizer.recheck().is_ok(), "the next edge reads afresh");
        }
        // The opposite order: consent revoked while Homebrew is clear.
        fx.consent.store(false, Ordering::SeqCst);
        assert!(authorizer.recheck().unwrap_err().contains("consent"));
    }

    /// L4: the new version never reports health and cannot be confirmed
    /// stopped (e.g. SIGKILL did not take effect). The helper must not swap
    /// the old bundle back under it: the new bundle stays, the journal stays
    /// `Installed` for a later recovery, and the old version is not launched.
    #[test]
    fn health_timeout_with_an_unconfirmed_stop_replaces_no_bundle() {
        struct StuckLauncher(u32);
        impl Relauncher for StuckLauncher {
            fn launch(&mut self) -> Result<(), String> {
                self.0 += 1;
                Ok(())
            }
            fn alive(&mut self) -> bool {
                true
            }
            fn stop(&mut self) {}
            fn stopped(&mut self) -> bool {
                false
            }
        }
        let fx = Fixture::new();
        let waiting = fx.waiting_for_exit();
        let runtime = fx.runtime();
        let host = TestHost {
            now: Cell::new(INSTALL_AT),
        };
        let mut launcher = StuckLauncher(0);
        let mut auth = Allow;
        let mut faults = Faults::none();
        let outcome = Engine {
            area: &runtime,
            ops: Box::new(waiting.clone()),
            auth: &mut auth,
            host: &host,
            launcher: &mut launcher,
            faults: &mut faults,
        }
        .run_helper();
        assert!(
            matches!(outcome, Err(TxError::AumStillRunning)),
            "{outcome:?}"
        );
        assert_eq!(launcher.0, 1, "the old version was not launched");
        assert_eq!(fx.journal().phase, JournalPhase::Installed);
        assert_eq!(marker(&fx.target), "new");
    }

    /// F4: Homebrew takes over between the handoff and the swap. The commit's
    /// own pre-swap authorization refuses, nothing is exchanged and the old
    /// bytes stay exactly as they were.
    #[test]
    fn homebrew_takeover_before_the_swap_never_replaces_the_bundle() {
        let fx = Fixture::new();
        let waiting = fx.waiting_for_exit();
        fx.set_homebrew(Fact::Yes);
        let outcome = fx.helper(&waiting, Faults::none()).unwrap();
        assert_eq!(outcome, Outcome::RolledBack);
        fx.assert_original("Homebrew took over before the swap");
        assert_eq!(digest(&fx.target), fx.original_digest);
        assert_eq!(fx.journal().phase, JournalPhase::RolledBack);
    }

    /// F4: Homebrew takes over while a rollback is due. The restore must not
    /// write over the installation Homebrew now owns: no mutation, `Broken`,
    /// the journaled backup is kept as evidence.
    #[test]
    fn homebrew_takeover_stops_rollback_without_mutating_live_data() {
        for fact in [Fact::Yes, Fact::Unknown] {
            let fx = Fixture::new();
            let waiting = fx.waiting_for_exit();
            assert!(matches!(
                fx.helper(&waiting, Faults::crash_at(4)),
                Err(TxError::Crashed)
            ));
            fx.assert_new_installed("helper killed after the swap");
            let target_before = digest(&fx.target);
            let backup_before = digest(&fx.backup());
            fx.set_homebrew(fact);
            let journal = fx.journal();
            let outcome = scoped_recover_with_homebrew(&fx, &journal, AFTER_HEALTH_WINDOW);
            assert_eq!(outcome.unwrap(), Outcome::Broken, "{fact:?}");
            assert_eq!(digest(&fx.target), target_before, "{fact:?}: live data");
            assert_eq!(digest(&fx.backup()), backup_before, "{fact:?}: backup kept");
            fx.assert_new_installed("nothing was restored over Homebrew's installation");
            assert_ne!(fx.journal().phase, JournalPhase::RolledBack);
        }
    }

    /// F4: the same crash with Homebrew absent restores the exact backup:
    /// the guard only blocks, it never changes what a clear rollback does.
    #[test]
    fn rollback_with_a_clear_homebrew_probe_still_restores_the_exact_backup() {
        let fx = Fixture::new();
        let waiting = fx.waiting_for_exit();
        assert!(matches!(
            fx.helper(&waiting, Faults::crash_at(4)),
            Err(TxError::Crashed)
        ));
        let journal = fx.journal();
        fx.consent.store(false, Ordering::SeqCst); // forward consent is not rollback authority
        let outcome = scoped_recover_with_homebrew(&fx, &journal, AFTER_HEALTH_WINDOW);
        assert_eq!(outcome.unwrap(), Outcome::RolledBack);
        fx.assert_original("clear Homebrew probe");
    }

    /// Delegates to the real operations, but flips a fact immediately before
    /// the install step: after every earlier check of the transaction passed.
    struct ChangeBeforeInstall {
        inner: SharedOps,
        change: Box<dyn Fn()>,
        /// (calls, fault points the install step itself consumed, result)
        seen: Rc<RefCell<(u32, u32, Option<i32>)>>,
    }

    impl ChannelOps for ChangeBeforeInstall {
        fn app_present(&self) -> bool {
            self.inner.app_present()
        }
        fn installed_version(&self) -> Result<Option<String>, TxError> {
            self.inner.installed_version()
        }
        fn create_backup(&mut self, journal: &Journal, faults: &mut Faults) -> Result<(), TxError> {
            self.inner.create_backup(journal, faults)
        }
        fn remove_backup(&self, journal: &Journal) {
            self.inner.remove_backup(journal)
        }
        fn remove_backup_checked(&self, journal: &Journal) -> Result<bool, TxError> {
            self.inner.remove_backup_checked(journal)
        }
        fn backup_loadable(&self, journal: &Journal) -> Result<bool, TxError> {
            self.inner.backup_loadable(journal)
        }
        fn restore_backup(
            &mut self,
            journal: &Journal,
            faults: &mut Faults,
        ) -> Result<(), TxError> {
            self.inner.restore_backup(journal, faults)
        }
        fn matches_backup(&self, journal: &Journal) -> Result<bool, TxError> {
            self.inner.matches_backup(journal)
        }
        fn installed_matches_old(&self, journal: &Journal) -> Fact {
            self.inner.installed_matches_old(journal)
        }
        fn run_install(
            &mut self,
            request: &SetupRequest,
            faults: &mut Faults,
        ) -> Result<i32, TxError> {
            (self.change)();
            let before = faults.points_seen();
            let result = self.inner.run_install(request, faults);
            let mut seen = self.seen.borrow_mut();
            seen.0 += 1;
            seen.1 += faults.points_seen() - before;
            seen.2 = result.as_ref().ok().copied();
            result
        }
        fn install_retry_allowed(&self) -> bool {
            self.inner.install_retry_allowed()
        }
    }

    /// ME: the install step re-checks Homebrew itself, before it reaches any
    /// mutation point. Everything before it passes (consent, identity,
    /// Homebrew clear, backup made and verified, helper started); the fact
    /// changes immediately before `run_install`. The step must refuse before
    /// its first fault point (the swap boundary is never entered), and the
    /// bundle and the journaled backup stay byte-identical.
    #[test]
    fn homebrew_taking_over_immediately_before_run_install_blocks_the_install_step() {
        for fact in [Fact::Yes, Fact::Unknown] {
            let fx = Fixture::new();
            let ops = fx.waiting_for_exit();
            assert_eq!(digest(&fx.target), fx.original_digest);
            let target_before = digest(&fx.target);
            let backup_before = digest(&fx.backup());
            let seen = Rc::new(RefCell::new((0, 0, None)));
            let probe = fx.homebrew.clone();
            let value = if fact == Fact::Yes { 1 } else { 2 };
            let wrapped = ChangeBeforeInstall {
                inner: ops,
                change: Box::new(move || probe.store(value, Ordering::SeqCst)),
                seen: Rc::clone(&seen),
            };
            let outcome = fx.run(Box::new(wrapped), Faults::none(), INSTALL_AT, |engine| {
                engine.run_helper()
            });
            let (calls, points, result) = *seen.borrow();
            assert_eq!(calls, 1, "{fact:?}: the install step was reached once");
            assert_eq!(result, Some(1), "{fact:?}: the install step refused");
            assert_eq!(
                points, 0,
                "{fact:?}: refused before any fault point of the install step"
            );
            assert!(
                matches!(outcome, Ok(Outcome::RolledBack) | Ok(Outcome::Broken)),
                "{fact:?}: {outcome:?}"
            );
            assert_eq!(digest(&fx.target), target_before, "{fact:?}: bundle");
            assert_eq!(digest(&fx.backup()), backup_before, "{fact:?}: backup");
            fx.assert_original("Homebrew took over right before the install step");
        }
    }

    /// Environments that make the production probe answer `Yes` / `Unknown`.
    fn homebrew_environments(base: &Path) -> Vec<(Fact, Vec<PathBuf>, Option<PathBuf>)> {
        let caskroom = base.join("Caskroom");
        std::fs::create_dir_all(caskroom.join("agent-usage-monitor")).unwrap();
        let unreadable_marker = base.join("settings-with-unreadable-marker");
        std::fs::create_dir_all(unreadable_marker.join(crate::update_channel::INSTALL_MARKER_FILE))
            .unwrap();
        vec![
            // A cask folder for this app exists.
            (Fact::Yes, vec![caskroom], None),
            // Nothing found, but the marker cannot be read.
            (Fact::Unknown, vec![], Some(unreadable_marker)),
            // Nothing found and no settings folder to read the marker from.
            (Fact::Unknown, vec![], None),
        ]
    }

    /// Wiring: the production environment is the real Caskroom roots and the
    /// real settings folder, and an absent settings folder is never "no
    /// Homebrew".
    #[test]
    fn the_production_probe_reads_the_default_caskroom_roots_and_the_settings_marker() {
        let environment = production_homebrew_environment();
        assert_eq!(
            environment.roots,
            [
                PathBuf::from("/opt/homebrew/Caskroom"),
                PathBuf::from("/usr/local/Caskroom")
            ]
        );
        assert_eq!(
            environment.marker_dir,
            crate::settings::settings_directory()
        );
        let missing = homebrew_probe_for(HomebrewEnvironment {
            roots: vec![],
            marker_dir: None,
        });
        assert_eq!(missing(), Fact::Unknown);
        let clear = homebrew_probe_for(HomebrewEnvironment {
            roots: vec![],
            marker_dir: Some(PathBuf::from("/nonexistent-aum-test-settings")),
        });
        assert_eq!(clear(), Fact::No);
    }

    /// Wiring regression: only the production constructors are used (no
    /// probe override anywhere). Every forward entry point refuses on
    /// Homebrew `Yes` or `Unknown` and nothing of the installation changes.
    #[test]
    fn production_constructors_refuse_forward_writes_on_homebrew_evidence() {
        let scratch = canonical_tempdir();
        for (fact, roots, marker_dir) in homebrew_environments(scratch.path()) {
            let fx = Fixture::new();
            super::test_support::set_homebrew_environment(roots, marker_dir);
            // The authorizer built by the production constructor.
            let mut authorizer = fx.authorizer_base();
            assert!(authorizer.recheck().is_err(), "{fact:?}: recheck");
            // Staging entry point.
            let staging = MacDmgStaging::create(&fx.update, fx.channel).unwrap();
            let error = staging
                .channel_ops(fx.identity.clone(), fx.authorizer_base())
                .err()
                .expect("staging must refuse");
            assert!(error.to_string().contains("Homebrew"), "{fact:?}: {error}");
            // Backup/prepare through the production-built operations.
            let ops = fx.stage_with_production_authorizer();
            assert_eq!(
                fx.prepare(&ops, Faults::none()).unwrap(),
                Outcome::Failed(FailureKind::Prepare),
                "{fact:?}"
            );
            assert!(!fx.backup().exists(), "{fact:?}: no backup was written");
            fx.assert_original("production constructors under Homebrew evidence");
        }
        // Control: the same production path with no Homebrew evidence prepares.
        let fx = Fixture::new();
        super::test_support::set_homebrew_environment(
            vec![],
            Some(PathBuf::from("/nonexistent-aum-test-settings")),
        );
        let ops = fx.stage_with_production_authorizer();
        assert_eq!(fx.prepare(&ops, Faults::none()).unwrap(), Outcome::Nothing);
    }

    /// Wiring regression for recovery: `for_recovery_scoped` has no
    /// authorizer at all and still reads the production probe.
    #[test]
    fn production_scoped_recovery_refuses_to_restore_over_homebrew() {
        let scratch = canonical_tempdir();
        for (fact, roots, marker_dir) in homebrew_environments(scratch.path()) {
            let fx = Fixture::new();
            let waiting = fx.waiting_for_exit();
            assert!(matches!(
                fx.helper(&waiting, Faults::crash_at(4)),
                Err(TxError::Crashed)
            ));
            let target_before = digest(&fx.target);
            let backup_before = digest(&fx.backup());
            super::test_support::set_homebrew_environment(roots, marker_dir);
            let journal = fx.journal();
            let work = open_private_root(&fx.tx_dir()).unwrap();
            let record = read_recovery_identity(&work, &journal).unwrap();
            let _running = RunningIdentityEvidence::set(
                BUNDLE_ID,
                TEAM_ID,
                DESIGNATED_REQUIREMENT,
                &record.new_helper.cdhash,
            );
            // No `with_homebrew_probe`: the constructor wires the probe itself.
            let scoped = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).unwrap();
            let outcome = fx.run_recovery(
                Box::new(scoped),
                Faults::none(),
                AFTER_HEALTH_WINDOW,
                |engine| engine.recover_on_start(true),
            );
            assert_eq!(outcome.unwrap(), Outcome::Broken, "{fact:?}");
            assert_eq!(digest(&fx.target), target_before, "{fact:?}: live data");
            assert_eq!(digest(&fx.backup()), backup_before, "{fact:?}: backup kept");
        }
    }

    /// F4 matrix: a changed installation identity (bundle path, Team ID,
    /// requirement or id) at a forward boundary is refused even though the
    /// consent is valid.
    #[test]
    fn forward_authorizer_refuses_a_substituted_installation_identity() {
        let fx = Fixture::new();
        let mut authorizer = fx.authorizer();
        assert!(authorizer.recheck().is_ok());
        let other = MacInstallIdentity::new(
            "123e4567-e89b-42d3-a456-426614174000".into(),
            BUNDLE_ID.into(),
            fx.root()
                .join("elsewhere/Agent Usage Monitor.app")
                .to_string_lossy()
                .into_owned(),
            DESIGNATED_REQUIREMENT.into(),
            TEAM_ID.into(),
        )
        .unwrap();
        let mut moved = fx.authorizer();
        moved.expected_identity = other;
        let error = moved.recheck().unwrap_err();
        assert!(error.contains("differs from the staged target"), "{error}");
    }

    /// F4 matrix: the journaled backup is replaced by a different, validly
    /// built bundle. Rollback proves the backup against the journaled digest,
    /// refuses, and never writes it over the live installation.
    #[test]
    fn a_substituted_journaled_backup_is_never_restored_over_live_data() {
        let fx = Fixture::new();
        let waiting = fx.waiting_for_exit();
        assert!(matches!(
            fx.helper(&waiting, Faults::crash_at(4)),
            Err(TxError::Crashed)
        ));
        fx.assert_new_installed("helper killed after the swap");
        let target_before = digest(&fx.target);
        let backup = fx.backup();
        std::fs::remove_dir_all(&backup).unwrap();
        build_test_app(&backup, OLD_VERSION, "foreign");
        let journal = fx.journal();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &journal).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.new_helper.cdhash,
        );
        // Recovery is refused either when its context is rebuilt (the backup
        // no longer is the object the journal recorded) or by the restore.
        if let Ok(scoped) = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()) {
            let outcome = fx.run_recovery(
                Box::new(scoped),
                Faults::none(),
                AFTER_HEALTH_WINDOW,
                |engine| engine.recover_on_start(true),
            );
            assert!(
                !matches!(outcome, Ok(Outcome::RolledBack)),
                "a foreign backup must not be restored: {outcome:?}"
            );
        }
        assert_eq!(digest(&fx.target), target_before, "live data is untouched");
        assert_ne!(marker(&fx.target), "foreign");
    }

    #[test]
    fn scoped_rollback_ignores_corrupted_consent_and_unavailable_forward_authorizer() {
        let fx = Fixture::new();
        let waiting = fx.waiting_for_exit();
        assert!(matches!(
            fx.helper(&waiting, Faults::crash_at(4)),
            Err(TxError::Crashed)
        ));
        let journal = fx.journal();
        assert_eq!(journal.phase, JournalPhase::Installing);

        fx.consent.store(false, Ordering::SeqCst);
        assert!(fx.authorizer().recheck().unwrap_err().contains("consent"));
        fx.consent.store(true, Ordering::SeqCst);
        fx.consent_corrupted.store(true, Ordering::SeqCst);
        assert!(fx.authorizer().recheck().unwrap_err().contains("consent"));
        fx.authorizer_available.store(false, Ordering::SeqCst);
        assert_eq!(
            fx.authorizer().recheck().unwrap_err(),
            "forward authorizer unavailable"
        );

        assert_eq!(
            scoped_recover(&fx, &journal, true, AFTER_HEALTH_WINDOW).unwrap(),
            Outcome::RolledBack
        );
        assert_eq!(fx.journal().phase, JournalPhase::RolledBack);
        fx.assert_original("consent-independent scoped rollback");
    }

    #[test]
    fn scoped_healthy_cleanup_handles_backup_present_then_none_idempotently() {
        let fx = Fixture::new();
        let prepared = fx.waiting_for_exit();
        fx.crashed_helper_with_ops(&prepared, 6);
        let mut journal = fx.journal();
        assert_eq!(journal.phase, JournalPhase::Installed);
        journal
            .advance(JournalPhase::Healthy, journal.updated_unix + 1)
            .unwrap();
        fx.runtime().write_journal(&journal).unwrap();
        assert!(journal.backup.is_some());

        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &journal).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.new_helper.cdhash,
        );
        let scoped = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).unwrap();
        let outcome = fx.run_recovery(Box::new(scoped), Faults::none(), NOW + 20, |engine| {
            engine.recover_on_start(true)
        });
        assert_eq!(outcome.unwrap(), Outcome::Nothing);
        let journal = fx.journal();
        assert_eq!(journal.phase, JournalPhase::Healthy);
        assert!(journal.backup.is_none());
        assert!(!fx.backup().exists());
        assert!(!fx.tx_dir().join(BACKUP_DIGEST_FILE).exists());

        // Reconstruct from the legitimate Engine post-cleanup state and run
        // recovery again; Healthy/backup=None is a no-op, then cleanup repeats.
        let scoped = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).unwrap();
        let again = fx.run_recovery(Box::new(scoped), Faults::none(), NOW + 21, |engine| {
            engine.recover_on_start(true)
        });
        assert_eq!(again.unwrap(), Outcome::Nothing);
        let ops = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).unwrap();
        assert_eq!(
            ops.cleanup_finished(&journal).unwrap(),
            CleanupOutcome::Removed
        );
        assert_eq!(
            ops.cleanup_finished(&journal).unwrap(),
            CleanupOutcome::NotPresent
        );
    }

    #[test]
    fn non_scoped_healthy_cleanup_uses_verified_legacy_artifacts_and_repeats() {
        let fx = Fixture::new();
        let journal = fx.healthy();
        let target_before = digest(&fx.target);
        let ops =
            MacChannelOps::for_recovery(&journal, fx.identity.clone(), fx.authorizer()).unwrap();
        assert_eq!(
            fx.run_recovery(Box::new(ops), Faults::none(), NOW + 40, |engine| {
                engine.recover_on_start(true)
            })
            .unwrap(),
            Outcome::Nothing
        );
        let cleaned = fx.journal();
        assert_eq!(cleaned.phase, JournalPhase::Healthy);
        assert!(cleaned.backup.is_none());
        assert!(!fx.backup().exists());
        assert!(!fx.tx_dir().join(BACKUP_DIGEST_FILE).exists());

        let ops =
            MacChannelOps::for_recovery(&cleaned, fx.identity.clone(), fx.authorizer()).unwrap();
        assert_eq!(
            fx.run_recovery(Box::new(ops), Faults::none(), NOW + 41, |engine| {
                engine.recover_on_start(true)
            })
            .unwrap(),
            Outcome::Nothing
        );
        assert_eq!(digest(&fx.target), target_before);
    }

    #[test]
    fn non_scoped_legacy_healthy_cleanup_retains_unverifiable_artifacts() {
        enum Corruption {
            MissingRecord,
            MalformedRecord,
            ForeignLedger,
        }

        for corruption in [
            Corruption::MissingRecord,
            Corruption::MalformedRecord,
            Corruption::ForeignLedger,
        ] {
            let fx = Fixture::new();
            let journal = fx.healthy();
            let target_before = digest(&fx.target);
            let backup_before = digest(&fx.backup());
            let journal_before = std::fs::read(fx.update.join(JOURNAL)).unwrap();
            match corruption {
                Corruption::MissingRecord => {
                    unlink_name(
                        &open_private_root(&fx.tx_dir()).unwrap(),
                        RECOVERY_IDENTITY_FILE,
                    )
                    .unwrap();
                }
                Corruption::MalformedRecord => {
                    use std::io::Write as _;
                    let mut record = std::fs::OpenOptions::new()
                        .write(true)
                        .truncate(true)
                        .open(fx.tx_dir().join(RECOVERY_IDENTITY_FILE))
                        .unwrap();
                    record.write_all(b"{").unwrap();
                    record.sync_all().unwrap();
                }
                Corruption::ForeignLedger => {
                    let work = open_private_root(&fx.tx_dir()).unwrap();
                    let mut ledger = ledger_read(&work).unwrap().unwrap();
                    ledger.tx_id = "ffffffffffffffffffffffffffffffff".into();
                    let encoded = serde_json::to_vec(&ledger).unwrap();
                    write_file_at(&work, LEDGER_FILE, &encoded).unwrap();
                }
            }
            let ops = MacChannelOps::for_recovery(&journal, fx.identity.clone(), fx.authorizer())
                .unwrap_or_else(|error| panic!("legacy Healthy construction: {error}"));
            assert!(
                !ops.remove_backup_checked(&journal).unwrap(),
                "unverified cleanup must be deferred"
            );
            assert_eq!(
                fx.run_recovery(Box::new(ops), Faults::none(), NOW + 40, |engine| {
                    engine.recover_on_start(true)
                })
                .unwrap(),
                Outcome::Nothing
            );
            assert_eq!(digest(&fx.target), target_before);
            assert_eq!(digest(&fx.backup()), backup_before);
            assert_eq!(
                std::fs::read(fx.update.join(JOURNAL)).unwrap(),
                journal_before
            );
            assert!(fx.backup().exists());
            let next_tx = TxId::new("0123456789abcdef0123456789abcdef").unwrap();
            assert!(
                Journal::begin(
                    Some(&fx.journal()),
                    journal.channel,
                    &journal.to_version,
                    "0.5.2",
                    next_tx,
                    NOW + 50,
                )
                .is_ok(),
                "a retained terminal cleanup must not block a new transaction"
            );
        }
    }

    #[test]
    fn scoped_healthy_cleanup_resumes_after_backup_removed_before_journal_update() {
        let fx = Fixture::new();
        let journal = fx.healthy();
        let target_before = std::fs::read(fx.target.join("Contents/Resources/marker.txt")).unwrap();
        std::fs::remove_dir_all(fx.backup()).unwrap();
        assert!(fx.tx_dir().join(BACKUP_DIGEST_FILE).exists());
        assert_eq!(
            scoped_recover(&fx, &journal, true, NOW + 30).unwrap(),
            Outcome::Nothing
        );
        let recovered = fx.journal();
        assert_eq!(recovered.phase, JournalPhase::Healthy);
        assert!(recovered.backup.is_none());
        assert_eq!(
            std::fs::read(fx.target.join("Contents/Resources/marker.txt")).unwrap(),
            target_before
        );
        assert!(!fx.backup().exists());
        assert!(!fx.tx_dir().join(BACKUP_DIGEST_FILE).exists());
    }

    #[test]
    fn scoped_healthy_cleanup_resumes_when_digest_was_removed_first() {
        let fx = Fixture::new();
        let journal = fx.healthy();
        let target_before = digest(&fx.target);
        let work = open_private_root(&fx.tx_dir()).unwrap();
        unlink_name(&work, BACKUP_DIGEST_FILE).unwrap();
        assert!(fx.backup().exists());
        assert_eq!(
            scoped_recover(&fx, &journal, true, NOW + 30).unwrap(),
            Outcome::Nothing
        );
        assert_eq!(digest(&fx.target), target_before);
        assert!(!fx.backup().exists());
        assert!(!fx.tx_dir().join(BACKUP_DIGEST_FILE).exists());
        assert!(fx.journal().backup.is_none());
    }

    #[test]
    fn scoped_healthy_cleanup_finishes_a_ledger_proven_partial_backup_removal() {
        let fx = Fixture::new();
        let journal = fx.healthy();
        let target_before = digest(&fx.target);
        let backup_marker = fx.backup().join("Contents/Resources/marker.txt");
        std::fs::remove_file(backup_marker).unwrap();
        assert!(fx.backup().is_dir());
        assert!(fx.tx_dir().join(BACKUP_DIGEST_FILE).is_file());
        assert_eq!(
            scoped_recover(&fx, &journal, true, NOW + 30).unwrap(),
            Outcome::Nothing
        );
        assert_eq!(digest(&fx.target), target_before);
        assert!(!fx.backup().exists());
        assert!(!fx.tx_dir().join(BACKUP_DIGEST_FILE).exists());
        assert!(fx.journal().backup.is_none());
    }

    #[test]
    fn scoped_healthy_backup_none_without_artifacts_is_repeatable() {
        let fx = Fixture::new();
        let mut journal = fx.healthy();
        let target_before = digest(&fx.target);
        std::fs::remove_dir_all(fx.backup()).unwrap();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        unlink_name(&work, BACKUP_DIGEST_FILE).unwrap();
        journal.backup = None;
        fx.runtime().write_journal(&journal).unwrap();

        assert_eq!(
            scoped_recover(&fx, &journal, true, NOW + 30).unwrap(),
            Outcome::Nothing
        );
        let recovered = fx.journal();
        assert_eq!(recovered.phase, JournalPhase::Healthy);
        assert!(recovered.backup.is_none());
        assert_eq!(digest(&fx.target), target_before);
        assert!(!fx.backup().exists());
        assert!(!fx.tx_dir().join(BACKUP_DIGEST_FILE).exists());
        assert_eq!(
            scoped_recover(&fx, &recovered, true, NOW + 31).unwrap(),
            Outcome::Nothing
        );
    }

    #[test]
    fn scoped_healthy_cleanup_failure_preserves_backup_and_journal() {
        let fx = Fixture::new();
        let journal = fx.healthy();
        let foreign = fx.backup().join("unrecorded-after-prepare.bin");
        std::fs::write(&foreign, b"foreign").unwrap();
        let target_before = digest(&fx.target);
        let backup_before = digest(&fx.backup());
        let journal_before = std::fs::read(fx.update.join(JOURNAL)).unwrap();

        let result = scoped_recover(&fx, &journal, true, NOW + 30);
        let error = result.unwrap_err();
        assert!(matches!(error, TxError::Backup(_)));
        assert!(format!("{error:?}").contains("unknown or substituted object"));
        assert_live_artifacts_unchanged(
            &fx,
            target_before,
            backup_before,
            &journal_before,
            "unledgered backup child denial",
        );
        assert!(foreign.exists());
        assert!(fx.journal().backup.is_some());
    }

    #[test]
    fn legacy_healthy_cleanup_deferrals_are_diagnosed_and_retryable() {
        for (defect, expected_reason) in [
            ("missing-identity", "recovery_identity_missing"),
            ("malformed-identity", "recovery_identity_malformed"),
            (
                "unreadable-identity",
                "recovery_identity_unreadable_or_foreign",
            ),
            ("missing-ledger", "ledger_missing"),
            ("malformed-ledger", "ledger_malformed"),
            ("unreadable-ledger", "ledger_unreadable"),
            ("foreign-ledger", "ledger_foreign"),
            ("invalid-pair", "bundle_pair_validation_failed"),
        ] {
            let fx = Fixture::new();
            let journal = fx.healthy();
            let work = open_private_root(&fx.tx_dir()).unwrap();
            let ops = MacChannelOps::for_recovery(&journal, fx.identity.clone(), fx.authorizer())
                .expect("legacy recovery operations before injected artifact defect");
            match defect {
                "missing-identity" => {
                    std::fs::remove_file(fx.tx_dir().join(RECOVERY_IDENTITY_FILE)).unwrap()
                }
                "malformed-identity" => {
                    write_file_at(&work, RECOVERY_IDENTITY_FILE, b"{").unwrap();
                }
                "unreadable-identity" => {
                    std::fs::set_permissions(
                        fx.tx_dir().join(RECOVERY_IDENTITY_FILE),
                        std::fs::Permissions::from_mode(0o644),
                    )
                    .unwrap();
                }
                "missing-ledger" => std::fs::remove_file(fx.tx_dir().join(LEDGER_FILE)).unwrap(),
                "malformed-ledger" => {
                    write_file_at(&work, LEDGER_FILE, b"{").unwrap();
                }
                "unreadable-ledger" => {
                    std::fs::set_permissions(
                        fx.tx_dir().join(LEDGER_FILE),
                        std::fs::Permissions::from_mode(0o644),
                    )
                    .unwrap();
                }
                "foreign-ledger" => {
                    let mut ledger = ledger_read(&work).unwrap().unwrap();
                    ledger.tx_id = "223e4567e89b42d3a456426614174000".into();
                    write_file_at(&work, LEDGER_FILE, &serde_json::to_vec(&ledger).unwrap())
                        .unwrap();
                }
                "invalid-pair" => std::fs::remove_dir_all(fx.slot()).unwrap(),
                _ => unreachable!(),
            }
            let backup_before = digest(&fx.backup());
            let journal_before = std::fs::read(fx.update.join(JOURNAL)).unwrap();
            assert!(!ops.remove_backup_checked(&journal).unwrap(), "{defect}");
            assert_eq!(
                test_support::take_cleanup_diagnostic(),
                Some(expected_reason),
                "{defect} diagnostic"
            );
            assert_eq!(digest(&fx.backup()), backup_before, "{defect} backup");
            assert_eq!(
                std::fs::read(fx.update.join(JOURNAL)).unwrap(),
                journal_before,
                "{defect} journal"
            );
        }

        // A missing identity does not block startup or consume backup state.
        // Restoring the valid record lets the next startup complete cleanup.
        let fx = Fixture::new();
        let journal = fx.healthy();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let identity_bytes = read_file_at(&work, RECOVERY_IDENTITY_FILE, MAX_PRIVATE_FILE)
            .unwrap()
            .unwrap();
        std::fs::remove_file(fx.tx_dir().join(RECOVERY_IDENTITY_FILE)).unwrap();
        let first =
            MacChannelOps::for_recovery(&journal, fx.identity.clone(), fx.authorizer()).unwrap();
        assert_eq!(
            fx.run_recovery(Box::new(first), Faults::none(), NOW + 40, |engine| {
                engine.recover_on_start(false)
            })
            .unwrap(),
            Outcome::Nothing
        );
        assert_eq!(
            test_support::take_cleanup_diagnostic(),
            Some("recovery_identity_missing")
        );
        assert!(fx.backup().exists());
        assert_eq!(fx.journal().backup, journal.backup);

        write_file_at(&work, RECOVERY_IDENTITY_FILE, &identity_bytes).unwrap();
        let retry =
            MacChannelOps::for_recovery(&journal, fx.identity.clone(), fx.authorizer()).unwrap();
        assert_eq!(
            fx.run_recovery(Box::new(retry), Faults::none(), NOW + 41, |engine| {
                engine.recover_on_start(false)
            })
            .unwrap(),
            Outcome::Nothing
        );
        assert!(!fx.backup().exists());
        assert!(!fx.tx_dir().join(BACKUP_DIGEST_FILE).exists());
        assert!(fx.journal().backup.is_none());
        assert_eq!(fx.journal().phase, JournalPhase::Healthy);
        fx.journal().validate().unwrap();
    }

    #[test]
    fn scoped_recovery_rejects_foreign_transaction_and_malformed_identity() {
        let fx = Fixture::new();
        let _ops = fx.waiting_for_exit();
        let journal = fx.journal();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &journal).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.old_helper.cdhash,
        );
        assert!(MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).is_ok());
        let foreign = Journal::new(
            journal.channel,
            &journal.from_version,
            &journal.to_version,
            TxId::new("223e4567e89b42d3a456426614174000").unwrap(),
            NOW,
        )
        .unwrap();
        assert_eq!(
            MacChannelOps::for_recovery_scoped(&foreign, &fx.tx_dir())
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::PermissionDenied
        );

        write_file_at(&work, RECOVERY_IDENTITY_FILE, b"{}").unwrap();
        assert_eq!(
            MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir())
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn scoped_recovery_rejects_missing_stage_without_live_mutation() {
        let fx = Fixture::new();
        let _ops = fx.waiting_for_exit();
        let journal = fx.journal();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &journal).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.old_helper.cdhash,
        );
        assert!(MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).is_ok());
        let target_before = digest(&fx.target);
        let backup_before = digest(&fx.backup());
        let journal_before = std::fs::read(fx.update.join(JOURNAL)).unwrap();
        std::fs::remove_dir_all(fx.slot()).unwrap();
        let error = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir())
            .err()
            .unwrap();
        assert_eq!(
            error.kind(),
            io::ErrorKind::PermissionDenied,
            "missing staged object"
        );
        assert_live_artifacts_unchanged(
            &fx,
            target_before,
            backup_before,
            &journal_before,
            "missing-stage denial",
        );
    }

    #[test]
    fn scoped_recovery_rejects_symlink_and_hardlink_helper_substitutions() {
        for hardlink in [false, true] {
            let fx = Fixture::new();
            let _ops = fx.waiting_for_exit();
            let journal = fx.journal();
            let work = open_private_root(&fx.tx_dir()).unwrap();
            let record = read_recovery_identity(&work, &journal).unwrap();
            let _running = RunningIdentityEvidence::set(
                BUNDLE_ID,
                TEAM_ID,
                DESIGNATED_REQUIREMENT,
                &record.old_helper.cdhash,
            );
            assert!(MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).is_ok());
            let target_before = digest(&fx.target);
            let backup_before = digest(&fx.backup());
            let journal_before = std::fs::read(fx.update.join(JOURNAL)).unwrap();
            let helper = fx.slot().join("Contents/MacOS/agent-usage-monitor");
            let old_helper = fx.target.join("Contents/MacOS/agent-usage-monitor");
            std::fs::remove_file(&helper).unwrap();
            if hardlink {
                std::fs::hard_link(&old_helper, &helper).unwrap();
            } else {
                std::os::unix::fs::symlink(&old_helper, &helper).unwrap();
            }
            let error = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir())
                .err()
                .unwrap();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(
                std::fs::symlink_metadata(&helper)
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                !hardlink,
                "the intended helper substitution was installed"
            );
            assert_live_artifacts_unchanged(
                &fx,
                target_before,
                backup_before,
                &journal_before,
                if hardlink {
                    "hard-link denial"
                } else {
                    "symlink denial"
                },
            );
        }
    }

    #[test]
    fn scoped_recovery_rejects_copied_helper_and_bundle_root_replacement() {
        for replace_root in [false, true] {
            let fx = Fixture::new();
            let _ops = fx.waiting_for_exit();
            let journal = fx.journal();
            let work = open_private_root(&fx.tx_dir()).unwrap();
            let record = read_recovery_identity(&work, &journal).unwrap();
            let _running = RunningIdentityEvidence::set(
                BUNDLE_ID,
                TEAM_ID,
                DESIGNATED_REQUIREMENT,
                &record.old_helper.cdhash,
            );
            assert!(MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).is_ok());
            let target_before = digest(&fx.target);
            let backup_before = digest(&fx.backup());
            let journal_before = std::fs::read(fx.update.join(JOURNAL)).unwrap();
            if replace_root {
                let moved = fx.apps.join("replaced-original.app");
                std::fs::rename(&fx.target, &moved).unwrap();
                ditto_copy(&moved, &fx.target);
            } else {
                let helper = fx.slot().join("Contents/MacOS/agent-usage-monitor");
                let old_helper = fx.target.join("Contents/MacOS/agent-usage-monitor");
                std::fs::remove_file(&helper).unwrap();
                std::fs::copy(old_helper, helper).unwrap();
            }
            let error = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir())
                .err()
                .unwrap();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert_live_artifacts_unchanged(
                &fx,
                target_before,
                backup_before,
                &journal_before,
                if replace_root {
                    "bundle-root replacement"
                } else {
                    "copied helper"
                },
            );
        }
    }

    #[test]
    fn scoped_recovery_rejects_record_permissions_and_multiple_links() {
        for multiple_links in [false, true] {
            let fx = Fixture::new();
            let _ops = fx.waiting_for_exit();
            let journal = fx.journal();
            let work = open_private_root(&fx.tx_dir()).unwrap();
            let record = read_recovery_identity(&work, &journal).unwrap();
            let _running = RunningIdentityEvidence::set(
                BUNDLE_ID,
                TEAM_ID,
                DESIGNATED_REQUIREMENT,
                &record.old_helper.cdhash,
            );
            assert!(MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).is_ok());
            let target_before = digest(&fx.target);
            let backup_before = digest(&fx.backup());
            let journal_before = std::fs::read(fx.update.join(JOURNAL)).unwrap();
            let identity_path = fx.tx_dir().join(RECOVERY_IDENTITY_FILE);
            if multiple_links {
                std::fs::hard_link(&identity_path, fx.tx_dir().join("identity-alias.json"))
                    .unwrap();
            } else {
                std::fs::set_permissions(&identity_path, std::fs::Permissions::from_mode(0o644))
                    .unwrap();
            }
            let error = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir())
                .err()
                .unwrap();
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
            assert_live_artifacts_unchanged(
                &fx,
                target_before,
                backup_before,
                &journal_before,
                if multiple_links {
                    "identity hard-link"
                } else {
                    "identity permissions"
                },
            );
        }
    }

    #[test]
    fn scoped_recovery_rejects_foreign_owner_when_chown_is_available() {
        use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};

        let fx = Fixture::new();
        let _ops = fx.waiting_for_exit();
        let journal = fx.journal();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &journal).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.old_helper.cdhash,
        );
        assert!(MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).is_ok());
        let target_before = digest(&fx.target);
        let backup_before = digest(&fx.backup());
        let journal_before = std::fs::read(fx.update.join(JOURNAL)).unwrap();
        let path = fx.tx_dir().join(RECOVERY_IDENTITY_FILE);
        let metadata = std::fs::metadata(&path).unwrap();
        let original_uid = metadata.uid();
        let original_gid = metadata.gid();
        let foreign_uid = if original_uid == 0 { 65_534 } else { 0 };
        let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        if unsafe { libc::chown(c_path.as_ptr(), foreign_uid, original_gid) } != 0 {
            eprintln!("foreign-owner fixture skipped: chown is unavailable");
            return;
        }
        struct RestoreOwner(std::ffi::CString, u32, u32);
        impl Drop for RestoreOwner {
            fn drop(&mut self) {
                unsafe { libc::chown(self.0.as_ptr(), self.1, self.2) };
            }
        }
        let _restore_owner = RestoreOwner(c_path, original_uid, original_gid);
        let error = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir())
            .err()
            .unwrap();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_live_artifacts_unchanged(
            &fx,
            target_before,
            backup_before,
            &journal_before,
            "foreign-owner record denial",
        );
    }

    #[test]
    fn persisted_installation_identity_is_revalidated_after_deserialization() {
        let fx = Fixture::new();
        let _ops = fx.waiting_for_exit();
        let journal = fx.journal();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let bytes = read_file_at(&work, RECOVERY_IDENTITY_FILE, MAX_PRIVATE_FILE)
            .unwrap()
            .unwrap();
        let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        value["installation"]["canonical_bundle_path"] =
            serde_json::Value::String("/Applications/../tmp/forged.app".into());
        write_file_at(
            &work,
            RECOVERY_IDENTITY_FILE,
            &serde_json::to_vec(&value).unwrap(),
        )
        .unwrap();
        assert!(read_recovery_identity(&work, &journal).is_err());
    }

    #[test]
    fn scoped_recovery_gates_restore_and_cleanup_by_phase() {
        let fx = Fixture::new();
        let _ops = fx.waiting_for_exit();
        let journal = fx.journal();
        let work = open_private_root(&fx.tx_dir()).unwrap();
        let record = read_recovery_identity(&work, &journal).unwrap();
        let _running = RunningIdentityEvidence::set(
            BUNDLE_ID,
            TEAM_ID,
            DESIGNATED_REQUIREMENT,
            &record.old_helper.cdhash,
        );
        let mut ops = MacChannelOps::for_recovery_scoped(&journal, &fx.tx_dir()).unwrap();
        let target_before = digest(&fx.target);
        let journal_before = std::fs::read(fx.update.join(JOURNAL)).unwrap();
        let backup_before = digest(&fx.backup());
        let denied_restore = ops
            .authorize_recovery_operation(&journal, RecoveryOperation::Restore)
            .unwrap_err();
        assert_eq!(denied_restore.kind(), io::ErrorKind::PermissionDenied);
        assert!(format!("{denied_restore:?}").contains("OperationDenied"));
        let denied_cleanup = ops
            .authorize_recovery_operation(&journal, RecoveryOperation::Cleanup)
            .unwrap_err();
        assert_eq!(denied_cleanup.kind(), io::ErrorKind::PermissionDenied);
        assert!(denied_cleanup.to_string().contains("OperationDenied"));
        let denied_remove_backup = ops.remove_backup_checked(&journal).unwrap_err();
        assert!(matches!(
            denied_remove_backup,
            TxError::WrongPhase(JournalPhase::WaitingForExit)
        ));
        let mut faults = Faults::none();
        let denied_restore = ops.restore_backup(&journal, &mut faults).unwrap_err();
        assert!(format!("{denied_restore:?}").contains("OperationDenied"));
        let denied_cleanup_finished = ops.cleanup_finished(&journal).unwrap_err();
        assert_eq!(
            denied_cleanup_finished.kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(
            denied_cleanup_finished
                .to_string()
                .contains("OperationDenied")
        );
        assert_live_artifacts_unchanged(
            &fx,
            target_before,
            backup_before,
            &journal_before,
            "denied recovery mutations",
        );
        assert!(fx.backup().exists());
        assert!(fx.target.exists());
        let retry = SetupRequest {
            from_version: OLD_VERSION.into(),
            to_version: NEW_VERSION.into(),
            tx_id: journal.tx_id.clone(),
        };
        assert_eq!(ops.run_install(&retry, &mut faults).unwrap(), 1);
        assert_eq!(digest(&fx.target), target_before);
        assert_eq!(
            std::fs::read(fx.update.join(JOURNAL)).unwrap(),
            journal_before
        );
    }

    #[test]
    /// CI acceptance harness: one disposable transaction from a verified test
    /// DMG through the shared Engine, real macOS channel operations, health,
    /// terminal cleanup and restart recovery.
    fn f9_6_isolated_full_transaction_harness() {
        let fx = Fixture::new();
        let ops = fx.waiting_for_exit().with_terminal_cleanup();
        assert_eq!(digest(&fx.target), fx.original_digest);
        // The verified backup, its digest and the swap state exist and match.
        assert_eq!(digest(&fx.backup()), fx.original_digest);
        assert!(fx.tx_dir().join(BACKUP_DIGEST_FILE).is_file());
        assert!(fx.tx_dir().join(SWAP_STATE_FILE).is_file());
        assert!(fx.journal().backup.is_some_and(|backup| backup.complete));

        let outcome = fx.helper(&ops, Faults::none());
        assert!(matches!(outcome, Ok(Outcome::Healthy)), "{outcome:?}");
        fx.assert_new_installed("after the install");
        assert_eq!(fx.journal().phase, JournalPhase::Healthy);
        // F6 terminal cleanup runs through the already validated ChannelOps
        // context while the Engine still owns the gate.
        assert!(!fx.backup().exists());
        assert!(!fx.tx_dir().exists());
        assert!(matches!(
            fx.recover(Faults::none(), NOW + 50),
            Ok(Outcome::Nothing)
        ));
        let journal = fx.journal();
        assert!(matches!(
            ops.0.borrow().cleanup_finished(&journal),
            Ok(CleanupOutcome::NotPresent)
        ));
        assert!(!fx.tx_dir().exists());
        assert_eq!(names(&fx.apps), ["Agent Usage Monitor.app"]);
        fx.assert_new_installed("after cleanup");
        fx.assert_profile_unchanged("healthy install and terminal cleanup");
        assert!(matches!(
            ops.0.borrow().cleanup_finished(&journal),
            Ok(CleanupOutcome::NotPresent)
        ));
    }

    #[test]
    fn prepare_crash_before_and_after_the_backup_leaves_the_target_untouched() {
        // Point 1: before the backup. Point 2: backup, digest and swap state
        // are written, but the journal still says `Verified`.
        for point in [1u32, 2] {
            let fx = Fixture::new();
            let ops = fx.stage();
            let result = fx.prepare(&ops, Faults::crash_at(point));
            assert!(
                matches!(result, Err(TxError::Crashed)),
                "prepare point {point}: {result:?}"
            );
            drop(ops);
            assert_eq!(fx.journal().phase, JournalPhase::Verified, "point {point}");
            fx.assert_original(&format!("prepare crash {point}"));
            assert_eq!(fx.backup().exists(), point == 2, "point {point}");

            let first = fx.recover(Faults::none(), NOW + 5);
            assert!(
                matches!(first, Ok(Outcome::Failed(FailureKind::Prepare))),
                "point {point}: {first:?}"
            );
            assert_eq!(fx.journal().phase, JournalPhase::Failed);
            fx.assert_original(&format!("prepare recovery {point}"));
            for _ in 0..2 {
                assert!(matches!(
                    fx.recover(Faults::none(), NOW + 6),
                    Ok(Outcome::Nothing)
                ));
            }
            fx.assert_original(&format!("prepare idempotency {point}"));
            // M4: leftovers of the interrupted prepare (including the backup
            // written at point 2) go once the journal is terminal.
            let cleanup = cleanup_finished_transaction(&fx.target, &fx.journal());
            assert!(
                matches!(cleanup, Ok(CleanupOutcome::Removed)),
                "point {point}: {cleanup:?}, leftovers={:?}",
                names(&fx.tx_dir())
            );
            assert!(!fx.tx_dir().exists(), "point {point}");
            assert_eq!(names(&fx.apps), ["Agent Usage Monitor.app"]);
            fx.assert_original(&format!("prepare cleanup {point}"));
        }
    }

    #[test]
    fn helper_crash_before_the_swap_never_replaces_the_bundle() {
        // 1: helper started. 2: before `run_install`. 3: before the commit.
        for (point, expected) in [
            (1u32, Outcome::Failed(FailureKind::Prepare)),
            (2, Outcome::RolledBack),
            (3, Outcome::RolledBack),
        ] {
            let fx = Fixture::new();
            fx.crashed_helper(point);
            fx.assert_original(&format!("helper crash {point}"));
            assert_eq!(marker(&fx.slot()), "new", "point {point}: nothing swapped");
            let first = fx.recover(Faults::none(), WITHIN_HEALTH_WINDOW);
            assert!(
                matches!(first, Ok(outcome) if outcome == expected),
                "point {point}: {first:?}"
            );
            fx.assert_original(&format!("helper recovery {point}"));
            for _ in 0..2 {
                assert!(matches!(
                    fx.recover(Faults::none(), WITHIN_HEALTH_WINDOW),
                    Ok(Outcome::Nothing)
                ));
            }
            fx.assert_original(&format!("helper idempotency {point}"));
        }
    }

    #[test]
    fn helper_crash_after_the_swap_waits_for_health_then_completes() {
        // 4: swapped, inside `run_install`. 5: swapped, before `Installed`.
        // 6: `Installed` recorded, before the relaunch.
        for point in [4u32, 5, 6] {
            let fx = Fixture::new();
            fx.crashed_helper(point);
            fx.assert_new_installed(&format!("crash {point}"));
            assert_eq!(marker(&fx.slot()), "old", "point {point}: old bundle kept");
            assert_eq!(digest(&fx.backup()), fx.original_digest);
            let swapped_digest = digest(&fx.target);

            // Inside the health window recovery changes nothing, repeatedly.
            for _ in 0..2 {
                let outcome = fx.recover(Faults::none(), WITHIN_HEALTH_WINDOW);
                assert!(
                    matches!(outcome, Ok(Outcome::AwaitHealth)),
                    "point {point}: {outcome:?}"
                );
                assert_eq!(digest(&fx.target), swapped_digest, "point {point}");
            }
            // A restarted helper finishes the install.
            let outcome = fx.resume_helper(WITHIN_HEALTH_WINDOW + 1);
            assert!(
                matches!(outcome, Ok(Outcome::Healthy)),
                "point {point}: {outcome:?}"
            );
            fx.assert_new_installed(&format!("resumed {point}"));
            assert_eq!(fx.journal().phase, JournalPhase::Healthy);
            assert!(matches!(
                fx.recover(Faults::none(), WITHIN_HEALTH_WINDOW + 2),
                Ok(Outcome::Nothing)
            ));
        }
    }

    #[test]
    fn stale_crash_after_the_swap_restores_the_original_idempotently() {
        for point in [4u32, 5, 6] {
            let fx = Fixture::new();
            fx.crashed_helper(point);
            fx.assert_new_installed(&format!("crash {point}"));
            let first = fx.recover(Faults::none(), AFTER_HEALTH_WINDOW);
            assert!(
                matches!(first, Ok(Outcome::RolledBack)),
                "point {point}: {first:?}"
            );
            fx.assert_original(&format!("restored {point}"));
            assert_eq!(fx.journal().phase, JournalPhase::RolledBack);
            for _ in 0..2 {
                assert!(matches!(
                    fx.recover(Faults::none(), AFTER_HEALTH_WINDOW + 1),
                    Ok(Outcome::Nothing)
                ));
            }
            fx.assert_original(&format!("idempotent {point}"));
            assert!(matches!(
                cleanup_finished_transaction(&fx.target, &fx.journal()),
                Ok(CleanupOutcome::Removed)
            ));
            assert!(!fx.tx_dir().exists(), "point {point}");
            assert_eq!(names(&fx.apps), ["Agent Usage Monitor.app"]);
            fx.assert_original(&format!("rollback cleanup {point}"));
        }
    }

    #[test]
    fn restore_killed_at_every_step_resumes_and_finishes() {
        // Legacy Engine fixture for pre-validation, pre-create, post-ledger,
        // post-copy, post-verification and both swap boundaries. The native
        // scoped matrix above owns the security-coverage assertions.
        for point in [1u32, 2, 4, 5, 6, 7, 8] {
            let fx = Fixture::new();
            fx.crashed_helper(4);
            let crashed = fx.recover(Faults::crash_at(point), AFTER_HEALTH_WINDOW);
            assert!(
                matches!(crashed, Err(TxError::Crashed)),
                "restore point {point}: {crashed:?}"
            );
            assert_eq!(fx.journal().phase, JournalPhase::RollingBack);
            if point < 8 {
                fx.assert_new_installed(&format!("restore {point} before the swap"));
            } else {
                fx.assert_original("restore 3 after the swap");
            }
            let resumed = fx.recover(Faults::none(), AFTER_HEALTH_WINDOW + 1);
            assert!(
                matches!(resumed, Ok(Outcome::RolledBack)),
                "restore point {point}: {resumed:?}"
            );
            fx.assert_original(&format!("restore resumed {point}"));
            assert_eq!(digest(&fx.backup()), fx.original_digest);
            for _ in 0..2 {
                assert!(matches!(
                    fx.recover(Faults::none(), AFTER_HEALTH_WINDOW + 2),
                    Ok(Outcome::Nothing)
                ));
            }
        }
    }

    #[test]
    fn an_ambiguous_target_is_broken_and_nothing_foreign_is_touched() {
        let fx = Fixture::new();
        fx.crashed_helper(4);
        // Construct the legacy adapter while every recorded identity is still
        // valid. The subsequent foreign replacement is the recovery fault.
        let recovery_ops = fx.trusted_recovery_ops();
        let displaced = fx.apps.join("displaced-new.app");
        std::fs::rename(&fx.target, &displaced).unwrap();
        std::fs::create_dir(&fx.target).unwrap();
        std::fs::write(fx.target.join("intruder.txt"), b"foreign").unwrap();
        let foreign_digest = digest(&fx.target);
        let displaced_digest = digest(&displaced);
        let slot_digest = digest(&fx.slot());

        for _ in 0..2 {
            let outcome = fx.run_recovery(
                Box::new(recovery_ops.clone()),
                Faults::none(),
                WITHIN_HEALTH_WINDOW,
                |engine| engine.recover_on_start(false),
            );
            assert!(matches!(outcome, Ok(Outcome::Broken)), "{outcome:?}");
            assert_eq!(digest(&fx.target), foreign_digest);
            assert_eq!(digest(&displaced), displaced_digest);
            assert_eq!(digest(&fx.slot()), slot_digest);
            assert_eq!(digest(&fx.backup()), fx.original_digest);
        }
        assert_eq!(
            std::fs::read(fx.target.join("intruder.txt")).unwrap(),
            b"foreign"
        );
        assert!(recovery_marked_broken(&fx.runtime(), &fx.tx));
        assert!(!fx.journal().phase.is_terminal());
        // M4: a broken transaction keeps the backup recovery needs.
        assert!(matches!(
            cleanup_finished_transaction(&fx.target, &fx.journal()),
            Ok(CleanupOutcome::KeptNonTerminal)
        ));
        assert_eq!(digest(&fx.backup()), fx.original_digest);
        assert_eq!(digest(&fx.slot()), slot_digest);
    }

    #[test]
    fn a_corrupted_backup_is_broken_and_the_installed_bundle_is_left_alone() {
        let fx = Fixture::new();
        fx.crashed_helper(4);
        // Keep the valid transaction authority captured before introducing the
        // intentionally corrupted backup; fresh construction must reject it.
        let recovery_ops = fx.trusted_recovery_ops();
        std::fs::write(
            fx.backup().join("Contents/Resources/marker.txt"),
            b"tampered",
        )
        .unwrap();
        let installed = digest(&fx.target);
        let slot = digest(&fx.slot());
        for _ in 0..2 {
            let outcome = fx.run_recovery(
                Box::new(recovery_ops.clone()),
                Faults::none(),
                AFTER_HEALTH_WINDOW,
                |engine| engine.recover_on_start(false),
            );
            assert!(matches!(outcome, Ok(Outcome::Broken)), "{outcome:?}");
            assert_eq!(digest(&fx.target), installed);
            assert_eq!(digest(&fx.slot()), slot);
        }
        assert!(recovery_marked_broken(&fx.runtime(), &fx.tx));
    }

    #[test]
    fn a_substituted_target_is_refused_at_the_commit_and_preserved() {
        let fx = Fixture::new();
        let ops = fx.waiting_for_exit();
        // Same bytes and signature, different inode.
        let copy = fx.apps.join("copy.app");
        ditto_copy(&fx.target, &copy);
        let displaced = fx.apps.join("displaced-original.app");
        std::fs::rename(&fx.target, &displaced).unwrap();
        std::fs::rename(&copy, &fx.target).unwrap();
        let substituted_target = digest(&fx.target);
        let slot = digest(&fx.slot());

        let outcome = fx.helper(&ops, Faults::none());
        assert!(matches!(outcome, Ok(Outcome::Broken)), "{outcome:?}");
        assert_eq!(digest(&fx.target), substituted_target);
        assert_eq!(digest(&displaced), fx.original_digest);
        assert_eq!(digest(&fx.slot()), slot, "the staged bundle never moved");
        assert_eq!(marker(&fx.slot()), "new");
    }

    #[test]
    fn a_substituted_staged_bundle_is_refused_at_the_commit() {
        let fx = Fixture::new();
        let ops = fx.waiting_for_exit();
        let copy = fx.tx_dir().join("copy.app");
        ditto_copy(&fx.slot(), &copy);
        let displaced = fx.tx_dir().join("displaced-staged.app");
        std::fs::rename(fx.slot(), &displaced).unwrap();
        std::fs::rename(&copy, fx.slot()).unwrap();
        let target_before = digest(&fx.target);
        let staged_before = digest(&fx.slot());

        let outcome = fx.helper(&ops, Faults::none());
        assert!(matches!(outcome, Ok(Outcome::Broken)), "{outcome:?}");
        assert_eq!(digest(&fx.target), target_before);
        assert_eq!(digest(&fx.slot()), staged_before);
        assert_eq!(marker(&fx.slot()), "new");
        assert_eq!(marker(&displaced), "new");
    }

    #[test]
    fn a_tampered_staged_bundle_is_never_installed() {
        for tamper in ["resource", "quarantine"] {
            let fx = Fixture::new();
            let ops = fx.waiting_for_exit();
            if tamper == "resource" {
                std::fs::write(fx.slot().join("Contents/Resources/marker.txt"), b"tampered")
                    .unwrap();
            } else {
                let slot = CString::new(fx.slot().as_os_str().as_bytes()).unwrap();
                let value = b"0081;00000000;test;";
                assert_eq!(
                    unsafe {
                        libc::setxattr(
                            slot.as_ptr(),
                            c"com.apple.quarantine".as_ptr(),
                            value.as_ptr().cast(),
                            value.len(),
                            0,
                            libc::XATTR_NOFOLLOW,
                        )
                    },
                    0
                );
            }
            let outcome = fx.helper(&ops, Faults::none());
            let expected = if tamper == "resource" {
                Outcome::Broken
            } else {
                Outcome::RolledBack
            };
            assert_eq!(outcome.unwrap(), expected, "{tamper}");
            fx.assert_original(tamper);
        }
    }

    #[test]
    fn consent_revoked_between_prepare_and_commit_preserves_the_original() {
        let fx = Fixture::new();
        let ops = fx.waiting_for_exit();
        fx.consent.store(false, Ordering::SeqCst);
        let slot = digest(&fx.slot());
        let outcome = fx.helper(&ops, Faults::none());
        assert!(matches!(outcome, Ok(Outcome::RolledBack)), "{outcome:?}");
        fx.assert_original("revoked consent");
        fx.assert_profile_unchanged("revoked-consent rollback");
        assert_eq!(digest(&fx.slot()), slot);
        assert_eq!(marker(&fx.slot()), "new");
    }

    #[test]
    fn a_replaced_ancestor_directory_is_refused_before_and_after_prepare() {
        // Before staging: the consented path goes through a symlink.
        let fx = Fixture::new();
        let link = fx.root().join("link");
        std::os::unix::fs::symlink(&fx.apps, &link).unwrap();
        let through_link = link.join("Agent Usage Monitor.app");
        let linked_identity = MacInstallIdentity::new(
            "123e4567-e89b-42d3-a456-426614174000".into(),
            BUNDLE_ID.into(),
            through_link.to_string_lossy().into_owned(),
            DESIGNATED_REQUIREMENT.into(),
            TEAM_ID.into(),
        )
        .unwrap();
        assert!(
            MacOps::stage_verified_dmg(
                &fx.metadata(),
                &fx.staged_path(),
                &through_link,
                &linked_identity
            )
            .is_err()
        );
        assert!(!fx.tx_dir().exists(), "nothing may be created through it");
        fx.assert_original("linked ancestor before staging");

        // After prepare: the application folder is swapped for a symlink.
        let ops = fx.waiting_for_exit();
        let real = fx.root().join("apps-real");
        std::fs::rename(&fx.apps, &real).unwrap();
        std::os::unix::fs::symlink(&real, &fx.apps).unwrap();
        let outcome = fx.helper(&ops, Faults::none());
        assert!(
            matches!(outcome, Ok(Outcome::Failed(FailureKind::Prepare))),
            "{outcome:?}"
        );
        let real_target = real.join("Agent Usage Monitor.app");
        assert_eq!(digest(&real_target), fx.original_digest);
        assert_eq!(marker(&real_target), "old");
        assert_eq!(
            marker(&real.join(format!(".aum-{TX}/Agent Usage Monitor.app"))),
            "new"
        );
    }

    #[test]
    fn staging_tool_faults_never_leave_a_mounted_image_or_touch_the_target() {
        let cases: [(&'static str, FaultMode); 7] = [
            ("hdiutil verify", FaultMode::FailBeforeRun),
            ("hdiutil attach", FaultMode::FailBeforeRun),
            // The image really gets mounted, then the call reports failure.
            ("hdiutil attach", FaultMode::FailAfterRun),
            ("hdiutil detach", FaultMode::FailBeforeRun),
            ("hdiutil detach", FaultMode::FailAfterRun),
            ("ditto", FaultMode::FailBeforeRun),
            ("ditto", FaultMode::Panic),
        ];
        for (key, mode) in cases {
            let fx = Fixture::new();
            let mount = fx.tx_dir().join("mount");
            let guard = script_fault(key, 0, mode, false);
            let result = if mode == FaultMode::Panic {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fx.try_stage()))
                    .unwrap_or_else(|_| Err(io::Error::other("panicked")))
            } else {
                fx.try_stage()
            };
            assert!(result.is_err(), "{key} {mode:?} must fail staging");
            assert_eq!(pending_faults(), 0, "{key} {mode:?} was never reached");
            drop(guard);
            // A failed detach is retried by the mount guard's drop; no case
            // may leave the image attached.
            assert!(
                !is_mount_point(&mount, &fx.apps),
                "{key} {mode:?} left the image mounted"
            );
            fx.assert_original(&format!("{key} {mode:?}"));
            // M4: the partial staging (DMG copy, mountpoint, any copied bundle)
            // is removed too; only the installed bundle remains.
            assert!(
                !fx.tx_dir().exists(),
                "{key} {mode:?}: partial staging left behind"
            );
            assert_eq!(names(&fx.apps), ["Agent Usage Monitor.app"]);
            assert_eq!(fx.journal().phase, JournalPhase::Verified);
        }
    }

    #[test]
    fn a_persistent_detach_failure_fails_staging_closed() {
        let fx = Fixture::new();
        let _cleanup = ForceDetach(fx.tx_dir().join("mount"));
        let _guard = script_fault("hdiutil detach", 0, FaultMode::FailBeforeRun, true);
        assert!(
            fx.try_stage().is_err(),
            "an image that cannot be detached must never yield a bundle"
        );
        fx.assert_original("persistent detach failure");
        assert_eq!(fx.journal().phase, JournalPhase::Verified);
    }

    fn names(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// A small unrelated image, mounted read-only at `<root>/<name>-mount`.
    fn mount_foreign_image(root: &Path, name: &str) -> (PathBuf, ForceDetach) {
        let image = root.join(format!("{name}.dmg"));
        let output = std::process::Command::new("/usr/bin/hdiutil")
            .args([
                "create", "-size", "4m", "-fs", "HFS+", "-volname", "Foreign",
            ])
            .arg(root.join(name))
            .output()
            .unwrap();
        assert!(output.status.success(), "foreign image creation failed");
        let mountpoint = root.join(format!("{name}-mount"));
        std::fs::create_dir(&mountpoint).unwrap();
        attach_at(&image, &mountpoint);
        let guard = ForceDetach(mountpoint.clone());
        (mountpoint, guard)
    }

    fn attach_at(image: &Path, mountpoint: &Path) {
        let output = std::process::Command::new("/usr/bin/hdiutil")
            .args([
                "attach",
                "-readonly",
                "-nobrowse",
                "-noautoopen",
                "-mountpoint",
            ])
            .arg(mountpoint)
            .arg(image)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "attach failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A transaction that went all the way to `Healthy`.
    fn healthy(fx: &Fixture) -> SharedOps {
        let ops = fx.waiting_for_exit();
        assert!(matches!(
            fx.helper(&ops, Faults::none()),
            Ok(Outcome::Healthy)
        ));
        ops
    }

    #[test]
    fn image_mounts_are_attributed_to_the_exact_backing_file_only() {
        let info = "framework       : 600\n\
            ================================================\n\
            image-path      : /a/verified.dmg\n\
            image-alias     : /a/verified.dmg\n\
            /dev/disk4          \tGUID_partition_scheme\t\n\
            /dev/disk4s1        \tApple_HFS           \t/a/mount\n\
            ================================================\n\
            image-path      : /b/other.dmg\n\
            /dev/disk5s1\tApple_HFS\t/b/mount\n";
        assert_eq!(
            image_mounts(info, Path::new("/a/verified.dmg")),
            [("/dev/disk4s1".to_string(), "/a/mount".to_string())]
        );
        assert!(image_mounts(info, Path::new("/a/verified.dm")).is_empty());
        assert!(image_mounts(info, Path::new("/c/verified.dmg")).is_empty());
    }

    #[test]
    fn cleanup_after_success_removes_only_owned_entries_and_can_be_repeated() {
        let fx = Fixture::new();
        let ops = healthy(&fx);
        // Neighbours and foreign content that must survive.
        std::fs::write(fx.apps.join("neighbour.txt"), b"keep").unwrap();
        let other = fx.apps.join(".aum-ffffffffffffffffffffffffffffffff");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("data"), b"other transaction").unwrap();
        let outside = fx.root().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("precious.txt"), b"precious").unwrap();
        let notes = fx.tx_dir().join("notes.txt");
        std::fs::write(&notes, b"mine").unwrap();
        // A link carrying an owned name must be unlinked, never followed.
        std::os::unix::fs::symlink(&outside, fx.tx_dir().join(RESTORE_BUNDLE_NAME)).unwrap();

        let journal = fx.journal();
        let first = ops.0.borrow().cleanup_finished(&journal);
        assert!(matches!(first, Ok(CleanupOutcome::Kept)), "{first:?}");
        // M4: the link carrying an owned name is a substituted object (not the
        // one this transaction recorded): it is kept, never followed or removed.
        assert_eq!(
            names(&fx.tx_dir()),
            [LEDGER_FILE, "notes.txt", RESTORE_BUNDLE_NAME]
        );
        assert!(
            std::fs::symlink_metadata(fx.tx_dir().join(RESTORE_BUNDLE_NAME))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(&notes).unwrap(), b"mine");
        assert_eq!(
            std::fs::read(outside.join("precious.txt")).unwrap(),
            b"precious"
        );
        assert_eq!(
            std::fs::read(other.join("data")).unwrap(),
            b"other transaction"
        );
        assert_eq!(
            std::fs::read(fx.apps.join("neighbour.txt")).unwrap(),
            b"keep"
        );
        fx.assert_new_installed("foreign content present");

        // The retry after the foreign objects are gone finishes the job.
        std::fs::remove_file(&notes).unwrap();
        std::fs::remove_file(fx.tx_dir().join(RESTORE_BUNDLE_NAME)).unwrap();
        assert!(matches!(
            ops.0.borrow().cleanup_finished(&journal),
            Ok(CleanupOutcome::Removed)
        ));
        assert!(matches!(
            ops.0.borrow().cleanup_finished(&journal),
            Ok(CleanupOutcome::NotPresent)
        ));
        assert_eq!(
            names(&fx.apps),
            [
                ".aum-ffffffffffffffffffffffffffffffff",
                "Agent Usage Monitor.app",
                "neighbour.txt"
            ]
        );
    }

    #[test]
    fn cleanup_never_removes_what_recovery_still_needs() {
        let fx = Fixture::new();
        fx.crashed_helper(4);
        assert!(matches!(
            cleanup_finished_transaction(&fx.target, &fx.journal()),
            Ok(CleanupOutcome::KeptNonTerminal)
        ));
        assert_eq!(digest(&fx.backup()), fx.original_digest);
        assert_eq!(marker(&fx.slot()), "old");
        // Recovery after the refused cleanup still restores from that backup.
        let outcome = fx.recover(Faults::none(), AFTER_HEALTH_WINDOW);
        assert!(matches!(outcome, Ok(Outcome::RolledBack)), "{outcome:?}");
        fx.assert_original("restored after a refused cleanup");
        assert!(matches!(
            cleanup_finished_transaction(&fx.target, &fx.journal()),
            Ok(CleanupOutcome::Removed)
        ));
    }

    #[test]
    fn cleanup_refuses_a_replaced_transaction_directory() {
        let fx = Fixture::new();
        let _ops = healthy(&fx);
        let moved = fx.apps.join("moved");
        std::fs::rename(fx.tx_dir(), &moved).unwrap();
        std::os::unix::fs::symlink(&moved, fx.tx_dir()).unwrap();
        assert!(cleanup_finished_transaction(&fx.target, &fx.journal()).is_err());
        assert!(moved.join(DMG_COPY).is_file());
        assert!(moved.join(STAGED_BUNDLE).is_dir());
    }

    #[test]
    fn a_failed_cleanup_is_retried_and_completes() {
        struct Unlock(PathBuf);
        impl Drop for Unlock {
            fn drop(&mut self) {
                let _ = std::process::Command::new("/usr/bin/chflags")
                    .arg("nouchg")
                    .arg(&self.0)
                    .status();
            }
        }
        let fx = Fixture::new();
        let _ops = healthy(&fx);
        let dmg = fx.tx_dir().join(DMG_COPY);
        let _unlock = Unlock(dmg.clone());
        assert!(
            std::process::Command::new("/usr/bin/chflags")
                .arg("uchg")
                .arg(&dmg)
                .status()
                .unwrap()
                .success()
        );
        let journal = fx.journal();
        assert!(cleanup_finished_transaction(&fx.target, &journal).is_err());
        // Everything else was still removed; the locked file and directory stay.
        assert_eq!(names(&fx.tx_dir()), [LEDGER_FILE, DMG_COPY]);
        fx.assert_new_installed("failed cleanup");
        assert!(
            std::process::Command::new("/usr/bin/chflags")
                .arg("nouchg")
                .arg(&dmg)
                .status()
                .unwrap()
                .success()
        );
        assert!(matches!(
            cleanup_finished_transaction(&fx.target, &journal),
            Ok(CleanupOutcome::Removed)
        ));
        assert!(!fx.tx_dir().exists());
    }

    #[test]
    fn cleanup_detaches_its_own_leftover_mount_and_never_a_foreign_one() {
        // A leftover image of this transaction (interrupted staging) goes.
        let fx = Fixture::new();
        let _ops = healthy(&fx);
        let mount = fx.tx_dir().join(MOUNT_DIR);
        let _own = ForceDetach(mount.clone());
        attach_at(&fx.tx_dir().join(DMG_COPY), &mount);
        assert!(is_mount_point(&mount, &fx.tx_dir()));
        let outcome = cleanup_finished_transaction(&fx.target, &fx.journal());
        assert!(
            matches!(outcome, Ok(CleanupOutcome::Removed)),
            "{outcome:?}"
        );
        assert!(!fx.tx_dir().exists());

        // A foreign volume mounted at this transaction's mountpoint stays.
        let fx = Fixture::new();
        let _ops = healthy(&fx);
        let mount = fx.tx_dir().join(MOUNT_DIR);
        let image = fx.root().join("foreign.dmg");
        let output = std::process::Command::new("/usr/bin/hdiutil")
            .args([
                "create", "-size", "4m", "-fs", "HFS+", "-volname", "Foreign",
            ])
            .arg(fx.root().join("foreign"))
            .output()
            .unwrap();
        assert!(output.status.success());
        attach_at(&image, &mount);
        let _foreign = ForceDetach(mount.clone());
        let outcome = cleanup_finished_transaction(&fx.target, &fx.journal());
        assert!(matches!(outcome, Ok(CleanupOutcome::Kept)), "{outcome:?}");
        assert!(
            is_mount_point(&mount, &fx.tx_dir()),
            "foreign volume detached"
        );
        assert_eq!(names(&fx.tx_dir()), [LEDGER_FILE, MOUNT_DIR]);
    }

    #[test]
    fn a_failed_attach_that_mounted_detaches_only_this_transactions_image() {
        let fx = Fixture::new();
        let (foreign_mount, _foreign) = mount_foreign_image(fx.root(), "unrelated");
        assert!(is_mount_point(&foreign_mount, fx.root()));
        let _fault = script_fault("hdiutil attach", 0, FaultMode::FailAfterRun, false);
        assert!(fx.try_stage().is_err());
        assert_eq!(pending_faults(), 0);
        assert!(
            is_mount_point(&foreign_mount, fx.root()),
            "an unrelated volume was detached"
        );
        assert!(!fx.tx_dir().exists(), "the staging was not cleaned");
        fx.assert_original("failed attach");
        assert_eq!(fx.journal().phase, JournalPhase::Verified);
    }

    // ---- M4: identity-bound cleanup and mount detach -------------------------

    fn cleanup(fx: &Fixture) -> io::Result<CleanupOutcome> {
        cleanup_finished_transaction(&fx.target, &fx.journal())
    }

    #[test]
    fn a_substituted_same_named_bundle_is_never_removed() {
        let fx = Fixture::new();
        let _ops = healthy(&fx);
        let slot = fx.slot();
        let recorded = fx.apps.join("recorded-slot");
        std::fs::rename(&slot, &recorded).unwrap();
        std::fs::create_dir(&slot).unwrap();
        std::fs::write(slot.join("foreign.txt"), b"foreign").unwrap();
        let outcome = cleanup(&fx);
        assert!(matches!(outcome, Ok(CleanupOutcome::Kept)), "{outcome:?}");
        assert_eq!(std::fs::read(slot.join("foreign.txt")).unwrap(), b"foreign");
        assert!(
            recorded.join("Contents").is_dir(),
            "the original was touched"
        );
        fx.assert_new_installed("substituted slot");
        // Once the recorded object is back (and the intruder gone) the retry
        // completes.
        std::fs::remove_dir_all(&slot).unwrap();
        std::fs::rename(&recorded, &slot).unwrap();
        assert!(matches!(cleanup(&fx), Ok(CleanupOutcome::Removed)));
    }

    #[test]
    fn a_foreign_file_inside_a_recorded_bundle_survives() {
        let fx = Fixture::new();
        let _ops = healthy(&fx);
        let intruder = fx.slot().join("Contents/Resources/unknown.txt");
        std::fs::write(&intruder, b"unknown").unwrap();
        let outcome = cleanup(&fx);
        assert!(matches!(outcome, Ok(CleanupOutcome::Kept)), "{outcome:?}");
        assert_eq!(std::fs::read(&intruder).unwrap(), b"unknown");
        assert!(names(&fx.tx_dir()).contains(&LEDGER_FILE.to_string()));
        std::fs::remove_file(&intruder).unwrap();
        assert!(matches!(cleanup(&fx), Ok(CleanupOutcome::Removed)));
    }

    #[test]
    fn a_foreign_file_in_the_transaction_directory_and_foreign_directories_survive() {
        let fx = Fixture::new();
        let _ops = healthy(&fx);
        std::fs::write(fx.tx_dir().join("foreign.bin"), b"foreign").unwrap();
        let other = fx.apps.join(".aum-eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("keep"), b"keep").unwrap();
        let outcome = cleanup(&fx);
        assert!(matches!(outcome, Ok(CleanupOutcome::Kept)), "{outcome:?}");
        assert_eq!(
            std::fs::read(fx.tx_dir().join("foreign.bin")).unwrap(),
            b"foreign"
        );
        assert_eq!(std::fs::read(other.join("keep")).unwrap(), b"keep");
    }

    #[test]
    fn a_substituted_dmg_copy_and_temporary_files_are_kept() {
        let fx = Fixture::new();
        let _ops = healthy(&fx);
        // Byte-identical replacement of the recorded DMG copy: new object.
        let dmg = fx.tx_dir().join(DMG_COPY);
        let bytes = std::fs::read(&dmg).unwrap();
        std::fs::remove_file(&dmg).unwrap();
        std::fs::write(&dmg, &bytes).unwrap();
        std::fs::set_permissions(&dmg, std::fs::Permissions::from_mode(0o600)).unwrap();
        // A temporary file this process never recorded, and one that was
        // recorded and then replaced.
        let unknown = fx.tx_dir().join(".aum-tmp-unknown");
        std::fs::write(&unknown, b"unknown").unwrap();
        let recorded = fx.tx_dir().join(".aum-tmp-recorded");
        std::fs::write(&recorded, b"mine").unwrap();
        let handle = open_private_root(&fx.tx_dir()).unwrap();
        ledger_register(&handle, &fx.tx, &fx.tx_dir(), ".aum-tmp-recorded").unwrap();
        std::fs::remove_file(&recorded).unwrap();
        std::fs::write(&recorded, b"swapped").unwrap();

        let outcome = cleanup(&fx);
        assert!(matches!(outcome, Ok(CleanupOutcome::Kept)), "{outcome:?}");
        assert_eq!(std::fs::read(&dmg).unwrap(), bytes);
        assert_eq!(std::fs::read(&unknown).unwrap(), b"unknown");
        assert_eq!(std::fs::read(&recorded).unwrap(), b"swapped");
    }

    #[test]
    fn cleanup_without_a_matching_ledger_removes_nothing() {
        let fx = Fixture::new();
        let _ops = healthy(&fx);
        std::fs::remove_file(fx.tx_dir().join(LEDGER_FILE)).unwrap();
        let before = names(&fx.tx_dir());
        let outcome = cleanup(&fx);
        assert!(matches!(outcome, Ok(CleanupOutcome::Kept)), "{outcome:?}");
        assert_eq!(names(&fx.tx_dir()), before);
        // A ledger of another transaction is refused outright.
        let handle = open_private_root(&fx.tx_dir()).unwrap();
        let mut forged = Ledger {
            tx_id: "ffffffffffffffffffffffffffffffff".into(),
            directory: identity(&handle).unwrap(),
            entries: vec![LedgerEntry {
                name: DMG_COPY.into(),
                variants: vec![snapshot_variant(&fx.tx_dir().join(DMG_COPY)).unwrap()],
            }],
        };
        write_file_at(&handle, LEDGER_FILE, &serde_json::to_vec(&forged).unwrap()).unwrap();
        assert!(cleanup(&fx).is_err());
        // A ledger bound to another directory identity is refused as well.
        forged.tx_id = fx.tx.as_str().into();
        forged.directory = FileIdentity {
            device: 1,
            inode: 1,
        };
        write_file_at(&handle, LEDGER_FILE, &serde_json::to_vec(&forged).unwrap()).unwrap();
        assert!(cleanup(&fx).is_err());
        let mut expected = before;
        expected.push(LEDGER_FILE.to_string());
        expected.sort();
        assert_eq!(names(&fx.tx_dir()), expected);
    }

    #[test]
    fn ledger_read_bound_rejects_foreign_transaction_and_directory_before_write() {
        let fx = Fixture::new();
        std::fs::create_dir(fx.tx_dir()).unwrap();
        std::fs::set_permissions(fx.tx_dir(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let work = open_private_root(&fx.tx_dir()).unwrap();

        let mut foreign_tx = Ledger {
            tx_id: "ffffffffffffffffffffffffffffffff".into(),
            directory: identity(&work).unwrap(),
            entries: Vec::new(),
        };
        write_file_at(
            &work,
            LEDGER_FILE,
            &serde_json::to_vec(&foreign_tx).unwrap(),
        )
        .unwrap();
        let before_foreign_tx = read_file_at(&work, LEDGER_FILE, MAX_LEDGER_BYTES)
            .unwrap()
            .unwrap();
        assert_eq!(
            ledger_add(
                &work,
                &fx.tx,
                "must-not-be-recorded",
                Variant {
                    kind: NodeKind::Dir,
                    root: identity(&work).unwrap(),
                    tree: Vec::new(),
                    root_owned: false,
                },
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            read_file_at(&work, LEDGER_FILE, MAX_LEDGER_BYTES)
                .unwrap()
                .unwrap(),
            before_foreign_tx
        );

        foreign_tx.tx_id = fx.tx.as_str().into();
        foreign_tx.directory = FileIdentity {
            device: identity(&work).unwrap().device,
            inode: identity(&work).unwrap().inode.wrapping_add(1),
        };
        write_file_at(
            &work,
            LEDGER_FILE,
            &serde_json::to_vec(&foreign_tx).unwrap(),
        )
        .unwrap();
        let before_foreign_directory = read_file_at(&work, LEDGER_FILE, MAX_LEDGER_BYTES)
            .unwrap()
            .unwrap();
        assert_eq!(
            ledger_add(
                &work,
                &fx.tx,
                "must-not-be-recorded",
                Variant {
                    kind: NodeKind::Dir,
                    root: identity(&work).unwrap(),
                    tree: Vec::new(),
                    root_owned: false,
                },
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            read_file_at(&work, LEDGER_FILE, MAX_LEDGER_BYTES)
                .unwrap()
                .unwrap(),
            before_foreign_directory
        );
        assert!(ledger_read_bound(&work, &fx.tx).is_err());
    }

    #[test]
    fn a_replaced_dmg_copy_blocks_detach_of_a_mounted_image() {
        // The mounted image no longer matches the recorded DMG copy: its
        // identity cannot be proven, so the volume must stay mounted.
        let fx = Fixture::new();
        let _ops = healthy(&fx);
        let mount = fx.tx_dir().join(MOUNT_DIR);
        let _own = ForceDetach(mount.clone());
        let dmg = fx.tx_dir().join(DMG_COPY);
        attach_at(&dmg, &mount);
        let bytes = std::fs::read(&dmg).unwrap();
        std::fs::remove_file(&dmg).unwrap();
        std::fs::write(&dmg, &bytes).unwrap();
        std::fs::set_permissions(&dmg, std::fs::Permissions::from_mode(0o600)).unwrap();
        let outcome = cleanup(&fx);
        assert!(matches!(outcome, Ok(CleanupOutcome::Kept)), "{outcome:?}");
        assert!(
            is_mount_point(&mount, &fx.tx_dir()),
            "an unproven mount was detached"
        );
        assert_eq!(std::fs::read(&dmg).unwrap(), bytes);
    }

    #[test]
    fn mount_proof_is_bound_to_the_observed_mount_and_the_recorded_image() {
        let fx = Fixture::new();
        let _ops = healthy(&fx);
        let mount = fx.tx_dir().join(MOUNT_DIR);
        let _own = ForceDetach(mount.clone());
        let dmg = fx.tx_dir().join(DMG_COPY);
        let recorded = identity(&File::open(&dmg).unwrap()).unwrap();
        let tx_device = identity(&open_private_root(&fx.tx_dir()).unwrap())
            .unwrap()
            .device;
        // Not mounted yet: nothing to prove.
        assert!(prove_mount(&dmg, recorded, &mount, tx_device, None).is_err());
        attach_at(&dmg, &mount);
        let binding = prove_mount(&dmg, recorded, &mount, tx_device, None).unwrap();
        assert!(prove_mount(&dmg, recorded, &mount, tx_device, Some(&binding)).is_ok());
        // A different recorded image identity, or a different observed mount.
        let wrong = FileIdentity {
            device: recorded.device,
            inode: recorded.inode ^ 1,
        };
        assert!(prove_mount(&dmg, wrong, &mount, tx_device, None).is_err());
        let mut other = binding.clone();
        other.device_node.push(b'x');
        assert!(prove_mount(&dmg, recorded, &mount, tx_device, Some(&other)).is_err());
        // A mountpoint that is not the transaction's own image: a foreign one.
        let (foreign_mount, _foreign) = mount_foreign_image(fx.root(), "other");
        assert!(prove_mount(&dmg, recorded, &foreign_mount, tx_device, None).is_err());
    }

    #[test]
    fn repeated_cleanup_after_a_partial_failure_finishes_without_touching_foreign_data() {
        let fx = Fixture::new();
        let _ops = healthy(&fx);
        let foreign = fx.tx_dir().join("Agent Usage Monitor.app/Contents/foreign");
        std::fs::write(&foreign, b"foreign").unwrap();
        for _ in 0..3 {
            let outcome = cleanup(&fx);
            assert!(matches!(outcome, Ok(CleanupOutcome::Kept)), "{outcome:?}");
            assert_eq!(std::fs::read(&foreign).unwrap(), b"foreign");
        }
        std::fs::remove_file(&foreign).unwrap();
        assert!(matches!(cleanup(&fx), Ok(CleanupOutcome::Removed)));
        assert!(matches!(cleanup(&fx), Ok(CleanupOutcome::NotPresent)));
    }

    // ---- L1–L6 remediation regressions -------------------------------------

    fn private_dir(path: &Path) {
        std::fs::create_dir(path).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    /// Copies the staged DMG exactly as staging does and returns what the
    /// pre-attach recheck must still find.
    fn private_copy(fx: &Fixture, directory: &Path) -> (File, PathBuf, PrivateDmg) {
        private_dir(directory);
        let handle = open_private_root(directory).unwrap();
        let metadata = fx.metadata();
        let (path, private) = copy_verified_dmg(
            &fx.staged_path(),
            &handle,
            &directory.join(DMG_COPY),
            DMG_COPY,
            metadata.size,
            &metadata.sha256,
        )
        .unwrap();
        (handle, path, private)
    }

    #[test]
    fn l1_the_private_dmg_copy_is_rechecked_before_attach() {
        let fx = Fixture::new();
        let metadata = fx.metadata();
        let root = fx.root().to_path_buf();

        let (handle, path, private) = private_copy(&fx, &root.join("untouched"));
        recheck_private_dmg(&handle, DMG_COPY, &private, &metadata)
            .expect("the unchanged copy passes");

        // Replaced by a byte-identical file: same hash, different object.
        let (handle, path_b, private_b) = private_copy(&fx, &root.join("replaced"));
        let bytes = std::fs::read(&path_b).unwrap();
        std::fs::remove_file(&path_b).unwrap();
        std::fs::write(&path_b, &bytes).unwrap();
        std::fs::set_permissions(&path_b, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(recheck_private_dmg(&handle, DMG_COPY, &private_b, &metadata).is_err());

        // Rewritten in place (same inode, same size).
        let (handle, path_c, private_c) = private_copy(&fx, &root.join("rewritten"));
        let mut bytes = std::fs::read(&path_c).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&path_c, &bytes).unwrap();
        assert!(recheck_private_dmg(&handle, DMG_COPY, &private_c, &metadata).is_err());

        // Opened up to group/other.
        let (handle, path_d, private_d) = private_copy(&fx, &root.join("opened"));
        std::fs::set_permissions(&path_d, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(recheck_private_dmg(&handle, DMG_COPY, &private_d, &metadata).is_err());

        // A second hard link aliases the object to another name.
        let (handle, path_e, private_e) = private_copy(&fx, &root.join("linked"));
        std::fs::hard_link(&path_e, root.join("linked/alias.dmg")).unwrap();
        assert!(recheck_private_dmg(&handle, DMG_COPY, &private_e, &metadata).is_err());

        // A symlink in its place is never followed.
        let (handle, path_f, private_f) = private_copy(&fx, &root.join("symlinked"));
        std::fs::remove_file(&path_f).unwrap();
        std::os::unix::fs::symlink(&path, &path_f).unwrap();
        assert!(recheck_private_dmg(&handle, DMG_COPY, &private_f, &metadata).is_err());
    }

    #[test]
    fn l2_a_hung_tool_times_out_fails_closed_and_is_reaped() {
        let temp = canonical_tempdir();
        let pid_file = temp.path().join("pid");
        let _short = super::test_support::ShortTimeout::set(Duration::from_secs(3));
        let started = Instant::now();
        let result = run_bounded_command(std::process::Command::new("/bin/sh").arg("-c").arg(
            format!("echo $$ > '{}'; exec /bin/sleep 120", pid_file.display()),
        ));
        let error = result.expect_err("a hung tool must fail the operation");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(60));
        let pid: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // Killed and waited for: no process (not even a zombie) is left.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));

        // The capturing variant obeys the same deadline.
        let captured = run_capture(std::process::Command::new("/bin/sleep").arg("120"));
        assert_eq!(
            captured.expect_err("must time out").kind(),
            io::ErrorKind::TimedOut
        );
        // A tool that fails is an error, not a success.
        assert!(run_bounded_command(&mut std::process::Command::new("/usr/bin/false")).is_err());
        assert!(run_bounded_command(&mut std::process::Command::new("/usr/bin/true")).is_ok());
    }

    #[test]
    fn l3_minimum_system_version_is_compared_as_a_version() {
        let supported = (14, 0, 0);
        for accepted in ["14", "14.0", "14.0.0"] {
            assert!(
                minimum_system_version_accepted(accepted, supported),
                "{accepted}"
            );
        }
        for rejected in [
            "", "14.", ".14", "14.0.", "14.0.0.0", "14.1", "14.0.1", "15", "15.0", "13.6", "1.4",
            "-14", "+14", " 14", "14 ", "14.x", "0x0e", "14,0",
        ] {
            assert!(
                !minimum_system_version_accepted(rejected, (99, 0, 0)),
                "{rejected:?}"
            );
        }
        // The declared minimum is right but this system could not run the app.
        assert!(!minimum_system_version_accepted("14.0", (13, 6, 1)));
        assert!(minimum_system_version_accepted("14.0", (15, 2, 0)));
        assert_eq!(parse_macos_version("14.2.1"), Some((14, 2, 1)));
        assert!(running_macos_version().unwrap().0 >= 14);
    }

    #[test]
    fn l4_bundle_executables_are_opened_through_descriptors_without_following_links() {
        let host_slice = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x86_64"
        };
        let mains = "Contents/MacOS/agent-usage-monitor";
        let helper = "Contents/Helpers/agent-usage-monitor-claude-bridge";
        let temp = canonical_tempdir();
        let fresh = |name: &str| -> (PathBuf, File) {
            let bundle = temp.path().join(name).join("Agent Usage Monitor.app");
            std::fs::create_dir_all(bundle.parent().unwrap()).unwrap();
            build_test_app(&bundle, "0.4.1", "x");
            let root = open_private_root(&bundle).unwrap();
            (bundle, root)
        };

        let (_bundle, root) = fresh("good");
        for relative in [mains, helper] {
            let mut file = open_bundle_executable(&root, relative).unwrap();
            // The slices come from the very descriptor that was pinned.
            let slices = crate::macos_discovery::macho_architectures_from(&mut file).unwrap();
            assert!(slices.contains(&host_slice), "{relative}: {slices:?}");
        }

        let (bundle, root) = fresh("file-link");
        let executable = bundle.join(mains);
        std::fs::remove_file(&executable).unwrap();
        std::os::unix::fs::symlink("/usr/bin/true", &executable).unwrap();
        assert!(open_bundle_executable(&root, mains).is_err());

        let (bundle, root) = fresh("directory-link");
        std::fs::rename(
            bundle.join("Contents/Helpers"),
            bundle.join("Contents/Real"),
        )
        .unwrap();
        std::os::unix::fs::symlink("Real", bundle.join("Contents/Helpers")).unwrap();
        assert!(open_bundle_executable(&root, helper).is_err());

        let (bundle, root) = fresh("hard-link");
        std::fs::hard_link(bundle.join(mains), bundle.join("Contents/Resources/alias")).unwrap();
        assert!(open_bundle_executable(&root, mains).is_err());

        for (name, mode) in [("not-executable", 0o644), ("group-writable", 0o775)] {
            let (bundle, root) = fresh(name);
            std::fs::set_permissions(bundle.join(mains), std::fs::Permissions::from_mode(mode))
                .unwrap();
            assert!(open_bundle_executable(&root, mains).is_err(), "{name}");
        }

        let (bundle, root) = fresh("directory");
        std::fs::remove_file(bundle.join(mains)).unwrap();
        std::fs::create_dir(bundle.join(mains)).unwrap();
        assert!(open_bundle_executable(&root, mains).is_err());
        assert!(open_bundle_executable(&root, "Contents/MacOS/missing").is_err());
        assert!(open_bundle_executable(&root, "../outside").is_err());
    }

    #[test]
    fn l5_quarantine_is_preserved_by_copies_and_never_added_or_removed() {
        let temp = canonical_tempdir();
        let source = temp.path().join("Source.app");
        build_test_app(&source, "0.4.1", "q");
        let plain_copy = temp.path().join("Plain.app");
        ditto_copy(&source, &plain_copy);
        assert_eq!(quarantine_xattr(&plain_copy).unwrap(), None);
        assert_eq!(digest(&plain_copy), digest(&source));

        let value = b"0081;00000000;test;";
        let path = CString::new(source.as_os_str().as_bytes()).unwrap();
        assert_eq!(
            unsafe {
                libc::setxattr(
                    path.as_ptr(),
                    c"com.apple.quarantine".as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                    libc::XATTR_NOFOLLOW,
                )
            },
            0
        );
        let quarantined_copy = temp.path().join("Quarantined.app");
        ditto_copy(&source, &quarantined_copy);
        assert_eq!(
            quarantine_xattr(&quarantined_copy).unwrap().as_deref(),
            Some(&value[..])
        );
        assert_eq!(digest(&quarantined_copy), digest(&source));
        // The quarantine state is part of the fingerprint the commit compares.
        assert_ne!(digest(&quarantined_copy), digest(&plain_copy));
        assert_eq!(
            quarantine_xattr(&source).unwrap().as_deref(),
            Some(&value[..]),
            "the source is never modified"
        );
    }

    #[test]
    fn l6_private_transaction_files_share_one_ownership_and_permission_rule() {
        let temp = canonical_tempdir();
        let root = temp.path().join("update");
        private_dir(&root);
        let runtime = MacUpdateRuntime::open(&root).unwrap();

        // Everything this module writes is 0600, ours, and single-linked.
        runtime.write_private_file("state.json", b"safe").unwrap();
        let metadata = std::fs::metadata(root.join("state.json")).unwrap();
        assert_eq!(metadata.mode() & 0o777, 0o600);
        assert_eq!(metadata.uid(), unsafe { libc::geteuid() });
        assert_eq!(metadata.nlink(), 1);
        drop(runtime.lock_gate(Duration::ZERO).unwrap());
        assert_eq!(
            std::fs::metadata(root.join(GATE_LOCK)).unwrap().mode() & 0o777,
            0o600
        );

        // A hard link aliasing a private file is refused on both names.
        std::fs::hard_link(root.join("state.json"), root.join("alias")).unwrap();
        assert!(runtime.read_private_file("state.json", 32).is_err());
        assert!(runtime.read_private_file("alias", 32).is_err());
        std::fs::remove_file(root.join("alias")).unwrap();
        assert!(runtime.read_private_file("state.json", 32).is_ok());

        // Group/other access is refused for files, lock files and the root.
        std::fs::set_permissions(
            root.join("state.json"),
            std::fs::Permissions::from_mode(0o640),
        )
        .unwrap();
        assert!(runtime.read_private_file("state.json", 32).is_err());
        std::fs::set_permissions(root.join(GATE_LOCK), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        assert!(runtime.lock_gate(Duration::ZERO).is_err());
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(MacUpdateRuntime::open(&root).is_err());
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(MacUpdateRuntime::open(&root).is_ok());
    }
}

/// Compiled checks of the hand-written FFI against the real Apple SDK, plus
/// the production identity path. These replace the former header-text greps.
#[cfg(test)]
mod sdk_ffi_tests {
    use super::test_support::canonical_tempdir;
    use super::*;
    use std::process::{Command, Stdio};

    const SDK_ASSERTIONS: &str = r#"
#include <stdint.h>
#include <stdio.h>
#include <unistd.h>
#include <sys/attr.h>
#include <sys/acl.h>
#include <CoreFoundation/CoreFoundation.h>
#include <Security/Security.h>

_Static_assert(kSecCSCheckAllArchitectures == RS_CHECK_ALL_ARCHITECTURES, "kSecCSCheckAllArchitectures");
_Static_assert(kSecCSCheckNestedCode == RS_CHECK_NESTED_CODE, "kSecCSCheckNestedCode");
_Static_assert(kSecCSStrictValidate == RS_STRICT_VALIDATE, "kSecCSStrictValidate");
_Static_assert(kSecCSSigningInformation == RS_SIGNING_INFORMATION, "kSecCSSigningInformation");
_Static_assert(kSecCSDefaultFlags == RS_DEFAULT_FLAGS, "kSecCSDefaultFlags");
_Static_assert(ATTR_VOL_INFO == RS_ATTR_VOL_INFO, "ATTR_VOL_INFO");
_Static_assert(ATTR_VOL_CAPABILITIES == RS_ATTR_VOL_CAPABILITIES, "ATTR_VOL_CAPABILITIES");
_Static_assert(VOL_CAP_INT_RENAME_SWAP == RS_VOL_CAP_INT_RENAME_SWAP, "VOL_CAP_INT_RENAME_SWAP");
_Static_assert(RENAME_SWAP == RS_RENAME_SWAP, "RENAME_SWAP");
_Static_assert(ACL_TYPE_EXTENDED == RS_ACL_TYPE_EXTENDED, "ACL_TYPE_EXTENDED");
_Static_assert(kCFStringEncodingUTF8 == RS_CF_UTF8, "kCFStringEncodingUTF8");
_Static_assert(ATTR_BIT_MAP_COUNT == 5, "ATTR_BIT_MAP_COUNT");
_Static_assert(sizeof(struct attrlist) == RS_ATTRLIST_SIZE, "struct attrlist size");
_Static_assert(sizeof(vol_capabilities_attr_t) == RS_VOL_CAPS_SIZE, "vol_capabilities_attr_t size");
_Static_assert(sizeof(CFOptionFlags) == 8, "CFOptionFlags is 64-bit");
_Static_assert(sizeof(CFPropertyListFormat) == 8, "CFPropertyListFormat is CFIndex-sized");
_Static_assert(sizeof(CFIndex) == 8, "CFIndex");
_Static_assert(sizeof(CFTypeID) == 8, "CFTypeID");
_Static_assert(sizeof(Boolean) == 1, "Boolean");
_Static_assert(sizeof(SecCSFlags) == 4, "SecCSFlags");
_Static_assert(sizeof(OSStatus) == 4, "OSStatus");

/* Full prototype check: the SDK declaration must be compatible with the
   spelled-out types (return and every argument), and every type is reduced to
   an ABI code (pointer / size / signedness) that is printed and compared with
   the code derived from the Rust declaration itself. */
#define IS_PTR(T) (__builtin_classify_type((T)0) == 5)
#define SGN(T) _Generic((T)0, char: 1, signed char: 1, short: 1, int: 1, long: 1, long long: 1, default: 0)
#define CODE(T) (IS_PTR(T) ? 1080 : (int)sizeof(T) * 10 + SGN(T))
#define SIG(N, R, ...) _Static_assert(__builtin_types_compatible_p(__typeof__(N), R(__VA_ARGS__)), #N " prototype")
#define F0(N, R) SIG(N, R, void); printf(#N " %d\n", CODE(R));
#define F1(N, R, A) SIG(N, R, A); printf(#N " %d %d\n", CODE(R), CODE(A));
#define F2(N, R, A, B) SIG(N, R, A, B); printf(#N " %d %d %d\n", CODE(R), CODE(A), CODE(B));
#define F3(N, R, A, B, C) SIG(N, R, A, B, C); printf(#N " %d %d %d %d\n", CODE(R), CODE(A), CODE(B), CODE(C));
#define F4(N, R, A, B, C, D) SIG(N, R, A, B, C, D); printf(#N " %d %d %d %d %d\n", CODE(R), CODE(A), CODE(B), CODE(C), CODE(D));
#define F5(N, R, A, B, C, D, E) SIG(N, R, A, B, C, D, E); printf(#N " %d %d %d %d %d %d\n", CODE(R), CODE(A), CODE(B), CODE(C), CODE(D), CODE(E));
#define V1(N, A) SIG(N, void, A); printf(#N " 10 %d\n", CODE(A));

_Static_assert(__builtin_types_compatible_p(__typeof__(kSecCodeInfoIdentifier), const CFStringRef), "kSecCodeInfoIdentifier type");
_Static_assert(__builtin_types_compatible_p(__typeof__(kSecCodeInfoTeamIdentifier), const CFStringRef), "kSecCodeInfoTeamIdentifier type");

int main(void) {
    printf("kSecCodeInfoIdentifier %d\n", CODE(__typeof__(kSecCodeInfoIdentifier)));
    printf("kSecCodeInfoTeamIdentifier %d\n", CODE(__typeof__(kSecCodeInfoTeamIdentifier)));
    F5(fgetattrlist, int, int, void *, void *, size_t, unsigned int)
    F5(renameatx_np, int, int, const char *, int, const char *, unsigned int)
    /* acl_type_t is an enum: its signedness is a compiler choice with no ABI effect. */
    SIG(acl_get_fd_np, acl_t, int, acl_type_t);
    printf("acl_get_fd_np %d %d %d\n", CODE(acl_t), CODE(int), CODE(acl_type_t) & ~1);
    F2(acl_to_text, char *, acl_t, ssize_t *)
    F1(acl_free, int, void *)
    F3(SecStaticCodeCreateWithPath, OSStatus, CFURLRef, SecCSFlags, SecStaticCodeRef *)
    F3(SecRequirementCreateWithString, OSStatus, CFStringRef, SecCSFlags, SecRequirementRef *)
    F3(SecStaticCodeCheckValidity, OSStatus, SecStaticCodeRef, SecCSFlags, SecRequirementRef)
    F2(SecCodeCopySelf, OSStatus, SecCSFlags, SecCodeRef *)
    F3(SecCodeCheckValidity, OSStatus, SecCodeRef, SecCSFlags, SecRequirementRef)
    F3(SecCodeCopySigningInformation, OSStatus, SecStaticCodeRef, SecCSFlags, CFDictionaryRef *)
    F3(SecCodeCopyDesignatedRequirement, OSStatus, SecStaticCodeRef, SecCSFlags, SecRequirementRef *)
    F3(SecRequirementCopyString, OSStatus, SecRequirementRef, SecCSFlags, CFStringRef *)
    F4(CFURLCreateFromFileSystemRepresentation, CFURLRef, CFAllocatorRef, const UInt8 *, CFIndex, Boolean)
    F3(CFStringCreateWithCString, CFStringRef, CFAllocatorRef, const char *, CFStringEncoding)
    F3(CFDataCreate, CFDataRef, CFAllocatorRef, const UInt8 *, CFIndex)
    F5(CFPropertyListCreateWithData, CFPropertyListRef, CFAllocatorRef, CFDataRef, CFOptionFlags, CFPropertyListFormat *, CFErrorRef *)
    F2(CFDictionaryGetValue, const void *, CFDictionaryRef, const void *)
    F4(CFStringGetCString, Boolean, CFStringRef, char *, CFIndex, CFStringEncoding)
    F1(CFGetTypeID, CFTypeID, CFTypeRef)
    F0(CFStringGetTypeID, CFTypeID)
    F0(CFDictionaryGetTypeID, CFTypeID)
    F2(CFEqual, Boolean, CFTypeRef, CFTypeRef)
    V1(CFRelease, CFTypeRef)
    return 0;
}
"#;

    fn define(name: &str, value: impl std::fmt::Display) -> String {
        format!("-D{name}={value}")
    }

    /// ABI code of a Rust FFI type, comparable with the C side: `1080` for any
    /// pointer, otherwise `size * 10 + (1 if signed)`; `10` for `void`.
    trait Abi {
        const CODE: u32;
    }
    macro_rules! abi {
        ($($t:ty => $code:expr),* $(,)?) => { $(impl Abi for $t { const CODE: u32 = $code; })* };
    }
    abi!(i32 => 41, u32 => 40, i64 => 81, isize => 81, u64 => 80, usize => 80, u8 => 10, () => 10);
    impl<T> Abi for *const T {
        const CODE: u32 = 1080;
    }
    impl<T> Abi for *mut T {
        const CODE: u32 = 1080;
    }

    // Each helper takes the *real* extern declaration (the fn item coerces to
    // the pointer type), so the codes come from the declaration's own types.
    fn s0<R: Abi>(name: &str, _f: unsafe extern "C" fn() -> R) -> String {
        format!("{name} {}", R::CODE)
    }
    fn s1<R: Abi, A: Abi>(name: &str, _f: unsafe extern "C" fn(A) -> R) -> String {
        format!("{name} {} {}", R::CODE, A::CODE)
    }
    fn s2<R: Abi, A: Abi, B: Abi>(name: &str, _f: unsafe extern "C" fn(A, B) -> R) -> String {
        format!("{name} {} {} {}", R::CODE, A::CODE, B::CODE)
    }
    fn s3<R: Abi, A: Abi, B: Abi, C: Abi>(
        name: &str,
        _f: unsafe extern "C" fn(A, B, C) -> R,
    ) -> String {
        format!("{name} {} {} {} {}", R::CODE, A::CODE, B::CODE, C::CODE)
    }
    fn s4<R: Abi, A: Abi, B: Abi, C: Abi, D: Abi>(
        name: &str,
        _f: unsafe extern "C" fn(A, B, C, D) -> R,
    ) -> String {
        format!(
            "{name} {} {} {} {} {}",
            R::CODE,
            A::CODE,
            B::CODE,
            C::CODE,
            D::CODE
        )
    }
    fn s5<R: Abi, A: Abi, B: Abi, C: Abi, D: Abi, E: Abi>(
        name: &str,
        _f: unsafe extern "C" fn(A, B, C, D, E) -> R,
    ) -> String {
        format!(
            "{name} {} {} {} {} {} {}",
            R::CODE,
            A::CODE,
            B::CODE,
            C::CODE,
            D::CODE,
            E::CODE
        )
    }

    /// One line per declared extern item, derived from the Rust declarations.
    fn rust_abi_lines() -> Vec<String> {
        let mut lines = vec![
            format!("kSecCodeInfoIdentifier {}", <*const c_void as Abi>::CODE),
            format!(
                "kSecCodeInfoTeamIdentifier {}",
                <*const c_void as Abi>::CODE
            ),
            s5("fgetattrlist", fgetattrlist),
            s5("renameatx_np", renameatx_np),
        ];
        // `acl_type_t` is an enum; only its size is part of the ABI.
        lines.push(
            s2("acl_get_fd_np", acl_get_fd_np)
                .rsplit_once(' ')
                .map(|(head, last)| format!("{head} {}", last.parse::<u32>().unwrap() & !1))
                .unwrap(),
        );
        lines.extend([
            s2("acl_to_text", acl_to_text),
            s1("acl_free", acl_free),
            s3("SecStaticCodeCreateWithPath", SecStaticCodeCreateWithPath),
            s3(
                "SecRequirementCreateWithString",
                SecRequirementCreateWithString,
            ),
            s3("SecStaticCodeCheckValidity", SecStaticCodeCheckValidity),
            s2("SecCodeCopySelf", SecCodeCopySelf),
            s3("SecCodeCheckValidity", SecCodeCheckValidity),
            s3(
                "SecCodeCopySigningInformation",
                SecCodeCopySigningInformation,
            ),
            s3(
                "SecCodeCopyDesignatedRequirement",
                SecCodeCopyDesignatedRequirement,
            ),
            s3("SecRequirementCopyString", SecRequirementCopyString),
            s4(
                "CFURLCreateFromFileSystemRepresentation",
                CFURLCreateFromFileSystemRepresentation,
            ),
            s3("CFStringCreateWithCString", CFStringCreateWithCString),
            s3("CFDataCreate", CFDataCreate),
            s5("CFPropertyListCreateWithData", CFPropertyListCreateWithData),
            s2("CFDictionaryGetValue", CFDictionaryGetValue),
            s4("CFStringGetCString", CFStringGetCString),
            s1("CFGetTypeID", CFGetTypeID),
            s0("CFStringGetTypeID", CFStringGetTypeID),
            s0("CFDictionaryGetTypeID", CFDictionaryGetTypeID),
            s2("CFEqual", CFEqual),
            s1("CFRelease", CFRelease),
        ]);
        lines
    }

    /// Compiles C `_Static_assert`s against the installed SDK headers with the
    /// very constants and struct sizes the Rust FFI uses, checks every FFI
    /// prototype's complete argument and return types against the SDK, and
    /// compares the ABI code of every argument with the Rust declaration.
    #[test]
    fn native_sdk_matches_ffi_constants_and_prototypes() {
        let temp = canonical_tempdir();
        let executable = temp.path().join("sdk-abi-check");
        let mut child = Command::new("/usr/bin/xcrun")
            .args(["clang", "-x", "c", "-Werror=implicit-function-declaration"])
            .args(["-framework", "Security", "-framework", "CoreFoundation"])
            .arg(define(
                "RS_CHECK_ALL_ARCHITECTURES",
                SEC_CS_CHECK_ALL_ARCHITECTURES,
            ))
            .arg(define("RS_CHECK_NESTED_CODE", SEC_CS_CHECK_NESTED_CODE))
            .arg(define("RS_STRICT_VALIDATE", SEC_CS_STRICT_VALIDATE))
            .arg(define("RS_SIGNING_INFORMATION", SEC_CS_SIGNING_INFORMATION))
            .arg(define("RS_DEFAULT_FLAGS", SEC_CS_DEFAULT_FLAGS))
            .arg(define("RS_ATTR_VOL_INFO", format!("{ATTR_VOL_INFO}u")))
            .arg(define(
                "RS_ATTR_VOL_CAPABILITIES",
                format!("{ATTR_VOL_CAPABILITIES}u"),
            ))
            .arg(define(
                "RS_VOL_CAP_INT_RENAME_SWAP",
                format!("{VOL_CAP_INT_RENAME_SWAP}u"),
            ))
            .arg(define("RS_RENAME_SWAP", RENAME_SWAP))
            .arg(define("RS_ACL_TYPE_EXTENDED", ACL_TYPE_EXTENDED))
            .arg(define("RS_CF_UTF8", K_CF_STRING_ENCODING_UTF8))
            .arg(define("RS_ATTRLIST_SIZE", std::mem::size_of::<AttrList>()))
            .arg(define("RS_VOL_CAPS_SIZE", VOL_CAPABILITIES_ATTR_SIZE))
            .arg("-o")
            .arg(&executable)
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("xcrun clang must exist on a macOS runner");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(SDK_ASSERTIONS.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "SDK assertion failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let run = Command::new(&executable).output().unwrap();
        assert!(run.status.success());
        let c_lines: Vec<String> = String::from_utf8(run.stdout)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        let rust_lines = rust_abi_lines();
        assert_eq!(
            c_lines, rust_lines,
            "Rust FFI declarations differ from the SDK prototypes (pointer/size/sign per argument)"
        );
    }

    struct Allow;

    impl Authorizer for Allow {
        fn recheck(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    fn developer_id_identity() -> MacInstallIdentity {
        MacInstallIdentity::new(
            "123e4567-e89b-42d3-a456-426614174000".into(),
            "com.valenticus.agent-usage-monitor".into(),
            "/Applications/Agent Usage Monitor.app".into(),
            "anchor apple generic and identifier \"com.valenticus.agent-usage-monitor\" and certificate leaf[subject.OU] = \"TESTTEAM42\" and certificate leaf[subject.CN] = Developer ID Application: Test".into(),
            "TESTTEAM42".into(),
        )
        .expect("valid test identity")
    }

    /// The test harness itself is not the AUM bundle identity.
    #[test]
    fn self_identity_rejects_non_aum_process() {
        let mut code = std::ptr::null_mut();
        assert_eq!(
            unsafe { SecCodeCopySelf(SEC_CS_DEFAULT_FLAGS, &mut code) },
            0
        );
        let code = CfOwned(code);
        // FFI chain reaches the end; this test executable does not carry the
        // AUM bundle identifier and cannot grant installation consent.
        let facts = signing_facts(&code);
        if let Ok((identifier, team, _requirement, _cdhash)) = &facts {
            assert!(!(identifier == "com.valenticus.agent-usage-monitor" && team.is_some()));
        }
        assert!(MacOps::trusted_self_identity().is_err());
    }

    #[test]
    fn real_security_framework_running_and_static_cdhash_agree_for_host_slice() {
        // Cargo's test harness is unsigned. Compile and ad-hoc sign a small
        // dedicated executable so this real framework path has valid signed
        // code without changing production signing policy or the harness.
        let temp = tempfile::tempdir().unwrap();
        let fixture = temp.path().join("ad-hoc-security-probe");
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ad_hoc_security_probe.c");
        let compile = Command::new("/usr/bin/clang")
            .arg(&source)
            .arg("-framework")
            .arg("Security")
            .arg("-framework")
            .arg("CoreFoundation")
            .arg("-o")
            .arg(&fixture)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "clang failed: {}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let sign = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(&fixture)
            .output()
            .unwrap();
        assert!(
            sign.status.success(),
            "codesign failed: {}",
            String::from_utf8_lossy(&sign.stderr)
        );
        let running = Command::new(&fixture).output().unwrap();
        assert!(
            running.status.success(),
            "Security.framework fixture failed: {}",
            String::from_utf8_lossy(&running.stderr)
        );
        let output_hash = String::from_utf8(running.stdout).unwrap();
        let output_hash = output_hash.trim();
        assert_eq!(output_hash.len(), 40);
        let mut running_cdhash = Vec::with_capacity(20);
        for pair in output_hash.as_bytes().chunks_exact(2) {
            running_cdhash
                .push(u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap());
        }
        let static_code = static_code_for_path(&fixture).unwrap();
        let static_cdhash = signing_facts(&static_code).unwrap().3;
        assert_eq!(static_cdhash, running_cdhash);
    }

    /// Consent cannot be used by a process with a different bundle identity.
    #[test]
    fn boundary_authorizer_rejects_non_aum_process() {
        let identity = developer_id_identity();
        let consent_identity = identity.clone();
        let mut authorizer = MacBoundaryAuthorizer::new(
            Box::new(move || {
                Ok(MacUpdateManagementConsent::record(
                    consent_identity.clone(),
                    true,
                ))
            }),
            Box::new(Allow),
            identity,
        );
        assert!(authorizer.recheck().is_err());
    }

    #[test]
    fn failed_commands_report_operation_status_and_stderr() {
        let error = run_bounded_command_real(
            std::process::Command::new("/bin/sh").args(["-c", "echo boom-detail >&2; exit 3"]),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("sh"), "{error}");
        assert!(error.contains("exit status: 3"), "{error}");
        assert!(error.contains("boom-detail"), "{error}");
        let error = run_bounded_command_real(
            std::process::Command::new("/usr/bin/hdiutil").args(["detach", "/nonexistent-aum"]),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("hdiutil detach"), "{error}");
        let captured = run_capture(std::process::Command::new("/bin/sh").args(["-c", "exit 4"]))
            .unwrap_err()
            .to_string();
        assert!(
            captured.contains("sh") && captured.contains("exit status: 4"),
            "{captured}"
        );
    }
}

/// The single-gate ownership contract: `update.lock` is the only ownership
/// gate, a helper session holds it for its whole life, and every internal
/// Engine operation borrows that one typed ownership instead of locking again.
/// Real flock(2) locks, real threads and real separate processes (perl) are
/// used; only the channel operations are counted fakes.
#[cfg(test)]
mod gate_ownership_tests {
    use super::test_support::{CanonicalTemp, canonical_tempdir};
    use super::*;
    use crate::shared_update_engine::{
        Engine, Host, Outcome, Relauncher, Session, acquire_gate, report_health_in,
    };
    use agent_usage_monitor_core::update::{FailureKind, Journal, JournalPhase, TxId};
    use std::cell::Cell;
    use std::io::BufRead;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};

    const OLD: &str = "0.4.1";
    const NEW: &str = "0.4.2";
    const TX_ID: &str = "123e4567e89b42d3a456426614174001";
    /// In the past: `report_health_in` stamps the journal with the real clock.
    const NOW: i64 = 1_700_000_000;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Start {
        WaitingForExit,
        RollingBack,
        Installed,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Install {
        Succeed,
        Fail,
        Panic,
    }

    #[derive(Default)]
    struct Counters {
        installs: AtomicUsize,
        restores: AtomicUsize,
        inside: AtomicUsize,
        max_inside: AtomicUsize,
    }

    struct FakeOps {
        counters: Arc<Counters>,
        new_installed: Arc<AtomicBool>,
        on_install: Option<Box<dyn Fn()>>,
        install: Install,
        restore_hold: Duration,
    }

    impl FakeOps {
        fn new(counters: &Arc<Counters>) -> Self {
            FakeOps {
                counters: counters.clone(),
                new_installed: Arc::new(AtomicBool::new(false)),
                on_install: None,
                install: Install::Succeed,
                restore_hold: Duration::ZERO,
            }
        }
    }

    impl ChannelOps for FakeOps {
        fn app_present(&self) -> bool {
            true
        }
        fn installed_version(&self) -> Result<Option<String>, TxError> {
            let version = if self.new_installed.load(Ordering::SeqCst) {
                NEW
            } else {
                OLD
            };
            Ok(Some(version.into()))
        }
        fn create_backup(&mut self, _: &Journal, _: &mut Faults) -> Result<(), TxError> {
            Ok(())
        }
        fn remove_backup(&self, _: &Journal) {}
        fn backup_loadable(&self, _: &Journal) -> Result<bool, TxError> {
            Ok(true)
        }
        fn restore_backup(&mut self, _: &Journal, _: &mut Faults) -> Result<(), TxError> {
            let inside = self.counters.inside.fetch_add(1, Ordering::SeqCst) + 1;
            self.counters.max_inside.fetch_max(inside, Ordering::SeqCst);
            std::thread::sleep(self.restore_hold);
            self.counters.restores.fetch_add(1, Ordering::SeqCst);
            self.new_installed.store(false, Ordering::SeqCst);
            self.counters.inside.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        }
        fn matches_backup(&self, _: &Journal) -> Result<bool, TxError> {
            Ok(true)
        }
        fn installed_matches_old(&self, _: &Journal) -> Fact {
            Fact::Yes
        }
        fn run_install(&mut self, _: &SetupRequest, _: &mut Faults) -> Result<i32, TxError> {
            self.counters.installs.fetch_add(1, Ordering::SeqCst);
            if let Some(hook) = &self.on_install {
                hook();
            }
            match self.install {
                Install::Succeed => {
                    self.new_installed.store(true, Ordering::SeqCst);
                    Ok(0)
                }
                Install::Fail => Err(TxError::Broken),
                Install::Panic => panic!("injected panic inside an owned operation"),
            }
        }
    }

    struct AllowAll;

    impl Authorizer for AllowAll {
        fn recheck(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    struct TestHost(Cell<i64>);

    impl Host for TestHost {
        fn now_unix(&self) -> i64 {
            self.0.get()
        }
        fn aum_running(&self) -> bool {
            false
        }
        fn sleep(&self, _: Duration) {}
        fn staged_intact(&self) -> Fact {
            Fact::Yes
        }
        fn exit_wait(&self) -> Duration {
            Duration::ZERO
        }
    }

    /// The new application: reports health through the real runtime from
    /// inside the helper session (the nested-operation case).
    struct NewApp<'a>(&'a MacUpdateRuntime);

    impl Relauncher for NewApp<'_> {
        fn launch(&mut self) -> Result<(), String> {
            let _ = report_health_in(self.0, NEW);
            Ok(())
        }
        fn alive(&mut self) -> bool {
            true
        }
        fn stop(&mut self) {}
    }

    struct Lab {
        _temp: CanonicalTemp,
        update: PathBuf,
    }

    impl Lab {
        fn new(start: Start) -> Self {
            let temp = canonical_tempdir();
            let update = temp.path().join("update");
            let (runtime, _staging) = MacUpdateRuntime::create_update_tree(&update).unwrap();
            let channel = if cfg!(target_arch = "aarch64") {
                Channel::MacDmgArm64
            } else {
                Channel::MacDmgIntel
            };
            let tx = TxId::new(TX_ID).unwrap();
            let mut journal = Journal::new(channel, OLD, NEW, tx, NOW).unwrap();
            journal.record_staged().unwrap();
            journal.advance(JournalPhase::Verified, NOW).unwrap();
            journal.record_backup(true).unwrap();
            journal.advance(JournalPhase::Prepared, NOW + 1).unwrap();
            journal
                .advance(JournalPhase::WaitingForExit, NOW + 2)
                .unwrap();
            if start != Start::WaitingForExit {
                journal.advance(JournalPhase::Installing, NOW + 3).unwrap();
                if start == Start::RollingBack {
                    journal.fail(FailureKind::Install, NOW + 3).unwrap();
                } else {
                    journal.advance(JournalPhase::Installed, NOW + 4).unwrap();
                }
            }
            runtime.write_journal(&journal).unwrap();
            drop(runtime.lock_gate(Duration::ZERO).unwrap()); // creates the lock file
            Lab {
                _temp: temp,
                update,
            }
        }

        fn runtime(&self) -> MacUpdateRuntime {
            MacUpdateRuntime::open(&self.update).unwrap()
        }

        fn lock_path(&self) -> PathBuf {
            self.update.join(GATE_LOCK)
        }

        fn journal_bytes(&self) -> Vec<u8> {
            std::fs::read(self.update.join(JOURNAL)).unwrap()
        }

        fn phase(&self) -> JournalPhase {
            self.runtime().read_journal().unwrap().unwrap().phase
        }

        fn gate_is_free(&self) -> bool {
            self.runtime().lock_gate(Duration::ZERO).is_ok()
        }
    }

    fn run<R>(
        runtime: &MacUpdateRuntime,
        ops: FakeOps,
        action: impl FnOnce(&mut Engine<'_>) -> R,
    ) -> R {
        let host = TestHost(Cell::new(NOW + 3));
        let mut launcher = NewApp(runtime);
        let mut auth = AllowAll;
        let mut faults = Faults::none();
        let mut engine = Engine {
            area: runtime,
            ops: Box::new(ops),
            auth: &mut auth,
            host: &host,
            launcher: &mut launcher,
            faults: &mut faults,
        };
        action(&mut engine)
    }

    /// A different process asks flock(2) for the gate without waiting.
    fn busy_in_another_process(lock: &Path) -> bool {
        let status = Command::new("/usr/bin/perl")
            .args([
                "-MFcntl=:flock",
                "-e",
                "open(my $f,'+<',$ARGV[0]) or exit 2; exit(flock($f,LOCK_EX|LOCK_NB)?0:1)",
            ])
            .arg(lock)
            .status()
            .unwrap();
        match status.code() {
            Some(1) => true,
            Some(0) => false,
            other => panic!("unexpected probe result {other:?}"),
        }
    }

    /// A separate process that takes the gate and keeps it until killed.
    fn spawn_gate_holder(lock: &Path) -> Child {
        let mut child = Command::new("/usr/bin/perl")
            .args([
                "-MFcntl=:flock",
                "-e",
                "open(my $f,'+<',$ARGV[0]) or exit 2; flock($f,LOCK_EX) or exit 3; $|=1; print qq(held\\n); sleep 600",
            ])
            .arg(lock)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "held");
        child
    }

    #[test]
    fn nested_operations_use_one_ownership_and_never_self_deadlock() {
        let lab = Lab::new(Start::WaitingForExit);
        let runtime = lab.runtime();
        let counters = Arc::new(Counters::default());
        let mut ops = FakeOps::new(&counters);
        let update = lab.update.clone();
        let lock_path = lab.lock_path();
        let probed = Arc::new(AtomicBool::new(false));
        let probed_in_hook = probed.clone();
        // Runs inside the helper's owned critical section.
        ops.on_install = Some(Box::new(move || {
            // The outer guard is active against another handle of this thread
            // (a distinct open file description), against a third-party thread
            // and against an independent process.
            let other = MacUpdateRuntime::open(&update).unwrap();
            assert!(matches!(
                other.lock_gate(Duration::ZERO),
                Err(RuntimeError::Busy)
            ));
            assert!(matches!(other.try_helper_lock(), Ok(None)));
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        let theirs = MacUpdateRuntime::open(&update).unwrap();
                        assert!(matches!(
                            theirs.lock_gate(Duration::ZERO),
                            Err(RuntimeError::Busy)
                        ));
                        assert!(theirs.helper_alive().unwrap());
                    })
                    .join()
                    .unwrap();
            });
            assert!(busy_in_another_process(&lock_path));
            probed_in_hook.store(true, Ordering::SeqCst);
        }));
        let started = Instant::now();
        let outcome = run(&runtime, ops, |engine| engine.run_helper()).unwrap();
        // Every nested journal read/write and the new application's health
        // report ran under the one held gate: nothing waited for a timeout.
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert!(probed.load(Ordering::SeqCst));
        assert_eq!(outcome, Outcome::Healthy);
        assert_eq!(lab.phase(), JournalPhase::Healthy);
        assert_eq!(counters.installs.load(Ordering::SeqCst), 1);
        // Released when the session ended: this process and another one get it.
        assert!(lab.gate_is_free());
        assert!(!busy_in_another_process(&lab.lock_path()));
        assert!(!lab.update.join("helper.lock").exists());
    }

    #[test]
    fn ownership_is_bound_to_the_runtime_that_issued_it() {
        let first = Lab::new(Start::WaitingForExit);
        let second = Lab::new(Start::WaitingForExit);
        let (a, b) = (first.runtime(), second.runtime());
        let gate = acquire_gate(&a, Duration::ZERO).unwrap();
        assert!(gate.belongs_to(&a));
        assert!(!gate.belongs_to(&b));
        assert_eq!(a.helper_alive_under(&gate), Ok(false));
        assert_eq!(
            b.helper_alive_under(&gate),
            Err(RuntimeError::Io(io::ErrorKind::PermissionDenied))
        );
        // Holding the gate is exclusive for everybody else, and ending it
        // (drop) is what frees it.
        assert!(!first.gate_is_free());
        drop(gate);
        assert!(first.gate_is_free());
    }

    #[test]
    fn duplicate_helper_is_refused_without_any_mutation() {
        let lab = Lab::new(Start::WaitingForExit);
        let runtime = lab.runtime();
        let first = Session::helper(&runtime).unwrap().expect("first helper");
        let before = lab.journal_bytes();
        let counters = Arc::new(Counters::default());
        let second_runtime = lab.runtime();
        let started = Instant::now();
        let result = run(&second_runtime, FakeOps::new(&counters), |engine| {
            engine.run_helper()
        });
        assert!(matches!(result, Err(TxError::HelperBusy)), "{result:?}");
        // Refused only after the bounded wait, not instantly.
        assert!(started.elapsed() >= Duration::from_millis(2500));
        assert_eq!(lab.journal_bytes(), before);
        assert_eq!(counters.installs.load(Ordering::SeqCst), 0);
        assert!(second_runtime.helper_alive().unwrap());
        assert!(busy_in_another_process(&lab.lock_path()));
        drop(first);
        assert!(!second_runtime.helper_alive().unwrap());
    }

    #[test]
    fn concurrent_recoveries_serialize_and_restore_once() {
        let lab = Lab::new(Start::RollingBack);
        let counters = Arc::new(Counters::default());
        let barrier = Barrier::new(2);
        let outcomes: Vec<Outcome> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..2)
                .map(|_| {
                    scope.spawn(|| {
                        let runtime = lab.runtime();
                        let mut ops = FakeOps::new(&counters);
                        ops.restore_hold = Duration::from_millis(300);
                        barrier.wait();
                        run(&runtime, ops, |engine| engine.recover_on_start(false)).unwrap()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        // One recovery owned the transaction and restored; the other waited for
        // the gate, then found the terminal state and did nothing.
        assert_eq!(counters.max_inside.load(Ordering::SeqCst), 1);
        assert_eq!(counters.restores.load(Ordering::SeqCst), 1);
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| **outcome == Outcome::RolledBack)
                .count(),
            1,
            "{outcomes:?}"
        );
        assert!(outcomes.contains(&Outcome::Nothing), "{outcomes:?}");
        assert_eq!(lab.phase(), JournalPhase::RolledBack);
        assert!(lab.gate_is_free());
    }

    #[test]
    fn lock_timeout_by_an_independent_process_mutates_nothing() {
        let lab = Lab::new(Start::RollingBack);
        let mut holder = spawn_gate_holder(&lab.lock_path());
        let before = lab.journal_bytes();
        let counters = Arc::new(Counters::default());
        let runtime = lab.runtime();
        let started = Instant::now();
        let hand_over = run(&runtime, FakeOps::new(&counters), |e| e.hand_over());
        assert!(
            matches!(hand_over, Err(TxError::Lock(RuntimeError::Busy))),
            "{hand_over:?}"
        );
        assert!(started.elapsed() >= Duration::from_secs(2));
        let recover = run(&runtime, FakeOps::new(&counters), |e| {
            e.recover_on_start(false)
        });
        assert!(
            matches!(recover, Err(TxError::Lock(RuntimeError::Busy))),
            "{recover:?}"
        );
        let helper = run(&runtime, FakeOps::new(&counters), |e| e.run_helper());
        assert!(matches!(helper, Err(TxError::HelperBusy)), "{helper:?}");
        assert_eq!(lab.journal_bytes(), before);
        assert_eq!(counters.restores.load(Ordering::SeqCst), 0);
        assert_eq!(counters.installs.load(Ordering::SeqCst), 0);
        assert!(
            !runtime
                .read_private_file("recovery-123e4567e89b42d3a456426614174001.json", 1024)
                .unwrap()
                .is_some()
        );
        holder.kill().unwrap();
        holder.wait().unwrap();
    }

    #[test]
    fn crashed_helper_releases_the_gate_and_a_new_helper_takes_over() {
        let lab = Lab::new(Start::WaitingForExit);
        let mut crashed = spawn_gate_holder(&lab.lock_path());
        let runtime = lab.runtime();
        assert!(Session::helper(&runtime).unwrap().is_none());
        assert!(runtime.helper_alive().unwrap());
        // SIGKILL: no destructor, no cleanup; only the kernel releases the lock.
        crashed.kill().unwrap();
        crashed.wait().unwrap();
        assert!(!runtime.helper_alive().unwrap());
        let counters = Arc::new(Counters::default());
        let outcome = run(&runtime, FakeOps::new(&counters), |e| e.run_helper()).unwrap();
        assert_eq!(outcome, Outcome::Healthy);
        assert_eq!(lab.phase(), JournalPhase::Healthy);
        assert!(lab.gate_is_free());
    }

    #[test]
    fn gate_is_released_after_an_error_and_after_a_panic() {
        // Error inside the owned critical section.
        let lab = Lab::new(Start::WaitingForExit);
        let runtime = lab.runtime();
        let counters = Arc::new(Counters::default());
        let mut ops = FakeOps::new(&counters);
        ops.install = Install::Fail;
        let result = run(&runtime, ops, |e| e.run_helper());
        assert!(matches!(result, Err(TxError::Broken)), "{result:?}");
        assert!(lab.gate_is_free());
        assert!(!busy_in_another_process(&lab.lock_path()));

        // Panic inside the owned critical section: unwinding drops the guard.
        let lab = Lab::new(Start::WaitingForExit);
        let runtime = lab.runtime();
        let mut ops = FakeOps::new(&counters);
        ops.install = Install::Panic;
        let unwound = catch_unwind(AssertUnwindSafe(|| {
            let _ = run(&runtime, ops, |e| e.run_helper());
        }));
        assert!(unwound.is_err());
        assert!(lab.gate_is_free());
        assert!(!busy_in_another_process(&lab.lock_path()));
        // The write made before the panic is intact; nothing after it ran.
        assert_eq!(lab.phase(), JournalPhase::Installing);
    }

    /// A separate process that holds the gate for `hold` seconds, then exits.
    fn spawn_short_gate_holder(lock: &Path, hold: &str) -> Child {
        let mut child = Command::new("/usr/bin/perl")
            .args([
                "-MFcntl=:flock",
                "-e",
                "open(my $f,'+<',$ARGV[0]) or exit 2; flock($f,LOCK_EX) or exit 3; $|=1; print qq(held\\n); select(undef,undef,undef,$ARGV[1]);",
            ])
            .arg(lock)
            .arg(hold)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "held");
        child
    }

    #[test]
    fn helper_waits_for_a_short_lived_owner_and_then_owns_the_gate() {
        let lab = Lab::new(Start::WaitingForExit);
        let mut brief = spawn_short_gate_holder(&lab.lock_path(), "0.2");
        let runtime = lab.runtime();
        let started = Instant::now();
        let session = Session::helper(&runtime)
            .unwrap()
            .expect("the helper waits for the brief owner instead of being refused");
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(100), "{waited:?}");
        assert!(waited < Duration::from_secs(2), "{waited:?}");
        // It now owns the real OS lock: nobody else (another process, another
        // handle) can take it.
        assert!(busy_in_another_process(&lab.lock_path()));
        assert!(matches!(
            lab.runtime().lock_gate(Duration::ZERO),
            Err(RuntimeError::Busy)
        ));
        drop(session);
        assert!(lab.gate_is_free());
        brief.wait().unwrap();

        // The same through the Engine: the whole run completes.
        let lab = Lab::new(Start::WaitingForExit);
        let mut brief = spawn_short_gate_holder(&lab.lock_path(), "0.2");
        let runtime = lab.runtime();
        let counters = Arc::new(Counters::default());
        let outcome = run(&runtime, FakeOps::new(&counters), |e| e.run_helper()).unwrap();
        assert_eq!(outcome, Outcome::Healthy);
        assert_eq!(counters.installs.load(Ordering::SeqCst), 1);
        brief.wait().unwrap();
    }

    #[test]
    fn helper_is_refused_only_after_the_wait_and_changes_nothing() {
        let lab = Lab::new(Start::WaitingForExit);
        let mut long = spawn_gate_holder(&lab.lock_path());
        let before = lab.journal_bytes();
        let runtime = lab.runtime();
        let counters = Arc::new(Counters::default());
        let started = Instant::now();
        let result = run(&runtime, FakeOps::new(&counters), |e| e.run_helper());
        let waited = started.elapsed();
        assert!(matches!(result, Err(TxError::HelperBusy)), "{result:?}");
        assert!(waited >= Duration::from_millis(2500), "{waited:?}");
        assert!(waited < Duration::from_secs(6), "{waited:?}");
        assert_eq!(lab.journal_bytes(), before);
        assert_eq!(lab.phase(), JournalPhase::WaitingForExit);
        assert_eq!(counters.installs.load(Ordering::SeqCst), 0);
        assert_eq!(counters.restores.load(Ordering::SeqCst), 0);
        assert!(
            runtime
                .read_private_file("recovery-123e4567e89b42d3a456426614174001.json", 1024)
                .unwrap()
                .is_none()
        );
        // The long owner is untouched and still owns the gate.
        assert!(busy_in_another_process(&lab.lock_path()));
        long.kill().unwrap();
        long.wait().unwrap();
        assert!(lab.gate_is_free());
    }

    #[test]
    fn health_evidence_must_match_the_recorded_launch_instance_and_bundle() {
        let lab = Lab::new(Start::Installed);
        let journal = lab.runtime().read_journal().unwrap().unwrap();
        let launch = crate::shared_update_engine::HealthProcessEvidence {
            pid: 1234,
            start_sec: 1,
            start_usec: 2,
            executable: PathBuf::from(
                "/Applications/Agent Usage Monitor.app/Contents/MacOS/agent-usage-monitor",
            ),
            bundle_id: "com.valenticus.agent-usage-monitor".into(),
            team_id: "TESTTEAM42".into(),
            designated_requirement: "test designated requirement".into(),
        };
        assert!(health_process_matches_launch(&journal, &launch, &launch));

        let mut substituted = launch.clone();
        substituted.pid += 1;
        assert!(!health_process_matches_launch(
            &journal,
            &launch,
            &substituted
        ));
        let mut substituted = launch.clone();
        substituted.executable.push("other");
        assert!(!health_process_matches_launch(
            &journal,
            &launch,
            &substituted
        ));
        let mut substituted = launch.clone();
        substituted.bundle_id = "com.example.other".into();
        assert!(!health_process_matches_launch(
            &journal,
            &launch,
            &substituted
        ));
        let mut substituted = launch.clone();
        substituted.team_id = "OTHER".into();
        assert!(!health_process_matches_launch(
            &journal,
            &launch,
            &substituted
        ));
    }

    #[test]
    fn assisted_cancel_and_expiry_preserve_verified_journal_and_staged_files() {
        for failure in [Failure::Cancelled, Failure::Timeout] {
            let temp = canonical_tempdir();
            let update = temp.path().join("update");
            #[cfg(target_arch = "x86_64")]
            let channel = Channel::MacDmgIntel;
            #[cfg(target_arch = "aarch64")]
            let channel = Channel::MacDmgArm64;
            let staging = MacDmgStaging::create(&update, channel).unwrap();
            let tx = TxId::new("123e4567e89b42d3a456426614174000").unwrap();
            let mut journal = Journal::new(channel, "0.4.1", "0.5.0", tx, 1_800_000_000).unwrap();
            journal.record_staged().unwrap();
            journal
                .advance(JournalPhase::Verified, 1_800_000_001)
                .unwrap();
            staging.runtime.write_journal(&journal).unwrap();
            *staging.current.lock().unwrap() = Some(journal.clone());

            let name = expected_staged_name(channel, &journal.to_version, &journal.tx_id).unwrap();
            let payload = b"verified package retained for assisted resume";
            for suffix in ["", ".manifest", ".manifest.sig", ".status", ".status.sig"] {
                write_file_at(
                    &staging.staging,
                    &format!("{}{}", name.as_str(), suffix),
                    payload,
                )
                .unwrap();
            }

            staging.failed(failure);

            assert_eq!(staging.runtime.read_journal().unwrap(), Some(journal));
            for suffix in ["", ".manifest", ".manifest.sig", ".status", ".status.sig"] {
                assert_eq!(
                    read_file_at(
                        &staging.staging,
                        &format!("{}{}", name.as_str(), suffix),
                        4096
                    )
                    .unwrap()
                    .as_deref(),
                    Some(payload.as_slice()),
                    "cancel/expiry must leave staged evidence byte-for-byte unchanged"
                );
            }
        }
    }

    #[test]
    fn assisted_resume_reauthorizes_the_retained_package_before_any_transition() {
        let temp = canonical_tempdir();
        let update = temp.path().join("update");
        #[cfg(target_arch = "x86_64")]
        let channel = Channel::MacDmgIntel;
        #[cfg(target_arch = "aarch64")]
        let channel = Channel::MacDmgArm64;
        let staging = MacDmgStaging::create(&update, channel).unwrap();
        let tx = TxId::new("123e4567e89b42d3a456426614174001").unwrap();
        let mut journal = Journal::new(channel, "0.4.1", "0.5.0", tx, 1_800_000_000).unwrap();
        journal.record_staged().unwrap();
        journal
            .advance(JournalPhase::Verified, 1_800_000_001)
            .unwrap();
        staging.runtime.write_journal(&journal).unwrap();
        let staged_name =
            expected_staged_name(channel, &journal.to_version, &journal.tx_id).unwrap();
        for suffix in ["", ".manifest", ".manifest.sig", ".status", ".status.sig"] {
            write_file_at(
                &staging.staging,
                &format!("{}{}", staged_name.as_str(), suffix),
                b"replaced or stale signed package evidence",
            )
            .unwrap();
        }
        let arch = if channel == Channel::MacDmgArm64 {
            Arch::Arm64
        } else {
            Arch::X86_64
        };
        let expected = VerifiedDmgMetadata {
            channel,
            tx_id: journal.tx_id.clone(),
            version: journal.to_version.clone(),
            staged_name,
            release_name: TxName::new(&agent_usage_monitor_core::update::expected_macos_dmg_name(
                &journal.to_version,
                arch,
            ))
            .unwrap(),
            size: 32,
            sha256: [7; 32],
        };
        let before =
            std::fs::read(staging.staging_dir.join(expected.staged_name.as_str())).unwrap();
        let mut authorizer = MacStagedPackageAuthorizer {
            update_dir: update,
            tx_id: journal.tx_id.clone(),
            expected,
        };

        assert!(authorizer.recheck().is_err());
        assert_eq!(staging.runtime.read_journal().unwrap(), Some(journal));
        assert_eq!(
            std::fs::read(
                staging
                    .staging_dir
                    .join(authorizer.expected.staged_name.as_str())
            )
            .unwrap(),
            before
        );
    }

    #[test]
    fn startup_recovery_gate_matches_the_f8_phase_matrix() {
        assert_eq!(
            startup_recovery_action(None, "0.5.0"),
            StartupRecoveryAction::Proceed
        );
        let channel = if cfg!(target_arch = "aarch64") {
            Channel::MacDmgArm64
        } else {
            Channel::MacDmgIntel
        };
        let mut journal = Journal::new(
            channel,
            "0.4.1",
            "0.5.0",
            TxId::new("123e4567e89b42d3a456426614174002").unwrap(),
            1_800_000_000,
        )
        .unwrap();
        for (phase, expected) in [
            (JournalPhase::Downloading, StartupRecoveryAction::KeepStaged),
            (JournalPhase::Verified, StartupRecoveryAction::KeepStaged),
            (JournalPhase::Prepared, StartupRecoveryAction::Handoff),
            (JournalPhase::WaitingForExit, StartupRecoveryAction::Handoff),
            (JournalPhase::Installing, StartupRecoveryAction::Handoff),
            (JournalPhase::Installed, StartupRecoveryAction::ReportHealth),
            (JournalPhase::RollingBack, StartupRecoveryAction::Handoff),
            (
                JournalPhase::Healthy,
                StartupRecoveryAction::CleanupTerminal,
            ),
            (
                JournalPhase::RolledBack,
                StartupRecoveryAction::CleanupTerminal,
            ),
            (JournalPhase::Failed, StartupRecoveryAction::CleanupTerminal),
        ] {
            journal.phase = phase;
            assert_eq!(
                startup_recovery_action(Some(&journal), "0.5.0"),
                expected,
                "{phase:?}"
            );
        }
        journal.phase = JournalPhase::Installed;
        assert_eq!(
            startup_recovery_action(Some(&journal), "0.5.0"),
            StartupRecoveryAction::ReportHealth
        );
        assert_eq!(
            startup_recovery_action(Some(&journal), "0.4.1"),
            StartupRecoveryAction::Handoff
        );
    }

    #[test]
    fn health_report_finalizes_only_without_a_live_helper() {
        // No helper: the application that is verifiably up ends the update.
        let lab = Lab::new(Start::Installed);
        let runtime = lab.runtime();
        assert_eq!(
            crate::shared_update_engine::report_health_result_in(&runtime, NEW).unwrap(),
            crate::shared_update_engine::HealthReportResult::Finalized
        );
        assert_eq!(lab.phase(), JournalPhase::Healthy);

        // A live helper owns the gate: the report is recorded for it, the
        // journal is left to its owner, and the reporter does not wait.
        let lab = Lab::new(Start::Installed);
        let runtime = lab.runtime();
        let helper = Session::helper(&runtime).unwrap().expect("helper");
        let started = Instant::now();
        assert_eq!(
            crate::shared_update_engine::report_health_result_in(&lab.runtime(), NEW).unwrap(),
            crate::shared_update_engine::HealthReportResult::Recorded
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(lab.phase(), JournalPhase::Installed);
        assert!(
            lab.runtime()
                .read_private_file("health-123e4567e89b42d3a456426614174001.json", 4096)
                .unwrap()
                .is_some()
        );
        drop(helper);
        for name in [
            "handoff-app-123e4567e89b42d3a456426614174001.json",
            "handoff-ready-123e4567e89b42d3a456426614174001.json",
        ] {
            lab.runtime()
                .write_private_file(name, b"transaction-bound")
                .unwrap();
        }
        assert_eq!(
            crate::shared_update_engine::report_health_result_in(&lab.runtime(), NEW).unwrap(),
            crate::shared_update_engine::HealthReportResult::Finalized
        );
        for name in [
            "health-123e4567e89b42d3a456426614174001.json",
            "handoff-app-123e4567e89b42d3a456426614174001.json",
            "handoff-ready-123e4567e89b42d3a456426614174001.json",
        ] {
            assert!(
                lab.runtime()
                    .read_private_file(name, 4096)
                    .unwrap()
                    .is_none(),
                "terminal health acceptance removes {name} while holding the gate"
            );
        }
    }
}
