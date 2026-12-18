//! Platform-independent transaction driver shared by update channels (F9.4a–F9.5e).
//!
//! It owns step ordering, journal/state transitions, recovery policy, health
//! deadlines and rollback limits. Filesystem, locking, process, authorization,
//! and channel effects enter through the runtime and operation traits.
//!
//! Journal phases used here: `Verified` (staged installer verified by F9.3)
//! -> `Prepared` (backup complete) -> `WaitingForExit` -> `Installing` ->
//! `Installed`, or `RollingBack` -> `RolledBack`; `Failed` before the
//! replacement started. Every write of the journal is serialised by
//! `update.lock`.

use std::ops::Deref;
use std::time::Duration;

#[cfg(windows)]
use agent_usage_monitor_core::update::TxName;
use agent_usage_monitor_core::update::{
    Fact, FailureKind, Journal, JournalError, JournalPhase, RecoveryAction, RecoveryFacts, TxId,
    parse_release_version, recover,
};
use serde::{Deserialize, Serialize};

#[cfg(all(test, windows))]
use super::{
    backup::Layout,
    lock::UpdateArea,
    registry::{RegError, Registry},
};

/// At most this many restore attempts per transaction before it is declared broken.
pub const MAX_RESTORE_RUNS: u32 = 3;
/// How long the helper waits for AUM to release the single-instance mutex.
pub const EXIT_WAIT: Duration = Duration::from_secs(60);
pub const GATE_WAIT: Duration = Duration::from_secs(3);
const EXIT_POLL: Duration = Duration::from_millis(50);

// The payloads marked below are only read by the macOS updater's messages.
#[derive(Debug)]
pub enum TxError {
    Journal(JournalError),
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Backup(String),
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Registry(String),
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Lock(RuntimeError),
    /// The fresh authorization (trust, channel, signature, SHA-256) failed.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    NotAuthorized(String),
    /// The offered version is not strictly newer than the installed one, or
    /// either cannot be parsed. Setup is never started (its own message box
    /// would block).
    VersionRefused,
    /// AUM did not exit within the wait.
    AumStillRunning,
    /// The journal is not in a phase this step can handle.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    WrongPhase(JournalPhase),
    /// Another helper owns the transaction.
    HelperBusy,
    /// Setup was killed or could not start (the process "died").
    SetupKilled,
    /// Injected stop (tests).
    Crashed,
    /// Declared broken: nothing more is touched automatically.
    Broken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InjectedFailure {
    Crashed,
}

/// Shared deterministic fault script for transaction/channel regression tests.
#[derive(Debug, Default, Clone)]
pub struct Faults {
    pub crash_at: Option<u32>,
    pub disk_full_after_chunks: Option<u32>,
    pub unreadable_file: Option<String>,
    counter: u32,
    #[cfg(windows)]
    pub(super) chunks: u32,
}

impl Faults {
    pub fn none() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub fn crash_at(step: u32) -> Self {
        Self {
            crash_at: Some(step),
            ..Self::default()
        }
    }

    pub fn point(&mut self) -> Result<(), InjectedFailure> {
        self.counter += 1;
        if self.crash_at == Some(self.counter) {
            Err(InjectedFailure::Crashed)
        } else {
            Ok(())
        }
    }

    #[cfg(test)]
    pub fn points_seen(&self) -> u32 {
        self.counter
    }
}

impl From<InjectedFailure> for TxError {
    fn from(_: InjectedFailure) -> Self {
        TxError::Crashed
    }
}

impl From<JournalError> for TxError {
    fn from(error: JournalError) -> Self {
        TxError::Journal(error)
    }
}
/// Runs the installer. F9.4b provides the real one.
pub trait SetupRunner {
    /// `Ok(exit_code)`, or `Err(SetupKilled)` when the process died abruptly.
    fn run(&mut self, request: &SetupRequest) -> Result<i32, TxError>;
}

#[derive(Debug, Clone)]
pub struct SetupRequest {
    pub from_version: String,
    pub to_version: String,
    pub tx_id: TxId,
}

/// The fresh authorization gate (architecture 25.1 to 25.4): trust state read
/// from the store, channel detected again, the chain re-checked, and the
/// SHA-256 of the installer file object recomputed through its own handle.
pub trait Authorizer {
    fn recheck(&mut self) -> Result<(), String>;
}

/// Starts and stops the application around the installation (F9.4b).
pub trait Relauncher {
    /// Starts the installed application (new version after an install, old
    /// version after a rollback).
    fn launch(&mut self) -> Result<(), String>;
    /// True while the process started by the last `launch` is running.
    fn alive(&mut self) -> bool;
    /// Ends that process (and nothing else).
    fn stop(&mut self);
    /// False when the last `stop` could not confirm that the process is gone.
    /// The Engine then touches no bundle: the journal stays as it is and a
    /// later recovery retries. Launchers that always confirm keep the default.
    fn stopped(&mut self) -> bool {
        true
    }
}

/// What the helper observes about the host.
pub trait Host {
    fn now_unix(&self) -> i64;
    /// True while the single-instance mutex of AUM exists.
    fn aum_running(&self) -> bool;
    fn sleep(&self, duration: Duration);
    /// The staged installer still exists and re-verifies.
    fn staged_intact(&self) -> Fact;
    /// How long the helper waits for the application to exit.
    fn exit_wait(&self) -> Duration {
        EXIT_WAIT
    }
    /// Called once by a helper that owns the transaction and found it in
    /// `WaitingForExit`, before it starts waiting for the application: the
    /// readiness acknowledgement of the handoff. It runs under the helper's
    /// ownership and must not wait for the application. The default does
    /// nothing (the Windows hosts have no acknowledgement).
    fn helper_ready(&self, _tx_id: &TxId) -> Result<(), String> {
        Ok(())
    }
}

/// Minimal transaction-runtime port used by the transaction driver. The Windows
/// implementation keeps its existing pinned directory and LockFileEx behavior;
/// another platform can supply equivalent journal and lock operations without
/// replacing the Engine's transaction policy.
pub trait RuntimeLock {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeError {
    Busy,
    Io(std::io::ErrorKind),
}

impl From<RuntimeError> for TxError {
    fn from(error: RuntimeError) -> Self {
        TxError::Lock(error)
    }
}

pub trait EngineRuntime {
    fn read_journal(&self) -> Result<Option<Journal>, JournalError>;
    fn write_journal(&self, journal: &Journal) -> Result<(), JournalError>;
    fn lock_gate(&self, wait: Duration) -> Result<Box<dyn RuntimeLock + '_>, RuntimeError>;
    fn try_helper_lock(&self) -> Result<Option<Box<dyn RuntimeLock + '_>>, RuntimeError>;
    fn helper_alive(&self) -> Result<bool, RuntimeError>;
    /// True when `update.lock` is this platform's only ownership gate: a
    /// helper owns the transaction by holding that gate for its whole life and
    /// there is no separate helper lock. The Windows runtime keeps its own
    /// per-operation gate plus the life-long `helper.lock` (the default).
    fn single_gate(&self) -> bool {
        false
    }
    /// Helper liveness for a caller that already owns the gate. The default
    /// is the platform's ordinary probe; a single-gate platform answers from
    /// the ownership itself: whoever holds the gate proves no helper holds it.
    fn helper_alive_under(&self, _gate: &OwnedGate<'_>) -> Result<bool, RuntimeError> {
        self.helper_alive()
    }
    fn read_private_file(&self, name: &str, max_bytes: u64) -> Result<Option<Vec<u8>>, String>;
    fn write_private_file(&self, name: &str, bytes: &[u8]) -> Result<(), String>;
    fn remove_private_file(&self, name: &str);
    /// Validate process evidence attached to a health report. Windows retains
    /// its existing transaction/version-only contract; macOS overrides this
    /// with the exact child process and signed bundle identity it launched.
    fn health_process_valid(
        &self,
        _journal: &Journal,
        evidence: Option<&HealthProcessEvidence>,
    ) -> bool {
        evidence.is_none()
    }
    fn cleanup_terminal(&self, journal: &Journal, gate: &OwnedGate<'_>);
    /// Cleanup for multi-lock platforms that historically release ownership
    /// before best-effort filesystem cleanup.
    fn cleanup_terminal_after_release(&self, _journal: &Journal) {}
}

/// Typed proof that the caller owns the update gate (`update.lock`).
///
/// The value *is* the real OS guard: it is created only by [`acquire_gate`] from
/// the guard the runtime returned, it records which
/// runtime issued it, it is neither `Send` nor `Sync` (a raw pointer and a
/// non-`Send` guard), and it cannot be cloned or copied. Operations that must
/// run under the gate take `&OwnedGate`, so the borrow cannot outlive the
/// guard and no operation can run "under the lock" without one. Releasing the
/// gate (drop, error or panic) ends every borrow of it at compile time.
pub struct OwnedGate<'a> {
    runtime: *const (),
    _guard: Box<dyn RuntimeLock + 'a>,
}

fn runtime_id(area: &dyn EngineRuntime) -> *const () {
    area as *const dyn EngineRuntime as *const ()
}

impl<'a> OwnedGate<'a> {
    /// Whether this ownership was issued by `area` (a gate of another update
    /// area proves nothing about this one).
    pub fn belongs_to(&self, area: &dyn EngineRuntime) -> bool {
        self.runtime == runtime_id(area)
    }
}

/// Takes the gate, waiting up to `wait`. The only way to obtain ownership.
pub fn acquire_gate(
    area: &dyn EngineRuntime,
    wait: Duration,
) -> Result<OwnedGate<'_>, RuntimeError> {
    let guard = area.lock_gate(wait)?;
    Ok(OwnedGate {
        runtime: runtime_id(area),
        _guard: guard,
    })
}

/// How one external operation owns the transaction.
///
/// * Single-gate platforms (macOS): the session *holds* the gate for its whole
///   life and every internal operation borrows that one ownership. A helper
///   session is the gate holder: a second helper, a start-up recovery and the
///   application's own journal writers cannot enter while it lives.
/// * Per-operation platforms (Windows): the session holds only the helper's
///   life-long lock (helper sessions) and every journal operation takes and
///   releases the gate by itself, exactly as before.
pub struct Session<'a> {
    area: &'a dyn EngineRuntime,
    held: Option<OwnedGate<'a>>,
    _helper: Option<Box<dyn RuntimeLock + 'a>>,
}

/// Ownership for one internal operation: the session's held gate, or a gate
/// taken just for this operation.
pub enum GateRef<'s, 'a> {
    Held(&'s OwnedGate<'a>),
    Fresh(OwnedGate<'a>),
}

impl<'a> Deref for GateRef<'_, 'a> {
    type Target = OwnedGate<'a>;
    fn deref(&self) -> &OwnedGate<'a> {
        match self {
            GateRef::Held(gate) => gate,
            GateRef::Fresh(gate) => gate,
        }
    }
}

impl<'a> Session<'a> {
    /// Entry for an operation that is not the helper (prepare, hand-over,
    /// start-up recovery).
    pub fn transaction(area: &'a dyn EngineRuntime) -> Result<Self, TxError> {
        let held = if area.single_gate() {
            Some(acquire_gate(area, GATE_WAIT)?)
        } else {
            None
        };
        Ok(Session {
            area,
            held,
            _helper: None,
        })
    }

