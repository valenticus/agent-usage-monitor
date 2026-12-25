//! Minimal macOS Protocol-1 application-to-helper handoff.
//!
//! Preserves:
//! - exact CLI: `--macos-update-helper --protocol 1 --tx <txid>`;
//! - exact wire schemas: `handoff-app-<tx>.json`, `handoff-ready-<tx>.json`,
//!   `health-launch-<tx>.json` (`deny_unknown_fields`);
//! - PID + kernel start time (`proc_pidinfo(PROC_PIDTBSDINFO)`); ONLY `ESRCH`
//!   (or `ENOENT`/zombie) means gone — `EPERM`/`EACCES`/unexpected fail closed;
//! - `NSRunningApplication` bundle process lookup (no UID-wide `proc_pidpath`);
//! - `setsid()` detached clean-env helper spawn;
//! - `/usr/bin/open -n -a <bundle>` relaunch and bounded SIGTERM -> SIGKILL stop.

use std::ffi::CStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use agent_usage_monitor_core::update::{
    AUM_MACOS_BUNDLE_ID, TxId, read_bounded_nofollow, write_atomic_nofollow,
};
use objc2_app_kit::NSRunningApplication;
use objc2_foundation::NSString;
use serde::{Deserialize, Serialize};

use crate::shared_update_engine::HealthProcessEvidence;

pub const PROTOCOL_VERSION: u32 = 1;
pub const HELPER_FLAG: &str = "--macos-update-helper";
pub const READY_WAIT: Duration = Duration::from_secs(15);
pub const STOP_WAIT: Duration = Duration::from_secs(5);
const MAX_HANDOFF_BYTES: usize = 4096;
const POLL: Duration = Duration::from_millis(20);

pub fn app_file(tx_id: &TxId) -> String {
    format!("handoff-app-{}.json", tx_id.as_str())
}

pub fn ready_file(tx_id: &TxId) -> String {
    format!("handoff-ready-{}.json", tx_id.as_str())
}

pub fn health_launch_file(tx_id: &TxId) -> String {
    format!("health-launch-{}.json", tx_id.as_str())
}

/// Process identity disambiguated across PID reuse by kernel start time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessIdentity {
    pub pid: i32,
    pub start_sec: u64,
    pub start_usec: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    Running(ProcessIdentity),
    Zombie,
    Gone,
}

/// Reads live process identity. Only `ESRCH`/`ENOENT` mean `Gone`;
/// `EPERM`, `EACCES`, or `errno == 0` fail closed.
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
    if read <= 0 {
        let err = io::Error::last_os_error();
        return match err.raw_os_error() {
            Some(libc::ESRCH) | Some(libc::ENOENT) => Ok(ProcessState::Gone),
            _ => Err(err),
        };
    }
    if read != size {
        return Err(io::Error::other("incomplete proc_bsdinfo"));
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

pub fn own_identity() -> io::Result<ProcessIdentity> {
    match inspect_process(std::process::id() as i32)? {
        ProcessState::Running(id) => Ok(id),
        _ => Err(io::Error::other("own process not running")),
    }
}

pub fn executable_path(pid: i32) -> io::Result<Option<PathBuf>> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let len = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if len <= 0 {
        let err = io::Error::last_os_error();
        return match err.raw_os_error() {
            Some(libc::ESRCH) | Some(libc::ENOENT) => Ok(None),
            _ => Err(err),
        };
    }
    let text = unsafe { CStr::from_ptr(buf.as_ptr().cast()) };
    Ok(Some(PathBuf::from(std::ffi::OsStr::from_bytes(
        text.to_bytes(),
    ))))
}

pub fn has_exited(identity: &ProcessIdentity) -> io::Result<bool> {
    Ok(match inspect_process(identity.pid)? {
        ProcessState::Gone | ProcessState::Zombie => true,
        ProcessState::Running(cur) => cur != *identity,
    })
}

