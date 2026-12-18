//! F9.6-F2/F3: the macOS application-to-helper handoff.
//!
//! * **Verified launch.** The application starts only a helper executable that
//!   still matches the identity pinned from the verified bundle (descriptor
//!   metadata and SHA-256), with a fixed, minimal argument list: the protocol
//!   version and the `TxId`. No path, version or consent travels on the command
//!   line; the helper reloads everything from the private transaction area.
//! * **Readiness without mutual waiting.** The application writes a small
//!   transaction-bound record of its own process identity, starts the helper
//!   and polls a readiness file **without holding `update.lock`**. The helper
//!   takes the gate (the single ownership gate), reads the authoritative
//!   journal under it and only then acknowledges, naming its own process
//!   identity. The application accepts the acknowledgement only from the exact
//!   child it started. Neither side ever waits for something the other holds.
//! * **Exact exit proof.** The helper's [`MacHost`] treats the application as
//!   running until the recorded process (PID *and* start time) is gone and no
//!   same-user process executes from the target bundle. Absence of a PID alone,
//!   a closed pipe or a quit request prove nothing; an inspection error is
//!   "still running".
//! * **Independent lifecycle.** The helper is started in its own session, so
//!   the application's exit does not signal it.
//!
//! Production wiring of this module (the application's launch of the helper and
//! the `main.rs` helper entry) stays gated off with the rest of the macOS
//! updater.
#![allow(dead_code)]

use std::ffi::CStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use agent_usage_monitor_core::update::{Fact, JournalPhase, TxId};
use objc2_app_kit::NSRunningApplication;
use objc2_foundation::NSString;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::shared_update_engine::{
    Authorizer, EngineRuntime, HealthProcessEvidence, Host, Relauncher,
};

/// The only protocol version this build speaks.
pub const PROTOCOL_VERSION: u32 = 1;
/// The helper's only recognized flag.
pub const HELPER_FLAG: &str = "--macos-update-helper";
const READY_MAX_BYTES: u64 = 4096;
const POLL: Duration = Duration::from_millis(20);

fn app_file(tx_id: &TxId) -> String {
    format!("handoff-app-{}.json", tx_id.as_str())
}

fn ready_file(tx_id: &TxId) -> String {
    format!("handoff-ready-{}.json", tx_id.as_str())
}

// ------------------------------------------------------------- process identity

/// A process told apart from any later holder of the same PID by its kernel
/// start time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessIdentity {
    pub pid: i32,
    pub start_sec: u64,
    pub start_usec: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    Running(ProcessIdentity),
    /// Terminated, not yet reaped: it executes nothing.
    Zombie,
    Gone,
}

/// Reads the live identity of `pid`. `ESRCH` is `Gone`; any other failure is an
/// error (callers fail closed).
pub fn inspect_process(pid: i32) -> io::Result<ProcessState> {
    let mut bsd = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            bsd.as_mut_ptr().cast(),
            size,
        )
    };
    if read == 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            // ESRCH, or ENOENT for a process torn down mid-look.
            Some(libc::ESRCH) | Some(libc::ENOENT) | Some(0) | None => Ok(ProcessState::Gone),
            _ => Err(error),
        };
    }
    if read != size {
        return Err(io::Error::other("incomplete process identity"));
    }
    let bsd = unsafe { bsd.assume_init() };
    if bsd.pbi_status == libc::SZOMB {
        return Ok(ProcessState::Zombie);
    }
    Ok(ProcessState::Running(ProcessIdentity {
        pid,
        start_sec: bsd.pbi_start_tvsec,
        start_usec: bsd.pbi_start_tvusec,
    }))
}

/// The application process a handoff is bound to: PID, kernel start time and
/// the executable the kernel reports for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppProcess {
    pub identity: ProcessIdentity,
    pub executable: PathBuf,
}

impl AppProcess {
    /// The live process `pid`: its identity and executable as the kernel
    /// reports them now.
    pub fn of(pid: i32) -> io::Result<Self> {
        let Some((identity, executable)) = look_at(pid, |pid| {
            let identity = match inspect_process(pid)? {
                ProcessState::Running(identity) => identity,
                ProcessState::Zombie | ProcessState::Gone => return Ok(None),
            };
            let Some(executable) = executable_path_for_identity(pid, identity)? else {
                return Ok(None);
            };
            match inspect_process(pid)? {
                ProcessState::Running(after) if after == identity => {
                    Ok(Some((identity, executable)))
                }
                ProcessState::Zombie | ProcessState::Gone => Ok(None),
                ProcessState::Running(_) => Err(io::Error::from(io::ErrorKind::Interrupted)),
            }
        })?
        else {
            return Err(io::Error::other("process is not stably inspectable"));
        };
        Ok(AppProcess {
            identity,
            executable,
        })
    }
}

/// The identity of the calling process.
pub fn own_identity() -> io::Result<ProcessIdentity> {
    match inspect_process(std::process::id() as i32)? {
        ProcessState::Running(identity) => Ok(identity),
        _ => Err(io::Error::other("own process is not running")),
    }
}

/// True only when the exact recorded process no longer exists: gone, a zombie,
/// or its PID now belongs to a process with another start time. A process that
/// cannot be inspected is not proven gone.
pub fn has_exited(identity: &ProcessIdentity) -> io::Result<bool> {
    Ok(match inspect_process(identity.pid)? {
        ProcessState::Gone | ProcessState::Zombie => true,
        ProcessState::Running(current) => current != *identity,
    })
}

fn executable_path(pid: i32) -> io::Result<Option<PathBuf>> {
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let length =
        unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    if length <= 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ESRCH) | Some(libc::ENOENT) => Ok(None),
            _ => Err(error),
        };
    }
    let text = unsafe { CStr::from_ptr(buffer.as_ptr().cast()) };
    Ok(Some(PathBuf::from(
        <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(text.to_bytes()),
    )))
}

/// A missing process path can race with process teardown. Recheck the exact
/// PID/start-time before treating it as gone; a still-live process with no
/// inspectable executable remains a fail-closed error.
fn executable_path_for_identity(
    pid: i32,
    identity: ProcessIdentity,
) -> io::Result<Option<PathBuf>> {
    match executable_path(pid)? {
        Some(path) => Ok(Some(path)),
        None => match inspect_process(pid)? {
            ProcessState::Gone | ProcessState::Zombie => Ok(None),
            ProcessState::Running(current) if current != identity => {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            }
            ProcessState::Running(_) => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "live process executable path is unavailable",
            )),
        },
    }
}

/// Registered AUM application processes whose executable lies inside `bundle`,
/// minus `ignore`. Unknown metadata for a matching bundle identity is an error.
pub fn processes_executing_from(bundle: &Path, ignore: &[i32]) -> io::Result<Vec<ProcessIdentity>> {
    // The target is a LaunchServices GUI app. Ask LaunchServices for processes
    // registered under its bundle identity, then bind each reported executable
    // path to a live PID/start-time. Scanning every same-user process with
    // proc_pidpath makes unrelated helpers whose image path is unavailable
    // block the updater, while LaunchServices can identify the exact app.
    let bundle_id = NSString::from_str(agent_usage_monitor_core::update::AUM_MACOS_BUNDLE_ID);
    let applications = NSRunningApplication::runningApplicationsWithBundleIdentifier(&bundle_id);
    let mut found = Vec::new();
    for index in 0..applications.count() {
        let application = applications.objectAtIndex(index);
        if application.isTerminated() {
            continue;
        }
        let pid: i32 = unsafe { objc2::msg_send![&*application, processIdentifier] };
        if ignore.contains(&pid) {
            continue;
        }
        let identity = match inspect_process(pid)? {
            ProcessState::Running(identity) => identity,
            ProcessState::Gone | ProcessState::Zombie => continue,
        };
        let executable_url = application
            .executableURL()
            .ok_or_else(|| io::Error::other("registered AUM process has no executable URL"))?;
        let executable = executable_url
            .path()
            .ok_or_else(|| io::Error::other("registered AUM process has no executable path"))?;
        let path = PathBuf::from(executable.to_string());
        match inspect_process(pid)? {
            ProcessState::Running(after) if after == identity => {}
            ProcessState::Gone | ProcessState::Zombie => continue,
            ProcessState::Running(_) => {
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
        }
        if path.starts_with(bundle) {
            found.push(identity);
        }
    }
    Ok(found)
}

/// Path-based process lookup is retained for focused process-identity tests;
/// production uses LaunchServices identity above to avoid unrelated user
/// processes with unavailable executable paths.
#[cfg(test)]
fn processes_executing_from_by_pid(
    bundle: &Path,
    pids: &[i32],
    ignore: &[i32],
) -> io::Result<Vec<ProcessIdentity>> {
    let mut found = Vec::new();
    for &pid in pids {
        if ignore.contains(&pid) {
            continue;
        }
        let Some((identity, path)) = look_at(pid, |pid| {
            let identity = match inspect_process(pid)? {
                ProcessState::Running(identity) => identity,
                ProcessState::Zombie | ProcessState::Gone => return Ok(None),
            };
            let Some(path) = executable_path_for_identity(pid, identity)? else {
                return Ok(None);
            };
            match inspect_process(pid)? {
                ProcessState::Running(after) if after == identity => Ok(Some((identity, path))),
                ProcessState::Gone | ProcessState::Zombie => Ok(None),
                ProcessState::Running(_) => Err(io::Error::from(io::ErrorKind::Interrupted)),
            }
        })?
        else {
            continue;
        };
        if path.starts_with(bundle) {
            found.push(identity);
        }
    }
    Ok(found)
}

/// One look at a process. A process that is being created, replaced or torn
/// down can fail a look for an instant: the look is retried a few times, and a
/// process that is gone by then is skipped. A process that is still alive and
/// still cannot be inspected is an error (callers read that as "still there").
fn look_at<T>(pid: i32, look: impl Fn(i32) -> io::Result<Option<T>>) -> io::Result<Option<T>> {
    let mut last = None;
    for attempt in 0..5 {
        match look(pid) {
            Ok(value) => return Ok(value),
            Err(error) => {
                if matches!(
                    inspect_process(pid),
                    Ok(ProcessState::Gone) | Ok(ProcessState::Zombie)
                ) {
                    return Ok(None);
                }
                last = Some(error);
            }
        }
        std::thread::sleep(Duration::from_millis(5 << attempt.min(3)));
    }
    Err(last.unwrap_or_else(|| io::Error::other("process could not be inspected")))
}

// ------------------------------------------------------------------- protocol

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandoffError {
    /// The forward authorization failed at this boundary.
    Refused(String),
    /// The journal is not `WaitingForExit` for this exact transaction.
    StaleTransaction,
    /// The helper could not be started or did not match its pinned identity.
    Launch(String),
    /// The helper ended before (or right after) acknowledging.
    HelperExited,
    /// No acknowledgement within the bounded wait.
    NoReadiness,
    /// An acknowledgement for another transaction, protocol or process.
    ReadyMismatch,
    /// The application process is not what the record says (it is not the live
    /// process with that PID and start time, or it does not execute from the
    /// target bundle).
    AppIdentity,
    Storage(String),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AppRecord {
    tx_id: String,
    protocol: u32,
    app: ProcessIdentity,
    executable: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadyAck {
    tx_id: String,
    protocol: u32,
    helper: ProcessIdentity,
}

/// The helper's argument list: the protocol version and the `TxId`, nothing else.
pub fn helper_args(tx_id: &TxId) -> Vec<String> {
    vec![
        HELPER_FLAG.into(),
        "--protocol".into(),
        PROTOCOL_VERSION.to_string(),
        "--tx".into(),
        tx_id.as_str().into(),
    ]
}

/// Parses exactly [`helper_args`]; any other shape (extra arguments, paths, a
/// different protocol, a malformed `TxId`) is refused.
pub fn parse_helper_args(args: &[String]) -> Result<TxId, HandoffError> {
    let [flag, protocol_flag, protocol, tx_flag, tx] = args else {
        return Err(HandoffError::Launch("unexpected helper arguments".into()));
    };
    if flag != HELPER_FLAG
        || protocol_flag != "--protocol"
        || tx_flag != "--tx"
        || protocol != &PROTOCOL_VERSION.to_string()
    {
        return Err(HandoffError::Launch("unexpected helper arguments".into()));
    }
    TxId::new(tx).map_err(|_| HandoffError::Launch("malformed transaction id".into()))
}

fn io_text(error: io::Error) -> String {
    error.to_string()
}

// ------------------------------------------------------------- helper identity

/// What the verified bundle pinned about the helper executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperPin {
    pub path: PathBuf,
    pub device: u64,
    pub inode: u64,
    pub sha256: [u8; 32],
}

fn open_pinned_executable(path: &Path) -> io::Result<File> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o022 != 0
        || metadata.mode() & 0o100 == 0
    {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    // A symlinked directory component would let the pin and the exec differ.
    if std::fs::canonicalize(path)? != path {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(file)
}

fn sha256_of(file: &mut File) -> io::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(hasher.finalize().into());
        }
        hasher.update(&buffer[..read]);
    }
}