    /// Entry for the helper; `Ok(None)` when another helper owns the
    /// transaction.
    ///
    /// On a single-gate platform a short-lived owner (the application's
    /// hand-over, staging, a start-up recovery) also holds the gate, so the
    /// helper waits for it up to [`GATE_WAIT`] with the real OS lock; only a
    /// gate that stays owned for the whole wait (a live helper) is refused.
    pub fn helper(area: &'a dyn EngineRuntime) -> Result<Option<Self>, TxError> {
        if area.single_gate() {
            return match acquire_gate(area, GATE_WAIT) {
                Ok(gate) => Ok(Some(Session {
                    area,
                    held: Some(gate),
                    _helper: None,
                })),
                Err(RuntimeError::Busy) => Ok(None),
                Err(error) => Err(error.into()),
            };
        }
        Ok(area.try_helper_lock()?.map(|helper| Session {
            area,
            held: None,
            _helper: Some(helper),
        }))
    }

    /// Ownership for the next internal operation.
    pub fn gate(&self) -> Result<GateRef<'_, 'a>, TxError> {
        match &self.held {
            Some(gate) => Ok(GateRef::Held(gate)),
            None => Ok(GateRef::Fresh(acquire_gate(self.area, GATE_WAIT)?)),
        }
    }
}

/// Production stand-ins of this build: nothing can be installed yet.
pub struct NotReady;

impl SetupRunner for NotReady {
    fn run(&mut self, _request: &SetupRequest) -> Result<i32, TxError> {
        Err(TxError::SetupKilled)
    }
}

impl Relauncher for NotReady {
    fn launch(&mut self) -> Result<(), String> {
        Err("the Windows installer adapter is not available in this build".to_string())
    }
    fn alive(&mut self) -> bool {
        false
    }
    fn stop(&mut self) {}
}

impl Authorizer for NotReady {
    fn recheck(&mut self) -> Result<(), String> {
        Err("the Windows installer adapter is not available in this build".to_string())
    }
}

/// Persisted next to the journal; bounds every recovery loop.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryState {
    pub tx_id: String,
    pub restore_runs: u32,
    pub installer_retry_used: bool,
    pub broken: bool,
}

fn recovery_file(tx_id: &TxId) -> String {
    format!("recovery-{}.json", tx_id.as_str())
}

/// True when this transaction was declared broken by an earlier recovery
/// (nothing more is touched automatically). Unreadable state counts as broken.
pub fn recovery_marked_broken(area: &dyn EngineRuntime, tx_id: &TxId) -> bool {
    let name = recovery_file(tx_id);
    match area.read_private_file(&name, 16 * 1024) {
        Ok(Some(bytes)) => serde_json::from_slice::<RecoveryState>(&bytes)
            .map(|state| state.tx_id != tx_id.as_str() || state.broken)
            .unwrap_or(true),
        Ok(None) => false,
        Err(_) => true,
    }
}

/// Records that an unfinished Portable transaction cannot be recovered because its target
/// binding is absent or invalid. The journal remains authoritative and untouched; this
/// transaction-scoped marker reports `Unconfirmed` and prevents automatic recovery loops.
pub fn mark_recovery_broken_for_journal(area: &dyn EngineRuntime, journal: &Journal) -> bool {
    let Ok(_lock) = area.lock_gate(GATE_WAIT) else {
        return false;
    };
    let Ok(Some(current)) = area.read_journal() else {
        return false;
    };
    if current.channel != agent_usage_monitor_core::update::Channel::WindowsPortable
        || current.channel != journal.channel
        || current.tx_id != journal.tx_id
        || current.phase.is_terminal()
    {
        return false;
    }
    let state = RecoveryState {
        tx_id: journal.tx_id.as_str().to_string(),
        broken: true,
        ..RecoveryState::default()
    };
    serde_json::to_vec(&state).ok().is_some_and(|bytes| {
        area.write_private_file(&recovery_file(&journal.tx_id), &bytes)
            .is_ok()
    })
}

/// Everything the engine needs that is specific to one channel: what is installed,
/// how the old state is backed up, restored and compared, and what "install"
/// means. The **order** of the steps, the journal, the locks, the waits, the health
/// check and the bounded recovery stay in [`Engine`] and are shared by every channel.
/// Windows Installer channel effects stay in `installer_ops`, outside this
/// shared transaction driver.
pub trait ChannelOps {
    /// The installed application file is there.
    fn app_present(&self) -> bool;
    /// The installed version, when it can be read.
    fn installed_version(&self) -> Result<Option<String>, TxError>;
    /// Creates the backup of this transaction and verifies it.
    fn create_backup(&mut self, journal: &Journal, faults: &mut Faults) -> Result<(), TxError>;
    /// Removes this transaction's own backup (best effort, never follows links).
    fn remove_backup(&self, journal: &Journal);
    /// Removes the backup when cleanup must be durable before the journal is
    /// advanced. Returns `true` when the journal may clear its backup record,
    /// or `false` when cleanup was safely deferred. Channels that can report
    /// cleanup failures override this; the default preserves the established
    /// best-effort behavior.
    fn remove_backup_checked(&self, journal: &Journal) -> Result<bool, TxError> {
        self.remove_backup(journal);
        Ok(true)
    }
    /// Performs channel-owned, identity-bound cleanup after an authoritative
    /// terminal journal state. Channels without transaction artifacts may
    /// keep the default; macOS uses the live operation context and its M4
    /// ledger instead of trying to rediscover the target from `current_exe`.
    fn cleanup_finished(&self, _journal: &Journal) -> Result<(), TxError> {
        Ok(())
    }
    /// The backup of this transaction can be loaded and is intact.
    fn backup_loadable(&self, journal: &Journal) -> Result<bool, TxError>;
    /// One idempotent restore attempt.
    fn restore_backup(&mut self, journal: &Journal, faults: &mut Faults) -> Result<(), TxError>;
    /// After a restore: the installed state equals the backup exactly.
    fn matches_backup(&self, journal: &Journal) -> Result<bool, TxError>;
    /// The installed state compared with the backup, for recovery decisions.
    fn installed_matches_old(&self, journal: &Journal) -> Fact;
    /// Performs the installation (Setup for Inno). `Err(SetupKilled)` when it died.
    fn run_install(&mut self, request: &SetupRequest, faults: &mut Faults) -> Result<i32, TxError>;
    /// Whether the verified installer may be run once more after a failed restore (O7).
    fn install_retry_allowed(&self) -> bool {
        true
    }
}

pub struct Engine<'a> {
    pub area: &'a dyn EngineRuntime,
    pub ops: Box<dyn ChannelOps + 'a>,
    pub auth: &'a mut dyn Authorizer,
    pub host: &'a dyn Host,
    pub launcher: &'a mut dyn Relauncher,
    pub faults: &'a mut Faults,
}

/// How long the new version has to report that it started well: the 30 s of the
/// core's recovery rules (`HEALTH_DEADLINE_SECONDS`, architecture 17), polled 5x a second.
pub const HEALTH_SECONDS: u32 = 30;
pub const HEALTH_POLLS: u32 = HEALTH_SECONDS * 5;
const HEALTH_POLL: Duration = Duration::from_millis(200);
const HEALTH_MAX_BYTES: u64 = 4096;

fn health_file(tx_id: &TxId) -> String {
    format!("health-{}.json", tx_id.as_str())
}

pub(super) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HealthReport {
    tx_id: String,
    version: String,
    #[serde(default)]
    process: Option<HealthProcessEvidence>,
}

/// Kernel and signed-bundle evidence for the exact application process that
/// reported health. The macOS runtime compares it with its helper launch
/// record and rechecks the live PID/start-time/executable identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthProcessEvidence {
    pub pid: i32,
    pub start_sec: u64,
    pub start_usec: u64,
    pub executable: std::path::PathBuf,
    pub bundle_id: String,
    pub team_id: String,
    pub designated_requirement: String,
}

/// Called by the **new** application once it is up: records that this version
/// of this transaction started. Does nothing unless the journal says
/// `Installed` for exactly this version. Returns whether a report was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthReportResult {
    /// The Engine validated and committed `Healthy` under the ownership gate.
    Finalized,
    /// A transaction-bound report was persisted for its live helper to consume.
    Recorded,
    /// No matching installed transaction currently accepts this report.
    Deferred,
}

pub fn report_health_result_in(
    area: &dyn EngineRuntime,
    running_version: &str,
) -> Result<HealthReportResult, TxError> {
    report_health_result_with_process_in(area, running_version, None)
}

pub fn report_health_result_with_process_in(
    area: &dyn EngineRuntime,
    running_version: &str,
    process: Option<HealthProcessEvidence>,
) -> Result<HealthReportResult, TxError> {
    // On a single-gate platform a live helper holds the gate for its whole
    // life, so waiting for it would only burn the timeout: take it or leave it.
    let wait = if area.single_gate() {
        Duration::ZERO
    } else {
        GATE_WAIT
    };
    let gate = match acquire_gate(area, wait) {
        Ok(gate) => gate,
        Err(RuntimeError::Busy) if area.single_gate() => {
            return report_health_to_owner(area, running_version, process.as_ref());
        }
        Err(error) => return Err(error.into()),
    };
    let Some(journal) = read_journal_owned(area, &gate)? else {
        return Ok(HealthReportResult::Deferred);
    };
    if journal.phase != JournalPhase::Installed || journal.to_version != running_version {
        return Ok(HealthReportResult::Deferred);
    }
    if !area.health_process_valid(&journal, process.as_ref()) {
        return Ok(HealthReportResult::Deferred);
    }
    record_health_report(area, &journal, running_version, process.as_ref())?;
    // A live helper ends the transaction. When it died (killed, crashed), the
    // application that is verifiably up does it, so the update is not left
    // "installed" forever.
    if matches!(area.helper_alive_under(&gate), Ok(false)) {
        let mut journal = journal;
        journal.advance(JournalPhase::Healthy, unix_now())?;
        write_journal_owned(area, &gate, &journal)?;
        let cleanup_after_release = !area.single_gate();
        if !cleanup_after_release {
            area.cleanup_terminal(&journal, &gate);
        }
        drop(gate);
        if cleanup_after_release {
            area.cleanup_terminal_after_release(&journal);
        }
        return Ok(HealthReportResult::Finalized);
    }
    drop(gate);
    Ok(HealthReportResult::Recorded)
}

/// Compatibility wrapper for platform adapters that only need to know whether
/// a matching transaction accepted a report. Lifecycle owners should use the
/// typed result so `Recorded` is never mistaken for final health acceptance.
#[cfg(any(target_os = "macos", test))]
pub fn report_health_in(area: &dyn EngineRuntime, running_version: &str) -> Result<bool, TxError> {
    report_health_result_in(area, running_version)
        .map(|result| !matches!(result, HealthReportResult::Deferred))
}