/// Registered AUM GUI processes running from `bundle`, excluding `ignore`.
pub fn processes_executing_from(bundle: &Path, ignore: &[i32]) -> io::Result<Vec<ProcessIdentity>> {
    let bundle_id = NSString::from_str(AUM_MACOS_BUNDLE_ID);
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&bundle_id);
    let mut found = Vec::new();
    for i in 0..apps.count() {
        let app = apps.objectAtIndex(i);
        if app.isTerminated() {
            continue;
        }
        let pid: i32 = unsafe { objc2::msg_send![&*app, processIdentifier] };
        if ignore.contains(&pid) {
            continue;
        }
        let id = match inspect_process(pid)? {
            ProcessState::Running(id) => id,
            ProcessState::Gone | ProcessState::Zombie => continue,
        };
        let url = app
            .executableURL()
            .ok_or_else(|| io::Error::other("registered AUM process lacks executableURL"))?;
        let path_str = url
            .path()
            .ok_or_else(|| io::Error::other("registered AUM process lacks path"))?;
        if Path::new(&path_str.to_string()).starts_with(bundle) {
            found.push(id);
        }
    }
    Ok(found)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppRecord {
    pub tx_id: String,
    pub protocol: u32,
    pub app: ProcessIdentity,
    pub executable: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadyAck {
    pub tx_id: String,
    pub protocol: u32,
    pub helper: ProcessIdentity,
}

pub fn helper_args(tx_id: &TxId) -> Vec<String> {
    vec![
        HELPER_FLAG.into(),
        "--protocol".into(),
        PROTOCOL_VERSION.to_string(),
        "--tx".into(),
        tx_id.as_str().into(),
    ]
}

pub fn parse_helper_args(args: &[String]) -> Result<TxId, String> {
    let [flag, pf, proto, tf, tx] = args else {
        return Err("unexpected helper arguments".into());
    };
    if flag != HELPER_FLAG || pf != "--protocol" || tf != "--tx" || proto != "1" {
        return Err("unexpected helper arguments".into());
    }
    TxId::new(tx).map_err(|_| "malformed transaction id".into())
}

pub fn write_app_record(update_dir: &Path, tx_id: &TxId, exe: &Path) -> Result<(), String> {
    let rec = AppRecord {
        tx_id: tx_id.as_str().to_string(),
        protocol: PROTOCOL_VERSION,
        app: own_identity().map_err(|e| e.to_string())?,
        executable: exe.to_path_buf(),
    };
    let bytes = serde_json::to_vec(&rec).map_err(|e| e.to_string())?;
    write_atomic_nofollow(&update_dir.join(app_file(tx_id)), &bytes).map_err(|e| e.to_string())
}

pub fn read_app_record(update_dir: &Path, tx_id: &TxId) -> Result<AppRecord, String> {
    let bytes = read_bounded_nofollow(&update_dir.join(app_file(tx_id)), MAX_HANDOFF_BYTES)
        .map_err(|e| e.to_string())?;
    let rec: AppRecord = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if rec.tx_id != tx_id.as_str() || rec.protocol != PROTOCOL_VERSION {
        return Err("handoff app record mismatch".into());
    }
    Ok(rec)
}

pub fn write_ready_ack(update_dir: &Path, tx_id: &TxId) -> Result<(), String> {
    let ack = ReadyAck {
        tx_id: tx_id.as_str().to_string(),
        protocol: PROTOCOL_VERSION,
        helper: own_identity().map_err(|e| e.to_string())?,
    };
    let bytes = serde_json::to_vec(&ack).map_err(|e| e.to_string())?;
    write_atomic_nofollow(&update_dir.join(ready_file(tx_id)), &bytes).map_err(|e| e.to_string())
}

pub fn read_ready_ack(update_dir: &Path, tx_id: &TxId) -> Option<ReadyAck> {
    let bytes =
        read_bounded_nofollow(&update_dir.join(ready_file(tx_id)), MAX_HANDOFF_BYTES).ok()?;
    let ack: ReadyAck = serde_json::from_slice(&bytes).ok()?;
    (ack.tx_id == tx_id.as_str() && ack.protocol == PROTOCOL_VERSION).then_some(ack)
}

pub fn write_health_launch(
    update_dir: &Path,
    tx_id: &TxId,
    evidence: &HealthProcessEvidence,
) -> Result<(), String> {
    let bytes = serde_json::to_vec(evidence).map_err(|e| e.to_string())?;
    write_atomic_nofollow(&update_dir.join(health_launch_file(tx_id)), &bytes)
        .map_err(|e| e.to_string())
}

pub fn read_health_launch(update_dir: &Path, tx_id: &TxId) -> Option<HealthProcessEvidence> {
    let bytes = read_bounded_nofollow(
        &update_dir.join(health_launch_file(tx_id)),
        MAX_HANDOFF_BYTES,
    )
    .ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Spawns `helper_exe` in its own session with a cleared environment (`HOME` only)
/// and waits up to `READY_WAIT` for `handoff-ready-<tx>.json` from that exact child.
pub fn spawn_and_await_ready(
    update_dir: &Path,
    tx_id: &TxId,
    helper_exe: &Path,
) -> Result<ProcessIdentity, String> {
    let _ = std::fs::remove_file(update_dir.join(ready_file(tx_id)));
    let mut cmd = Command::new(helper_exe);
    cmd.args(helper_args(tx_id))
        .env_clear()
        .envs(std::env::home_dir().map(|h| ("HOME", h)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(if cfg!(feature = "macos-qa") {
            Stdio::inherit()
        } else {
            Stdio::null()
        });
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let pid = child.id() as i32;
    let helper_id = match inspect_process(pid) {
        Ok(ProcessState::Running(id)) => id,
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            return Err("started helper not inspectable".into());
        }
    };
    let deadline = Instant::now() + READY_WAIT;
    while Instant::now() < deadline {
        if let Some(ack) = read_ready_ack(update_dir, tx_id) {
            if ack.helper == helper_id {
                return Ok(helper_id);
            }
            return Err("readiness ack from wrong process".into());
        }
        if matches!(child.try_wait(), Ok(Some(_))) {
            return Err("helper exited before acknowledging".into());
        }
        std::thread::sleep(POLL);
    }
    Err("helper did not acknowledge in time".into())
}

/// Launches `bundle` via LaunchServices (`/usr/bin/open -n -a <bundle>`).
pub fn open_bundle(bundle: &Path) -> Result<Option<ProcessIdentity>, String> {
    let mut cmd = Command::new("/usr/bin/open");
    cmd.arg("-n").arg("-a").arg(bundle);
    if cfg!(feature = "macos-qa") {
        cmd.args(["--args", "--qa-isolated", "--empty"]);
    }
    let status = cmd.status().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("open failed with {status}"));
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Ok(procs) = processes_executing_from(bundle, &[std::process::id() as i32])
            && let Some(first) = procs.into_iter().next()
        {
            return Ok(Some(first));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(None)
}

/// Bounded SIGTERM (5s) -> SIGKILL (5s) stop for a specific process identity.
pub fn stop_process(id: &ProcessIdentity) -> bool {
    if matches!(has_exited(id), Ok(true)) {
        return true;
    }
    unsafe { libc::kill(id.pid, libc::SIGTERM) };
    let soft_deadline = Instant::now() + STOP_WAIT;
    while Instant::now() < soft_deadline {
        if matches!(has_exited(id), Ok(true)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    unsafe { libc::kill(id.pid, libc::SIGKILL) };
    let hard_deadline = Instant::now() + STOP_WAIT;
    while Instant::now() < hard_deadline {
        if matches!(has_exited(id), Ok(true)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    matches!(has_exited(id), Ok(true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_1_files_keep_their_names_and_wire_shape() {
        let tx = TxId::from_bytes([0xab; 16]).unwrap();
        assert_eq!(app_file(&tx), format!("handoff-app-{}.json", tx.as_str()));
        assert_eq!(
            ready_file(&tx),
            format!("handoff-ready-{}.json", tx.as_str())
        );
        let args = helper_args(&tx);
        assert_eq!(parse_helper_args(&args).unwrap(), tx);
        let app_json = format!(
            r#"{{"tx_id":"{}","protocol":1,"app":{{"pid":42,"start_sec":10,"start_usec":20}},"executable":"/Applications/Agent Usage Monitor.app/Contents/MacOS/agent-usage-monitor"}}"#,
            tx.as_str()
        );
        let parsed: AppRecord = serde_json::from_str(&app_json).unwrap();
        assert_eq!(parsed.app.pid, 42);
        let bad = app_json.replace("\"protocol\":1", "\"protocol\":1,\"extra\":true");
        assert!(serde_json::from_str::<AppRecord>(&bad).is_err());
    }
}
