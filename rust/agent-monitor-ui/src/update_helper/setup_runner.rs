//! Runs the verified Inno Setup installer (F9.4b).
//!
//! * The installer file is **held open** (read-only, no write/delete sharing)
//!   from the moment its SHA-256 is computed *through that handle* until Setup
//!   has finished, so the bytes that were verified are the bytes that run.
//! * Only the agreed standard switches are used (architecture 30.12):
//!   `/SILENT /SUPPRESSMSGBOXES /NORESTART /NOCANCEL /SP- /LOG=<file>`. The
//!   installer's own destination is the previous one (no `/DIR`).
//! * Setup runs in a **Job Object** (`KILL_ON_JOB_CLOSE`) that is assigned
//!   before the process executes its first instruction (created suspended), so
//!   no descendant can escape it. On the timeout the whole tree is terminated;
//!   a descendant that outlives Setup's own exit counts as "not finished".

use std::ffi::OsString;
use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};

use super::engine::{SetupRequest, SetupRunner, TxError};
use super::fsx::{FsxError, PinnedDir, hash_reader};
use agent_usage_monitor_core::update::{Channel, VerifiedPackage};

/// The agreed Inno switches (the log file is appended per run).
pub const INNO_SWITCHES: [&str; 5] = [
    "/SILENT",
    "/SUPPRESSMSGBOXES",
    "/NORESTART",
    "/NOCANCEL",
    "/SP-",
];
/// A real upgrade takes well under a minute; a hung one must not hold AUM hostage.
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const POLL: Duration = Duration::from_millis(50);
const CREATE_SUSPENDED: u32 = 0x0000_0004;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtResumeProcess(process: HANDLE) -> i32;
}

/// The installer file, verified through its own handle and kept open.
pub struct HeldInstaller {
    file: File,
    path: PathBuf,
    pub len: u64,
    pub sha256: String,
    verified: Option<VerifiedArtifact>,
    _dir: PinnedDir,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifiedArtifact {
    pub channel: Channel,
    pub version: String,
    pub size: u64,
    pub sha256: String,
}

impl HeldInstaller {
    /// Opens `name` below `dir` and hashes it through the handle that stays open.
    pub fn open(dir: &PinnedDir, name: &str) -> Result<HeldInstaller, FsxError> {
        let mut file = dir.open_read(name)?;
        let (len, sha256) = hash_reader(&mut file)?;
        file.seek(SeekFrom::Start(0))?;
        Ok(HeldInstaller {
            file,
            path: dir.path().join(name),
            len,
            sha256,
            verified: None,
            _dir: dir.try_clone()?,
        })
    }

    /// Hashes the installer again through the **same** handle.
    pub fn rehash(&mut self) -> Result<(u64, String), FsxError> {
        self.file.seek(SeekFrom::Start(0))?;
        let result = hash_reader(&mut self.file)?;
        self.file.seek(SeekFrom::Start(0))?;
        Ok(result)
    }

    pub fn reader(&mut self) -> Result<&mut File, FsxError> {
        self.file.seek(SeekFrom::Start(0))?;
        Ok(&mut self.file)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn set_verified_package(&mut self, verified: &VerifiedPackage) {
        let artifact = verified.artifact();
        self.verified = Some(VerifiedArtifact {
            channel: verified.channel(),
            version: verified.target().to_string(),
            size: artifact.size,
            sha256: artifact
                .sha256
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        });
    }

    pub fn verified_artifact(&self) -> Option<&VerifiedArtifact> {
        self.verified.as_ref()
    }

    pub fn clear_verified_package(&mut self) {
        self.verified = None;
    }

    #[cfg(test)]
    pub(crate) fn set_test_verified_artifact(&mut self, channel: Channel, version: String) {
        self.verified = Some(VerifiedArtifact {
            channel,
            version,
            size: self.len,
            sha256: self.sha256.clone(),
        });
    }
}

struct Job(HANDLE);

impl Job {
    fn new() -> std::io::Result<Job> {
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let job = Job(handle);
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(job)
    }