/// Single-gate platforms only: the gate is owned by someone else (a live
/// helper session). The report is a bounded, transaction-bound private file
/// that the owner validates itself; the journal is read (an atomic snapshot)
/// but never written, so the owner's transaction is not touched.
fn report_health_to_owner(
    area: &dyn EngineRuntime,
    running_version: &str,
    process: Option<&HealthProcessEvidence>,
) -> Result<HealthReportResult, TxError> {
    let Some(journal) = area.read_journal()? else {
        return Ok(HealthReportResult::Deferred);
    };
    if journal.phase != JournalPhase::Installed || journal.to_version != running_version {
        return Ok(HealthReportResult::Deferred);
    }
    if !area.health_process_valid(&journal, process) {
        return Ok(HealthReportResult::Deferred);
    }
    record_health_report(area, &journal, running_version, process)?;
    Ok(HealthReportResult::Recorded)
}

fn record_health_report(
    area: &dyn EngineRuntime,
    journal: &Journal,
    running_version: &str,
    process: Option<&HealthProcessEvidence>,
) -> Result<(), TxError> {
    let report = HealthReport {
        tx_id: journal.tx_id.as_str().to_string(),
        version: running_version.to_string(),
        process: process.cloned(),
    };
    let bytes = serde_json::to_vec(&report).map_err(|_| TxError::Broken)?;
    area.write_private_file(&health_file(&journal.tx_id), &bytes)
        .map_err(TxError::Backup)
}

fn ownership_error() -> TxError {
    TxError::Lock(RuntimeError::Io(std::io::ErrorKind::PermissionDenied))
}

/// Reads the journal; the gate must have been issued by this runtime.
fn read_journal_owned(
    area: &dyn EngineRuntime,
    gate: &OwnedGate<'_>,
) -> Result<Option<Journal>, TxError> {
    if !gate.belongs_to(area) {
        return Err(ownership_error());
    }
    Ok(area.read_journal()?)
}

/// Writes the journal; the gate must have been issued by this runtime.
fn write_journal_owned(
    area: &dyn EngineRuntime,
    gate: &OwnedGate<'_>,
    journal: &Journal,
) -> Result<(), TxError> {
    if !gate.belongs_to(area) {
        return Err(ownership_error());
    }
    area.write_journal(journal)?;
    Ok(())
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The new version is installed, started and reported healthy.
    Healthy,
    /// The previous version was restored.
    RolledBack,
    /// Failed before anything was replaced.
    Failed(FailureKind),
    /// Nothing to do.
    Nothing,
    /// The new version is installed and still within its health window.
    AwaitHealth,
    /// Not repairable automatically; no file was touched further.
    Broken,
}