impl HelperPin {
    /// Pins the executable as it is now. Production derives the pin from the
    /// verified bundle's capture; the facts must describe this same file.
    pub fn capture(path: &Path) -> io::Result<Self> {
        let mut file = open_pinned_executable(path)?;
        let metadata = file.metadata()?;
        Ok(HelperPin {
            path: path.to_path_buf(),
            device: metadata.dev(),
            inode: metadata.ino(),
            sha256: sha256_of(&mut file)?,
        })
    }

    /// The file at the pinned path still is the pinned object with the pinned bytes.
    pub fn verify(&self) -> io::Result<()> {
        let mut file = open_pinned_executable(&self.path)?;
        let metadata = file.metadata()?;
        if metadata.dev() != self.device
            || metadata.ino() != self.inode
            || sha256_of(&mut file)? != self.sha256
        {
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        Ok(())
    }
}

// -------------------------------------------------------------------- spawning

pub trait SpawnedHelper {
    fn identity(&self) -> ProcessIdentity;
    /// True once the child ended (this reaps it).
    fn has_exited(&mut self) -> io::Result<bool>;
}

pub trait HelperSpawner {
    fn spawn(&self, args: &[String]) -> io::Result<Box<dyn SpawnedHelper>>;
}

struct ChildHelper {
    child: std::process::Child,
    identity: ProcessIdentity,
}

impl SpawnedHelper for ChildHelper {
    fn identity(&self) -> ProcessIdentity {
        self.identity
    }
    fn has_exited(&mut self) -> io::Result<bool> {
        Ok(self.child.try_wait()?.is_some())
    }
}

/// Starts the pinned helper: identity verified immediately before the exec, a
/// cleared environment, no inherited descriptors or standard streams, and its
/// own session so the application's exit cannot signal it.
pub struct ProcessSpawner {
    pin: HelperPin,
    home: Option<PathBuf>,
    #[cfg(test)]
    test_prefix: Vec<String>,
}

impl ProcessSpawner {
    pub fn new(pin: HelperPin) -> Self {
        ProcessSpawner {
            pin,
            home: std::env::home_dir(),
            #[cfg(test)]
            test_prefix: Vec::new(),
        }
    }
}

impl HelperSpawner for ProcessSpawner {
    fn spawn(&self, args: &[String]) -> io::Result<Box<dyn SpawnedHelper>> {
        self.pin.verify()?;
        let mut command = Command::new(&self.pin.path);
        #[cfg(test)]
        command.args(&self.test_prefix);
        command
            .args(args)
            .env_clear()
            .envs(self.home.iter().map(|home| ("HOME", home)))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(if cfg!(feature = "macos-qa") {
                Stdio::inherit()
            } else {
                Stdio::null()
            });
        // SAFETY: `setsid` is async-signal-safe and touches no Rust state.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        let pid = child.id() as i32;
        let identity = match inspect_process(pid) {
            Ok(ProcessState::Running(identity)) => identity,
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::other("started helper is not inspectable"));
            }
        };
        // `spawn` returns after the exec: the running image must be the pinned path.
        if executable_path(pid)?.as_deref() != Some(self.pin.path.as_path()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("started helper is not the pinned image"));
        }
        Ok(Box::new(ChildHelper { child, identity }))
    }
}

// ------------------------------------------------------------ application side

/// Proof that the helper owns the handoff; the application may now ask to exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadyHelper {
    pub identity: ProcessIdentity,
}

pub struct AppHandoff<'a> {
    pub area: &'a dyn EngineRuntime,
    pub spawner: &'a dyn HelperSpawner,
    /// Forward authorization, rechecked before the launch and after readiness.
    pub auth: &'a mut dyn Authorizer,
    pub ready_wait: Duration,
}

impl AppHandoff<'_> {
    fn waiting_for_exit(&self, tx_id: &TxId) -> Result<(), HandoffError> {
        match self.area.read_journal() {
            Ok(Some(journal))
                if journal.tx_id == *tx_id
                    && matches!(
                        journal.phase,
                        JournalPhase::WaitingForExit
                            | JournalPhase::Installing
                            | JournalPhase::Installed
                            | JournalPhase::RollingBack
                    ) =>
            {
                Ok(())
            }
            Ok(_) => Err(HandoffError::StaleTransaction),
            Err(error) => Err(HandoffError::Storage(format!("{error:?}"))),
        }
    }

    /// Starts the helper and waits for its acknowledgement. Holds no lock at any
    /// point: the helper must be free to take `update.lock` first. On any error
    /// the caller ends the transaction with `Engine::abort_handoff`.
    pub fn launch_and_await_ready(
        &mut self,
        tx_id: &TxId,
        app: &AppProcess,
    ) -> Result<ReadyHelper, HandoffError> {
        self.auth.recheck().map_err(HandoffError::Refused)?;
        self.waiting_for_exit(tx_id)?;
        // What is recorded is what the kernel reports for that process now.
        if AppProcess::of(app.identity.pid).ok().as_ref() != Some(app) {
            return Err(HandoffError::AppIdentity);
        }
        let record = AppRecord {
            tx_id: tx_id.as_str().to_string(),
            protocol: PROTOCOL_VERSION,
            app: app.identity,
            executable: app.executable.clone(),
        };
        let bytes =
            serde_json::to_vec(&record).map_err(|e| HandoffError::Storage(e.to_string()))?;
        self.area
            .write_private_file(&app_file(tx_id), &bytes)
            .map_err(HandoffError::Storage)?;
        // A leftover acknowledgement can never stand in for a fresh one.
        self.area.remove_private_file(&ready_file(tx_id));
        let mut child = self
            .spawner
            .spawn(&helper_args(tx_id))
            .map_err(|error| HandoffError::Launch(io_text(error)))?;
        let helper = child.identity();
        let started = Instant::now();
        #[cfg(feature = "macos-qa")]
        eprintln!(
            "MACOS_UPDATE_QA_HANDOFF: helper spawned; ready_wait_ms={}",
            self.ready_wait.as_millis()
        );
        loop {
            let ack = self
                .area
                .read_private_file(&ready_file(tx_id), READY_MAX_BYTES)
                .map_err(HandoffError::Storage)?;
            if let Some(bytes) = ack {
                let ack: ReadyAck =
                    serde_json::from_slice(&bytes).map_err(|_| HandoffError::ReadyMismatch)?;
                if ack.tx_id != tx_id.as_str()
                    || ack.protocol != PROTOCOL_VERSION
                    || ack.helper != helper
                {
                    return Err(HandoffError::ReadyMismatch);
                }
                #[cfg(feature = "macos-qa")]
                eprintln!(
                    "MACOS_UPDATE_QA_HANDOFF: helper readiness acknowledged; elapsed_ms={}",
                    started.elapsed().as_millis()
                );
                break;
            }
            if child
                .has_exited()
                .map_err(|e| HandoffError::Launch(io_text(e)))?
            {
                return Err(HandoffError::HelperExited);
            }
            if started.elapsed() >= self.ready_wait {
                #[cfg(feature = "macos-qa")]
                eprintln!(
                    "MACOS_UPDATE_QA_HANDOFF: helper readiness timeout; elapsed_ms={}",
                    started.elapsed().as_millis()
                );
                return Err(HandoffError::NoReadiness);
            }
            std::thread::sleep(POLL);
        }
        // The acknowledgement is only worth something while its sender lives and
        // the transaction is still the one handed over.
        if child
            .has_exited()
            .map_err(|e| HandoffError::Launch(io_text(e)))?
        {
            return Err(HandoffError::HelperExited);
        }
        self.waiting_for_exit(tx_id)?;
        self.auth.recheck().map_err(HandoffError::Refused)?;
        Ok(ReadyHelper { identity: helper })
    }
}

// ----------------------------------------------------------------- helper side

/// The helper's [`Host`]: acknowledges the handoff and proves the exit of the
/// exact application process.
pub struct MacHost<'a> {
    area: &'a dyn EngineRuntime,
    tx_id: TxId,
    app: ProcessIdentity,
    bundle: PathBuf,
    ignore: Vec<i32>,
    exit_wait: Duration,
    staged: Fact,
}

