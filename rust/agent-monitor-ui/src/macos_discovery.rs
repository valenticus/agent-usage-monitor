//! Shared low-level validation and bounded process execution for macOS CLI discovery.
//! Provider-specific precedence, identity policy, and cache decisions stay in
//! the respective provider modules.

use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileIdentity {
    device: u64,
    inode: u64,
    size: u64,
    modified_seconds: i64,
    modified_nanoseconds: i64,
    mode: u32,
    owner: u32,
    changed_seconds: i64,
    changed_nanoseconds: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DirectoryTrustError {
    PermissionDenied,
    Untrusted,
}

impl FileIdentity {
    pub(super) fn read(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        Some(Self::from_metadata(&metadata))
    }

    fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.len(),
            modified_seconds: metadata.mtime(),
            modified_nanoseconds: metadata.mtime_nsec(),
            mode: metadata.mode(),
            owner: metadata.uid(),
            changed_seconds: metadata.ctime(),
            changed_nanoseconds: metadata.ctime_nsec(),
        }
    }
}

/// The identity comes from the same file descriptor as the bounded read.
pub(super) fn read_extension_metadata(
    path: &Path,
    limit: u64,
) -> std::io::Result<(Vec<u8>, FileIdentity)> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    let uid = unsafe { libc::geteuid() };
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid extension metadata",
        )
    };
    if !metadata.is_file()
        || metadata.len() > limit
        || metadata.mode() & 0o022 != 0
        || (metadata.uid() != uid && metadata.uid() != 0)
    {
        return Err(invalid());
    }
    let identity = FileIdentity::from_metadata(&metadata);
    let mut bytes = Vec::new();
    (&file).take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit || FileIdentity::from_metadata(&file.metadata()?) != identity {
        return Err(invalid());
    }
    Ok((bytes, identity))
}

pub(super) fn extension_metadata_matches(path: &Path, expected: Option<&FileIdentity>) -> bool {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => {
            expected == Some(&FileIdentity::from_metadata(&metadata))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => expected.is_none(),
        _ => false,
    }
}

pub(super) fn trusted_directory(directory: &Path) -> bool {
    directory_trust(directory).is_ok()
}

pub(super) fn directory_trust(directory: &Path) -> Result<(), DirectoryTrustError> {
    let canonical = fs::canonicalize(directory).map_err(|error| {
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            DirectoryTrustError::PermissionDenied
        } else {
            DirectoryTrustError::Untrusted
        }
    })?;
    let uid = unsafe { libc::geteuid() };
    let mut current = Some(canonical.as_path());
    while let Some(path) = current {
        let metadata = fs::symlink_metadata(path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::PermissionDenied {
                DirectoryTrustError::PermissionDenied
            } else {
                DirectoryTrustError::Untrusted
            }
        })?;
        let mode = metadata.mode();
        if (metadata.uid() != uid && metadata.uid() != 0) || mode & 0o022 != 0 {
            return Err(DirectoryTrustError::Untrusted);
        }
        current = path.parent();
    }
    Ok(())
}

pub(super) fn current_architecture() -> &'static str {
    if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else {
        "arm64"
    }
}

pub(super) fn macho_architectures(path: &Path) -> std::io::Result<Vec<&'static str>> {
    macho_architectures_from(&mut fs::File::open(path)?)
}

/// Reads the slices from an already opened file, so a caller that pinned the
/// object with no-follow opens never resolves its path a second time.
pub(super) fn macho_architectures_from(file: &mut fs::File) -> std::io::Result<Vec<&'static str>> {
    let mut bytes = vec![0u8; 8 + 32 * 32];
    let length = file.read(&mut bytes)?;
    bytes.truncate(length);
    if bytes.len() < 8 {
        return Ok(Vec::new());
    }
    let le = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    let be = u32::from_be_bytes(bytes[0..4].try_into().unwrap());
    let mut result = Vec::new();
    if matches!(le, 0xfeedface | 0xfeedfacf) {
        add_arch(
            &mut result,
            i32::from_le_bytes(bytes[4..8].try_into().unwrap()),
        );
    } else if matches!(be, 0xfeedface | 0xfeedfacf) {
        add_arch(
            &mut result,
            i32::from_be_bytes(bytes[4..8].try_into().unwrap()),
        );
    } else if matches!(be, 0xcafebabe | 0xcafebabf) {
        let count = u32::from_be_bytes(bytes[4..8].try_into().unwrap()).min(32) as usize;
        let stride = if be == 0xcafebabf { 32 } else { 20 };
        for index in 0..count {
            let offset = 8 + index * stride;
            if offset + 4 > bytes.len() {
                break;
            }
            add_arch(
                &mut result,
                i32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()),
            );
        }
    } else if matches!(le, 0xbebafeca | 0xbfbafeca) {
        let count = u32::from_le_bytes(bytes[4..8].try_into().unwrap()).min(32) as usize;
        let stride = if le == 0xbfbafeca { 32 } else { 20 };
        for index in 0..count {
            let offset = 8 + index * stride;
            if offset + 4 > bytes.len() {
                break;
            }
            add_arch(
                &mut result,
                i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()),
            );
        }
    }
    Ok(result)
}