impl Engine<'_> {
    /// Reads the journal under the session's ownership of `update.lock`.
    fn load_in(&self, session: &Session<'_>) -> Result<Option<Journal>, TxError> {
        let gate = session.gate()?;
        read_journal_owned(self.area, &gate)
    }

    /// Writes the journal under the session's ownership of `update.lock`.
    fn save_in(&self, session: &Session<'_>, journal: &Journal) -> Result<(), TxError> {
        let gate = session.gate()?;
        write_journal_owned(self.area, &gate, journal)
    }

    fn cleanup_terminal_in(&self, session: &Session<'_>, journal: &Journal) -> Result<(), TxError> {
        if journal.phase.is_terminal() && self.area.single_gate() {
            self.ops.cleanup_finished(journal)?;
            let gate = session.gate()?;
            self.area.cleanup_terminal(journal, &gate);
        }
        Ok(())
    }

    /// The installed application file is there (the installation reported success).
    /// Setup is started only for a strictly newer, parseable version (its own
    /// downgrade message box is not suppressible and would hang).
    fn preflight(&self, journal: &Journal) -> Result<(), TxError> {
        let installed = self
            .ops
            .installed_version()?
            .ok_or(TxError::VersionRefused)?;
        let installed = parse_release_version(&installed).map_err(|_| TxError::VersionRefused)?;
        let current =
            parse_release_version(&journal.from_version).map_err(|_| TxError::VersionRefused)?;
        let target =
            parse_release_version(&journal.to_version).map_err(|_| TxError::VersionRefused)?;
        if installed != current || target <= installed {
            return Err(TxError::VersionRefused);
        }
        Ok(())
    }

    #[cfg(windows)]
    pub(super) fn names(journal: &Journal) -> Result<TxName, TxError> {
        Ok(agent_usage_monitor_core::update::expected_backup_name(
            journal.channel,
            &journal.from_version,
            &journal.tx_id,
        )
        .map_err(JournalError::Path)?)
    }

    // ---------------------------------------------------------------- prepare

    /// AUM side, journal at `Verified`: re-authorize, pre-flight, back up,
    /// verify the backup, record it and move to `Prepared`. Any failure ends
    /// the transaction as `Failed(Prepare)` with the partial backup removed
    /// and the installed files untouched.
    pub fn prepare(&mut self) -> Result<Outcome, TxError> {
        let session = Session::transaction(self.area)?;
        let mut journal = self
            .load_in(&session)?
            .ok_or(TxError::WrongPhase(JournalPhase::Failed))?;
        if journal.phase != JournalPhase::Verified {
            return Err(TxError::WrongPhase(journal.phase));
        }
        match self.prepare_steps(&session, &mut journal) {
            Ok(()) => Ok(Outcome::Nothing),
            Err(TxError::Crashed) => Err(TxError::Crashed),
            Err(_error) => {
                self.ops.remove_backup(&journal);
                journal.backup = None;
                journal.fail(FailureKind::Prepare, self.host.now_unix())?;
                self.save_in(&session, &journal)?;
                Ok(Outcome::Failed(FailureKind::Prepare))
            }
        }
    }

    fn prepare_steps(
        &mut self,
        session: &Session<'_>,
        journal: &mut Journal,
    ) -> Result<(), TxError> {
        self.auth.recheck().map_err(TxError::NotAuthorized)?;
        self.preflight(journal)?;
        self.ops.create_backup(journal, self.faults)?;
        journal.record_backup(true)?;
        journal.advance(JournalPhase::Prepared, self.host.now_unix())?;
        self.save_in(session, journal)
    }

    /// AUM side, after `Prepared`: hand the transaction to the helper.
    pub fn hand_over(&mut self) -> Result<(), TxError> {
        let session = Session::transaction(self.area)?;
        let mut journal = self
            .load_in(&session)?
            .ok_or(TxError::WrongPhase(JournalPhase::Failed))?;
        journal.advance(JournalPhase::WaitingForExit, self.host.now_unix())?;
        self.save_in(&session, &journal)
    }

    /// AUM side, when the helper could not be started or never acknowledged
    /// the handoff: ends the transaction as `Failed(Prepare)`, but only while
    /// the authoritative journal (read under a fresh ownership) still says
    /// `WaitingForExit` for exactly `tx_id`. A helper that already moved the
    /// transaction on (`Installing` and later) is never overruled, and nothing
    /// of the installation is touched. When a live helper owns the gate the
    /// call times out with a lock error and changes nothing.
    #[cfg(target_os = "macos")]
    pub fn abort_handoff(&mut self, tx_id: &TxId) -> Result<Outcome, TxError> {
        let session = Session::transaction(self.area)?;
        let mut journal = self
            .load_in(&session)?
            .ok_or(TxError::WrongPhase(JournalPhase::Failed))?;
        if journal.tx_id != *tx_id {
            return Err(TxError::WrongPhase(journal.phase));
        }
        if journal.phase != JournalPhase::WaitingForExit {
            return Err(TxError::WrongPhase(journal.phase));
        }
        journal.fail(FailureKind::Prepare, self.host.now_unix())?;
        self.save_in(&session, &journal)?;
        self.cleanup_terminal_in(&session, &journal)?;
        Ok(Outcome::Failed(FailureKind::Prepare))
    }

    // ----------------------------------------------------------------- helper

    /// Helper side: wait for AUM to exit, install, and roll back on failure.
    pub fn run_helper(&mut self) -> Result<Outcome, TxError> {
        // One helper at a time; the lock is released by the system if we die.
        // On a single-gate platform the helper session *is* the gate owner.
        let session = Session::helper(self.area)?.ok_or(TxError::HelperBusy)?;
        self.faults.point()?;
        let mut journal = self
            .load_in(&session)?
            .ok_or(TxError::WrongPhase(JournalPhase::Failed))?;
        match journal.phase {
            JournalPhase::WaitingForExit => {
                // The journal was just read under this session's ownership:
                // acknowledge the handoff for exactly this transaction.
                self.host
                    .helper_ready(&journal.tx_id)
                    .map_err(TxError::Backup)?;
            }
            JournalPhase::Installing | JournalPhase::Installed | JournalPhase::RollingBack => {
                // A previous helper died. The application that noticed it
                // (and handed the recovery over) has to be gone first: the
                // files cannot be restored under a running executable.
                self.wait_for_exit()?;
                let outcome = self.recover_journal(&session, journal)?;
                match outcome {
                    // The application was closed for this: the old version comes back.
                    Outcome::RolledBack => {
                        let _ = self.launcher.launch();
                    }
                    // Installed and still inside its health window, but nobody is
                    // waiting for the report any more: start it and wait.
                    Outcome::AwaitHealth => {
                        if let Some(mut fresh) = self.load_in(&session)? {
                            // The install finished before it could be recorded.
                            if fresh.phase == JournalPhase::Installing {
                                fresh.advance(JournalPhase::Installed, self.host.now_unix())?;
                                self.save_in(&session, &fresh)?;
                            }
                            if fresh.phase == JournalPhase::Installed {
                                return self.after_install(&session, fresh);
                            }
                        }
                    }
                    _ => {}
                }
                return Ok(outcome);
            }
            phase => return Err(TxError::WrongPhase(phase)),
        }
        // Wait for the single-instance mutex to disappear and take the
        // transition under the same lock that AUM's start gate uses.
        let started = std::time::Instant::now();
        loop {
            match self.try_begin_installing(&session, &mut journal) {
                Ok(true) => break,
                Ok(false) => {
                    if started.elapsed() >= self.host.exit_wait() {
                        return self.fail_before_install(&session, journal);
                    }
                    self.host.sleep(EXIT_POLL);
                }
                Err(TxError::Crashed) => return Err(TxError::Crashed),
                Err(_) => return self.fail_before_install(&session, journal),
            }
        }
        self.faults.point()?;
        let request = SetupRequest {
            from_version: journal.from_version.clone(),
            to_version: journal.to_version.clone(),
            tx_id: journal.tx_id.clone(),
        };
        let exit = match self.ops.run_install(&request, self.faults) {
            Ok(code) => Some(code),
            Err(TxError::SetupKilled) => None,
            Err(other) => return Err(other),
        };
        self.faults.point()?;
        let installed_ok = exit == Some(0)
            && self.ops.installed_version()?.as_deref() == Some(journal.to_version.as_str())
            && self.ops.app_present();
        if installed_ok {
            journal.advance(JournalPhase::Installed, self.host.now_unix())?;
            self.save_in(&session, &journal)?;
            return self.after_install(&session, journal);
        }
        // A non-zero exit, a killed installer or a wrong version: the state may
        // be mixed, so the files are restored from the backup.
        self.rollback(&session, journal, FailureKind::Install)
    }

    /// Waits (bounded) until the application's single-instance mutex is gone.
    fn wait_for_exit(&mut self) -> Result<(), TxError> {
        let started = std::time::Instant::now();
        while self.host.aum_running() {
            if started.elapsed() >= self.host.exit_wait() {
                return Err(TxError::AumStillRunning);
            }
            self.host.sleep(EXIT_POLL);
        }
        Ok(())
    }

    /// The new version is installed: start it and wait (bounded) for its health
    /// report. Without one, or when it dies, the old version comes back.
    fn after_install(
        &mut self,
        session: &Session<'_>,
        journal: Journal,
    ) -> Result<Outcome, TxError> {
        self.faults.point()?;
        if self.launcher.launch().is_err() {
            return self.roll_back_installed(session, journal);
        }
        for _ in 0..HEALTH_POLLS {
            self.faults.point()?;
            if self.health_reported(&journal) {
                return self.finish_healthy(session, journal);
            }
            if !self.launcher.alive() {
                break;
            }
            self.host.sleep(HEALTH_POLL);
        }
        // One last look: a report may have arrived with the last poll.
        if self.health_reported(&journal) {
            return self.finish_healthy(session, journal);
        }
        self.roll_back_installed(session, journal)
    }

    fn health_reported(&self, journal: &Journal) -> bool {
        let Ok(Some(bytes)) = self
            .area
            .read_private_file(&health_file(&journal.tx_id), HEALTH_MAX_BYTES)
        else {
            return false;
        };
        serde_json::from_slice::<HealthReport>(&bytes).is_ok_and(|report| {
            report.tx_id == journal.tx_id.as_str()
                && report.version == journal.to_version
                && self
                    .area
                    .health_process_valid(journal, report.process.as_ref())
        })
    }

    fn finish_healthy(
        &mut self,
        session: &Session<'_>,
        mut journal: Journal,
    ) -> Result<Outcome, TxError> {
        journal.advance(JournalPhase::Healthy, self.host.now_unix())?;
        self.save_in(session, &journal)?;
        if self.area.single_gate() {
            // macOS cleanup revalidates the journal-bound recovery context and
            // M4 ledger before removing the transaction directory.
            self.cleanup_terminal_in(session, &journal)?;
        } else {
            // Preserve the established Windows cleanup order and behavior.
            self.ops.remove_backup(&journal);
            self.area.remove_private_file(&health_file(&journal.tx_id));
            self.area
                .remove_private_file(&recovery_file(&journal.tx_id));
        }
        Ok(Outcome::Healthy)
    }

    /// The new version failed to start or to report: stop it, restore the old
    /// files, registry and shortcut, and start the old version again.
    fn roll_back_installed(
        &mut self,
        session: &Session<'_>,
        mut journal: Journal,
    ) -> Result<Outcome, TxError> {
        self.launcher.stop();
        if !self.launcher.stopped() {
            // Replacing the bundle under a process that may still run would
            // leave two versions alive; leave `Installed` for recovery.
            return Err(TxError::AumStillRunning);
        }
        journal.fail(FailureKind::Relaunch, self.host.now_unix())?;
        self.save_in(session, &journal)?;
        self.faults.point()?;
        let outcome = self.restore_phase(session, journal)?;
        if outcome == Outcome::RolledBack {
            let _ = self.launcher.launch();
        }
        Ok(outcome)
    }

    /// Under `update.lock`: the mutex must be absent and the journal must still
    /// say `WaitingForExit`; then write `Installing`. Returns `Ok(false)` when
    /// the application is still running.
    fn try_begin_installing(
        &mut self,
        session: &Session<'_>,
        journal: &mut Journal,
    ) -> Result<bool, TxError> {
        let gate = session.gate()?;
        let fresh = read_journal_owned(self.area, &gate)?
            .ok_or(TxError::WrongPhase(JournalPhase::Failed))?;
        if fresh.phase != JournalPhase::WaitingForExit || fresh.tx_id != journal.tx_id {
            return Err(TxError::WrongPhase(fresh.phase));
        }
        if self.host.aum_running() {
            return Ok(false);
        }
        // After the wait: authorization and version are checked again.
        self.auth.recheck().map_err(TxError::NotAuthorized)?;
        self.preflight(&fresh)?;
        let mut next = fresh;
        next.advance(JournalPhase::Installing, self.host.now_unix())?;
        write_journal_owned(self.area, &gate, &next)?;
        *journal = next;
        Ok(true)
    }

    fn fail_before_install(
        &mut self,
        session: &Session<'_>,
        mut journal: Journal,
    ) -> Result<Outcome, TxError> {
        // Re-read: the phase may have moved while we waited.
        if let Some(fresh) = self.load_in(session)?
            && fresh.tx_id == journal.tx_id
        {
            journal = fresh;
        }
        if journal.phase == JournalPhase::WaitingForExit {
            journal.fail(FailureKind::Prepare, self.host.now_unix())?;
            self.save_in(session, &journal)?;
            Ok(Outcome::Failed(FailureKind::Prepare))
        } else {
            Err(TxError::WrongPhase(journal.phase))
        }
    }

    // --------------------------------------------------------------- rollback

    fn rollback(
        &mut self,
        session: &Session<'_>,
        mut journal: Journal,
        kind: FailureKind,
    ) -> Result<Outcome, TxError> {
        if journal.phase != JournalPhase::RollingBack {
            journal.fail(kind, self.host.now_unix())?;
            self.save_in(session, &journal)?;
        }
        self.faults.point()?;
        let outcome = self.restore_phase(session, journal)?;
        // The application was closed for the update: the old version comes back.
        if outcome == Outcome::RolledBack {
            let _ = self.launcher.launch();
        }
        Ok(outcome)
    }

    /// Restores the backup (bounded by [`MAX_RESTORE_RUNS`]) and records `RolledBack`.
    fn restore_phase(
        &mut self,
        session: &Session<'_>,
        mut journal: Journal,
    ) -> Result<Outcome, TxError> {
        let mut state = self.recovery_state(&journal)?;
        if state.broken {
            return Ok(Outcome::Broken);
        }
        if self.ops.backup_loadable(&journal)? {
            while state.restore_runs < MAX_RESTORE_RUNS {
                state.restore_runs += 1;
                self.save_recovery_state(&state)?;
                match self.ops.restore_backup(&journal, self.faults) {
                    Ok(()) => {
                        if self.ops.matches_backup(&journal)? {
                            journal.advance(JournalPhase::RolledBack, self.host.now_unix())?;
                            self.save_in(session, &journal)?;
                            self.cleanup_terminal_in(session, &journal)?;
                            return Ok(Outcome::RolledBack);
                        }
                    }
                    Err(TxError::Crashed) => return Err(TxError::Crashed),
                    Err(_) => {}
                }
            }
        }
        self.installer_retry_or_broken(session, journal, state)
    }

    /// O7: one automatic re-run of the verified installer, only after a fresh
    /// authorization; a second failure (or an unverifiable installer) ends in
    /// `Broken`, which no later start touches again.
    fn installer_retry_or_broken(
        &mut self,
        session: &Session<'_>,
        mut journal: Journal,
        mut state: RecoveryState,
    ) -> Result<Outcome, TxError> {
        if state.installer_retry_used
            || !self.ops.install_retry_allowed()
            || self.auth.recheck().is_err()
        {
            state.broken = true;
            self.save_recovery_state(&state)?;
            return Ok(Outcome::Broken);
        }
        state.installer_retry_used = true;
        self.save_recovery_state(&state)?;
        let request = SetupRequest {
            from_version: journal.from_version.clone(),
            to_version: journal.to_version.clone(),
            tx_id: journal.tx_id.clone(),
        };
        let exit = match self.ops.run_install(&request, self.faults) {
            Ok(code) => Some(code),
            Err(TxError::SetupKilled) => None,
            Err(other) => return Err(other),
        };
        if exit == Some(0)
            && self.ops.installed_version()?.as_deref() == Some(journal.to_version.as_str())
            && self.ops.app_present()
        {
            // The target version is installed after all: the journal returns to
            // `Installed` and the normal health window applies.
            journal.phase = JournalPhase::Installed;
            journal.failure = None;
            journal.updated_unix = self.host.now_unix();
            self.save_in(session, &journal)?;
            return self.after_install(session, journal);
        }
        state.broken = true;
        self.save_recovery_state(&state)?;
        Ok(Outcome::Broken)
    }

    fn recovery_state(&self, journal: &Journal) -> Result<RecoveryState, TxError> {
        let name = recovery_file(&journal.tx_id);
        let Some(bytes) = self
            .area
            .read_private_file(&name, 16 * 1024)
            .map_err(TxError::Backup)?
        else {
            return Ok(RecoveryState {
                tx_id: journal.tx_id.as_str().to_string(),
                ..RecoveryState::default()
            });
        };
        match serde_json::from_slice::<RecoveryState>(&bytes) {
            Ok(state) if state.tx_id == journal.tx_id.as_str() => Ok(state),
            // A damaged or foreign state file must not allow endless retries.
            _ => Ok(RecoveryState {
                tx_id: journal.tx_id.as_str().to_string(),
                restore_runs: MAX_RESTORE_RUNS,
                installer_retry_used: true,
                broken: true,
            }),
        }
    }

    fn save_recovery_state(&self, state: &RecoveryState) -> Result<(), TxError> {
        let tx = TxId::new(&state.tx_id).map_err(|e| TxError::Journal(JournalError::Path(e)))?;
        let bytes = serde_json::to_vec(state).map_err(|_| TxError::Broken)?;
        self.area
            .write_private_file(&recovery_file(&tx), &bytes)
            .map_err(TxError::Backup)?;
        Ok(())
    }

    // --------------------------------------------------------------- recovery

    /// Start-up recovery of an interrupted transaction (idempotent).
    pub fn recover_on_start(&mut self) -> Result<Outcome, TxError> {
        let session = Session::transaction(self.area)?;
        let Some(journal) = self.load_in(&session)? else {
            return Ok(Outcome::Nothing);
        };
        self.recover_journal(&session, journal)
    }

    fn recover_journal(
        &mut self,
        session: &Session<'_>,
        journal: Journal,
    ) -> Result<Outcome, TxError> {
        if journal.phase.is_terminal() && journal.phase != JournalPhase::Healthy {
            self.cleanup_terminal_in(session, &journal)?;
            return Ok(Outcome::Nothing);
        }
        // Before the backup exists nothing of the installation has been touched
        // by this transaction (the staging folder is the only thing it wrote):
        // there is nothing to compare with or to restore.
        if matches!(
            journal.phase,
            JournalPhase::Downloading | JournalPhase::Verified
        ) {
            return self.discard(session, journal);
        }
        let installed_matches_old = self.ops.installed_matches_old(&journal);
        let installed_matches_new = match self.ops.installed_version() {
            Ok(Some(version)) if version == journal.to_version => Fact::Yes,
            Ok(_) => Fact::No,
            Err(_) => Fact::Unknown,
        };
        let facts = RecoveryFacts {
            now_unix: self.host.now_unix(),
            installed_matches_old,
            installed_matches_new,
            staged_intact: self.host.staged_intact(),
            running_is_new_version: installed_matches_new == Fact::Yes,
        };
        match recover(&journal, &facts) {
            RecoveryAction::Nothing => Ok(Outcome::Nothing),
            RecoveryAction::AwaitHealthReport => Ok(Outcome::AwaitHealth),
            RecoveryAction::DiscardStagingAndIdle => self.discard(session, journal),
            RecoveryAction::RestoreBackupAndRelaunchOld => {
                let mut journal = journal;
                if journal.phase != JournalPhase::RollingBack {
                    let kind = if journal.phase == JournalPhase::Installed {
                        FailureKind::Relaunch
                    } else {
                        FailureKind::Install
                    };
                    journal.fail(kind, self.host.now_unix())?;
                    self.save_in(session, &journal)?;
                }
                self.restore_phase(session, journal)
            }
            RecoveryAction::CleanUpBackup => {
                let mut journal = journal;
                if self.ops.remove_backup_checked(&journal)? {
                    journal.backup = None;
                    self.save_in(session, &journal)?;
                }
                self.cleanup_terminal_in(session, &journal)?;
                Ok(Outcome::Nothing)
            }
            RecoveryAction::ReportBrokenInstall => {
                let mut state = self.recovery_state(&journal)?;
                state.broken = true;
                self.save_recovery_state(&state)?;
                Ok(Outcome::Broken)
            }
        }
    }

    /// Nothing was replaced: end the transaction without touching any file.
    fn discard(&mut self, session: &Session<'_>, mut journal: Journal) -> Result<Outcome, TxError> {
        let kind = match journal.phase {
            JournalPhase::Downloading => FailureKind::Download,
            JournalPhase::Installing => {
                // The replacement never changed anything (old files intact).
                journal.fail(FailureKind::Install, self.host.now_unix())?;
                self.save_in(session, &journal)?;
                journal.advance(JournalPhase::RolledBack, self.host.now_unix())?;
                self.save_in(session, &journal)?;
                self.cleanup_terminal_in(session, &journal)?;
                return Ok(Outcome::RolledBack);
            }
            JournalPhase::Installed => {
                journal.fail(FailureKind::Relaunch, self.host.now_unix())?;
                self.save_in(session, &journal)?;
                journal.advance(JournalPhase::RolledBack, self.host.now_unix())?;
                self.save_in(session, &journal)?;
                self.cleanup_terminal_in(session, &journal)?;
                return Ok(Outcome::RolledBack);
            }
            _ => FailureKind::Prepare,
        };
        if journal.phase.permitted_failures().contains(&kind) {
            journal.fail(kind, self.host.now_unix())?;
            self.save_in(session, &journal)?;
            self.cleanup_terminal_in(session, &journal)?;
        }
        Ok(Outcome::Failed(kind))
    }
}

