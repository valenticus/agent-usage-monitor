//! macOS implementation of the shared update runtime's filesystem boundary.
//!
//! This module is intentionally not an updater entry point. It supplies pinned
//! per-user transaction storage and the only supported bundle commit primitive
//! to the shared Engine; authorization and transaction policy stay shared.

use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use agent_usage_monitor_core::update::{
    Arch, ArtifactPlatform, Channel, Distribution, Fact, FailureKind, Journal, JournalError,
    JournalPhase, MAX_JOURNAL_BYTES, MacInstallIdentity, MacUpdateManagementConsent, TxId, TxName,
    VerifiedPackage, expected_backup_name, expected_staged_name,
};
use libc::{c_char, c_int, c_uint, c_void};
use sha2::{Digest, Sha256};

use crate::shared_update_engine::{
    Authorizer, ChannelOps, EngineRuntime, Faults, RuntimeError, RuntimeLock, SetupRequest, TxError,
};
use crate::update_service::{Failure, OfferInfo, SignedBundle, StagingPolicy};

const JOURNAL: &str = "journal.json";
const GATE_LOCK: &str = "update.lock";
const HELPER_LOCK: &str = "helper.lock";
const MAX_PRIVATE_FILE: u64 = 64 * 1024;
const RENAME_SWAP: c_uint = 0x0000_0002;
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
    fn CFPropertyListCreateWithData(
        allocator: *const c_void,
        data: *const c_void,
        options: usize,
        format: *mut isize,
        error: *mut *mut c_void,
    ) -> *const c_void;
    fn CFDictionaryGetValue(dictionary: *const c_void, key: *const c_void) -> *const c_void;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct FileIdentity {
    device: u64,
    inode: u64,
}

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