fn add_arch(result: &mut Vec<&'static str>, cpu: i32) {
    let architecture = match cpu {
        0x01000007 => "x86_64",
        0x0100000c => "arm64",
        _ => return,
    };
    if !result.contains(&architecture) {
        result.push(architecture);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BoundedCommandFailure {
    Cancelled,
    DiscoveryDeadline,
    CommandDeadline,
    Spawn,
    ProcessState,
    Reap,
}

/// Runs a discovery helper in its own process group. The exited leader remains
/// unreaped until its group has been signalled, avoiding a reused-PID race.
pub(super) fn run_bounded_command(
    program: &Path,
    args: &[OsString],
    cancellation: &CancellationToken,
    discovery_deadline: Instant,
    command_timeout: Duration,
) -> Result<ExitStatus, BoundedCommandFailure> {
    run_bounded_command_with_options(
        program,
        args,
        cancellation,
        discovery_deadline,
        command_timeout,
        BoundedCommandOptions::default(),
    )
}

#[derive(Default)]
pub(super) struct BoundedCommandOptions<'a> {
    pub environment: &'a [(OsString, OsString)],
    pub current_directory: Option<&'a Path>,
    pub clear_environment: bool,
}

pub(super) fn run_bounded_command_with_options(
    program: &Path,
    args: &[OsString],
    cancellation: &CancellationToken,
    discovery_deadline: Instant,
    command_timeout: Duration,
    options: BoundedCommandOptions<'_>,
) -> Result<ExitStatus, BoundedCommandFailure> {
    if cancellation.is_cancelled() {
        return Err(BoundedCommandFailure::Cancelled);
    }
    if Instant::now() >= discovery_deadline {
        return Err(BoundedCommandFailure::DiscoveryDeadline);
    }
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    if options.clear_environment {
        command.env_clear();
    }
    command.envs(options.environment.iter().cloned());
    if let Some(directory) = options.current_directory {
        command.current_dir(directory);
    }
    let mut child = command.spawn().map_err(|_| BoundedCommandFailure::Spawn)?;
    let pid = child.id();
    let deadline = Instant::now()
        .checked_add(command_timeout)
        .unwrap_or(discovery_deadline)
        .min(discovery_deadline);
    loop {
        match child_has_exited_unreaped(pid) {
            Ok(true) => {
                // SAFETY: WNOWAIT keeps the group leader's PID reserved until
                // its dedicated process group has been terminated.
                unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
                return child.wait().map_err(|_| BoundedCommandFailure::Reap);
            }
            Ok(false) => {}
            Err(_) => {
                terminate_group(&mut child, pid);
                return Err(BoundedCommandFailure::ProcessState);
            }
        }
        if cancellation.is_cancelled() {
            terminate_group(&mut child, pid);
            return Err(BoundedCommandFailure::Cancelled);
        }
        if Instant::now() >= deadline {
            terminate_group(&mut child, pid);
            return Err(if Instant::now() >= discovery_deadline {
                BoundedCommandFailure::DiscoveryDeadline
            } else {
                BoundedCommandFailure::CommandDeadline
            });
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn child_has_exited_unreaped(pid: u32) -> std::io::Result<bool> {
    loop {
        // SAFETY: waitid observes this process's child without reaping it.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result == 0 {
            // SAFETY: waitid initialized the siginfo value.
            return Ok(unsafe { info.si_pid() } != 0);
        }
        let failure = std::io::Error::last_os_error();
        if failure.kind() != std::io::ErrorKind::Interrupted {
            return Err(failure);
        }
    }
}

fn terminate_group(child: &mut std::process::Child, pid: u32) {
    // SAFETY: this child was spawned with process_group(0), and no wait has
    // reaped its leader, so the negative PID still names its dedicated group.
    let result = unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
    if result != 0 {
        let failure = std::io::Error::last_os_error();
        if failure.raw_os_error() != Some(libc::ESRCH) {
            let _ = child.kill();
        }
    }
    let _ = child.wait();
}

pub(super) const DISCOVERY_DEADLINE: Duration = Duration::from_secs(120);
pub(super) const CLEANUP_GRACE: Duration = Duration::from_secs(2);
pub(super) const FAILURE_RETRY_DELAY: Duration = Duration::from_secs(30);

/// Where a provider looks for its CLI (GUI launches have a minimal `PATH`).
#[derive(Debug, Clone)]
pub(super) struct SearchContext {
    pub home: Option<PathBuf>,
    pub path: Option<std::ffi::OsString>,
    pub extensions: Option<PathBuf>,
    pub cwd: PathBuf,
}

impl SearchContext {
    pub fn from_environment() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        Self {
            extensions: home.as_ref().map(|home| home.join(".vscode/extensions")),
            home,
            path: std::env::var_os("PATH"),
            cwd: std::env::current_dir().unwrap_or_default(),
        }
    }
}

/// Why a running discovery has to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Interrupt {
    Cancelled,
    Timeout,
}

#[derive(Clone)]
pub(super) struct DiscoveryControl {
    pub cancellation: CancellationToken,
    pub deadline: Instant,
}

impl DiscoveryControl {
    pub fn check(&self) -> Result<(), Interrupt> {
        if self.cancellation.is_cancelled() {
            Err(Interrupt::Cancelled)
        } else if Instant::now() >= self.deadline {
            Err(Interrupt::Timeout)
        } else {
            Ok(())
        }
    }
}

/// The failure type of one provider's discovery.
pub(super) trait DiscoveryFailure:
    Copy + PartialEq + Send + From<Interrupt> + 'static
{
    /// The blocking discovery task panicked or was lost.
    fn internal() -> Self;
    /// The executable or extension metadata changed during discovery.
    fn changed() -> Self;
}

/// A discovered executable that can say whether what it was verified against still holds.
pub(super) trait CachedExecutable: Clone + Send + 'static {
    fn still_current(&self) -> bool;
}