/// Doubles every channel's transaction tests need: a host whose clock stands
/// still and whose application is never running, and an authorizer that always agrees.
#[cfg(test)]
pub(crate) mod test_doubles {
    use super::*;

    pub struct IdleHost(pub i64);

    impl Host for IdleHost {
        fn now_unix(&self) -> i64 {
            self.0
        }
        fn aum_running(&self) -> bool {
            false
        }
        fn sleep(&self, _: Duration) {}
        fn staged_intact(&self) -> Fact {
            Fact::Yes
        }
    }

    pub struct AllowAll;

    impl Authorizer for AllowAll {
        fn recheck(&mut self) -> Result<(), String> {
            Ok(())
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, VecDeque};
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    use agent_usage_monitor_core::update::Channel;

    use super::super::installer_ops::InnoOps;
    use super::super::lock::{self, Entry};
    use super::super::registry::{KeySnapshot, MemoryRegistry, RegValue, sz};
    use super::*;

    const OLD: &str = "0.4.1";
    const NEW: &str = "0.5.0";
    const TX: &str = "0123456789abcdef0123456789abcdef";
    const UNINSTALL: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\AUM_is1";
    const NOW: i64 = 1_000_000;

    /// A registry shared between the engine and the fake Setup.
    #[derive(Clone, Default)]
    struct SharedReg(Rc<RefCell<MemoryRegistry>>);

    impl Registry for SharedReg {
        fn export_key(&self, key: &str) -> Result<Option<KeySnapshot>, RegError> {
            self.0.borrow().export_key(key)
        }
        fn restore_key(
            &mut self,
            key: &str,
            snapshot: Option<&KeySnapshot>,
        ) -> Result<(), RegError> {
            self.0.borrow_mut().restore_key(key, snapshot)
        }
        fn read_value(&self, key: &str, name: &str) -> Result<Option<RegValue>, RegError> {
            self.0.borrow().read_value(key, name)
        }
        fn set_value(&mut self, key: &str, name: &str, value: &RegValue) -> Result<(), RegError> {
            self.0.borrow_mut().set_value(key, name, value)
        }
        fn delete_value(&mut self, key: &str, name: &str) -> Result<(), RegError> {
            self.0.borrow_mut().delete_value(key, name)
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Act {
        /// A complete, successful installation.
        Install,
        /// Replaces part of the files, leaves stray temp files, then exits with the code.
        Partial(i32),
        /// Same partial state, but the installer process is killed.
        PartialKilled,
        /// Same partial state, and the helper itself is killed meanwhile.
        PartialHelperDies,
        /// Exits with the code without touching anything (second instance, mutex held).
        Exit(i32),
        /// Reports success and the new version, but the executable is gone.
        SuccessWithoutExecutable,
    }

    struct FakeSetup {
        reg: SharedReg,
        app: PathBuf,
        script: VecDeque<Act>,
        runs: u32,
        /// Cross-process tests: how long the "installer" takes, or that it hangs.
        delay_ms: u64,
        hang: bool,
    }

    impl SetupRunner for FakeSetup {
        fn run(&mut self, _request: &SetupRequest) -> Result<i32, TxError> {
            self.runs += 1;
            if self.hang {
                std::thread::sleep(Duration::from_secs(600));
            }
            if self.delay_ms > 0 {
                std::thread::sleep(Duration::from_millis(self.delay_ms));
            }
            let act = self.script.pop_front().unwrap_or(Act::Exit(1));
            let write = |name: &str, text: &str| std::fs::write(self.app.join(name), text).unwrap();
            match act {
                Act::Install => {
                    write("AgentUsageMonitor.exe", "new-exe");
                    write("unins000.exe", "new-uninstaller");
                    write("extra.dll", "new-dll");
                    write("added.dll", "new-added");
                    self.reg
                        .clone()
                        .set_value(UNINSTALL, "DisplayVersion", &sz(NEW))
                        .unwrap();
                    Ok(0)
                }
                Act::Exit(code) => Ok(code),
                Act::SuccessWithoutExecutable => {
                    let _ = std::fs::remove_file(self.app.join("AgentUsageMonitor.exe"));
                    self.reg
                        .clone()
                        .set_value(UNINSTALL, "DisplayVersion", &sz(NEW))
                        .unwrap();
                    Ok(0)
                }
                Act::Partial(code) => {
                    self.partial();
                    Ok(code)
                }
                Act::PartialKilled => {
                    self.partial();
                    Err(TxError::SetupKilled)
                }
                Act::PartialHelperDies => {
                    self.partial();
                    Err(TxError::Crashed)
                }
            }
        }
    }

    impl FakeSetup {
        fn partial(&self) {
            std::fs::write(self.app.join("AgentUsageMonitor.exe"), "half-new").unwrap();
            let _ = std::fs::remove_file(self.app.join("extra.dll"));
            std::fs::write(self.app.join("is-ABC12.tmp"), "junk").unwrap();
            std::fs::write(self.app.join("unins000.exe.aum-tmp"), "junk").unwrap();
            self.reg
                .clone()
                .set_value(UNINSTALL, "Partial", &sz("yes"))
                .unwrap();
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Health {
        /// The new version reports as soon as it is started.
        Immediately,
        /// ... after this many liveness polls.
        AfterPolls(u32),
        /// It runs but never reports.
        Never,
        /// It exits at once.
        Dies,
        /// It cannot be started.
        LaunchFails,
    }

    struct FakeRelauncher {
        mode: Health,
        area: UpdateArea,
        launches: u32,
        stops: u32,
        polls: u32,
    }

    impl FakeRelauncher {
        fn new(mode: Health, area: UpdateArea) -> Self {
            FakeRelauncher {
                mode,
                area,
                launches: 0,
                stops: 0,
                polls: 0,
            }
        }
    }

    impl Relauncher for FakeRelauncher {
        fn launch(&mut self) -> Result<(), String> {
            self.launches += 1;
            // The first start is the NEW version; later ones are the old one again.
            if self.launches == 1 {
                match self.mode {
                    Health::LaunchFails => return Err("cannot start".to_string()),
                    Health::Immediately => {
                        report_health_in(&self.area, NEW).map_err(|e| format!("{e:?}"))?;
                    }
                    _ => {}
                }
            }
            Ok(())
        }
        fn alive(&mut self) -> bool {
            self.polls += 1;
            match self.mode {
                Health::Dies => false,
                Health::AfterPolls(count) if self.polls == count => {
                    let _ = report_health_in(&self.area, NEW);
                    true
                }
                _ => true,
            }
        }
        fn stop(&mut self) {
            self.stops += 1;
        }
    }

    struct FakeAuth {
        calls: u32,
        /// Calls after this many fail.
        ok_calls: u32,
    }

    impl Authorizer for FakeAuth {
        fn recheck(&mut self) -> Result<(), String> {
            self.calls += 1;
            if self.calls > self.ok_calls {
                Err("authorization is no longer current".to_string())
            } else {
                Ok(())
            }
        }
    }

    struct FakeHost {
        running_polls: Cell<u32>,
        sleeps: Cell<u32>,
    }

    impl Host for FakeHost {
        fn now_unix(&self) -> i64 {
            NOW
        }
        fn aum_running(&self) -> bool {
            let left = self.running_polls.get();
            if left > 0 {
                self.running_polls.set(left - 1);
                true
            } else {
                false
            }
        }
        fn sleep(&self, _duration: Duration) {
            self.sleeps.set(self.sleeps.get() + 1);
        }
        fn staged_intact(&self) -> Fact {
            Fact::Yes
        }
    }

    struct Fx {
        _dir: tempfile::TempDir,
        root: PathBuf,
        layout: Layout,
        area: UpdateArea,
        reg: SharedReg,
        setup: FakeSetup,
        launcher: FakeRelauncher,
        auth: FakeAuth,
        host: FakeHost,
        faults: Faults,
        files_before: BTreeMap<String, Vec<u8>>,
        reg_before: String,
        user_before: BTreeMap<String, Vec<u8>>,
    }

    fn files_of(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut map = BTreeMap::new();
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            if entry.path().is_file() {
                map.insert(
                    entry.file_name().to_string_lossy().into_owned(),
                    std::fs::read(entry.path()).unwrap(),
                );
            }
        }
        map
    }

    fn tx() -> TxId {
        TxId::new(TX).unwrap()
    }

    impl Fx {
        fn new(script: Vec<Act>) -> Fx {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_path_buf();
            let app = root.join("app");
            let update = root.join("data").join("update");
            let user = root.join("data");
            let programs = root.join("programs");
            for folder in [&app, &update, &programs] {
                std::fs::create_dir_all(folder).unwrap();
            }
            std::fs::write(app.join("AgentUsageMonitor.exe"), "old-exe").unwrap();
            std::fs::write(app.join("unins000.exe"), "old-uninstaller").unwrap();
            std::fs::write(app.join("extra.dll"), "old-dll").unwrap();
            std::fs::write(programs.join("Agent Usage Monitor.lnk"), "old-shortcut").unwrap();
            std::fs::write(user.join("settings.json"), "{\"language\":\"uk\"}").unwrap();
            std::fs::write(user.join("update-trust.json"), "trust").unwrap();
            std::fs::write(user.join("provider-icon.png"), "icon").unwrap();
            let reg = SharedReg::default();
            {
                let mut reg = reg.clone();
                reg.set_value(UNINSTALL, "DisplayVersion", &sz(OLD))
                    .unwrap();
                reg.set_value(UNINSTALL, "InstallLocation", &sz("old-location"))
                    .unwrap();
                reg.set_value("Software\\Run", "AgentUsageMonitor", &sz("old-run"))
                    .unwrap();
            }
            let layout = Fx::layout_for(&root);
            let files_before = files_of(&app);
            let reg_before = format!("{:?}", reg.0.borrow().keys);
            let user_before = files_of(&user);
            let launcher =
                FakeRelauncher::new(Health::Immediately, UpdateArea::new(update.clone()));
            Fx {
                _dir: dir,
                root,
                area: UpdateArea::new(update),
                setup: FakeSetup {
                    reg: reg.clone(),
                    app,
                    script: script.into(),
                    runs: 0,
                    delay_ms: 0,
                    hang: false,
                },
                reg,
                layout,
                launcher,
                auth: FakeAuth {
                    calls: 0,
                    ok_calls: u32::MAX,
                },
                host: FakeHost {
                    running_polls: Cell::new(0),
                    sleeps: Cell::new(0),
                },
                faults: Faults::none(),
                files_before,
                reg_before,
                user_before,
            }
        }

        /// The layout of a fixture tree (also rebuilt by cross-process children).
        fn layout_for(root: &Path) -> Layout {
            Layout {
                app_dir: root.join("app"),
                update_dir: root.join("data").join("update"),
                shortcut: root.join("programs").join("Agent Usage Monitor.lnk"),
                registry_keys: vec![UNINSTALL.to_string()],
                run_key: "Software\\Run".to_string(),
                run_value: "AgentUsageMonitor".to_string(),
                uninstall_key: UNINSTALL.to_string(),
                app_exe: "AgentUsageMonitor.exe".to_string(),
            }
        }

        fn engine(&mut self) -> Engine<'_> {
            Engine {
                area: &self.area,
                ops: Box::new(InnoOps {
                    layout: &self.layout,
                    registry: &mut self.reg,
                    setup: &mut self.setup,
                }),
                auth: &mut self.auth,
                host: &self.host,
                launcher: &mut self.launcher,
                faults: &mut self.faults,
            }
        }

        fn journal_with(&self, to: &str) -> Journal {
            let mut journal = Journal::new(Channel::WindowsInstaller, OLD, to, tx(), NOW).unwrap();
            journal.record_staged().unwrap();
            journal.advance(JournalPhase::Verified, NOW).unwrap();
            journal
        }

        fn seed(&mut self) {
            let journal = self.journal_with(NEW);
            journal.write_atomic(&self.area.journal_path()).unwrap();
        }

        /// Verified -> Prepared -> WaitingForExit.
        fn ready(&mut self) {
            self.seed();
            assert_eq!(self.engine().prepare().unwrap(), Outcome::Nothing);
            self.engine().hand_over().unwrap();
        }

        fn phase(&self) -> JournalPhase {
            Journal::read(&self.area.journal_path())
                .unwrap()
                .unwrap()
                .phase
        }

        fn app_files(&self) -> BTreeMap<String, Vec<u8>> {
            files_of(&self.layout.app_dir)
        }

        fn version(&self) -> String {
            self.reg
                .read_value(UNINSTALL, "DisplayVersion")
                .unwrap()
                .unwrap()
                .as_text()
                .unwrap()
        }

        fn assert_old(&self) {
            assert_eq!(
                self.app_files(),
                self.files_before,
                "files are the old ones"
            );
            assert_eq!(
                format!("{:?}", self.reg.0.borrow().keys),
                self.reg_before,
                "registry is the old one"
            );
            assert_eq!(self.version(), OLD);
        }

        fn assert_new(&self) {
            assert_eq!(self.version(), NEW);
            assert_eq!(
                self.app_files().get("AgentUsageMonitor.exe").unwrap(),
                b"new-exe"
            );
            assert!(self.app_files().contains_key("added.dll"));
        }

        /// F28: user data, trust state and icons are never touched.
        fn assert_user_data_untouched(&self) {
            assert_eq!(files_of(&self.root.join("data")), self.user_before);
        }
    }

    // ------------------------------------------------------------------ F5

    fn junction(link: &Path, target: &Path) -> bool {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false)
    }