/// One rule for every private transaction file (journal, state files, locks, the
/// private DMG copy): a regular file of this user, closed to group and other,
/// with no second hard link that could alias it to a foreign object.
fn is_private_file(metadata: &std::fs::Metadata) -> bool {
    metadata.is_file()
        && metadata.uid() == unsafe { libc::geteuid() }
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

fn write_file_at(directory: &File, name: &str, bytes: &[u8]) -> Result<(), String> {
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
        file.sync_all()?;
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
        directory.sync_all()?;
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

    fn try_helper_lock(&self) -> Result<Option<Box<dyn RuntimeLock + '_>>, RuntimeError> {
        self.lock(HELPER_LOCK, Duration::ZERO, true)
            .map(|lock| lock.map(|lock| Box::new(lock) as Box<dyn RuntimeLock>))
    }

    fn helper_alive(&self) -> Result<bool, RuntimeError> {
        Ok(self.try_helper_lock()?.is_none())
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

    fn cleanup_terminal(&self, _journal: &Journal) {}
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
    /// The previous terminal transaction whose directory still has to be
    /// cleaned (retried until it succeeds or the process ends).
    finished: Mutex<Option<Journal>>,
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
            finished: Mutex::new(None),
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

    /// Turns the Core-verified staged DMG and the current shared journal into
    /// channel operations. Process handoff and relaunch remain the later F
    /// adapter's responsibility.
    pub fn channel_ops(
        &self,
        identity: MacInstallIdentity,
        authorization: MacBoundaryAuthorizer,
    ) -> io::Result<MacChannelOps> {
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
        self.clean_previous_transaction(Path::new(identity.canonical_bundle_path()));
        let prepared = MacOps::stage_verified_dmg(
            &metadata,
            &dmg_path,
            Path::new(identity.canonical_bundle_path()),
            &identity,
        )?;
        MacChannelOps::from_prepared(prepared, journal.from_version, identity, authorization)
    }

    /// Best-effort, retried on every later call until it succeeds: a cleanup
    /// failure never blocks the next update.
    fn clean_previous_transaction(&self, target_bundle: &Path) {
        let Ok(mut finished) = self.finished.lock() else {
            return;
        };
        let Some(previous) = finished.as_ref() else {
            return;
        };
        if cleanup_finished_transaction(target_bundle, previous).is_ok() {
            *finished = None;
        }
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

impl StagingPolicy for MacDmgStaging {
    fn begin(&self, offer: &OfferInfo, installed: &str) -> Result<TxName, Failure> {
        let _lock = self
            .runtime
            .lock_gate(Duration::from_secs(3))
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
            // Its transaction directory lives next to the installed bundle,
            // which only `channel_ops` knows; it is cleaned there.
            if let Ok(mut finished) = self.finished.lock() {
                *finished = Some(previous);
            }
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
        let _lock = self
            .runtime
            .lock_gate(Duration::from_secs(3))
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
        let Ok(_lock) = self.runtime.lock_gate(Duration::from_secs(3)) else {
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
        let ops = MacOps::from_pinned(target_parent, staged_parent, target_name, staged_name)?;
        let work = open_private_root(&transaction_dir)?;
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
            authorization,
        })
    }
}

/// Reads the signing identifier, the optional Team ID and the designated
/// requirement text of a code object through Security.framework. Every CF
/// object created here is owned by a `CfOwned` and released on every path;
/// values read out of the signing dictionary follow the CF "Get" rule and are
/// copied before the dictionary is released.
/// Approves a signing identity against the compiled-in production publisher
/// policy and returns the canonical requirement to evaluate. Tests may swap
/// the policy only through `test_support` (compiled under `cfg(test)`).
fn approve_publisher(bundle_id: &str, team_id: &str, requirement: &str) -> io::Result<String> {
    #[cfg(test)]
    let policy = test_support::publisher_policy();
    #[cfg(not(test))]
    let policy = agent_usage_monitor_core::update::PRODUCTION_PUBLISHERS;
    agent_usage_monitor_core::update::approve_in(policy, bundle_id, team_id, requirement)
        .map_err(|_| io::Error::from(io::ErrorKind::PermissionDenied))
}

fn signing_facts(code: &CfOwned) -> io::Result<(String, Option<String>, String)> {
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
    if identifier.is_null() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let identifier = cf_string(identifier)?;
    let team = if team.is_null() {
        None
    } else {
        Some(cf_string(team)?)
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
    Ok((identifier, team, cf_string(requirement_text.0)?))
}

impl MacOps {
    /// Obtains the current process identity from Security.framework itself.
    /// Persisted settings may grant consent for this exact identity, but never
    /// define the trusted Team ID or designated requirement.
    pub fn trusted_self_identity() -> io::Result<(String, String, String)> {
        let mut code = std::ptr::null_mut();
        if unsafe { SecCodeCopySelf(SEC_CS_DEFAULT_FLAGS, &mut code) } != 0 || code.is_null() {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        let code = CfOwned(code);
        let (identifier, team, requirement) = signing_facts(&code)?;
        let team = team.ok_or_else(|| io::Error::from(io::ErrorKind::PermissionDenied))?;
        // Independent trust anchor: the running signature facts must name an
        // approved publisher of the compiled-in policy (empty today: fail
        // closed) and the designated requirement must be semantically the
        // approved Developer ID form. SecCodeCopySelf alone is never trusted.
        let canonical = approve_publisher(&identifier, &team, &requirement)?;
        // Cryptographic check: the running process must dynamically satisfy
        // the canonical requirement, validated by Security.framework.
        let canonical_text = CString::new(canonical.as_str())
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
        Ok((identifier, team, canonical))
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
        // Production: the identity must be an approved publisher of the
        // compiled-in policy (empty today, so this fails closed) and the
        // requirement evaluated by Security.framework is always the canonical
        // one derived from that policy, never the caller's or settings' text.
        // Tests cannot hold a Developer ID certificate. Under an explicit
        // thread-scoped `cfg(test)` guard they validate a real ad-hoc
        // signature against an identifier-only requirement (still a genuine
        // Security.framework check of the sealed contents).
        #[cfg(test)]
        let ad_hoc = test_support::ad_hoc_trust();
        #[cfg(test)]
        let approved = if ad_hoc {
            None
        } else {
            Some(approve_publisher(
                expected_bundle_id,
                expected_team_id,
                designated_requirement,
            )?)
        };
        #[cfg(test)]
        let fallback_requirement = format!("identifier \"{expected_bundle_id}\"");
        #[cfg(test)]
        let designated_requirement: &str = approved.as_deref().unwrap_or(&fallback_requirement);
        #[cfg(test)]
        let require_team = !ad_hoc;
        #[cfg(not(test))]
        let approved =
            approve_publisher(expected_bundle_id, expected_team_id, designated_requirement)?;
        #[cfg(not(test))]
        let designated_requirement: &str = &approved;
        #[cfg(not(test))]
        let require_team = true;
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
            if std::fs::symlink_metadata(&stage_path).is_ok() {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists));
            }
            let copied = run_bounded_command(
                std::process::Command::new("/usr/bin/ditto")
                    .args(["--rsrc", "--extattr", "--acl", "--qtn"])
                    .arg(&source_bundle)
                    .arg(&stage_path),
            );
            // Whatever the tool created at the (previously absent) destination is
            // recorded at once, even after a failure, so a partial copy remains
            // removable as this transaction's own.
            if std::fs::symlink_metadata(&stage_path).is_ok() {
                ledger_register(&transaction, &metadata.tx_id, &tx_path, stage_name)?;
            }
            copied?;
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

    pub fn commit_authorized(
        &mut self,
        authorization: &mut MacBoundaryAuthorizer,
    ) -> io::Result<()> {
        self.commit(|| authorization.recheck())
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
}

impl MacBoundaryAuthorizer {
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
        }
    }

    pub fn recheck(&mut self) -> Result<(), String> {
        let consent = (self.read_consent)()?;
        let current = (self.identity_source)(&consent)?;
        if current != self.expected_identity {
            return Err("fresh macOS identity differs from the staged target".into());
        }
        self.release_authorizer.recheck()
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum NodeKind {
    File,
    Dir,
    Link,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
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
    })
}

fn ledger_read(tx: &File) -> io::Result<Option<Ledger>> {
    let Some(bytes) = read_file_at(tx, LEDGER_FILE, MAX_LEDGER_BYTES)? else {
        return Ok(None);
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))
}

/// Adds (or refreshes) a recorded variant of `name` in this transaction's
/// ledger. The ledger is bound to the transaction id and to the identity of
/// the transaction directory; a mismatch refuses to record anything.
fn ledger_add(tx: &File, tx_id: &TxId, name: &str, variant: Variant) -> io::Result<()> {
    let directory = identity(tx)?;
    let mut ledger = ledger_read(tx)?.unwrap_or_else(|| Ledger {
        tx_id: tx_id.as_str().to_string(),
        directory,
        entries: Vec::new(),
    });
    if ledger.tx_id != tx_id.as_str() || ledger.directory != directory {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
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
        BACKUP_DIGEST_FILE | SWAP_STATE_FILE | RESTORE_BUNDLE_NAME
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
    let ledger = match ledger_read(&tx) {
        Ok(Some(ledger)) if ledger.tx_id == tx_id.as_str() && ledger.directory == tx_identity => {
            Some(ledger)
        }
        Ok(None) => None,
        Ok(Some(_)) | Err(_) => {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
    };
    // The mount goes first: its ownership is proven through the DMG copy.
    names.sort_by_key(|entry| entry != MOUNT_DIR);
    let mut first_error = None;
    for entry in names {
        if entry == LEDGER_FILE {
            continue;
        }
        let recorded = ledger
            .as_ref()
            .and_then(|ledger| ledger.entries.iter().find(|known| known.name == entry));
        let result = match recorded {
            Some(recorded) if is_owned_entry(&entry, backup_bundle, scope) => {
                if entry == MOUNT_DIR {
                    let dmg = ledger
                        .as_ref()
                        .and_then(|ledger| ledger.entries.iter().find(|e| e.name == DMG_COPY));
                    remove_mount_dir(&tx, &tx_path, tx_identity.device, recorded, dmg)
                } else {
                    remove_recorded_entry(&tx, &entry, recorded)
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
    remove_ledger(&tx, tx_identity)?;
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

/// The ledger is removed last, and only while it is still the user's own
/// single-link regular file inside this very directory.
fn remove_ledger(tx: &File, tx_identity: FileIdentity) -> io::Result<()> {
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
fn remove_recorded_entry(tx: &File, name: &str, recorded: &LedgerEntry) -> io::Result<bool> {
    let c_entry = c_name(name)?;
    let Some((kind, id)) = stat_at(tx.as_raw_fd(), &c_entry)? else {
        return Ok(true);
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
            let known: std::collections::HashMap<&str, &TreeNode> = variant
                .tree
                .iter()
                .map(|node| (node.path.as_str(), node))
                .collect();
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
    let duplicate = unsafe { libc::dup(directory.as_raw_fd()) };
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
    tx_path: &Path,
    tx_device: u64,
    recorded: &LedgerEntry,
    dmg: Option<&LedgerEntry>,
) -> io::Result<bool> {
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
        return finish_mount_dir(tx, &c_mount, recorded);
    }
    finish_mount_dir(tx, &c_mount, recorded)
}

fn finish_mount_dir(tx: &File, c_mount: &CString, recorded: &LedgerEntry) -> io::Result<bool> {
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
            None => {}
        }
    }
    run_bounded_command_real(command)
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
    let mut child = command
        .env_clear()
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let capture = child.stderr.take().map(StderrCapture::start);
    let deadline = Instant::now() + command_timeout();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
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
    let mut child = command
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()?;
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
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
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
    authorization: MacBoundaryAuthorizer,
}

const BACKUP_DIGEST_FILE: &str = "backup.sha256";
const SWAP_STATE_FILE: &str = "swap-state.json";
const RESTORE_BUNDLE_NAME: &str = "restore.app";

impl MacChannelOps {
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

    /// Reconstructs the channel operations around an interrupted journal so
    /// the shared Engine's existing `recover_on_start` policy can decide
    /// whether to discard, restore or mark the transaction broken.
    pub fn for_recovery(
        journal: &Journal,
        identity: MacInstallIdentity,
        authorization: MacBoundaryAuthorizer,
    ) -> io::Result<Self> {
        journal
            .validate()
            .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        if !matches!(journal.channel, Channel::MacDmgIntel | Channel::MacDmgArm64)
            || identity.canonical_bundle_path().is_empty()
            || authorization.expected_identity != identity
        {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        let target_bundle_path = PathBuf::from(identity.canonical_bundle_path());
        let target_parent = target_bundle_path
            .parent()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let transaction_dir = target_parent.join(format!(".aum-{}", journal.tx_id.as_str()));
        let work = open_private_root(&transaction_dir)?;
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
        })
    }

    /// Cleans this transaction's directory once its journal is terminal
    /// (after `Healthy`, `RolledBack` or `Failed`). Repeatable; a non-terminal
    /// journal keeps the backup recovery needs.
    pub fn cleanup_finished(&self, journal: &Journal) -> io::Result<CleanupOutcome> {
        if journal.tx_id != self.tx_id {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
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

    fn safe_remove_bundle(&self, path: &Path) -> io::Result<()> {
        let metadata = match std::fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if metadata.file_type().is_symlink()
            || !metadata.is_dir()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o022 != 0
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        std::fs::remove_dir_all(path)?;
        Ok(())
    }

    fn copy_bundle(&self, source: &Path, destination: &Path) -> io::Result<()> {
        let source_dir = open_private_root(source)?;
        let before = identity(&source_dir)?;
        if std::fs::symlink_metadata(destination).is_ok() {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        let copied = run_bounded_command(
            std::process::Command::new("/usr/bin/ditto")
                .args(["--rsrc", "--extattr", "--acl", "--qtn"])
                .arg(source)
                .arg(destination),
        );
        // The destination did not exist before: record what the tool created,
        // also after a failure, so a partial copy stays removable.
        if destination.parent() == Some(self.transaction_dir.as_path())
            && std::fs::symlink_metadata(destination).is_ok()
        {
            if let Some(name) = destination.file_name().and_then(|name| name.to_str()) {
                ledger_register(&self.work, &self.tx_id, &self.transaction_dir, name)?;
            }
        }
        copied?;
        let after = open_private_root(source)?;
        if identity(&after)? != before {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        Ok(())
    }
}

impl MacChannelOps {
    /// True only while the target and the staged slot still hold the objects
    /// recorded before the swap (installed old bundle, verified new bundle).
    fn pair_is_unswapped(&self) -> bool {
        let Ok(Some(bytes)) = read_file_at(&self.work, SWAP_STATE_FILE, 1024) else {
            return false;
        };
        let Ok((tx, old_identity, staged_identity)) =
            serde_json::from_slice::<(String, FileIdentity, FileIdentity)>(&bytes)
        else {
            return false;
        };
        let current = |parent: &File, name: &CString| {
            open_dir_at(parent.as_raw_fd(), name)
                .and_then(|directory| identity(&directory))
                .ok()
        };
        tx == self.tx_id.as_str()
            && swap_pair_is_unswapped(
                (old_identity, staged_identity),
                current(&self.ops.target_parent, &self.ops.target_name),
                current(&self.ops.staged_parent, &self.ops.staged_name),
            )
    }

    fn swap_state(
        &self,
        journal: &Journal,
    ) -> Result<(String, FileIdentity, FileIdentity), TxError> {
        let bytes = read_file_at(&self.work, SWAP_STATE_FILE, 1024)
            .map_err(|error| TxError::Backup(error.to_string()))?
            .ok_or_else(|| TxError::Backup("swap state missing".into()))?;
        let state: (String, FileIdentity, FileIdentity) =
            serde_json::from_slice(&bytes).map_err(|error| TxError::Backup(error.to_string()))?;
        if state.0 != journal.tx_id.as_str() {
            return Err(TxError::Backup("swap state transaction mismatch".into()));
        }
        Ok(state)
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
        let state = (journal.tx_id.as_str(), initial_target, staged_identity);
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
        faults.point()?;
        Ok(())
    }

    fn remove_backup(&self, journal: &Journal) {
        if let Ok(path) = self.backup_path(journal) {
            let _ = self.safe_remove_bundle(&path);
            let _ = unlink_name(&self.work, BACKUP_DIGEST_FILE);
        }
    }

    fn backup_loadable(&self, journal: &Journal) -> Result<bool, TxError> {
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
        if self.matches_backup(journal)? {
            return Ok(bundle_digest(&backup).is_ok_and(|actual| actual == expected));
        }
        let (_, old_identity, staged_identity) = self.swap_state(journal)?;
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
        faults.point()?;
        if !self.backup_loadable(journal)? {
            return Err(TxError::Backup(
                "macOS bundle backup is not loadable".into(),
            ));
        }
        let backup = self.backup_path(journal)?;
        let restore = self.transaction_dir.join(RESTORE_BUNDLE_NAME);
        self.safe_remove_bundle(&restore)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        self.copy_bundle(&backup, &restore)
            .map_err(|error| TxError::Backup(error.to_string()))?;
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
        ledger_register(
            &self.work,
            &journal.tx_id,
            &self.transaction_dir,
            RESTORE_BUNDLE_NAME,
        )
        .map_err(|error| TxError::Backup(error.to_string()))?;
        let target_parent = self
            .target_bundle_path
            .parent()
            .ok_or_else(|| TxError::Backup("target parent is missing".into()))?;
        // A restore swap may replace only the exact installed object that was
        // just inspected. If the target is already the old backup, recovery is
        // complete; if it is neither the old nor the validated staged bundle,
        // leave it untouched and let Engine report Broken/Unconfirmed.
        if self.matches_backup(journal)? {
            return Ok(());
        }
        let (_, old_identity, staged_identity) = self.swap_state(journal)?;
        let target = open_directory_no_follow(&self.target_bundle_path)
            .map_err(|error| TxError::Backup(error.to_string()))?;
        let target_identity =
            identity(&target).map_err(|error| TxError::Backup(error.to_string()))?;
        let staged_slot = open_dir_at(
            self.work.as_raw_fd(),
            &c_name("Agent Usage Monitor.app")
                .map_err(|error| TxError::Backup(error.to_string()))?,
        )
        .map_err(|error| TxError::Backup(error.to_string()))?;
        let slot_identity =
            identity(&staged_slot).map_err(|error| TxError::Backup(error.to_string()))?;
        if target_identity == old_identity {
            return Ok(());
        }
        if target_identity != staged_identity || slot_identity != old_identity {
            return Err(TxError::Backup(
                "target identity is ambiguous; refusing swap".into(),
            ));
        }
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
        let Some(expected) = self
            .backup_digest()
            .map_err(|error| TxError::Backup(error.to_string()))?
        else {
            return Ok(false);
        };
        let _ = self.backup_path(journal)?;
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
        let authorization = &mut self.authorization;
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
        static POLICY: Cell<&'static [agent_usage_monitor_core::update::ApprovedPublisher]> =
            const { Cell::new(agent_usage_monitor_core::update::PRODUCTION_PUBLISHERS) };
    }

    /// The publisher policy in force on this thread: the compiled production
    /// list unless a test installed its own through `TestPublisherPolicy`.
    pub(super) fn publisher_policy()
    -> &'static [agent_usage_monitor_core::update::ApprovedPublisher] {
        POLICY.with(Cell::get)
    }

    /// Installs a test-only publisher policy on this thread while alive. Exists
    /// only under `cfg(test)`; there is no run-time source for it.
    pub(super) struct TestPublisherPolicy;

    impl TestPublisherPolicy {
        pub(super) fn install(
            entries: &'static [agent_usage_monitor_core::update::ApprovedPublisher],
        ) -> Self {
            POLICY.with(|slot| slot.set(entries));
            Self
        }
    }

    impl Drop for TestPublisherPolicy {
        fn drop(&mut self) {
            POLICY.with(|slot| slot.set(agent_usage_monitor_core::update::PRODUCTION_PUBLISHERS));
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum FaultMode {
        /// The tool is not started and the call fails.
        FailBeforeRun,
        /// The tool really runs (its side effect happens), then the call fails.
        FailAfterRun,
        /// The calling thread panics instead of running the tool.
        Panic,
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
        let machine_code = std::fs::read("/usr/bin/true").unwrap();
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
        // Production semantics: an ad-hoc signature has no Team ID and does not
        // satisfy the Developer ID designated requirement, so it is refused.
        assert!(
            MacOps::verify_bundle_identity(&bundle, BUNDLE_ID, TEAM_ID, DESIGNATED_REQUIREMENT)
                .is_err()
        );
        let _trust = AdHocTrust::enable();
        let identifier_only = "identifier \"com.valenticus.agent-usage-monitor\"";
        assert!(MacOps::verify_bundle_identity(&bundle, BUNDLE_ID, "", identifier_only).is_ok());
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

        let lock = runtime.lock_gate(Duration::ZERO).unwrap();
        assert!(matches!(runtime.try_helper_lock(), Ok(Some(_))));
        assert!(matches!(
            runtime.lock_gate(Duration::ZERO),
            Err(RuntimeError::Busy)
        ));
        drop(lock);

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

    #[test]
    fn engine_integration_prepare_refuses_untrusted_target_and_preserves_it() {
        use crate::shared_update_engine::{Engine, Faults, Host, NotReady, Outcome};
        struct TestHost;
        impl Host for TestHost {
            fn now_unix(&self) -> i64 {
                1_800_000_000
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
        let temp = canonical_tempdir();
        let update = temp.path().join("update");
        std::fs::create_dir(&update).unwrap();
        std::fs::set_permissions(&update, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        let runtime = MacUpdateRuntime::open(&update).unwrap();
        let tx = TxId::new("123e4567e89b42d3a456426614174000").unwrap();
        let mut journal =
            Journal::new(Channel::MacDmgArm64, "0.4.1", "0.4.2", tx, 1_800_000_000).unwrap();
        journal.record_staged().unwrap();
        journal
            .advance(JournalPhase::Verified, 1_800_000_000)
            .unwrap();
        runtime.write_journal(&journal).unwrap();
        let target = temp.path().join("Agent Usage Monitor.app");
        std::fs::create_dir_all(target.join("Contents/MacOS")).unwrap();
        std::fs::write(
            target.join("Contents/MacOS/agent-usage-monitor"),
            b"old bundle",
        )
        .unwrap();
        let identity = MacInstallIdentity::new(
            "123e4567-e89b-42d3-a456-426614174000".into(),
            "com.valenticus.agent-usage-monitor".into(),
            target.to_string_lossy().into_owned(),
            "anchor apple generic and identifier \"com.valenticus.agent-usage-monitor\" and certificate leaf[subject.OU] = \"TESTTEAM42\"".into(),
            "TESTTEAM42".into(),
        )
        .unwrap();
        let tx_dir = temp.path().join(format!(".aum-{}", journal.tx_id.as_str()));
        std::fs::create_dir(&tx_dir).unwrap();
        std::fs::set_permissions(&tx_dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        std::fs::create_dir(tx_dir.join("Agent Usage Monitor.app")).unwrap();
        std::fs::set_permissions(
            tx_dir.join("Agent Usage Monitor.app"),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        let consent = MacUpdateManagementConsent::record(identity.clone(), true);
        let auth = MacBoundaryAuthorizer::new(
            Box::new(move || Ok(consent.clone())),
            Box::new(NotReady),
            identity.clone(),
        );
        let ops = MacChannelOps::for_recovery(&journal, identity, auth).unwrap();
        let host = TestHost;
        let mut launcher = NotReady;
        let mut faults = Faults::none();
        let mut engine = Engine {
            area: &runtime,
            ops: Box::new(ops),
            auth: &mut NotReady,
            host: &host,
            launcher: &mut launcher,
            faults: &mut faults,
        };
        let outcome = engine.prepare().unwrap();
        assert_eq!(outcome, Outcome::Failed(FailureKind::Prepare));
        assert_eq!(
            std::fs::read(target.join("Contents/MacOS/agent-usage-monitor")).unwrap(),
            b"old bundle"
        );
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
        AdHocTrust, BUNDLE_ID, CanonicalTemp, DESIGNATED_REQUIREMENT, FaultMode, NativeToolsLock,
        TEAM_ID, build_test_app, canonical_tempdir, pending_faults, script_fault,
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
    struct SharedOps(Rc<RefCell<MacChannelOps>>);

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
        bundle_digest(bundle).unwrap()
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
        staging: PathBuf,
        channel: Channel,
        arch: Arch,
        tx: TxId,
        identity: MacInstallIdentity,
        original_digest: [u8; 32],
        consent: Arc<AtomicBool>,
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
            let original_digest = digest(&target);
            Self {
                _trust: trust,
                _serial: serial,
                temp,
                apps,
                target,
                update,
                staging,
                channel,
                arch,
                tx,
                identity,
                original_digest,
                consent: Arc::new(AtomicBool::new(true)),
            }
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

        fn authorizer(&self) -> MacBoundaryAuthorizer {
            let consent = self.consent.clone();
            let identity = self.identity.clone();
            let mut authorizer = MacBoundaryAuthorizer::new(
                Box::new(move || {
                    Ok(MacUpdateManagementConsent::record(
                        identity.clone(),
                        consent.load(Ordering::SeqCst),
                    ))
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
            Ok(SharedOps(Rc::new(RefCell::new(ops))))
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

        fn hand_over(&self, ops: &SharedOps) -> Result<(), TxError> {
            self.run(Box::new(ops.clone()), Faults::none(), NOW + 2, |engine| {
                engine.hand_over()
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
            Box::new(
                MacChannelOps::for_recovery(&journal, self.identity.clone(), self.authorizer())
                    .expect("recovery operations"),
            )
        }

        fn recover(&self, faults: Faults, now: i64) -> Result<Outcome, TxError> {
            self.run(self.recovery_ops(), faults, now, |engine| {
                engine.recover_on_start(false)
            })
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
            assert!(matches!(
                self.prepare(&ops, Faults::none()),
                Ok(Outcome::Nothing)
            ));
            assert_eq!(self.journal().phase, JournalPhase::Prepared);
            self.hand_over(&ops).unwrap();
            assert_eq!(self.journal().phase, JournalPhase::WaitingForExit);
            ops
        }

        /// A helper killed at fault point `point`; the "process" is gone.
        fn crashed_helper(&self, point: u32) {
            let ops = self.waiting_for_exit();
            let result = self.helper(&ops, Faults::crash_at(point));
            assert!(
                matches!(result, Err(TxError::Crashed)),
                "helper point {point}: {result:?}"
            );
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

    #[test]
    fn native_ops_install_through_the_engine_and_report_healthy() {
        let fx = Fixture::new();
        let ops = fx.waiting_for_exit();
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
        // The old bundle stays in the exchanged slot; only the backup copy is
        // removed once the new version reported health.
        assert_eq!(marker(&fx.slot()), "old");
        assert!(!fx.backup().exists());
        assert!(matches!(
            fx.recover(Faults::none(), NOW + 50),
            Ok(Outcome::Nothing)
        ));

        // M4: once terminal, the transaction directory (old bundle slot, DMG
        // copy, mountpoint, state files) is removed and the install is intact.
        let journal = fx.journal();
        assert!(matches!(
            ops.0.borrow().cleanup_finished(&journal),
            Ok(CleanupOutcome::Removed)
        ));
        assert!(!fx.tx_dir().exists());
        assert_eq!(names(&fx.apps), ["Agent Usage Monitor.app"]);
        fx.assert_new_installed("after cleanup");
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
            assert!(matches!(
                cleanup_finished_transaction(&fx.target, &fx.journal()),
                Ok(CleanupOutcome::Removed)
            ));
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
        // restore_backup: 1 = start, 2 = restore copy verified, 3 = swapped.
        for point in [1u32, 2, 3] {
            let fx = Fixture::new();
            fx.crashed_helper(4);
            let crashed = fx.recover(Faults::crash_at(point), AFTER_HEALTH_WINDOW);
            assert!(
                matches!(crashed, Err(TxError::Crashed)),
                "restore point {point}: {crashed:?}"
            );
            assert_eq!(fx.journal().phase, JournalPhase::RollingBack);
            if point < 3 {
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
        let displaced = fx.apps.join("displaced-new.app");
        std::fs::rename(&fx.target, &displaced).unwrap();
        std::fs::create_dir(&fx.target).unwrap();
        std::fs::write(fx.target.join("intruder.txt"), b"foreign").unwrap();
        let foreign_digest = digest(&fx.target);
        let displaced_digest = digest(&displaced);
        let slot_digest = digest(&fx.slot());

        for _ in 0..2 {
            let outcome = fx.recover(Faults::none(), WITHIN_HEALTH_WINDOW);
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
        std::fs::write(
            fx.backup().join("Contents/Resources/marker.txt"),
            b"tampered",
        )
        .unwrap();
        let installed = digest(&fx.target);
        let slot = digest(&fx.slot());
        for _ in 0..2 {
            let outcome = fx.recover(Faults::none(), AFTER_HEALTH_WINDOW);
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
        let slot = digest(&fx.slot());

        let outcome = fx.helper(&ops, Faults::none());
        assert!(matches!(outcome, Ok(Outcome::RolledBack)), "{outcome:?}");
        fx.assert_original("substituted target");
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

        let outcome = fx.helper(&ops, Faults::none());
        assert!(matches!(outcome, Ok(Outcome::RolledBack)), "{outcome:?}");
        fx.assert_original("substituted staged bundle");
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
            assert!(
                matches!(outcome, Ok(Outcome::RolledBack)),
                "{tamper}: {outcome:?}"
            );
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

    /// The real Security.framework chain (SecCodeCopySelf ->
    /// SecCodeCopyDesignatedRequirement with its flags argument ->
    /// SecCodeCopySigningInformation -> SecRequirementCopyString) must run
    /// cleanly on the test binary, and the ad-hoc / linker-signed identity must
    /// still be refused fail-closed.
    #[test]
    fn production_identity_path_fails_closed_for_ad_hoc_test_binary() {
        let mut code = std::ptr::null_mut();
        assert_eq!(
            unsafe { SecCodeCopySelf(SEC_CS_DEFAULT_FLAGS, &mut code) },
            0
        );
        let code = CfOwned(code);
        // FFI chain reaches the end without an ABI fault; the test binary is
        // not Developer ID signed, so identity must be rejected afterwards.
        let facts = signing_facts(&code);
        if let Ok((identifier, team, _requirement)) = &facts {
            assert!(!(identifier == "com.valenticus.agent-usage-monitor" && team.is_some()));
        }
        assert!(MacOps::trusted_self_identity().is_err());
    }

    /// Production `MacBoundaryAuthorizer::new` keeps its real identity source
    /// (no `identity_source` override): an ad-hoc process can never satisfy it.
    #[test]
    fn production_boundary_authorizer_rejects_ad_hoc_process() {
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

    // ---- M2: independent publisher trust -------------------------------

    use super::test_support::{
        BUNDLE_ID, DESIGNATED_REQUIREMENT, TEAM_ID, TestPublisherPolicy, build_test_app,
        canonical_tempdir,
    };
    use agent_usage_monitor_core::update::{ApprovedPublisher, canonical_requirement};

    const TEST_POLICY: &[ApprovedPublisher] = &[ApprovedPublisher {
        bundle_id: "com.valenticus.agent-usage-monitor",
        team_id: "TESTTEAM42",
    }];

    #[test]
    fn production_policy_is_empty_and_fails_closed_everywhere() {
        // No test policy installed: this is the compiled production policy.
        assert!(agent_usage_monitor_core::update::PRODUCTION_PUBLISHERS.is_empty());
        assert!(approve_publisher(BUNDLE_ID, TEAM_ID, DESIGNATED_REQUIREMENT).is_err());
        assert!(MacOps::trusted_self_identity().is_err());
        let consent = MacUpdateManagementConsent::record(developer_id_identity(), true);
        assert!(MacOps::fresh_consented_identity(&consent).is_err());
        // A genuinely ad-hoc signed bundle is refused without the test guard.
        let temp = canonical_tempdir();
        let bundle = temp.path().join("Agent Usage Monitor.app");
        build_test_app(&bundle, "1.0.0", "x");
        assert!(
            MacOps::verify_bundle_identity(&bundle, BUNDLE_ID, TEAM_ID, DESIGNATED_REQUIREMENT)
                .is_err()
        );
    }

    #[test]
    fn approved_test_policy_still_rejects_ad_hoc_identity() {
        let _policy = TestPublisherPolicy::install(TEST_POLICY);
        // Policy accepts the shape, but the real signature is only ad-hoc, so
        // Security.framework refuses it (no Developer ID chain, no Team ID).
        let temp = canonical_tempdir();
        let bundle = temp.path().join("Agent Usage Monitor.app");
        build_test_app(&bundle, "1.0.0", "x");
        let canonical = canonical_requirement(BUNDLE_ID, TEAM_ID);
        assert!(MacOps::verify_bundle_identity(&bundle, BUNDLE_ID, TEAM_ID, &canonical).is_err());
        assert!(MacOps::trusted_self_identity().is_err());
    }

    #[test]
    fn forged_consent_and_wrong_publisher_are_refused_by_policy() {
        let _policy = TestPublisherPolicy::install(TEST_POLICY);
        let canonical = canonical_requirement(BUNDLE_ID, TEAM_ID);
        assert!(approve_publisher(BUNDLE_ID, TEAM_ID, &canonical).is_ok());
        // Consent naming another Team ID, with a self-consistent requirement.
        let forged = canonical_requirement(BUNDLE_ID, "FORGED9999");
        assert!(approve_publisher(BUNDLE_ID, "FORGED9999", &forged).is_err());
        // Right publisher but a weakened requirement text from consent.
        for weak in [
            format!("identifier \"{BUNDLE_ID}\""),
            format!("{canonical} or anchor apple"),
            "anchor apple generic".to_string(),
            String::new(),
        ] {
            assert!(
                approve_publisher(BUNDLE_ID, TEAM_ID, &weak).is_err(),
                "{weak}"
            );
        }
        // The bundle verifier applies the same policy to consent-supplied text.
        let temp = canonical_tempdir();
        let bundle = temp.path().join("Agent Usage Monitor.app");
        build_test_app(&bundle, "1.0.0", "x");
        assert!(MacOps::verify_bundle_identity(&bundle, BUNDLE_ID, "FORGED9999", &forged).is_err());
        assert!(
            MacOps::verify_bundle_identity(&bundle, BUNDLE_ID, TEAM_ID, "identifier \"x\"")
                .is_err()
        );
    }

    #[test]
    fn missing_or_invalid_signature_is_refused_under_an_approved_policy() {
        let _policy = TestPublisherPolicy::install(TEST_POLICY);
        let canonical = canonical_requirement(BUNDLE_ID, TEAM_ID);
        let temp = canonical_tempdir();
        // Missing bundle.
        assert!(
            MacOps::verify_bundle_identity(
                &temp.path().join("none.app"),
                BUNDLE_ID,
                TEAM_ID,
                &canonical
            )
            .is_err()
        );
        // Unsigned directory.
        let unsigned = temp.path().join("Unsigned.app");
        std::fs::create_dir_all(unsigned.join("Contents")).unwrap();
        assert!(MacOps::verify_bundle_identity(&unsigned, BUNDLE_ID, TEAM_ID, &canonical).is_err());
        // Signed, then tampered after signing.
        let bundle = temp.path().join("Agent Usage Monitor.app");
        build_test_app(&bundle, "1.0.0", "x");
        std::fs::write(bundle.join("Contents/Resources/marker.txt"), b"tampered").unwrap();
        assert!(MacOps::verify_bundle_identity(&bundle, BUNDLE_ID, TEAM_ID, &canonical).is_err());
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