pub(super) struct CacheState<T, E> {
    pub executable: Option<T>,
    pub failure: Option<E>,
    pub retry_at: Option<Instant>,
}

/// Remembers the verified executable (while it is still current) and a recent
/// failure (for `FAILURE_RETRY_DELAY`). Cancellation is never remembered.
pub(super) struct DiscoveryCache<T, E> {
    pub state: Mutex<CacheState<T, E>>,
}

impl<T, E> Default for DiscoveryCache<T, E> {
    fn default() -> Self {
        Self {
            state: Mutex::new(CacheState {
                executable: None,
                failure: None,
                retry_at: None,
            }),
        }
    }
}

impl<T: CachedExecutable, E: DiscoveryFailure> DiscoveryCache<T, E> {
    pub async fn resolve(
        &self,
        cancellation: CancellationToken,
        now: Instant,
        discover: impl FnOnce(DiscoveryControl) -> Result<T, E> + Send + 'static,
    ) -> Result<T, E> {
        if cancellation.is_cancelled() {
            return Err(Interrupt::Cancelled.into());
        }
        {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(executable) = &state.executable {
                if executable.still_current() {
                    return Ok(executable.clone());
                }
                state.executable = None;
                state.failure = None;
                state.retry_at = None;
            }
            if let (Some(failure), Some(retry_at)) = (state.failure, state.retry_at) {
                if now < retry_at {
                    return Err(failure);
                }
            }
        }

        let discovery_cancellation = CancellationToken::new();
        let control = DiscoveryControl {
            cancellation: discovery_cancellation.clone(),
            deadline: Instant::now() + DISCOVERY_DEADLINE,
        };
        let task = tokio::task::spawn_blocking(move || discover(control));
        tokio::pin!(task);
        let result = tokio::select! {
            _ = cancellation.cancelled() => {
                discovery_cancellation.cancel();
                let _ = tokio::time::timeout(CLEANUP_GRACE, &mut task).await;
                return Err(Interrupt::Cancelled.into());
            }
            result = tokio::time::timeout(DISCOVERY_DEADLINE + CLEANUP_GRACE, &mut task) => {
                match result {
                    Ok(Ok(result)) => result,
                    Ok(Err(_)) => Err(E::internal()),
                    Err(_) => {
                        discovery_cancellation.cancel();
                        let _ = tokio::time::timeout(CLEANUP_GRACE, &mut task).await;
                        Err(Interrupt::Timeout.into())
                    }
                }
            }
        };

        let result = result.and_then(|executable| {
            executable
                .still_current()
                .then_some(executable)
                .ok_or_else(E::changed)
        });
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        match result {
            Ok(executable) => {
                state.executable = Some(executable.clone());
                state.failure = None;
                state.retry_at = None;
                Ok(executable)
            }
            Err(failure) => {
                if failure != Interrupt::Cancelled.into() {
                    state.executable = None;
                    state.failure = Some(failure);
                    state.retry_at = Some(Instant::now() + FAILURE_RETRY_DELAY);
                }
                Err(failure)
            }
        }
    }
}