    #[test]
    fn f5_a_junction_in_place_of_the_application_folder_aborts_before_any_write() {
        let mut fx = Fx::new(vec![]);
        let decoy = fx.root.join("decoy");
        std::fs::create_dir_all(&decoy).unwrap();
        std::fs::write(decoy.join("keep.txt"), "keep").unwrap();
        let link = fx.root.join("applink");
        if !junction(&link, &decoy) {
            eprintln!("skipped: junctions cannot be created here");
            return;
        }
        fx.layout.app_dir = link;
        fx.seed();
        assert_eq!(
            fx.engine().prepare().unwrap(),
            Outcome::Failed(FailureKind::Prepare)
        );
        assert_eq!(fx.setup.runs, 0);
        assert_eq!(
            files_of(&decoy).len(),
            1,
            "nothing was written through the link"
        );
        fx.assert_user_data_untouched();
    }

    #[test]
    fn f5_a_junction_on_the_backup_name_is_never_followed_or_emptied() {
        let mut fx = Fx::new(vec![]);
        let decoy = fx.root.join("decoy");
        std::fs::create_dir_all(&decoy).unwrap();
        std::fs::write(decoy.join("keep.txt"), "keep").unwrap();
        fx.seed();
        let journal = Journal::read(&fx.area.journal_path()).unwrap().unwrap();
        let name = Engine::names(&journal).unwrap();
        if !junction(&fx.layout.update_dir.join(name.as_str()), &decoy) {
            eprintln!("skipped: junctions cannot be created here");
            return;
        }
        assert_eq!(
            fx.engine().prepare().unwrap(),
            Outcome::Failed(FailureKind::Prepare)
        );
        assert_eq!(files_of(&decoy).get("keep.txt").map(Vec::len), Some(4));
        assert_eq!(fx.setup.runs, 0);
        fx.assert_old();
    }

    // ------------------------------------------------------------------ F6

    #[test]
    fn f6_a_tampered_journal_is_rejected_and_nothing_is_touched() {
        type Edit = Box<dyn Fn(&mut serde_json::Value)>;
        let cases: Vec<(&str, Edit)> = vec![
            (
                "foreign staged name",
                Box::new(|v| v["staged"] = "..\\evil".into()),
            ),
            (
                "foreign backup name",
                Box::new(|v| v["backup"]["location"] = "C:\\Windows".into()),
            ),
            (
                "other tx id",
                Box::new(|v| v["tx_id"] = "fedcba9876543210fedcba9876543210".into()),
            ),
            (
                "version mismatch",
                Box::new(|v| v["to_version"] = "9.9.9".into()),
            ),
            (
                "unparsable version",
                Box::new(|v| v["to_version"] = "not.a.version".into()),
            ),
            (
                "newer schema",
                Box::new(|v| v["schema_version"] = 99.into()),
            ),
        ];
        for (label, edit) in cases {
            let mut fx = Fx::new(vec![Act::Install]);
            fx.ready();
            let path = fx.area.journal_path();
            let mut value: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            edit(&mut value);
            std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
            let before = fx.app_files();
            assert!(
                matches!(fx.engine().run_helper(), Err(TxError::Journal(_))),
                "{label}"
            );
            assert!(
                matches!(fx.engine().recover_on_start(), Err(TxError::Journal(_))),
                "{label}"
            );
            assert_eq!(fx.setup.runs, 0, "{label}");
            assert_eq!(fx.app_files(), before, "{label}");
            fx.assert_user_data_untouched();
        }
    }

    #[test]
    fn f6_a_huge_or_malformed_journal_is_rejected_unread() {
        for bytes in [vec![b'x'; 70 * 1024], b"{".to_vec(), Vec::new()] {
            let mut fx = Fx::new(vec![Act::Install]);
            fx.ready();
            std::fs::write(fx.area.journal_path(), &bytes).unwrap();
            assert!(fx.engine().run_helper().is_err());
            assert_eq!(fx.setup.runs, 0);
            fx.assert_old();
        }
    }

    // ------------------------------------------------------------------ F7, F8

    #[test]
    fn f7_disk_full_while_copying_the_backup_is_a_prepare_failure() {
        let mut fx = Fx::new(vec![Act::Install]);
        fx.seed();
        fx.faults.disk_full_after_chunks = Some(1);
        assert_eq!(
            fx.engine().prepare().unwrap(),
            Outcome::Failed(FailureKind::Prepare)
        );
        assert_eq!(fx.phase(), JournalPhase::Failed);
        assert_eq!(fx.setup.runs, 0);
        fx.assert_old();
        let leftovers: Vec<_> = std::fs::read_dir(&fx.layout.update_dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().is_dir())
            .collect();
        assert!(leftovers.is_empty(), "the partial backup was removed");
        fx.assert_user_data_untouched();
    }

    #[test]
    fn f8_an_unreadable_file_is_a_prepare_failure_and_setup_never_runs() {
        let mut fx = Fx::new(vec![Act::Install]);
        fx.seed();
        fx.faults.unreadable_file = Some("AgentUsageMonitor.exe".to_string());
        assert_eq!(
            fx.engine().prepare().unwrap(),
            Outcome::Failed(FailureKind::Prepare)
        );
        assert_eq!(fx.phase(), JournalPhase::Failed);
        assert_eq!(fx.setup.runs, 0);
        fx.assert_old();
        fx.assert_user_data_untouched();
    }

    // ------------------------------------------------------- the happy path

    #[test]
    fn a_full_transaction_installs_and_waits_for_the_health_report() {
        let mut fx = Fx::new(vec![Act::Install]);
        fx.host.running_polls.set(3);
        fx.ready();
        assert_eq!(fx.engine().run_helper().unwrap(), Outcome::Healthy);
        assert_eq!(fx.phase(), JournalPhase::Healthy);
        assert_eq!(fx.host.sleeps.get(), 3, "the helper waited for AUM to exit");
        fx.assert_new();
        fx.assert_user_data_untouched();
    }

    #[test]
    fn a_failed_installer_is_rolled_back_to_the_exact_old_state() {
        for act in [Act::Partial(5), Act::PartialKilled] {
            let mut fx = Fx::new(vec![act]);
            fx.ready();
            assert_eq!(
                fx.engine().run_helper().unwrap(),
                Outcome::RolledBack,
                "{act:?}"
            );
            assert_eq!(fx.phase(), JournalPhase::RolledBack);
            fx.assert_old();
            fx.assert_user_data_untouched();
        }
    }