impl<'a> MacHost<'a> {
    /// Reads the application's recorded identity for `tx_id` from the private
    /// transaction area (never from the command line). `bundle` is the target
    /// bundle's canonical path.
    pub fn from_handoff(
        area: &'a dyn EngineRuntime,
        tx_id: &TxId,
        bundle: PathBuf,
        exit_wait: Duration,
        staged: Fact,
    ) -> Result<Self, HandoffError> {
        let bytes = area
            .read_private_file(&app_file(tx_id), READY_MAX_BYTES)
            .map_err(HandoffError::Storage)?
            .ok_or(HandoffError::StaleTransaction)?;
        let record: AppRecord =
            serde_json::from_slice(&bytes).map_err(|_| HandoffError::StaleTransaction)?;
        if record.tx_id != tx_id.as_str() || record.protocol != PROTOCOL_VERSION {
            return Err(HandoffError::StaleTransaction);
        }
        // The application being waited for must be the one running from the
        // target bundle; a record naming an unrelated executable proves nothing.
        if !record.executable.starts_with(&bundle) {
            return Err(HandoffError::AppIdentity);
        }
        let own = std::process::id() as i32;
        Ok(MacHost {
            area,
            tx_id: tx_id.clone(),
            app: record.app,
            bundle,
            ignore: vec![own],
            exit_wait,
            staged,
        })
    }
}

impl Host for MacHost<'_> {
    fn now_unix(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs() as i64)
            .unwrap_or(0)
    }

    /// "Running" unless the exact application process is proven gone *and* no
    /// same-user process executes from the target bundle. Every failed look
    /// counts as running.
    fn aum_running(&self) -> bool {
        match has_exited(&self.app) {
            Ok(true) => {}
            Ok(false) => {
                #[cfg(feature = "macos-qa")]
                qa_helper_wait_diagnostic(&format!(
                    "recorded AUM process pid={} start={}.{} is still running",
                    self.app.pid, self.app.start_sec, self.app.start_usec
                ));
                return true;
            }
            Err(_error) => {
                #[cfg(feature = "macos-qa")]
                qa_helper_wait_diagnostic(&format!(
                    "could not inspect recorded AUM process pid={}: {}",
                    self.app.pid, _error
                ));
                return true;
            }
        }
        match processes_executing_from(&self.bundle, &self.ignore) {
            Ok(found) if found.is_empty() => {
                #[cfg(feature = "macos-qa")]
                qa_crash_before_install();
                false
            }
            Ok(_found) => {
                #[cfg(feature = "macos-qa")]
                qa_helper_wait_diagnostic(&format!(
                    "other same-user process(es) still execute from target bundle: {:?}",
                    _found
                        .iter()
                        .map(|identity| identity.pid)
                        .collect::<Vec<_>>()
                ));
                true
            }
            Err(_error) => {
                #[cfg(feature = "macos-qa")]
                qa_helper_wait_diagnostic(&format!(
                    "could not enumerate target-bundle processes: {}",
                    _error
                ));
                true
            }
        }
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }

    fn staged_intact(&self) -> Fact {
        self.staged
    }

    fn exit_wait(&self) -> Duration {
        self.exit_wait
    }

    fn helper_ready(&self, tx_id: &TxId) -> Result<(), String> {
        // The exit proof below belongs to the application recorded for one
        // transaction. If the journal now names another one (replaced between
        // the application's handoff and this helper's ownership), nothing is
        // acknowledged and nothing is installed.
        if *tx_id != self.tx_id {
            return Err("the journal names a different transaction than the handoff".into());
        }
        let helper = own_identity().map_err(io_text)?;
        let ack = ReadyAck {
            tx_id: tx_id.as_str().to_string(),
            protocol: PROTOCOL_VERSION,
            helper,
        };
        let bytes = serde_json::to_vec(&ack).map_err(|e| e.to_string())?;
        self.area.write_private_file(&ready_file(tx_id), &bytes)
    }
}

#[cfg(feature = "macos-qa")]
fn qa_helper_wait_diagnostic(reason: &str) {
    static LAST: std::sync::OnceLock<std::sync::Mutex<(Instant, String)>> =
        std::sync::OnceLock::new();
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let now = Instant::now();
    let start = START.get_or_init(Instant::now);
    let state =
        LAST.get_or_init(|| std::sync::Mutex::new((now - Duration::from_secs(10), String::new())));
    if let Ok(mut state) = state.lock()
        && (state.1 != reason || now.duration_since(state.0) >= Duration::from_secs(5))
    {
        eprintln!(
            "MACOS_UPDATE_QA_HELPER_WAIT: elapsed_since_first_probe_ms={} {reason}",
            start.elapsed().as_millis()
        );
        *state = (now, reason.to_owned());
    }
}

/// Bounded wait for the helper's readiness acknowledgement, shared by the
/// normal handoff and startup recovery. A physical Intel update measured about
/// 8.2 s, so a shorter recovery-only bound would time out on a healthy start.
pub const HELPER_READY_WAIT: Duration = Duration::from_secs(15);

/// Updater QA only (the `macos-qa` feature is never part of a distribution
/// build): when the one-shot marker exists in the per-user temporary directory,
/// the helper ends abruptly (as SIGKILL would) right after the application has
/// exited and before it touches the bundle, leaving an unfinished journal for
/// the startup recovery to take over. The marker is removed first, so only this
/// one helper dies and the recovery helper proceeds normally.
#[cfg(feature = "macos-qa")]
fn qa_crash_before_install() {
    let marker = std::env::temp_dir().join("aum-qa-crash-helper-before-install");
    if marker.exists() && std::fs::remove_file(&marker).is_ok() {
        eprintln!("MACOS_UPDATE_QA_HELPER: crashing before install (one-shot QA marker)");
        unsafe { libc::_exit(137) };
    }
}

/// Relaunches the exact app executable from the installed bundle and records
/// its PID/start-time and signed identity for transaction-bound health checks.
pub struct MacRelauncher<'a> {
    area: &'a dyn EngineRuntime,
    tx_id: TxId,
    bundle: PathBuf,
    launched: Option<ProcessIdentity>,
    /// False after a `stop` that could not prove the process gone.
    stop_confirmed: bool,
}

impl<'a> MacRelauncher<'a> {
    pub fn new(area: &'a dyn EngineRuntime, tx_id: TxId, bundle: PathBuf) -> Self {
        Self {
            area,
            tx_id,
            bundle,
            launched: None,
            stop_confirmed: true,
        }
    }
}