    fn assign(&self, process: HANDLE) -> std::io::Result<()> {
        if unsafe { AssignProcessToJobObject(self.0, process) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    fn active_processes(&self) -> Option<u32> {
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            QueryInformationJobObject(
                self.0,
                JobObjectBasicAccountingInformation,
                (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(info.ActiveProcesses)
    }

    fn terminate(&self) {
        unsafe { TerminateJobObject(self.0, 1) };
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // KILL_ON_JOB_CLOSE ends anything still inside.
        unsafe { CloseHandle(self.0) };
    }
}

pub struct InnoSetupRunner {
    /// Shared with the authorizer, which re-hashes it through the same handle.
    pub installer: std::sync::Arc<std::sync::Mutex<HeldInstaller>>,
    /// The Inno log of this run (diagnostics only; never parsed for decisions).
    pub log: PathBuf,
    pub timeout: Duration,
    /// Test seam: a program and leading arguments placed before the switches.
    pub program: Option<(PathBuf, Vec<OsString>)>,
    pub env: Vec<(OsString, OsString)>,
}

impl InnoSetupRunner {
    pub fn new(installer: std::sync::Arc<std::sync::Mutex<HeldInstaller>>, log: PathBuf) -> Self {
        InnoSetupRunner {
            installer,
            log,
            timeout: SETUP_TIMEOUT,
            program: None,
            env: Vec::new(),
        }
    }

    fn command(&self) -> Command {
        let (program, prefix) = match &self.program {
            Some((program, prefix)) => (program.clone(), prefix.clone()),
            None => (
                self.installer
                    .lock()
                    .map(|held| held.path().to_path_buf())
                    .unwrap_or_default(),
                Vec::new(),
            ),
        };
        let mut command = Command::new(program);
        command.args(prefix);
        command.args(INNO_SWITCHES);
        let mut log = OsString::from("/LOG=");
        log.push(&self.log);
        command.arg(log);
        for (key, value) in &self.env {
            command.env(key, value);
        }
        command
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        command
    }
}

impl SetupRunner for InnoSetupRunner {
    fn run(&mut self, _request: &SetupRequest) -> Result<i32, TxError> {
        let job = Job::new().map_err(|_| TxError::SetupKilled)?;
        let mut child = self.command().spawn().map_err(|_| TxError::SetupKilled)?;
        let process = child.as_raw_handle() as HANDLE;
        // Inside the job before the first instruction runs.
        if job.assign(process).is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(TxError::SetupKilled);
        }
        if unsafe { NtResumeProcess(process) } < 0 {
            job.terminate();
            let _ = child.wait();
            return Err(TxError::SetupKilled);
        }
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() >= self.timeout => {
                    job.terminate();
                    let _ = child.wait();
                    return Err(TxError::SetupKilled);
                }
                Ok(None) => std::thread::sleep(POLL),
                Err(_) => {
                    job.terminate();
                    return Err(TxError::SetupKilled);
                }
            }
        };
        // Setup itself has exited; its descendants must be gone too.
        while job.active_processes().is_none_or(|active| active > 0) {
            if started.elapsed() >= self.timeout {
                job.terminate();
                return Err(TxError::SetupKilled);
            }
            std::thread::sleep(POLL);
        }
        status.code().ok_or(TxError::SetupKilled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update_helper::fsx::sha256_hex;

    const CHILD: &str = "update_helper::engine::tests::race::child_entry";

    /// A copy of the test executable acts as "Setup"; it ignores the Inno switches.
    struct Rig {
        // Drop the runner first: its HeldInstaller retains both the installer
        // File (opened without delete sharing) and a cloned PinnedDir chain.
        runner: InnoSetupRunner,
        _dir: tempfile::TempDir,
        pidfile: PathBuf,
    }

    impl Rig {
        /// Explicit teardown for the regression test, where cleanup errors must
        /// be returned instead of being swallowed by TempDir::drop.
        fn close(self) -> std::io::Result<()> {
            let Rig { runner, _dir, .. } = self;
            drop(runner);
            _dir.close()
        }
    }

    fn rig(role: &str, exit: Option<i32>, timeout: Duration) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        std::fs::create_dir(&staging).unwrap();
        std::fs::copy(std::env::current_exe().unwrap(), staging.join("setup.exe")).unwrap();
        let pinned = PinnedDir::open(&staging).unwrap();
        let installer = std::sync::Arc::new(std::sync::Mutex::new(
            HeldInstaller::open(&pinned, "setup.exe").unwrap(),
        ));
        let program = installer.lock().unwrap().path().to_path_buf();
        let pidfile = dir.path().join("grandchild.pid");
        let mut runner = InnoSetupRunner::new(installer, dir.path().join("setup.log"));
        runner.timeout = timeout;
        runner.program = Some((
            program,
            vec![
                "--exact".into(),
                CHILD.into(),
                "--nocapture".into(),
                "--test-threads=1".into(),
            ],
        ));
        runner.env.push(("AUM_TEST_ROLE".into(), role.into()));
        runner
            .env
            .push(("AUM_TEST_PIDFILE".into(), pidfile.clone().into()));
        if let Some(code) = exit {
            runner
                .env
                .push(("AUM_TEST_EXIT".into(), code.to_string().into()));
        }
        Rig {
            runner,
            _dir: dir,
            pidfile,
        }
    }

    fn request() -> SetupRequest {
        SetupRequest {
            from_version: "0.4.1".to_string(),
            to_version: "0.5.0".to_string(),
            tx_id: agent_usage_monitor_core::update::TxId::new("0123456789abcdef0123456789abcdef")
                .unwrap(),
        }
    }

    #[test]
    fn fixture_teardown_removes_temp_directory_after_releasing_pinned_handles() {
        let rig = rig("setup-exit", Some(0), Duration::from_secs(60));
        let path = rig._dir.path().to_path_buf();

        rig.close().unwrap_or_else(|error| {
            panic!("failed to remove setup_runner fixture directory {path:?}: {error}")
        });
        assert!(
            !path.exists(),
            "setup_runner fixture directory still exists after teardown: {path:?}"
        );
    }

    fn running(pid: u32) -> bool {
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = unsafe { GetExitCodeProcess(handle, &mut code) };
        unsafe { CloseHandle(handle) };
        ok != 0 && code == 259
    }

    fn wait_for_pid(path: &Path) -> u32 {
        for _ in 0..400 {
            if let Ok(text) = std::fs::read_to_string(path)
                && let Ok(pid) = text.trim().parse()
            {
                return pid;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the grandchild never started");
    }

    #[test]
    fn the_exit_code_of_setup_is_reported_exactly() {
        for code in [0, 1, 5, 7] {
            let mut rig = rig("setup-exit", Some(code), Duration::from_secs(60));
            assert_eq!(rig.runner.run(&request()).unwrap(), code);
        }
    }

    #[test]
    fn a_hung_setup_is_ended_at_the_timeout() {
        let mut rig = rig("setup-sleep", None, Duration::from_millis(1500));
        let started = Instant::now();
        assert!(matches!(
            rig.runner.run(&request()),
            Err(TxError::SetupKilled)
        ));
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(!running(wait_for_pid(&rig.pidfile)), "the process is gone");
    }

    #[test]
    fn the_whole_process_tree_is_ended_with_setup() {
        let mut rig = rig("setup-tree", None, Duration::from_millis(3000));
        let result = std::thread::scope(|scope| {
            let handle = scope.spawn(|| rig.runner.run(&request()));
            let grandchild = wait_for_pid(&rig.pidfile);
            assert!(running(grandchild), "the grandchild runs while Setup runs");
            let result = handle.join().unwrap();
            (grandchild, result)
        });
        assert!(matches!(result.1, Err(TxError::SetupKilled)));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!running(result.0), "the grandchild did not survive the job");
    }

    #[test]
    fn a_descendant_that_outlives_setup_is_not_a_finished_install() {
        let mut rig = rig("setup-orphan", None, Duration::from_millis(3000));
        assert!(matches!(
            rig.runner.run(&request()),
            Err(TxError::SetupKilled)
        ));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!running(wait_for_pid(&rig.pidfile)));
    }

    #[test]
    fn the_verified_installer_cannot_be_replaced_while_it_is_held() {
        let rig = rig("setup-exit", Some(0), Duration::from_secs(60));
        let path = rig.runner.installer.lock().unwrap().path().to_path_buf();
        let expected = rig.runner.installer.lock().unwrap().sha256.clone();
        assert!(std::fs::OpenOptions::new().write(true).open(&path).is_err());
        assert!(std::fs::remove_file(&path).is_err());
        assert!(std::fs::rename(&path, path.with_extension("moved")).is_err());
        let mut installer = rig.runner.installer.lock().unwrap();
        assert_eq!(installer.rehash().unwrap().1, expected);
        assert_eq!(
            installer.rehash().unwrap().1,
            sha256_hex(&std::fs::read(&path).unwrap())
        );
    }

    #[test]
    fn the_agreed_switches_are_exactly_these() {
        assert_eq!(
            INNO_SWITCHES,
            [
                "/SILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/NOCANCEL",
                "/SP-"
            ]
        );
        let rig = rig("setup-exit", Some(0), Duration::from_secs(60));
        let args: Vec<String> = rig
            .runner
            .command()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert!(args.iter().any(|arg| arg.starts_with("/LOG=")));
        assert!(!args.iter().any(|arg| arg.starts_with("/DIR")));
        assert!(!args.iter().any(|arg| arg == "/VERYSILENT"));
    }
}

#[cfg(test)]
mod real_installer {
    use super::*;

    /// Manual/CI-optional check against a REAL Inno installer built with an
    /// isolated identity (see packaging/windows/tests/silent-update). Run with
    /// `AUM_REAL_SETUP=<installer.exe> cargo test -- --ignored real_inno_setup`.
    #[test]
    #[ignore = "needs a real, isolated Inno installer in AUM_REAL_SETUP"]
    fn real_inno_setup_runs_inside_the_job_and_reports_its_exit_code() {
        let Some(path) = std::env::var_os("AUM_REAL_SETUP") else {
            return;
        };
        let path = PathBuf::from(path);
        let dir = PinnedDir::open(path.parent().unwrap()).unwrap();
        let held = HeldInstaller::open(&dir, path.file_name().unwrap().to_str().unwrap()).unwrap();
        let installer = std::sync::Arc::new(std::sync::Mutex::new(held));
        let log = std::env::temp_dir().join("aum-real-setup-test.log");
        let mut runner = InnoSetupRunner::new(installer, log.clone());
        let started = Instant::now();
        let code = runner
            .run(&SetupRequest {
                from_version: "0.0.0".to_string(),
                to_version: "0.0.0".to_string(),
                tx_id: agent_usage_monitor_core::update::TxId::new(
                    "0123456789abcdef0123456789abcdef",
                )
                .unwrap(),
            })
            .unwrap();
        eprintln!("real Setup exit code {code} after {:?}", started.elapsed());
        assert_eq!(code, 0);
        assert!(log.is_file(), "Inno wrote its log");
    }
}