    // ------------------------------------------------------- F20 .. F23

    /// Old state completely, or new state completely; never a mix.
    fn assert_converged(fx: &Fx, label: &str) {
        let old = fx.app_files() == fx.files_before && fx.version() == OLD;
        let new = fx.version() == NEW
            && fx
                .app_files()
                .get("AgentUsageMonitor.exe")
                .map(Vec::as_slice)
                == Some(b"new-exe")
            && fx.app_files().contains_key("added.dll");
        assert!(
            old || new,
            "{label}: not converged (version {})",
            fx.version()
        );
        if old {
            assert_eq!(
                format!("{:?}", fx.reg.0.borrow().keys),
                fx.reg_before,
                "{label}"
            );
        }
    }

    fn recover_until_quiet(fx: &mut Fx, label: &str) {
        for _ in 0..4 {
            fx.faults = Faults::none();
            match fx.engine().recover_on_start() {
                Ok(Outcome::Broken) => panic!("{label}: declared broken"),
                Ok(_) => {}
                Err(error) => panic!("{label}: recovery failed: {error:?}"),
            }
        }
    }

    fn crash_matrix(script: Vec<Act>, setup_dies: bool) {
        // Count the numbered points of one uninterrupted run.
        let mut probe = Fx::new(script.clone());
        probe.ready();
        let _ = probe.engine().run_helper();
        let total = probe.faults.points_seen() + 12;
        for step in 1..=total {
            let label = format!("crash at point {step}");
            let mut fx = Fx::new(script.clone());
            fx.ready();
            fx.faults = Faults::crash_at(step);
            let result = fx.engine().run_helper();
            let _ = (result, setup_dies);
            recover_until_quiet(&mut fx, &label);
            let first = (fx.app_files(), fx.version());
            assert_converged(&fx, &label);
            recover_until_quiet(&mut fx, &label);
            assert_eq!(
                (fx.app_files(), fx.version()),
                first,
                "{label}: recovery is idempotent"
            );
            fx.assert_user_data_untouched();
        }
    }

    #[test]
    fn f20_a_helper_killed_at_every_point_converges_and_recovery_is_idempotent() {
        crash_matrix(vec![Act::Install], false);
    }

    #[test]
    fn f20_a_helper_killed_while_setup_is_half_done_converges_to_the_old_version() {
        crash_matrix(vec![Act::PartialHelperDies], true);
    }

    #[test]
    fn f21_a_restore_killed_at_every_step_resumes_and_finishes() {
        crash_matrix(vec![Act::Partial(5)], false);
        let mut fx = Fx::new(vec![Act::Partial(5)]);
        fx.ready();
        fx.faults = Faults::crash_at(9999);
        assert_eq!(fx.engine().run_helper().unwrap(), Outcome::RolledBack);
        fx.assert_old();
    }

    #[test]
    fn f22_temporary_files_left_by_a_power_loss_are_ignored_and_removed_by_restore() {
        let mut fx = Fx::new(vec![Act::Partial(5)]);
        fx.ready();
        // A torn journal write leaves only the temp file; it is never read.
        std::fs::write(fx.area.root().join("update-journal.json.tmp"), "{").unwrap();
        assert_eq!(fx.engine().run_helper().unwrap(), Outcome::RolledBack);
        assert!(!fx.app_files().contains_key("is-ABC12.tmp"));
        assert!(!fx.app_files().contains_key("unins000.exe.aum-tmp"));
        fx.assert_old();
    }

    #[test]
    fn f23_a_second_helper_is_refused_and_a_second_transaction_cannot_begin() {
        let mut fx = Fx::new(vec![Act::Install]);
        fx.ready();
        let held = fx.area.try_helper_lock().unwrap().unwrap();
        assert!(matches!(fx.engine().run_helper(), Err(TxError::HelperBusy)));
        assert_eq!(fx.setup.runs, 0);
        assert_eq!(fx.phase(), JournalPhase::WaitingForExit);
        drop(held);
        let active = Journal::read(&fx.area.journal_path()).unwrap().unwrap();
        let other = TxId::new("fedcba9876543210fedcba9876543210").unwrap();
        assert!(
            Journal::begin(
                Some(&active),
                Channel::WindowsInstaller,
                OLD,
                NEW,
                other,
                NOW
            )
            .is_err()
        );
        assert_eq!(fx.engine().run_helper().unwrap(), Outcome::Healthy);
        assert_eq!(fx.setup.runs, 1, "exactly one transaction ran");
    }

    // ----------------------------------------------------------- F31 .. F33

    #[test]
    fn f31_a_downgrade_or_unparsable_version_never_reaches_setup() {
        for (installed, to) in [("0.4.1", "0.4.0"), ("0.4.1", "0.4.1"), ("garbage", NEW)] {
            let mut fx = Fx::new(vec![Act::Install]);
            fx.reg
                .set_value(UNINSTALL, "DisplayVersion", &sz(installed))
                .unwrap();
            let before = format!("{:?}", fx.reg.0.borrow().keys);
            let mut journal = Journal::new(Channel::WindowsInstaller, OLD, NEW, tx(), NOW).unwrap();
            journal.record_staged().unwrap();
            journal.advance(JournalPhase::Verified, NOW).unwrap();
            if to != NEW {
                journal.to_version = to.to_string();
                journal.staged = None;
                journal.record_staged().unwrap();
            }
            journal.write_atomic(&fx.area.journal_path()).unwrap();
            assert_eq!(
                fx.engine().prepare().unwrap(),
                Outcome::Failed(FailureKind::Prepare),
                "{installed}->{to}"
            );
            assert_eq!(fx.setup.runs, 0);
            assert_eq!(format!("{:?}", fx.reg.0.borrow().keys), before);
        }
    }

    #[test]
    fn a_reported_success_without_the_executable_is_rolled_back() {
        let mut fx = Fx::new(vec![Act::SuccessWithoutExecutable]);
        fx.ready();
        assert_eq!(fx.engine().run_helper().unwrap(), Outcome::RolledBack);
        fx.assert_old();
        assert_eq!(fx.launcher.launches, 1, "only the old version was started");
    }

    #[test]
    fn f32_a_second_installer_or_held_mutex_changes_nothing_and_runs_one_transaction() {
        for code in [1, 7] {
            let mut fx = Fx::new(vec![Act::Exit(code)]);
            fx.ready();
            assert_eq!(
                fx.engine().run_helper().unwrap(),
                Outcome::RolledBack,
                "exit {code}"
            );
            assert_eq!(fx.setup.runs, 1);
            fx.assert_old();
            fx.assert_user_data_untouched();
        }
    }

    #[test]
    fn f33_an_application_start_during_the_transaction_is_refused() {
        let mut fx = Fx::new(vec![]);
        fx.ready();
        let now = NOW + 1;
        // A helper is starting (fresh journal, no helper lock yet): refuse.
        assert!(matches!(lock::enter(&fx.area, now), Entry::Refuse));
        // A live helper: refuse.
        let _alive = fx.area.try_helper_lock().unwrap().unwrap();
        assert!(matches!(lock::enter(&fx.area, now + 1000), Entry::Refuse));
        // A journal that blocks start, a dead helper and an old journal: recovery.
        drop(_alive);
        assert!(matches!(
            lock::enter(&fx.area, now + 1000),
            Entry::NeedsRecovery(_)
        ));
        // Not blocking before WaitingForExit.
        let mut early = Fx::new(vec![]);
        early.seed();
        assert!(matches!(lock::enter(&early.area, now), Entry::Proceed(_)));
    }