impl Relauncher for MacRelauncher<'_> {
    fn launch(&mut self) -> Result<(), String> {
        self.stop();
        if !self.stop_confirmed {
            return Err("the previously launched process could not be confirmed gone".into());
        }
        let (bundle_id, team_id, designated_requirement) =
            crate::macos_update_runtime::MacOps::trusted_self_identity()
                .map_err(|error| error.to_string())?;
        crate::macos_update_runtime::MacOps::verify_bundle_identity(
            &self.bundle,
            &bundle_id,
            &team_id,
            &designated_requirement,
        )
        .map_err(|error| error.to_string())?;
        // Use LaunchServices for normal macOS bundle launch and Gatekeeper
        // behavior. The update helper itself is excluded while finding the
        // relaunched app process.
        let mut open = Command::new("/usr/bin/open");
        open.arg("-n").arg("-a").arg(&self.bundle).arg("--args");
        if cfg!(feature = "macos-qa") {
            open.args(["--qa-isolated", "--empty"]);
        }
        let status = open.status().map_err(|error| error.to_string())?;
        if !status.success() {
            return Err(format!("LaunchServices returned {status}"));
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        let helper_pid = std::process::id() as i32;
        let (child, executable) = loop {
            let candidates = processes_executing_from(&self.bundle, &[helper_pid])
                .map_err(|error| error.to_string())?;
            let mut found = None;
            for identity in candidates {
                if let Ok(app) = AppProcess::of(identity.pid)
                    && app.identity == identity
                    && app.executable.starts_with(&self.bundle)
                    && app
                        .executable
                        .file_name()
                        .is_some_and(|name| name == "agent-usage-monitor")
                {
                    found = Some((identity, app.executable));
                    break;
                }
            }
            if let Some((identity, executable)) = found {
                break (identity, executable);
            }
            if Instant::now() >= deadline {
                return Err("LaunchServices did not start the updated AUM bundle".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let evidence = (|| -> Result<HealthProcessEvidence, String> {
            let app = AppProcess::of(child.pid).map_err(|error| error.to_string())?;
            if app.executable != executable || app.identity != child {
                return Err("relaunched process does not execute the pinned bundle binary".into());
            }
            let health = HealthProcessEvidence {
                pid: app.identity.pid,
                start_sec: app.identity.start_sec,
                start_usec: app.identity.start_usec,
                executable: app.executable.clone(),
                bundle_id,
                team_id,
                designated_requirement,
            };
            Ok(health)
        })();
        let health = match evidence {
            Ok(evidence) => evidence,
            Err(error) => {
                return Err(error);
            }
        };
        let name = format!("health-launch-{}.json", self.tx_id.as_str());
        let bytes = match serde_json::to_vec(&health) {
            Ok(bytes) => bytes,
            Err(error) => {
                return Err(error.to_string());
            }
        };
        self.area.write_private_file(&name, &bytes)?;
        self.launched = Some(child);
        Ok(())
    }

    fn alive(&mut self) -> bool {
        self.launched.is_some_and(|identity| {
            matches!(inspect_process(identity.pid), Ok(ProcessState::Running(current)) if current == identity)
        })
    }

    fn stop(&mut self) {
        self.stop_confirmed = match self.launched.take() {
            Some(identity) => {
                let gone = terminate_identity(identity, STOP_TERM_WAIT, STOP_KILL_WAIT);
                if !gone {
                    // Keep tracking it: a later stop must not report success.
                    self.launched = Some(identity);
                }
                gone
            }
            None => true,
        };
    }

    fn stopped(&mut self) -> bool {
        self.stop_confirmed
    }
}

/// How long the helper waits for a relaunched process to leave after SIGTERM
/// and then after SIGKILL. Both waits are bounded: a process stuck in the
/// kernel (or one that cannot be inspected) must not hang the helper, because
/// the rollback that follows `stop` is what restores the previous version.
const STOP_TERM_WAIT: Duration = Duration::from_secs(5);
const STOP_KILL_WAIT: Duration = Duration::from_secs(5);

/// Returns true when the exact process is gone afterwards.
fn terminate_identity(identity: ProcessIdentity, term_wait: Duration, kill_wait: Duration) -> bool {
    if !process_identity_running(identity) {
        return true;
    }
    unsafe { libc::kill(identity.pid, libc::SIGTERM) };
    if wait_until_gone(identity, term_wait) {
        return true;
    }
    unsafe { libc::kill(identity.pid, libc::SIGKILL) };
    wait_until_gone(identity, kill_wait)
}

fn wait_until_gone(identity: ProcessIdentity, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while process_identity_running(identity) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

fn process_identity_running(identity: ProcessIdentity) -> bool {
    match inspect_process(identity.pid) {
        Ok(ProcessState::Running(current)) => current == identity,
        Ok(ProcessState::Gone | ProcessState::Zombie) => false,
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos_update_runtime::MacUpdateRuntime;
    use crate::shared_update_engine::{
        ChannelOps, Engine, Faults, Outcome, Relauncher, SetupRequest, TxError, report_health_in,
    };
    use agent_usage_monitor_core::update::{Channel, FailureKind, Journal};
    use std::os::unix::fs::PermissionsExt;
    use std::process::Child;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    const OLD: &str = "0.4.1";
    const NEW: &str = "0.4.2";
    const TX_A: &str = "123e4567e89b42d3a456426614174001";
    const TX_B: &str = "123e4567e89b42d3a456426614174002";
    const NOW: i64 = 1_700_000_000;

    fn tx(text: &str) -> TxId {
        TxId::new(text).unwrap()
    }

    fn channel() -> Channel {
        if cfg!(target_arch = "aarch64") {
            Channel::MacDmgArm64
        } else {
            Channel::MacDmgIntel
        }
    }

    #[test]
    fn protocol_1_files_keep_their_names_and_wire_shape() {
        // The application (older build) writes the record and reads the acknowledgement.
        const APP_RECORD: &str = r#"{"tx_id":"123e4567e89b42d3a456426614174001","protocol":1,"app":{"pid":4242,"start_sec":1700000000,"start_usec":5},"executable":"/Applications/Agent Usage Monitor.app/Contents/MacOS/agent-usage-monitor"}"#;
        const READY_ACK: &str = r#"{"tx_id":"123e4567e89b42d3a456426614174001","protocol":1,"helper":{"pid":4343,"start_sec":1700000001,"start_usec":7}}"#;

        assert_eq!(app_file(&tx(TX_A)), format!("handoff-app-{TX_A}.json"));
        assert_eq!(ready_file(&tx(TX_A)), format!("handoff-ready-{TX_A}.json"));
        let record: AppRecord = serde_json::from_str(APP_RECORD).unwrap();
        assert_eq!(
            (record.tx_id.as_str(), record.protocol, record.app.pid),
            (TX_A, 1, 4242)
        );
        assert_eq!(serde_json::to_string(&record).unwrap(), APP_RECORD);
        let ack: ReadyAck = serde_json::from_str(READY_ACK).unwrap();
        assert_eq!(
            (ack.tx_id.as_str(), ack.protocol, ack.helper.pid),
            (TX_A, 1, 4343)
        );
        assert_eq!(serde_json::to_string(&ack).unwrap(), READY_ACK);
        assert!(
            serde_json::from_str::<AppRecord>(
                &APP_RECORD.replace("\"protocol\"", "\"future\":1,\"protocol\"")
            )
            .is_err()
        );
    }

    struct Lab {
        _temp: tempfile::TempDir,
        root: PathBuf,
        update: PathBuf,
    }

    impl Lab {
        fn new() -> Self {
            Self::with_phase(JournalPhase::WaitingForExit)
        }

        fn with_phase(phase: JournalPhase) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(temp.path()).unwrap();
            let update = root.join("update");
            let (runtime, _staging) = MacUpdateRuntime::create_update_tree(&update).unwrap();
            let mut journal = Journal::new(channel(), OLD, NEW, tx(TX_A), NOW).unwrap();
            journal.record_staged().unwrap();
            journal.advance(JournalPhase::Verified, NOW).unwrap();
            journal.record_backup(true).unwrap();
            if phase == JournalPhase::Verified {
                runtime.write_journal(&journal).unwrap();
            } else {
                journal.advance(JournalPhase::Prepared, NOW + 1).unwrap();
                if phase != JournalPhase::Prepared {
                    journal
                        .advance(JournalPhase::WaitingForExit, NOW + 2)
                        .unwrap();
                }
                if phase == JournalPhase::Installing {
                    journal.advance(JournalPhase::Installing, NOW + 3).unwrap();
                }
                runtime.write_journal(&journal).unwrap();
            }
            drop(runtime.lock_gate(Duration::ZERO).unwrap());
            Lab {
                _temp: temp,
                root,
                update,
            }
        }

        fn runtime(&self) -> MacUpdateRuntime {
            MacUpdateRuntime::open(&self.update).unwrap()
        }

        fn journal_bytes(&self) -> Vec<u8> {
            std::fs::read(self.update.join("journal.json")).unwrap()
        }

        fn phase(&self) -> JournalPhase {
            self.runtime().read_journal().unwrap().unwrap().phase
        }

        /// Whether the gate can be taken. It waits briefly: a test running in
        /// parallel in this process can hold a copy of the lock descriptor for
        /// the instant between its `fork` and `exec`. A gate that is really still
        /// held stays held and fails after the wait.
        fn gate_is_free(&self) -> bool {
            self.runtime().lock_gate(Duration::from_secs(5)).is_ok()
        }

        fn bundle(&self) -> PathBuf {
            self.root.join("Target.app")
        }

        fn app_executable(&self) -> PathBuf {
            self.bundle().join("Contents/MacOS/AgentUsageMonitor")
        }

        /// A real, idle process executing from this lab's target bundle.
        fn app(&self) -> (Proc, AppProcess) {
            let exe = self.app_executable();
            if !exe.exists() {
                signed_copy(&stand_in(), &exe);
            }
            let child = Proc::new(Command::new(&exe).arg("120").spawn().unwrap());
            let app = AppProcess::of(child.id() as i32).unwrap();
            (child, app)
        }

        fn record_app(&self, tx_text: &str, app: &AppProcess) {
            let record = AppRecord {
                tx_id: tx_text.into(),
                protocol: PROTOCOL_VERSION,
                app: app.identity,
                executable: app.executable.clone(),
            };
            self.runtime()
                .write_private_file(
                    &app_file(&tx(tx_text)),
                    &serde_json::to_vec(&record).unwrap(),
                )
                .unwrap();
        }
    }

    #[derive(Default)]
    struct Counters {
        installs: AtomicUsize,
        restores: AtomicUsize,
    }

    struct FakeOps {
        counters: Arc<Counters>,
        new_installed: bool,
        /// When set, `run_install` announces itself here and then never returns
        /// (the process is killed from outside).
        hang_marker: Option<PathBuf>,
    }

    impl FakeOps {
        fn new(counters: &Arc<Counters>) -> Self {
            FakeOps {
                counters: counters.clone(),
                new_installed: false,
                hang_marker: None,
            }
        }
    }

    impl ChannelOps for FakeOps {
        fn app_present(&self) -> bool {
            true
        }
        fn installed_version(&self) -> Result<Option<String>, TxError> {
            Ok(Some(if self.new_installed { NEW } else { OLD }.into()))
        }
        fn create_backup(&mut self, _: &Journal, _: &mut Faults) -> Result<(), TxError> {
            Ok(())
        }
        fn remove_backup(&self, _: &Journal) {}
        fn backup_loadable(&self, _: &Journal) -> Result<bool, TxError> {
            Ok(true)
        }
        fn restore_backup(&mut self, _: &Journal, _: &mut Faults) -> Result<(), TxError> {
            self.counters.restores.fetch_add(1, Ordering::SeqCst);
            self.new_installed = false;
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
            if let Some(marker) = &self.hang_marker {
                std::fs::write(marker, b"installing")
                    .map_err(|e| TxError::Backup(e.to_string()))?;
                std::thread::sleep(Duration::from_secs(600));
            }
            self.new_installed = true;
            Ok(0)
        }
    }

    struct Allow;

    impl Authorizer for Allow {
        fn recheck(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    /// Fails from the `n`-th recheck on.
    struct DenyFrom {
        calls: usize,
        from: usize,
    }

    impl Authorizer for DenyFrom {
        fn recheck(&mut self) -> Result<(), String> {
            self.calls += 1;
            if self.calls >= self.from {
                Err("consent revoked".into())
            } else {
                Ok(())
            }
        }
    }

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

    /// Runs the real `Engine::run_helper` with the real `MacHost` against `update`.
    fn run_real_helper(
        update: &Path,
        host_tx: &TxId,
        bundle: PathBuf,
        counters: &Arc<Counters>,
        exit_wait: Duration,
    ) -> Result<Outcome, TxError> {
        run_real_helper_with_faults(update, host_tx, bundle, counters, exit_wait, Faults::none())
    }

    fn run_real_helper_with_faults(
        update: &Path,
        host_tx: &TxId,
        bundle: PathBuf,
        counters: &Arc<Counters>,
        exit_wait: Duration,
        mut faults: Faults,
    ) -> Result<Outcome, TxError> {
        let runtime = MacUpdateRuntime::open(update).unwrap();
        let host = MacHost::from_handoff(&runtime, host_tx, bundle, exit_wait, Fact::Yes)
            .map_err(|e| TxError::Backup(format!("{e:?}")))?;
        let mut launcher = NewApp(&runtime);
        let mut auth = Allow;
        let mut engine = Engine {
            area: &runtime,
            ops: Box::new(FakeOps::new(counters)),
            auth: &mut auth,
            host: &host,
            launcher: &mut launcher,
            faults: &mut faults,
        };
        engine.run_helper()
    }

    /// The helper as a thread of this process: real `run_helper`, real `MacHost`.
    struct ThreadSpawner {
        update: PathBuf,
        bundle: PathBuf,
        counters: Arc<Counters>,
        exit_wait: Duration,
        spawns: Arc<AtomicUsize>,
        handles: Mutex<Vec<JoinHandle<Result<Outcome, TxError>>>>,
    }

    struct ThreadChild {
        identity: ProcessIdentity,
        done: Arc<AtomicBool>,
    }

    impl SpawnedHelper for ThreadChild {
        fn identity(&self) -> ProcessIdentity {
            self.identity
        }
        fn has_exited(&mut self) -> io::Result<bool> {
            Ok(self.done.load(Ordering::SeqCst))
        }
    }

    impl HelperSpawner for ThreadSpawner {
        fn spawn(&self, args: &[String]) -> io::Result<Box<dyn SpawnedHelper>> {
            self.spawns.fetch_add(1, Ordering::SeqCst);
            let tx_id = parse_helper_args(args).map_err(|e| io::Error::other(format!("{e:?}")))?;
            let (update, bundle, counters, exit_wait) = (
                self.update.clone(),
                self.bundle.clone(),
                self.counters.clone(),
                self.exit_wait,
            );
            let done = Arc::new(AtomicBool::new(false));
            let flag = done.clone();
            let handle = std::thread::spawn(move || {
                let outcome = run_real_helper(&update, &tx_id, bundle, &counters, exit_wait);
                flag.store(true, Ordering::SeqCst);
                outcome
            });
            self.handles.lock().unwrap().push(handle);
            Ok(Box::new(ThreadChild {
                identity: own_identity()?,
                done,
            }))
        }
    }

    impl ThreadSpawner {
        fn new(lab: &Lab, counters: &Arc<Counters>, exit_wait: Duration) -> Self {
            ThreadSpawner {
                update: lab.update.clone(),
                bundle: lab.bundle(),
                counters: counters.clone(),
                exit_wait,
                spawns: Arc::new(AtomicUsize::new(0)),
                handles: Mutex::new(Vec::new()),
            }
        }

        fn join(&self) -> Vec<Result<Outcome, TxError>> {
            self.handles
                .lock()
                .unwrap()
                .drain(..)
                .map(|handle| handle.join().unwrap())
                .collect()
        }
    }

    impl<F> HelperSpawner for F
    where
        F: Fn(&[String]) -> io::Result<Box<dyn SpawnedHelper>>,
    {
        fn spawn(&self, args: &[String]) -> io::Result<Box<dyn SpawnedHelper>> {
            self(args)
        }
    }

    struct Scripted {
        identity: ProcessIdentity,
        exited: bool,
    }

    impl SpawnedHelper for Scripted {
        fn identity(&self) -> ProcessIdentity {
            self.identity
        }
        fn has_exited(&mut self) -> io::Result<bool> {
            Ok(self.exited)
        }
    }

    /// A real, idle process standing in for the application.
    fn spawn_app() -> (Proc, ProcessIdentity) {
        let child = Proc::new(Command::new("/bin/sleep").arg("120").spawn().unwrap());
        let identity = match inspect_process(child.id() as i32).unwrap() {
            ProcessState::Running(identity) => identity,
            other => panic!("app stand-in is not running: {other:?}"),
        };
        (child, identity)
    }

    /// A child process that is killed and reaped when dropped, so a failing
    /// assertion cannot leak an idle stand-in process.
    struct Proc(Option<Child>);

    impl Proc {
        fn new(child: Child) -> Self {
            Proc(Some(child))
        }
        fn id(&self) -> u32 {
            self.0.as_ref().unwrap().id()
        }
    }

    impl Drop for Proc {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    /// Kills a process by PID when dropped (helpers started by the spawner
    /// under test are not `Child` handles we own).
    struct PidKill(i32);

    impl Drop for PidKill {
        fn drop(&mut self) {
            let _ = unsafe { libc::kill(self.0, libc::SIGKILL) };
        }
    }

    /// The spawner must refuse; if it starts anything, that is killed.
    fn spawn_is_refused(spawner: &ProcessSpawner) -> bool {
        match spawner.spawn(&helper_args(&tx(TX_A))) {
            Ok(child) => {
                let _guard = PidKill(child.identity().pid);
                false
            }
            Err(_) => true,
        }
    }

    fn kill(process: Proc) {
        drop(process);
    }

    fn handoff<'a>(
        runtime: &'a MacUpdateRuntime,
        spawner: &'a dyn HelperSpawner,
        auth: &'a mut dyn Authorizer,
        ready_wait: Duration,
    ) -> AppHandoff<'a> {
        AppHandoff {
            area: runtime,
            spawner,
            auth,
            ready_wait,
        }
    }

    fn abort(lab: &Lab, tx_id: &TxId) -> Result<Outcome, TxError> {
        let runtime = lab.runtime();
        let counters = Arc::new(Counters::default());
        let host = TestHost;
        let mut launcher = NewApp(&runtime);
        let mut auth = Allow;
        let mut faults = Faults::none();
        let mut engine = Engine {
            area: &runtime,
            ops: Box::new(FakeOps::new(&counters)),
            auth: &mut auth,
            host: &host,
            launcher: &mut launcher,
            faults: &mut faults,
        };
        engine.abort_handoff(tx_id)
    }

    struct TestHost;

    impl Host for TestHost {
        fn now_unix(&self) -> i64 {
            NOW + 10
        }
        fn aum_running(&self) -> bool {
            false
        }
        fn sleep(&self, _: Duration) {}
        fn staged_intact(&self) -> Fact {
            Fact::Yes
        }
    }

    // ------------------------------------------------------------ arguments

    #[test]
    fn helper_arguments_are_exactly_protocol_and_tx_id() {
        let good = helper_args(&tx(TX_A));
        assert_eq!(parse_helper_args(&good).unwrap(), tx(TX_A));
        let mut extra = good.clone();
        extra.push("/Applications/Evil.app".into());
        assert!(parse_helper_args(&extra).is_err());
        assert!(parse_helper_args(&good[..4]).is_err());
        let mut reordered = good.clone();
        reordered.swap(1, 3);
        assert!(parse_helper_args(&reordered).is_err());
        let mut other_protocol = good.clone();
        other_protocol[2] = "2".into();
        assert!(parse_helper_args(&other_protocol).is_err());
        let mut forged = good.clone();
        forged[4] = "../../etc/passwd".into();
        assert!(parse_helper_args(&forged).is_err());
        let mut flag = good;
        flag[0] = "--apply-update".into();
        assert!(parse_helper_args(&flag).is_err());
    }

    // ---------------------------------------------------------- exit proof

    #[test]
    fn exit_proof_is_bound_to_pid_and_start_time() {
        let (child, identity) = spawn_app();
        assert!(!has_exited(&identity).unwrap());
        // PID reuse: the same PID is alive, but it is not the recorded process.
        let reused = ProcessIdentity {
            start_usec: identity.start_usec ^ 1,
            ..identity
        };
        let shifted = ProcessIdentity {
            start_sec: identity.start_sec + 1,
            ..identity
        };
        assert!(has_exited(&reused).unwrap());
        assert!(has_exited(&shifted).unwrap());
        kill(child);
        assert!(has_exited(&identity).unwrap());
        // A PID that never existed is gone, not "unknown".
        assert!(
            has_exited(&ProcessIdentity {
                pid: i32::MAX - 7,
                start_sec: 1,
                start_usec: 1
            })
            .unwrap()
        );
    }

    /// An idle stand-in executable for an application or helper process.
    ///
    /// System tools such as `/bin/sleep` are arm64e platform binaries on Apple
    /// Silicon: a re-signed copy of one is killed by the kernel at launch, so the
    /// tests build one tiny plain executable once per test run and copy that.
    fn stand_in() -> String {
        use std::sync::OnceLock;
        static BUILT: OnceLock<PathBuf> = OnceLock::new();
        BUILT
            .get_or_init(|| {
                let dir = std::env::temp_dir().join(format!("aum-stand-in-{}", std::process::id()));
                std::fs::create_dir_all(&dir).unwrap();
                let source = dir.join("idle.c");
                std::fs::write(
                    &source,
                    "#include <unistd.h>\nint main(void){for(;;)sleep(120);}\n",
                )
                .unwrap();
                let binary = dir.join("idle");
                let output = Command::new("/usr/bin/cc")
                    .arg(&source)
                    .arg("-o")
                    .arg(&binary)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                binary
            })
            .to_str()
            .unwrap()
            .to_string()
    }

    fn signed_copy(source: &str, destination: &Path) {
        std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
        std::fs::copy(source, destination).unwrap();
        std::fs::set_permissions(destination, std::fs::Permissions::from_mode(0o755)).unwrap();
        let status = Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(destination)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
    }

    #[test]
    fn processes_executing_from_the_target_bundle_are_found_and_others_are_not() {
        let lab = Lab::new();
        let exe = lab.bundle().join("Contents/MacOS/AgentUsageMonitor");
        signed_copy(&stand_in(), &exe);
        let outside = lab.root.join("outside/sleep");
        signed_copy(&stand_in(), &outside);
        let inside_child = Proc::new(Command::new(&exe).arg("120").spawn().unwrap());
        let outside_child = Proc::new(Command::new(&outside).arg("120").spawn().unwrap());
        let inside_pid = inside_child.id() as i32;
        let outside_pid = outside_child.id() as i32;
        let candidate_pids = [inside_pid, outside_pid];
        let found = processes_executing_from_by_pid(&lab.bundle(), &candidate_pids, &[]).unwrap();
        assert_eq!(
            found.iter().map(|p| p.pid).collect::<Vec<_>>(),
            [inside_pid]
        );
        assert!(
            processes_executing_from_by_pid(&lab.bundle(), &candidate_pids, &[inside_pid])
                .unwrap()
                .is_empty()
        );
        kill(inside_child);
        kill(outside_child);
        assert!(
            processes_executing_from_by_pid(&lab.bundle(), &candidate_pids, &[])
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn production_discovery_reports_nothing_for_a_bundle_no_registered_app_runs_from() {
        // Production discovery asks LaunchServices for AUM-registered
        // applications. A plain process executing from the bundle path (like
        // the short-lived `Helpers/agent-usage-monitor-claude-bridge`) is not
        // registered and is deliberately not reported (M1); a registered AUM
        // elsewhere does not execute from this bundle. The answer is empty and
        // never an error.
        let lab = Lab::new();
        let exe = lab.bundle().join("Contents/MacOS/AgentUsageMonitor");
        signed_copy(&stand_in(), &exe);
        let child = Proc::new(Command::new(&exe).arg("120").spawn().unwrap());
        assert!(
            processes_executing_from(&lab.bundle(), &[])
                .unwrap()
                .is_empty()
        );
        assert!(
            processes_executing_from(&lab.bundle(), &[child.id() as i32])
                .unwrap()
                .is_empty()
        );
        kill(child);
    }

    #[test]
    fn terminate_escalates_to_sigkill_for_a_process_that_ignores_sigterm() {
        let child = Proc::new(
            Command::new("/bin/sh")
                .args(["-c", "trap '' TERM; exec /bin/sleep 120"])
                .spawn()
                .unwrap(),
        );
        // Let the shell install the trap and exec before signalling.
        std::thread::sleep(Duration::from_millis(300));
        let identity = match inspect_process(child.id() as i32).unwrap() {
            ProcessState::Running(identity) => identity,
            other => panic!("stand-in is not running: {other:?}"),
        };
        let started = Instant::now();
        assert!(terminate_identity(
            identity,
            Duration::from_millis(300),
            Duration::from_secs(5)
        ));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(!process_identity_running(identity));
        kill(child);
    }

    #[test]
    fn waiting_for_a_process_to_leave_is_bounded() {
        let (child, identity) = spawn_app();
        let started = Instant::now();
        assert!(!wait_until_gone(identity, Duration::from_millis(150)));
        assert!(started.elapsed() < Duration::from_secs(2));
        kill(child);
    }

    #[test]
    fn host_reports_the_recorded_process_until_its_identity_is_gone() {
        let lab = Lab::new();
        let runtime = lab.runtime();
        let (app, identity) = lab.app();
        lab.record_app(TX_A, &identity);
        let host = MacHost::from_handoff(
            &runtime,
            &tx(TX_A),
            lab.bundle(),
            Duration::from_secs(1),
            Fact::Yes,
        )
        .unwrap();
        assert!(host.aum_running(), "the recorded process is alive");
        kill(app);
        assert!(!host.aum_running(), "the recorded process is gone");
    }

    #[test]
    fn host_refuses_a_missing_forged_or_foreign_handoff_record() {
        let lab = Lab::new();
        let runtime = lab.runtime();
        let from = |tx_id: &TxId| {
            MacHost::from_handoff(&runtime, tx_id, lab.bundle(), Duration::ZERO, Fact::Yes).err()
        };
        assert_eq!(from(&tx(TX_A)), Some(HandoffError::StaleTransaction));
        let (app, identity) = lab.app();
        let record = |tx_text: &str, protocol: u32| AppRecord {
            tx_id: tx_text.into(),
            protocol,
            app: identity.identity,
            executable: identity.executable.clone(),
        };
        // Recorded for another transaction.
        runtime
            .write_private_file(
                &app_file(&tx(TX_A)),
                &serde_json::to_vec(&record(TX_B, PROTOCOL_VERSION)).unwrap(),
            )
            .unwrap();
        assert_eq!(from(&tx(TX_A)), Some(HandoffError::StaleTransaction));
        // Another protocol version.
        runtime
            .write_private_file(
                &app_file(&tx(TX_A)),
                &serde_json::to_vec(&record(TX_A, 9)).unwrap(),
            )
            .unwrap();
        assert_eq!(from(&tx(TX_A)), Some(HandoffError::StaleTransaction));
        // Garbage.
        runtime
            .write_private_file(&app_file(&tx(TX_A)), b"{\"unknown\":1}")
            .unwrap();
        assert_eq!(from(&tx(TX_A)), Some(HandoffError::StaleTransaction));
        // A record naming a process that does not execute from the target
        // bundle (a forged "application") is refused outright.
        let foreign = AppRecord {
            executable: PathBuf::from("/bin/sleep"),
            ..record(TX_A, PROTOCOL_VERSION)
        };
        runtime
            .write_private_file(&app_file(&tx(TX_A)), &serde_json::to_vec(&foreign).unwrap())
            .unwrap();
        assert_eq!(from(&tx(TX_A)), Some(HandoffError::AppIdentity));
        kill(app);
    }

    // ----------------------------------------------------------- handoff

    #[test]
    fn readiness_is_acknowledged_while_the_helper_owns_the_gate_and_the_app_holds_nothing() {
        let lab = Lab::new();
        let runtime = lab.runtime();
        let counters = Arc::new(Counters::default());
        let spawner = ThreadSpawner::new(&lab, &counters, Duration::from_secs(20));
        let (app, app_identity) = lab.app();
        let mut auth = Allow;
        let started = Instant::now();
        let ready = handoff(&runtime, &spawner, &mut auth, Duration::from_secs(10))
            .launch_and_await_ready(&tx(TX_A), &app_identity)
            .unwrap();
        assert_eq!(ready.identity, own_identity().unwrap());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "no mutual waiting between app and helper"
        );
        // The helper owns the single gate and waits for the application's exit;
        // the application never needed (or held) it to get the acknowledgement.
        assert!(!lab.gate_is_free());
        assert_eq!(lab.phase(), JournalPhase::WaitingForExit);
        assert_eq!(counters.installs.load(Ordering::SeqCst), 0);
        // Only the proven exit lets the helper install.
        kill(app);
        let outcomes = spawner.join();
        assert!(matches!(outcomes.as_slice(), [Ok(Outcome::Healthy)]));
        assert_eq!(counters.installs.load(Ordering::SeqCst), 1);
        assert_eq!(lab.phase(), JournalPhase::Healthy);
    }

    #[test]
    fn helper_never_installs_while_the_exact_app_process_is_alive() {
        let lab = Lab::new();
        let runtime = lab.runtime();
        let counters = Arc::new(Counters::default());
        let spawner = ThreadSpawner::new(&lab, &counters, Duration::from_millis(600));
        let (app, app_identity) = lab.app();
        let mut auth = Allow;
        handoff(&runtime, &spawner, &mut auth, Duration::from_secs(10))
            .launch_and_await_ready(&tx(TX_A), &app_identity)
            .unwrap();
        // The bounded wait expires with the app still alive: refuse, no swap.
        let outcomes = spawner.join();
        assert!(
            matches!(
                outcomes.as_slice(),
                [Ok(Outcome::Failed(FailureKind::Prepare))]
            ),
            "{outcomes:?}"
        );
        assert_eq!(counters.installs.load(Ordering::SeqCst), 0);
        assert_eq!(counters.restores.load(Ordering::SeqCst), 0);
        assert_eq!(lab.phase(), JournalPhase::Failed);
        kill(app);
    }

    #[test]
    fn a_reused_pid_does_not_stand_in_for_the_app_and_a_live_stranger_does_not_block() {
        let lab = Lab::new();
        let counters = Arc::new(Counters::default());
        // The record names an application that is gone. Its PID now belongs to
        // a different live process (here: same PID, other start time), which
        // executes from elsewhere. Neither blocks the install nor counts as
        // the application.
        let (stranger, stranger_identity) = spawn_app();
        let stale = AppProcess {
            identity: ProcessIdentity {
                start_usec: stranger_identity.start_usec ^ 1,
                ..stranger_identity
            },
            executable: lab.app_executable(),
        };
        lab.record_app(TX_A, &stale);
        let outcome = run_real_helper(
            &lab.update,
            &tx(TX_A),
            lab.bundle(),
            &counters,
            Duration::from_secs(20),
        );
        assert!(matches!(outcome, Ok(Outcome::Healthy)), "{outcome:?}");
        assert_eq!(counters.installs.load(Ordering::SeqCst), 1);
        kill(stranger);
    }

    #[test]
    fn a_recorded_process_still_running_blocks_the_install_without_mutation() {
        let lab = Lab::new();
        let (app, app_process) = lab.app();
        lab.record_app(TX_A, &app_process);
        // The exact recorded application remains alive, so the helper must
        // refuse to prepare without touching the installation.
        let before = lab.journal_bytes();
        let counters = Arc::new(Counters::default());
        let outcome = run_real_helper(
            &lab.update,
            &tx(TX_A),
            lab.bundle(),
            &counters,
            Duration::from_millis(600),
        );
        assert!(
            matches!(outcome, Ok(Outcome::Failed(FailureKind::Prepare))),
            "{outcome:?}"
        );
        assert_eq!(counters.installs.load(Ordering::SeqCst), 0);
        assert_eq!(counters.restores.load(Ordering::SeqCst), 0);
        assert_ne!(
            lab.journal_bytes(),
            before,
            "only the journal records the refusal"
        );
        assert_eq!(lab.phase(), JournalPhase::Failed);
        kill(app);
    }

    #[test]
    fn a_launch_naming_another_process_as_the_app_is_refused_before_any_spawn() {
        let lab = Lab::new();
        let runtime = lab.runtime();
        let spawns = Arc::new(AtomicUsize::new(0));
        let counted = spawns.clone();
        let spawner = move |_: &[String]| -> io::Result<Box<dyn SpawnedHelper>> {
            counted.fetch_add(1, Ordering::SeqCst);
            Err(io::Error::other("must not be called"))
        };
        let (app, genuine) = lab.app();
        let mut auth = Allow;
        let wrong_start = AppProcess {
            identity: ProcessIdentity {
                start_usec: genuine.identity.start_usec ^ 1,
                ..genuine.identity
            },
            ..genuine.clone()
        };
        let wrong_exe = AppProcess {
            executable: PathBuf::from("/bin/sleep"),
            ..genuine.clone()
        };
        for claimed in [wrong_start, wrong_exe] {
            assert_eq!(
                handoff(&runtime, &spawner, &mut auth, Duration::from_secs(1))
                    .launch_and_await_ready(&tx(TX_A), &claimed)
                    .err(),
                Some(HandoffError::AppIdentity)
            );
        }
        assert_eq!(spawns.load(Ordering::SeqCst), 0);
        kill(app);
    }

    #[test]
    fn launch_failure_leaves_a_recoverable_journal_and_abort_ends_it_cleanly() {
        let lab = Lab::new();
        let runtime = lab.runtime();
        let before = lab.journal_bytes();
        let spawner = |_: &[String]| -> io::Result<Box<dyn SpawnedHelper>> {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        };
        let (app, identity) = lab.app();
        let mut auth = Allow;
        let result = handoff(&runtime, &spawner, &mut auth, Duration::from_secs(1))
            .launch_and_await_ready(&tx(TX_A), &identity);
        assert!(matches!(result, Err(HandoffError::Launch(_))));
        assert!(lab.gate_is_free(), "the application holds no lock");
        assert_eq!(lab.journal_bytes(), before, "launch failure writes nothing");
        assert!(matches!(
            abort(&lab, &tx(TX_A)),
            Ok(Outcome::Failed(FailureKind::Prepare))
        ));
        assert_eq!(lab.phase(), JournalPhase::Failed);
        kill(app);
    }

    #[test]
    fn forged_stale_or_wrongly_phased_transactions_are_refused_before_any_launch() {
        let spawns = Arc::new(AtomicUsize::new(0));
        let counted = spawns.clone();
        let spawner = move |_: &[String]| -> io::Result<Box<dyn SpawnedHelper>> {
            counted.fetch_add(1, Ordering::SeqCst);
            Err(io::Error::other("must not be called"))
        };
        let mut auth = Allow;
        // A TxId the journal does not hold.
        let lab = Lab::new();
        let (app, identity) = lab.app();
        let runtime = lab.runtime();
        let before = lab.journal_bytes();
        assert_eq!(
            handoff(&runtime, &spawner, &mut auth, Duration::from_secs(1))
                .launch_and_await_ready(&tx(TX_B), &identity)
                .err(),
            Some(HandoffError::StaleTransaction)
        );
        // A journal not (or no longer) waiting for exit.
        // Installing is a valid startup-recovery handoff phase: the helper
        // must resume the transaction rather than reject it as stale.
        for phase in [JournalPhase::Prepared, JournalPhase::Verified] {
            let lab = Lab::with_phase(phase);
            let runtime = lab.runtime();
            assert_eq!(
                handoff(&runtime, &spawner, &mut auth, Duration::from_secs(1))
                    .launch_and_await_ready(&tx(TX_A), &identity)
                    .err(),
                Some(HandoffError::StaleTransaction)
            );
        }
        assert_eq!(spawns.load(Ordering::SeqCst), 0);
        assert_eq!(lab.journal_bytes(), before);
        // `abort_handoff` obeys the same binding.
        assert!(abort(&lab, &tx(TX_B)).is_err());
        assert_eq!(lab.journal_bytes(), before);
        kill(app);

        // An interrupted Installing transaction is a valid startup recovery
        // handoff. This sentinel spawner proves the phase gate admitted it;
        // the launch failure itself leaves the journal untouched.
        let recovery = Lab::with_phase(JournalPhase::Installing);
        let (recovery_app, recovery_identity) = recovery.app();
        let recovery_runtime = recovery.runtime();
        let recovery_before = recovery.journal_bytes();
        assert!(matches!(
            handoff(&recovery_runtime, &spawner, &mut auth, Duration::from_secs(1))
                .launch_and_await_ready(&tx(TX_A), &recovery_identity)
                .err(),
            Some(HandoffError::Launch(message)) if message == "must not be called"
        ));
        assert_eq!(spawns.load(Ordering::SeqCst), 1);
        assert_eq!(recovery.journal_bytes(), recovery_before);
        kill(recovery_app);
    }

    #[test]
    fn missing_readiness_refuses_after_the_bounded_wait_without_mutation() {
        let lab = Lab::new();
        let runtime = lab.runtime();
        let before = lab.journal_bytes();
        let (silent, silent_identity) = spawn_app();
        let spawner = move |_: &[String]| -> io::Result<Box<dyn SpawnedHelper>> {
            Ok(Box::new(Scripted {
                identity: silent_identity,
                exited: false,
            }))
        };
        let (app, identity) = lab.app();
        let mut auth = Allow;
        let started = Instant::now();
        let result = handoff(&runtime, &spawner, &mut auth, Duration::from_millis(300))
            .launch_and_await_ready(&tx(TX_A), &identity);
        assert_eq!(result.err(), Some(HandoffError::NoReadiness));
        assert!(started.elapsed() >= Duration::from_millis(300));
        assert!(lab.gate_is_free());
        assert_eq!(lab.journal_bytes(), before);
        assert!(matches!(
            abort(&lab, &tx(TX_A)),
            Ok(Outcome::Failed(FailureKind::Prepare))
        ));
        kill(silent);
        kill(app);
    }

    #[test]
    fn a_helper_that_exits_before_acknowledging_is_reported() {
        let lab = Lab::new();
        let runtime = lab.runtime();
        let spawner = |_: &[String]| -> io::Result<Box<dyn SpawnedHelper>> {
            Ok(Box::new(Scripted {
                identity: own_identity()?,
                exited: true,
            }))
        };
        let (app, identity) = lab.app();
        let mut auth = Allow;
        assert_eq!(
            handoff(&runtime, &spawner, &mut auth, Duration::from_secs(5))
                .launch_and_await_ready(&tx(TX_A), &identity)
                .err(),
            Some(HandoffError::HelperExited)
        );
        kill(app);
    }

    #[test]
    fn an_acknowledgement_from_another_process_or_transaction_is_rejected() {
        let (other, other_identity) = spawn_app();
        let own = own_identity().unwrap();
        // (acknowledging identity, acknowledged tx, protocol)
        let cases = [
            (other_identity, TX_A, PROTOCOL_VERSION), // identity substitution
            (own, TX_B, PROTOCOL_VERSION),            // wrong transaction
            (own, TX_A, 7),                           // wrong protocol
        ];
        for (ack_identity, ack_tx, protocol) in cases {
            let lab = Lab::new();
            let (app, identity) = lab.app();
            let runtime = lab.runtime();
            let area_path = lab.update.clone();
            let spawner = move |_: &[String]| -> io::Result<Box<dyn SpawnedHelper>> {
                let area = MacUpdateRuntime::open(&area_path)?;
                let ack = ReadyAck {
                    tx_id: ack_tx.into(),
                    protocol,
                    helper: ack_identity,
                };
                area.write_private_file(&ready_file(&tx(TX_A)), &serde_json::to_vec(&ack)?)
                    .map_err(io::Error::other)?;
                // The spawned process is `own`; only a matching ack may pass.
                Ok(Box::new(Scripted {
                    identity: own,
                    exited: false,
                }))
            };
            let mut auth = Allow;
            let result = handoff(&runtime, &spawner, &mut auth, Duration::from_secs(1))
                .launch_and_await_ready(&tx(TX_A), &identity);
            assert_eq!(result.err(), Some(HandoffError::ReadyMismatch));
            kill(app);
        }
        kill(other);
    }

    #[test]
    fn a_stale_acknowledgement_from_an_earlier_attempt_is_discarded_before_launch() {
        let lab = Lab::new();
        let runtime = lab.runtime();
        let (app, identity) = lab.app();
        let own = own_identity().unwrap();
        let stale = ReadyAck {
            tx_id: TX_A.into(),
            protocol: PROTOCOL_VERSION,
            helper: own,
        };
        runtime
            .write_private_file(&ready_file(&tx(TX_A)), &serde_json::to_vec(&stale).unwrap())
            .unwrap();
        // The new child never acknowledges: the stale file must not stand in.
        let spawner = move |_: &[String]| -> io::Result<Box<dyn SpawnedHelper>> {
            Ok(Box::new(Scripted {
                identity: own,
                exited: false,
            }))
        };
        let mut auth = Allow;
        assert_eq!(
            handoff(&runtime, &spawner, &mut auth, Duration::from_millis(200))
                .launch_and_await_ready(&tx(TX_A), &identity)
                .err(),
            Some(HandoffError::NoReadiness)
        );
        kill(app);
    }

    #[test]
    fn forward_authorization_is_rechecked_before_launch_and_after_readiness() {
        // Revoked before the launch: nothing starts.
        {
            let lab = Lab::new();
            let (app, identity) = lab.app();
            let runtime = lab.runtime();
            let spawns = Arc::new(AtomicUsize::new(0));
            let counted = spawns.clone();
            let spawner = move |_: &[String]| -> io::Result<Box<dyn SpawnedHelper>> {
                counted.fetch_add(1, Ordering::SeqCst);
                Err(io::Error::other("must not be called"))
            };
            let mut auth = DenyFrom { calls: 0, from: 1 };
            let result = handoff(&runtime, &spawner, &mut auth, Duration::from_secs(1))
                .launch_and_await_ready(&tx(TX_A), &identity);
            assert!(matches!(result, Err(HandoffError::Refused(_))));
            assert_eq!(spawns.load(Ordering::SeqCst), 0);
            kill(app);
        }
        // Revoked while the helper was starting: readiness is not accepted, so
        // the application does not quit; the helper owns a journal that its own
        // pre-install recheck (and the exit proof) still gate.
        {
            let lab = Lab::new();
            let (app, identity) = lab.app();
            let runtime = lab.runtime();
            let counters = Arc::new(Counters::default());
            let spawner = ThreadSpawner::new(&lab, &counters, Duration::from_millis(300));
            let mut auth = DenyFrom { calls: 0, from: 2 };
            let result = handoff(&runtime, &spawner, &mut auth, Duration::from_secs(10))
                .launch_and_await_ready(&tx(TX_A), &identity);
            assert!(matches!(result, Err(HandoffError::Refused(_))));
            let _ = spawner.join();
            assert_eq!(counters.installs.load(Ordering::SeqCst), 0);
            kill(app);
        }
    }

    #[test]
    fn a_duplicate_helper_or_lock_contention_leaves_everything_unchanged() {
        let lab = Lab::new();
        let before = lab.journal_bytes();
        let counters = Arc::new(Counters::default());
        // Another helper (here: an independent process) owns the gate.
        let mut holder = Command::new("/usr/bin/perl")
            .args([
                "-MFcntl=:flock",
                "-e",
                "open(my $f,'+<',$ARGV[0]) or exit 2; flock($f,LOCK_EX) or exit 3; $|=1; print qq(held\\n); sleep 600",
            ])
            .arg(lab.update.join("update.lock"))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(holder.stdout.take().unwrap()),
            &mut line,
        )
        .unwrap();
        assert_eq!(line.trim(), "held");
        let runtime = lab.runtime();
        let spawner = ThreadSpawner::new(&lab, &counters, Duration::from_secs(1));
        let (app, identity) = lab.app();
        let mut auth = Allow;
        let result = handoff(&runtime, &spawner, &mut auth, Duration::from_millis(500))
            .launch_and_await_ready(&tx(TX_A), &identity);
        assert_eq!(result.err(), Some(HandoffError::NoReadiness));
        // The second helper is refused after its bounded wait: no mutation.
        let outcomes = spawner.join();
        assert!(matches!(outcomes.as_slice(), [Err(TxError::HelperBusy)]));
        assert_eq!(lab.journal_bytes(), before);
        assert_eq!(counters.installs.load(Ordering::SeqCst), 0);
        // The foreign owner also keeps the application from rewriting the journal.
        assert!(matches!(
            abort(&lab, &tx(TX_A)),
            Err(TxError::Lock(
                crate::shared_update_engine::RuntimeError::Busy
            ))
        ));
        assert_eq!(lab.journal_bytes(), before);
        let _ = holder.kill();
        let _ = holder.wait();
        kill(app);
    }

    #[test]
    fn abort_never_overrules_a_helper_that_already_moved_the_transaction_on() {
        let lab = Lab::with_phase(JournalPhase::Installing);
        let before = lab.journal_bytes();
        assert!(matches!(
            abort(&lab, &tx(TX_A)),
            Err(TxError::WrongPhase(JournalPhase::Installing))
        ));
        assert_eq!(lab.journal_bytes(), before);
    }

    #[test]
    fn a_journal_replaced_between_release_and_reacquire_is_not_acted_on() {
        // The application recorded its handoff for transaction A, but by the
        // time the helper owns the gate the authoritative journal names B (or
        // is no longer waiting): the helper re-reads it under its own guard and
        // mutates nothing.
        // Journal now belongs to A while the host's record belongs to B.
        let lab = Lab::new();
        let (app, identity) = lab.app();
        let runtime = lab.runtime();
        lab.record_app(TX_B, &identity);
        let before = lab.journal_bytes();
        let counters = Arc::new(Counters::default());
        // The host is bound to B; the journal (under the helper's guard) says A.
        let result = run_real_helper(
            &lab.update,
            &tx(TX_B),
            lab.bundle(),
            &counters,
            Duration::from_secs(1),
        );
        assert!(matches!(result, Err(TxError::Backup(_))), "{result:?}");
        assert_eq!(counters.installs.load(Ordering::SeqCst), 0);
        assert_eq!(lab.journal_bytes(), before);
        assert!(
            runtime
                .read_private_file(&ready_file(&tx(TX_A)), 4096)
                .unwrap()
                .is_none(),
            "no acknowledgement for a transaction this host was not bound to"
        );
        // The journal ended by the application meanwhile (abort after a slow
        // start): a late helper finds `Failed` and does nothing.
        let lab = Lab::new();
        let (second_app, second_identity) = lab.app();
        lab.record_app(TX_A, &second_identity);
        abort(&lab, &tx(TX_A)).unwrap();
        let ended = lab.journal_bytes();
        let counters = Arc::new(Counters::default());
        let result = run_real_helper(
            &lab.update,
            &tx(TX_A),
            lab.bundle(),
            &counters,
            Duration::from_secs(1),
        );
        assert!(
            matches!(&result, Err(TxError::Backup(message)) if message == "StaleTransaction"),
            "a helper without a live handoff record must refuse: {result:?}"
        );
        assert_eq!(counters.installs.load(Ordering::SeqCst), 0);
        assert_eq!(lab.journal_bytes(), ended);
        kill(second_app);
        kill(app);
    }

    /// F3: a helper killed at each point after it owns the transaction leaves
    /// the journal at a recoverable boundary, releases the gate, and a later
    /// helper (the application is gone) completes the same transaction.
    #[test]
    fn a_helper_killed_after_acknowledging_leaves_a_journal_another_helper_completes() {
        for point in [1u32, 2, 3] {
            let lab = Lab::new();
            let (app, identity) = lab.app();
            lab.record_app(TX_A, &identity);
            kill(app); // the application has exited
            let counters = Arc::new(Counters::default());
            let crashed = run_real_helper_with_faults(
                &lab.update,
                &tx(TX_A),
                lab.bundle(),
                &counters,
                Duration::from_secs(5),
                Faults::crash_at(point),
            );
            assert!(
                matches!(crashed, Err(TxError::Crashed)),
                "{point}: {crashed:?}"
            );
            assert!(
                lab.gate_is_free(),
                "{point}: the kernel/guard released the gate"
            );
            let phase = lab.phase();
            assert!(
                matches!(
                    phase,
                    JournalPhase::WaitingForExit
                        | JournalPhase::Installing
                        | JournalPhase::Installed
                ),
                "{point}: {phase:?}"
            );
            let resumed = run_real_helper(
                &lab.update,
                &tx(TX_A),
                lab.bundle(),
                &counters,
                Duration::from_secs(5),
            );
            assert!(
                matches!(resumed, Ok(Outcome::Healthy) | Ok(Outcome::RolledBack)),
                "{point}: {resumed:?}"
            );
            assert!(lab.phase().is_terminal(), "{point}: {:?}", lab.phase());
        }
    }

    /// Child mode of `a_really_killed_helper_leaves_a_journal_another_process_recovers`:
    /// a helper process that stops inside the install step.
    #[test]
    fn handoff_helper_child_entry() {
        let Ok(dir) = std::env::var("AUM_HANDOFF_HELPER_CHILD") else {
            return;
        };
        let root = PathBuf::from(dir);
        let runtime = MacUpdateRuntime::open(&root.join("update")).unwrap();
        let host = MacHost::from_handoff(
            &runtime,
            &tx(TX_A),
            root.join("Target.app"),
            Duration::from_secs(20),
            Fact::Yes,
        )
        .unwrap();
        let counters = Arc::new(Counters::default());
        let mut ops = FakeOps::new(&counters);
        ops.hang_marker = Some(root.join("hung"));
        let mut launcher = NewApp(&runtime);
        let mut auth = Allow;
        let mut faults = Faults::none();
        let mut engine = Engine {
            area: &runtime,
            ops: Box::new(ops),
            auth: &mut auth,
            host: &host,
            launcher: &mut launcher,
            faults: &mut faults,
        };
        let _ = engine.run_helper();
        std::process::exit(3);
    }

    /// F3: a helper that is a real process, SIGKILLed in the middle of the
    /// transaction (after `Installing` is durable). The kernel releases the
    /// single gate, the journal is exactly where the helper left it, and a
    /// different process recovers the same transaction.
    #[test]
    fn a_really_killed_helper_leaves_a_journal_another_process_recovers() {
        let lab = Lab::new();
        let (app, app_process) = lab.app();
        lab.record_app(TX_A, &app_process);
        kill(app); // the application exited before the helper's install
        let helper = Proc::new(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "macos_update_handoff::tests::handoff_helper_child_entry",
                    "--nocapture",
                ])
                .env("AUM_HANDOFF_HELPER_CHILD", &lab.root)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let hung = lab.root.join("hung");
        let started = Instant::now();
        while !hung.exists() {
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "helper never reached the install"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        // The helper process owns the gate and has made `Installing` durable.
        assert!(!lab.gate_is_free());
        assert_eq!(lab.phase(), JournalPhase::Installing);
        let before = lab.journal_bytes();
        let pid = helper.id() as i32;
        assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
        drop(helper); // reaped
        assert!(lab.gate_is_free(), "the kernel released the gate");
        assert_eq!(lab.journal_bytes(), before, "nothing was half-written");
        // Another process (this one) takes the same transaction over.
        let counters = Arc::new(Counters::default());
        let resumed = run_real_helper(
            &lab.update,
            &tx(TX_A),
            lab.bundle(),
            &counters,
            Duration::from_secs(5),
        );
        assert!(
            matches!(resumed, Ok(Outcome::RolledBack) | Ok(Outcome::Healthy)),
            "{resumed:?}"
        );
        assert!(lab.phase().is_terminal());
        assert_eq!(
            counters.installs.load(Ordering::SeqCst),
            0,
            "no second install after the crash"
        );
    }

    // ---------------------------------------------------- verified launching

    fn pinned_yes(lab: &Lab) -> (PathBuf, HelperPin) {
        pinned_yes_in(lab, "Helper.app")
    }

    fn pinned_yes_in(lab: &Lab, app: &str) -> (PathBuf, HelperPin) {
        let path = lab.root.join(app).join("Contents/MacOS/helper");
        signed_copy(&stand_in(), &path);
        let pin = HelperPin::capture(&path).unwrap();
        (path, pin)
    }

    #[test]
    fn the_pinned_helper_is_launched_in_its_own_session_with_a_cleared_environment() {
        let lab = Lab::new();
        let (path, pin) = pinned_yes(&lab);
        let spawner = ProcessSpawner::new(pin);
        let mut child = spawner.spawn(&helper_args(&tx(TX_A))).unwrap();
        let identity = child.identity();
        let _guard = PidKill(identity.pid);
        assert_eq!(
            executable_path(identity.pid).unwrap().as_deref(),
            Some(path.as_path())
        );
        // Its own session: the application's session/process-group signals and
        // hang-ups do not reach it.
        assert_eq!(unsafe { libc::getsid(identity.pid) }, identity.pid);
        assert_ne!(unsafe { libc::getsid(0) }, identity.pid);
        assert!(!child.has_exited().unwrap());
        let _ = unsafe { libc::kill(identity.pid, libc::SIGKILL) };
        while !child.has_exited().unwrap() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_substituted_helper_is_never_started() {
        let lab = Lab::new();
        // Replaced by a different file at the same path (another inode).
        let (path, pin) = pinned_yes_in(&lab, "Case1.app");
        let replacement = lab.root.join("replacement");
        signed_copy(&stand_in(), &replacement);
        std::fs::rename(&replacement, &path).unwrap();
        assert!(spawn_is_refused(&ProcessSpawner::new(pin)));
        // Same object, different bytes.
        let (path, pin) = pinned_yes_in(&lab, "Case2.app");
        {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap();
            file.write_all(b"tamper").unwrap();
        }
        assert!(spawn_is_refused(&ProcessSpawner::new(pin)));
        // A symlink in place of the executable.
        let (path, pin) = pinned_yes_in(&lab, "Case3.app");
        let real = lab.root.join("real-helper");
        std::fs::rename(&path, &real).unwrap();
        std::os::unix::fs::symlink(&real, &path).unwrap();
        assert!(spawn_is_refused(&ProcessSpawner::new(pin)));
        // A hard link or a writable file is not a pinnable helper at all.
        let (path, _) = pinned_yes_in(&lab, "Case4.app");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(HelperPin::capture(&path).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::hard_link(&path, lab.root.join("second-link")).unwrap();
        assert!(HelperPin::capture(&path).is_err());
    }

    /// Child mode of `a_helper_started_by_an_application_survives_its_exit`.
    #[test]
    fn handoff_app_child_entry() {
        let Ok(dir) = std::env::var("AUM_HANDOFF_APP_CHILD") else {
            return;
        };
        let dir = PathBuf::from(dir);
        let pin = HelperPin::capture(&dir.join("Helper.app/Contents/MacOS/helper")).unwrap();
        let child = ProcessSpawner::new(pin)
            .spawn(&helper_args(&tx(TX_A)))
            .unwrap();
        let text = serde_json::to_vec(&child.identity()).unwrap();
        std::fs::write(dir.join("child.json"), text).unwrap();
        // The application exits right away; the helper must live on.
        std::process::exit(0);
    }

    #[test]
    fn a_helper_started_by_an_application_survives_its_exit() {
        let lab = Lab::new();
        pinned_yes(&lab);
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "macos_update_handoff::tests::handoff_app_child_entry",
                "--nocapture",
            ])
            .env("AUM_HANDOFF_APP_CHILD", &lab.root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let identity: ProcessIdentity =
            serde_json::from_slice(&std::fs::read(lab.root.join("child.json")).unwrap()).unwrap();
        // The application process is gone; the helper is the same live process.
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            inspect_process(identity.pid).unwrap(),
            ProcessState::Running(identity)
        );
        let _ = unsafe { libc::kill(identity.pid, libc::SIGKILL) };
    }
}