    #[test]
    fn f33_the_start_gate_and_the_installing_transition_never_overlap() {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        for round in 0..150 {
            let mut fx = Fx::new(vec![Act::Install]);
            fx.ready();
            let mutex = AtomicBool::new(false);
            let violations = AtomicU32::new(0);
            let helper_done = AtomicBool::new(false);
            let area = fx.area.clone();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    // Applications starting (and exiting) around the helper's attempts.
                    while !helper_done.load(Ordering::SeqCst) {
                        if let Entry::Proceed(guard) = lock::enter(&area, NOW + 1) {
                            mutex.store(true, Ordering::SeqCst);
                            // The mutex now exists; the journal must not already say Installing.
                            if let Ok(Some(j)) = Journal::read(&area.journal_path())
                                && matches!(
                                    j.phase,
                                    JournalPhase::Installing | JournalPhase::RollingBack
                                )
                            {
                                violations.fetch_add(1, Ordering::SeqCst);
                            }
                            drop(guard);
                            std::thread::sleep(Duration::from_micros(200 + (round % 7) * 100));
                            mutex.store(false, Ordering::SeqCst);
                        }
                        std::thread::yield_now();
                    }
                });
                struct Racing<'a>(&'a AtomicBool);
                impl Host for Racing<'_> {
                    fn now_unix(&self) -> i64 {
                        NOW
                    }
                    fn aum_running(&self) -> bool {
                        self.0.load(Ordering::SeqCst)
                    }
                    fn sleep(&self, _d: Duration) {
                        std::thread::yield_now();
                    }
                    fn staged_intact(&self) -> Fact {
                        Fact::Yes
                    }
                }
                let host = Racing(&mutex);
                let mut reg = fx.reg.clone();
                let mut engine = Engine {
                    area: &fx.area,
                    ops: Box::new(InnoOps {
                        layout: &fx.layout,
                        registry: &mut reg,
                        setup: &mut fx.setup,
                    }),
                    auth: &mut fx.auth,
                    host: &host,
                    launcher: &mut fx.launcher,
                    faults: &mut fx.faults,
                };
                let outcome = engine.run_helper();
                helper_done.store(true, Ordering::SeqCst);
                assert_eq!(outcome.unwrap(), Outcome::Healthy);
            });
            assert_eq!(violations.load(Ordering::SeqCst), 0, "round {round}");
            // After the transition (Installed) the gate no longer blocks.
            assert_eq!(fx.phase(), JournalPhase::Healthy);
        }
    }

    // ------------------------------------------------------------------ O7

    fn corrupt_backup(fx: &Fx) {
        let journal = Journal::read(&fx.area.journal_path()).unwrap().unwrap();
        let name = Engine::names(&journal).unwrap();
        std::fs::write(
            fx.layout.update_dir.join(name.as_str()).join("extra.dll"),
            "tampered",
        )
        .unwrap();
    }

    #[test]
    fn o7_a_failed_restore_retries_the_verified_installer_exactly_once() {
        // First run half-installs; the restore cannot succeed (backup damaged);
        // the single retry of the verified installer completes the update.
        let mut fx = Fx::new(vec![Act::Partial(5), Act::Install]);
        fx.ready();
        // Damage the backup after the helper starts: do it through the setup run.
        corrupt_backup(&fx);
        assert_eq!(fx.engine().run_helper().unwrap(), Outcome::Healthy);
        assert_eq!(fx.setup.runs, 2);
        assert_eq!(fx.phase(), JournalPhase::Healthy);
        fx.assert_new();
        assert_eq!(
            fx.auth.calls, 3,
            "authorization re-checked before the retry"
        );
    }

    #[test]
    fn o7_no_retry_without_a_current_authorization_and_backup_is_kept() {
        let mut fx = Fx::new(vec![Act::Partial(5), Act::Install]);
        fx.auth.ok_calls = 2; // prepare + begin_installing, then revoked
        fx.ready();
        corrupt_backup(&fx);
        assert_eq!(fx.engine().run_helper().unwrap(), Outcome::Broken);
        assert_eq!(
            fx.setup.runs, 1,
            "the unconfirmed installer was not run again"
        );
        let journal = Journal::read(&fx.area.journal_path()).unwrap().unwrap();
        assert!(
            fx.layout
                .update_dir
                .join(Engine::names(&journal).unwrap().as_str())
                .is_dir()
        );
        fx.assert_user_data_untouched();
    }

    #[test]
    fn o7_a_second_failure_ends_broken_and_later_starts_never_loop() {
        let mut fx = Fx::new(vec![Act::Partial(5), Act::Partial(5), Act::Install]);
        fx.ready();
        corrupt_backup(&fx);
        assert_eq!(fx.engine().run_helper().unwrap(), Outcome::Broken);
        assert_eq!(fx.setup.runs, 2);
        for _ in 0..3 {
            assert_eq!(fx.engine().recover_on_start().unwrap(), Outcome::Broken);
        }
        assert_eq!(fx.setup.runs, 2, "no infinite recovery loop");
        assert!(fx.area.journal_path().is_file(), "the journal is preserved");
    }

    // ------------------------------------------------- health check (F9.4b)

    fn backup_folders(fx: &Fx) -> usize {
        std::fs::read_dir(&fx.layout.update_dir)
            .unwrap()
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .count()
    }

    #[test]
    fn a_healthy_new_version_ends_the_transaction_and_removes_the_backup() {
        let mut fx = Fx::new(vec![Act::Install]);
        fx.ready();
        assert_eq!(fx.engine().run_helper().unwrap(), Outcome::Healthy);
        assert_eq!(fx.phase(), JournalPhase::Healthy);
        assert_eq!(fx.launcher.launches, 1);
        assert_eq!(backup_folders(&fx), 0, "the backup was cleaned up");
        let leftovers: Vec<_> = std::fs::read_dir(&fx.layout.update_dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("health-") || name.starts_with("recovery-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        fx.assert_new();
        fx.assert_user_data_untouched();
    }

    #[test]
    fn windows_default_checked_cleanup_keeps_best_effort_and_clears_metadata() {
        let mut fx = Fx::new(vec![Act::Install]);
        fx.ready();
        assert_eq!(fx.engine().run_helper().unwrap(), Outcome::Healthy);
        let healthy = Journal::read(&fx.area.journal_path()).unwrap().unwrap();
        assert_eq!(healthy.phase, JournalPhase::Healthy);
        assert!(healthy.backup.is_some());

        // The default trait implementation invokes the existing Windows
        // channel's best-effort cleanup and authorizes Engine to persist the
        // completed metadata transition even if the backup was already gone.
        assert_eq!(fx.engine().recover_on_start().unwrap(), Outcome::Nothing);
        let cleaned = Journal::read(&fx.area.journal_path()).unwrap().unwrap();
        assert_eq!(cleaned.phase, JournalPhase::Healthy);
        assert!(cleaned.backup.is_none());
        assert_eq!(backup_folders(&fx), 0);
        fx.assert_new();
    }

    #[test]
    fn a_late_report_inside_the_window_is_still_healthy() {
        let mut fx = Fx::new(vec![Act::Install]);
        fx.launcher.mode = Health::AfterPolls(120);
        fx.ready();
        assert_eq!(fx.engine().run_helper().unwrap(), Outcome::Healthy);
        assert_eq!(fx.host.sleeps.get(), 120, "it reported on the 120th poll");
    }

    #[test]
    fn no_report_within_thirty_seconds_restores_the_old_version_and_starts_it() {
        for mode in [Health::Never, Health::Dies, Health::LaunchFails] {
            let mut fx = Fx::new(vec![Act::Install]);
            fx.launcher.mode = mode;
            fx.ready();
            assert_eq!(
                fx.engine().run_helper().unwrap(),
                Outcome::RolledBack,
                "{mode:?}"
            );
            assert_eq!(fx.phase(), JournalPhase::RolledBack);
            fx.assert_old();
            assert_eq!(fx.launcher.stops, 1, "the new version was stopped");
            assert_eq!(fx.launcher.launches, 2, "the old version was started again");
            if matches!(mode, Health::Never) {
                assert_eq!(
                    fx.host.sleeps.get(),
                    HEALTH_POLLS,
                    "the whole window was used"
                );
            }
            fx.assert_user_data_untouched();
        }
    }

    #[test]
    fn health_report_compatibility_fixture_is_strict() {
        const HEALTH_REPORT_V1: &str =
            r#"{"tx_id":"00000000000000000000000000000001","version":"0.5.1"}"#;

        let report: HealthReport = serde_json::from_str(HEALTH_REPORT_V1).unwrap();
        assert_eq!(report.tx_id, "00000000000000000000000000000001");
        assert_eq!(report.version, "0.5.1");
        assert!(report.process.is_none());

        const UNKNOWN_FIELD: &str =
            r#"{"tx_id":"00000000000000000000000000000001","version":"0.5.1","future":true}"#;
        assert!(serde_json::from_str::<HealthReport>(UNKNOWN_FIELD).is_err());
    }

    #[test]
    fn recovery_state_compatibility_fixture_keeps_its_wire_shape() {
        // `recovery-<tx>.json`, written by the (older) helper and read by the new application.
        const RECOVERY_V1: &str = r#"{"tx_id":"00000000000000000000000000000001","restore_runs":1,"installer_retry_used":true,"broken":false}"#;

        let state: RecoveryState = serde_json::from_str(RECOVERY_V1).unwrap();
        assert_eq!(state.tx_id, "00000000000000000000000000000001");
        assert_eq!(state.restore_runs, 1);
        assert!(state.installer_retry_used && !state.broken);
        assert_eq!(serde_json::to_string(&state).unwrap(), RECOVERY_V1);
    }

    #[test]
    fn a_forged_or_foreign_health_report_does_not_count() {
        let mut fx = Fx::new(vec![Act::Install]);
        fx.launcher.mode = Health::Never;
        fx.ready();
        let journal = Journal::read(&fx.area.journal_path()).unwrap().unwrap();
        let other = "fedcba9876543210fedcba9876543210";
        // Forged reports are checked by `health_reported`: another transaction, another version.
        for (tx, version) in [(other, NEW), (journal.tx_id.as_str(), "9.9.9")] {
            let report = format!("{{\"tx_id\":\"{tx}\",\"version\":\"{version}\"}}");
            std::fs::write(
                fx.layout.update_dir.join(health_file(&journal.tx_id)),
                report,
            )
            .unwrap();
            assert!(!fx.engine().health_reported(&journal), "{tx} {version}");
        }
        let report = HealthReport {
            tx_id: journal.tx_id.as_str().to_string(),
            version: NEW.to_string(),
            process: Some(HealthProcessEvidence {
                pid: 1234,
                start_sec: 1,
                start_usec: 2,
                executable: std::path::PathBuf::from("C:/unrelated/aum.exe"),
                bundle_id: "com.valenticus.agent-usage-monitor".into(),
                team_id: "TEAM".into(),
                designated_requirement: "identifier \"com.valenticus.agent-usage-monitor\"".into(),
            }),
        };
        std::fs::write(
            fx.layout.update_dir.join(health_file(&journal.tx_id)),
            serde_json::to_vec(&report).unwrap(),
        )
        .unwrap();
        assert!(
            !fx.engine().health_reported(&journal),
            "a process-bound report is rejected unless this runtime validates its launch"
        );
        std::fs::write(
            fx.layout.update_dir.join(health_file(&journal.tx_id)),
            vec![b'x'; 10_000],
        )
        .unwrap();
        assert!(!fx.engine().health_reported(&journal), "oversized");
        std::fs::remove_file(fx.layout.update_dir.join(health_file(&journal.tx_id))).unwrap();
        assert_eq!(fx.engine().run_helper().unwrap(), Outcome::RolledBack);
        fx.assert_old();
    }

    #[test]
    fn only_the_installed_version_of_the_installed_transaction_may_report() {
        let mut fx = Fx::new(vec![Act::Install]);
        fx.ready();
        let area = fx.area.clone();
        // Not installed yet: refused.
        assert!(!report_health_in(&area, NEW).unwrap());
        fx.launcher.mode = Health::Never;
        let mut journal = Journal::read(&area.journal_path()).unwrap().unwrap();
        journal.advance(JournalPhase::Installing, NOW).unwrap();
        journal.advance(JournalPhase::Installed, NOW).unwrap();
        journal.write_atomic(&area.journal_path()).unwrap();
        assert!(
            !report_health_in(&area, "0.4.9").unwrap(),
            "another version"
        );
        // A live helper owns `helper.lock`: it, not the application, ends the transaction.
        let helper = area.try_helper_lock().unwrap().unwrap();
        assert!(report_health_in(&area, NEW).unwrap());
        assert!(
            fx.layout
                .update_dir
                .join(health_file(&journal.tx_id))
                .is_file()
        );
        assert_eq!(fx.phase(), JournalPhase::Installed);
        drop(helper);
    }

    #[test]
    fn f9_4c_without_a_live_helper_the_healthy_application_ends_the_transaction() {
        let mut fx = Fx::new(vec![Act::Install]);
        fx.ready();
        let area = fx.area.clone();
        let mut journal = Journal::read(&area.journal_path()).unwrap().unwrap();
        journal.advance(JournalPhase::Installing, NOW).unwrap();
        journal.advance(JournalPhase::Installed, NOW).unwrap();
        journal.write_atomic(&area.journal_path()).unwrap();
        // The helper died after Setup: nobody owns `helper.lock`.
        assert!(report_health_in(&area, NEW).unwrap());
        assert_eq!(fx.phase(), JournalPhase::Healthy);
        assert!(
            !fx.layout
                .update_dir
                .join(health_file(&journal.tx_id))
                .exists(),
            "the marker is cleaned up"
        );
        let backup = Engine::names(&journal).unwrap();
        assert!(
            !fx.layout.update_dir.join(backup.as_str()).exists(),
            "the backup is removed"
        );
    }

    #[test]
    fn recovery_marker_read_errors_fail_closed_but_an_absent_marker_does_not() {
        let tx = tx();

        let missing_dir = tempfile::tempdir().unwrap();
        let missing_area = UpdateArea::new(missing_dir.path().to_path_buf());
        assert!(!recovery_marked_broken(&missing_area, &tx));

        let unreadable_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(unreadable_dir.path().join(recovery_file(&tx))).unwrap();
        let unreadable_area = UpdateArea::new(unreadable_dir.path().to_path_buf());
        assert!(recovery_marked_broken(&unreadable_area, &tx));

        let unavailable_parent = tempfile::tempdir().unwrap();
        let unavailable_path = unavailable_parent.path().join("not-a-directory");
        std::fs::write(&unavailable_path, b"file blocks directory open").unwrap();
        let unavailable_area = UpdateArea::new(unavailable_path);
        assert!(recovery_marked_broken(&unavailable_area, &tx));
    }

    pub(crate) mod race;
}
