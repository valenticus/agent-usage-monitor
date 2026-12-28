//! Minimal shared update transaction driver for Windows and macOS.
//!
//! Preserves schema-1 `Journal` transitions, `health-<tx>.json` &
//! `recovery-<tx>.json` wire formats (`deny_unknown_fields`), 30s health
//! polling, bounded 3-attempt rollback, `Broken` stop, and single-gate `Busy`
//! health reporting for live v0.5.x macOS helpers.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use agent_usage_monitor_core::update::{
    Channel, Fact, FailureKind, FileLock, Journal, JournalError, JournalPhase, LockError,
    RecoveryAction, RecoveryFacts, SignedBundle, StagedReleaseDocuments, SystemClock, TrustAnchors,
    TrustStore, TxId, TxName, expected_staged_name, read_bounded_nofollow,
    reauthorize_staged_package, reauthorize_staged_package_readonly, recover,
    write_atomic_nofollow,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::update_service::{Failure, OfferInfo, StagingPolicy};

pub const EXIT_WAIT: Duration = Duration::from_secs(60);
pub const HEALTH_SECONDS: i64 = 30;
pub const MAX_RESTORE_RUNS: u32 = 3;
pub const GATE_WAIT: Duration = Duration::from_secs(3);
pub const POLL_INTERVAL: Duration = Duration::from_millis(200);
pub const MAX_SIDECAR_BYTES: usize = 16 * 1024;
pub const START_GRACE_SECONDS: i64 = 20;
pub const UPDATE_LOCK_FILE: &str = "update.lock";
pub const HELPER_LOCK_FILE: &str = "helper.lock";

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TxError {
    #[error("update lock busy")]
    LockBusy,
    #[error("update lock I/O error: {0:?}")]
    LockIo(std::io::ErrorKind),
    #[error("journal error: {0}")]
    Journal(String),
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("preflight failed: {0}")]
    Preflight(String),
    #[error("backup error: {0}")]
    Backup(String),
    #[error("application still running")]
    AppStillRunning,
    #[error("transaction broken")]
    Broken,
}

impl From<LockError> for TxError {
    fn from(e: LockError) -> Self {
        match e {
            LockError::Busy => Self::LockBusy,
            LockError::Io(k) => Self::LockIo(k),
        }
    }
}

impl From<JournalError> for TxError {
    fn from(e: JournalError) -> Self {
        Self::Journal(e.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthProcessEvidence {
    pub pid: i32,
    pub start_sec: u64,
    pub start_usec: u64,
    pub executable: String,
    pub bundle_id: String,
    /// Empty without a Team ID. Never `null`: released v0.5.x helpers read a string.
    pub team_id: String,
    pub designated_requirement: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthReport {
    pub tx_id: String,
    pub version: String,
    #[serde(default)]
    pub process: Option<HealthProcessEvidence>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryState {
    pub tx_id: String,
    pub restore_runs: u32,
    pub installer_retry_used: bool,
    pub broken: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Nothing,
    Healthy,
    RolledBack,
    Failed,
    Broken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthReportResult {
    Deferred,
    Recorded,
    Finalized,
}

pub trait PlatformHelper {
    fn reauthorize(&mut self) -> Result<(), String>;
    fn preflight(&mut self, journal: &Journal) -> Result<(), String>;
    fn apply(&mut self, journal: &Journal) -> Result<(), String>;
    fn installed_version(&mut self) -> Option<String>;
    fn restore(&mut self, journal: &Journal) -> Result<(), String>;
    fn matches_backup(&mut self, journal: &Journal) -> bool;
    fn backup_loadable(&mut self, journal: &Journal) -> bool;
    fn relaunch(&mut self, journal: &Journal) -> Result<(), String>;
    fn launched_alive(&mut self) -> bool;
    fn stop_launched(&mut self) -> bool;
    fn app_running(&mut self) -> bool;
    fn cleanup(&mut self, journal: &Journal);
    fn health_process_valid(&self, _j: &Journal, process: Option<&HealthProcessEvidence>) -> bool {
        process.is_none()
    }
    fn single_gate(&self) -> bool {
        false
    }
    fn on_installed(&mut self, _journal: &Journal) {}
    /// Called between restore runs, after `completed_runs` of them.
    fn restore_retry_pause(&mut self, _completed_runs: u32) {}
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn health_file(tx_id: &TxId) -> String {
    format!("health-{}.json", tx_id.as_str())
}

pub fn recovery_file(tx_id: &TxId) -> String {
    format!("recovery-{}.json", tx_id.as_str())
}

pub fn sidecar_paths(update_dir: &Path, staged: &TxName) -> [std::path::PathBuf; 4] {
    let base = update_dir.join("staging");
    [
        base.join(format!("{}.status", staged.as_str())),
        base.join(format!("{}.status.sig", staged.as_str())),
        base.join(format!("{}.manifest", staged.as_str())),
        base.join(format!("{}.manifest.sig", staged.as_str())),
    ]
}

pub fn random_tx_id() -> Result<TxId, Failure> {
    let mut bytes = [0u8; 16];
    let mut seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1)
        ^ (std::process::id() as u128).rotate_left(37);
    for chunk in bytes.chunks_mut(8) {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        chunk.copy_from_slice(&(seed as u64).to_le_bytes());
    }
    if bytes.iter().all(|&b| b == 0) {
        bytes[0] = 1;
    }
    TxId::from_bytes(bytes).map_err(|_| Failure::Storage)
}

/// Shared staging policy for both Windows and macOS journals.
pub struct JournalStaging {
    pub update_dir: std::path::PathBuf,
    pub journal_name: &'static str,
    pub channel: Channel,
    pub cleanup: fn(&Path, &Journal),
}

impl StagingPolicy for JournalStaging {
    fn begin(&self, offer: &OfferInfo, installed: &str) -> Result<TxName, Failure> {
        let _g = FileLock::acquire(&self.update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT)
            .map_err(|_| Failure::Storage)?;
        let jpath = self.update_dir.join(self.journal_name);
        let prev = Journal::read(&jpath).ok().flatten();
        if let Some(p) = prev.as_ref().filter(|p| p.phase.is_terminal()) {
            (self.cleanup)(&self.update_dir, p);
        }
        let mut journal = Journal::begin(
            prev.as_ref(),
            self.channel,
            installed,
            &offer.version,
            random_tx_id()?,
            unix_now(),
        )
        .map_err(|error| match error {
            JournalError::RetryBlocked => Failure::RetryBlocked,
            _ => Failure::Storage,
        })?;
        journal.record_staged().map_err(|_| Failure::Storage)?;
        journal.write_atomic(&jpath).map_err(|_| Failure::Storage)?;
        journal.staged.ok_or(Failure::Storage)
    }

    fn verified(&self, bundle: &SignedBundle) -> Result<(), Failure> {
        let _g = FileLock::acquire(&self.update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT)
            .map_err(|_| Failure::Storage)?;
        let jpath = self.update_dir.join(self.journal_name);
        let mut journal = Journal::read(&jpath)
            .ok()
            .flatten()
            .ok_or(Failure::Storage)?;
        let staged = journal.staged.clone().ok_or(Failure::Storage)?;
        let [sp, ssp, mp, msp] = sidecar_paths(&self.update_dir, &staged);
        write_atomic_nofollow(&sp, &bundle.status).map_err(|_| Failure::Storage)?;
        write_atomic_nofollow(&ssp, &bundle.status_sig).map_err(|_| Failure::Storage)?;
        write_atomic_nofollow(&mp, &bundle.manifest).map_err(|_| Failure::Storage)?;
        write_atomic_nofollow(&msp, &bundle.manifest_sig).map_err(|_| Failure::Storage)?;
        journal
            .advance(JournalPhase::Verified, unix_now())
            .map_err(|_| Failure::Storage)?;
        journal.write_atomic(&jpath).map_err(|_| Failure::Storage)
    }

    fn failed(&self, failure: Failure) {
        let Ok(_g) = FileLock::acquire(&self.update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT) else {
            return;
        };
        let jpath = self.update_dir.join(self.journal_name);
        if failure == Failure::Cancelled {
            if let Ok(Some(j)) = Journal::read(&jpath) {
                (self.cleanup)(&self.update_dir, &j);
            }
            let _ = std::fs::remove_file(&jpath);
            return;
        }
        if let Ok(Some(mut j)) = Journal::read(&jpath) {
            let kind = if failure == Failure::Integrity {
                FailureKind::Verify
            } else {
                FailureKind::Download
            };
            let _ = j.fail(kind, unix_now());
            let _ = j.write_atomic(&jpath);
            (self.cleanup)(&self.update_dir, &j);
        }
    }
}

/// Shared helper re-authorization over the 4 retained signed sidecars and a held package reader.
pub fn reauthorize_sidecars<R: std::io::Read>(
    update_dir: &Path,
    journal: &Journal,
    anchors: &TrustAnchors,
    package: R,
    persist: bool,
) -> Result<String, String> {
    let staged = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
        .map_err(|e| e.to_string())?;
    let [sp, ssp, mp, msp] = sidecar_paths(update_dir, &staged);
    let status = read_bounded_nofollow(&sp, 64 * 1024).map_err(|e| e.to_string())?;
    let status_sig = read_bounded_nofollow(&ssp, 1024).map_err(|e| e.to_string())?;
    let manifest = read_bounded_nofollow(&mp, 64 * 1024).map_err(|e| e.to_string())?;
    let manifest_sig = read_bounded_nofollow(&msp, 1024).map_err(|e| e.to_string())?;
    let store = TrustStore::open(&update_dir.join("trust")).map_err(|e| e.to_string())?;
    let docs = StagedReleaseDocuments {
        status: &status,
        status_signature: &status_sig,
        manifest: &manifest,
        manifest_signature: &manifest_sig,
    };
    let verified = if persist {
        reauthorize_staged_package(
            &store,
            &SystemClock::new(),
            anchors,
            journal.channel,
            &journal.from_version,
            docs,
            package,
        )
    } else {
        reauthorize_staged_package_readonly(
            &store,
            &SystemClock::new(),
            anchors,
            journal.channel,
            &journal.from_version,
            docs,
            package,
        )
    }
    .map_err(|e| e.to_string())?;
    Ok(verified.target().to_string())
}

fn gate_opt(update_dir: &Path, single: bool) -> Result<Option<FileLock>, TxError> {
    if single {
        Ok(None)
    } else {
        Ok(Some(FileLock::acquire(
            &update_dir.join(UPDATE_LOCK_FILE),
            GATE_WAIT,
        )?))
    }
}

fn fail_and_save(
    update_dir: &Path,
    jpath: &Path,
    journal: &mut Journal,
    kind: FailureKind,
    single: bool,
) -> Result<(), TxError> {
    let _g = gate_opt(update_dir, single)?;
    journal.fail(kind, unix_now())?;
    journal.write_atomic(jpath)?;
    Ok(())
}

fn advance_and_save(
    update_dir: &Path,
    jpath: &Path,
    journal: &mut Journal,
    next: JournalPhase,
    single: bool,
) -> Result<(), TxError> {
    let _g = gate_opt(update_dir, single)?;
    journal.advance(next, unix_now())?;
    journal.write_atomic(jpath)?;
    Ok(())
}

pub fn read_recovery_state(update_dir: &Path, tx_id: &TxId) -> Result<RecoveryState, TxError> {
    match read_bounded_nofollow(&update_dir.join(recovery_file(tx_id)), MAX_SIDECAR_BYTES) {
        Ok(bytes) => {
            let state: RecoveryState =
                serde_json::from_slice(&bytes).map_err(|_| TxError::Broken)?;
            (state.tx_id == tx_id.as_str())
                .then_some(state)
                .ok_or(TxError::Broken)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(RecoveryState {
            tx_id: tx_id.as_str().to_string(),
            ..Default::default()
        }),
        Err(_) => Err(TxError::Broken),
    }
}

pub fn write_recovery_state(update_dir: &Path, state: &RecoveryState) -> Result<(), TxError> {
    let tx = TxId::new(&state.tx_id).map_err(|_| TxError::Broken)?;
    let bytes = serde_json::to_vec(state).map_err(|_| TxError::Broken)?;
    write_atomic_nofollow(&update_dir.join(recovery_file(&tx)), &bytes)
        .map_err(|e| TxError::Backup(e.to_string()))
}

pub fn recovery_marked_broken(update_dir: &Path, tx_id: &TxId) -> bool {
    read_recovery_state(update_dir, tx_id).map_or(true, |s| s.broken)
}

pub fn mark_recovery_broken(update_dir: &Path, tx_id: &TxId) -> bool {
    let state = RecoveryState {
        tx_id: tx_id.as_str().to_string(),
        broken: true,
        ..Default::default()
    };
    write_recovery_state(update_dir, &state).is_ok()
}

pub fn lock_is_held(lock_path: &Path) -> Result<bool, LockError> {
    match FileLock::acquire(lock_path, Duration::ZERO) {
        Ok(_) => Ok(false),
        Err(LockError::Busy) => Ok(true),
        Err(e) => Err(e),
    }
}

fn health_confirmed(update_dir: &Path, journal: &Journal, ops: &dyn PlatformHelper) -> bool {
    read_bounded_nofollow(
        &update_dir.join(health_file(&journal.tx_id)),
        MAX_SIDECAR_BYTES,
    )
    .ok()
    .and_then(|b| serde_json::from_slice::<HealthReport>(&b).ok())
    .is_some_and(|r| {
        r.tx_id == journal.tx_id.as_str()
            && r.version == journal.to_version
            && ops.health_process_valid(journal, r.process.as_ref())
    })
}

/// Closes a transaction that replaced nothing: `Failed`, then cleanup. A
/// journal that moved on, or cannot be saved, keeps its files.
pub fn abandon(
    update_dir: &Path,
    journal_name: &str,
    tx_id: &TxId,
    cleanup: fn(&Path, &Journal),
) -> bool {
    let Ok(_g) = FileLock::acquire(&update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT) else {
        return false;
    };
    let jpath = update_dir.join(journal_name);
    let Ok(Some(mut journal)) = Journal::read(&jpath) else {
        return false;
    };
    let kind = match journal.phase {
        JournalPhase::Downloading => FailureKind::Download,
        JournalPhase::Verified | JournalPhase::Prepared | JournalPhase::WaitingForExit => {
            FailureKind::Prepare
        }
        _ => return false,
    };
    if journal.tx_id != *tx_id
        || journal.fail(kind, unix_now()).is_err()
        || journal.write_atomic(&jpath).is_err()
    {
        return false;
    }
    cleanup(update_dir, &journal);
    true
}

/// Repeats a health report until it is recorded or `window` passes: the helper
/// may not have written its launch record yet, or may hold the lock.
#[cfg(any(target_os = "macos", test))]
pub fn report_health_until(
    window: Duration,
    mut report: impl FnMut() -> Result<HealthReportResult, TxError>,
) -> Result<HealthReportResult, TxError> {
    let deadline = Instant::now() + window;
    loop {
        match report() {
            Ok(HealthReportResult::Deferred) | Err(TxError::LockBusy | TxError::LockIo(_))
                if Instant::now() < deadline =>
            {
                std::thread::sleep(POLL_INTERVAL);
            }
            result => return result,
        }
    }
}

/// Writes `health-<tx>.json` when `Installed` matches `running_version`.
/// On single-gate `Busy` (live v0.5.x/v0.6.0 macOS helper), records without mutating the journal.
pub fn report_health_in(
    update_dir: &Path,
    journal_name: &str,
    running_version: &str,
    single_gate: bool,
    process: Option<&HealthProcessEvidence>,
    process_valid: impl FnOnce(&Journal, Option<&HealthProcessEvidence>) -> bool,
    cleanup_on_finalize: impl FnOnce(&Journal),
) -> Result<HealthReportResult, TxError> {
    let jpath = update_dir.join(journal_name);
    let gate = match FileLock::acquire(&update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT) {
        Ok(lock) => Some(lock),
        Err(LockError::Busy) if single_gate => None,
        Err(e) => return Err(e.into()),
    };
    let Some(mut journal) = Journal::read(&jpath)? else {
        return Ok(HealthReportResult::Deferred);
    };
    if journal.phase != JournalPhase::Installed
        || journal.to_version != running_version
        || !process_valid(&journal, process)
    {
        return Ok(HealthReportResult::Deferred);
    }
    let report = HealthReport {
        tx_id: journal.tx_id.as_str().to_string(),
        version: running_version.to_string(),
        process: process.cloned(),
    };
    let bytes = serde_json::to_vec(&report).map_err(|_| TxError::Broken)?;
    write_atomic_nofollow(&update_dir.join(health_file(&journal.tx_id)), &bytes)
        .map_err(|e| TxError::Backup(e.to_string()))?;
    if gate.is_none() || (!single_gate && lock_is_held(&update_dir.join(HELPER_LOCK_FILE))?) {
        return Ok(HealthReportResult::Recorded);
    }
    journal.advance(JournalPhase::Healthy, unix_now())?;
    journal.write_atomic(&jpath)?;
    drop(gate);
    cleanup_on_finalize(&journal);
    Ok(HealthReportResult::Finalized)
}

pub fn run_helper_tx(
    update_dir: &Path,
    journal_name: &str,
    expected_tx: &TxId,
    ops: &mut dyn PlatformHelper,
    wait_exit: Duration,
) -> Result<Outcome, TxError> {
    let jpath = update_dir.join(journal_name);
    let single = ops.single_gate();
    let mut journal = {
        let _g = gate_opt(update_dir, single)?;
        match Journal::read(&jpath)? {
            Some(j) if j.tx_id == *expected_tx => j,
            _ => return Ok(Outcome::Nothing),
        }
    };
    if journal.phase.is_terminal() {
        ops.cleanup(&journal);
        return Ok(match journal.phase {
            JournalPhase::Healthy => Outcome::Healthy,
            JournalPhase::RolledBack => Outcome::RolledBack,
            _ => Outcome::Failed,
        });
    }
    if recovery_marked_broken(update_dir, &journal.tx_id) {
        return Ok(Outcome::Broken);
    }
    if journal.phase == JournalPhase::WaitingForExit {
        let deadline = Instant::now() + wait_exit;
        let gate = loop {
            while ops.app_running() && Instant::now() < deadline {
                std::thread::sleep(POLL_INTERVAL);
            }
            let gate = gate_opt(update_dir, single)?;
            if !ops.app_running() || Instant::now() >= deadline {
                break gate;
            }
        };
        // The application may have closed this transaction while we waited.
        journal = match Journal::read(&jpath)? {
            Some(j) if j.tx_id == *expected_tx && j.phase == JournalPhase::WaitingForExit => j,
            _ => return Ok(Outcome::Nothing),
        };
        let refusal = if ops.app_running() {
            None
        } else {
            match ops.reauthorize() {
                Err(reason) => Some(TxError::Unauthorized(reason)),
                Ok(()) => match ops.preflight(&journal) {
                    Err(reason) => Some(TxError::Preflight(reason)),
                    Ok(()) => {
                        journal.advance(JournalPhase::Installing, unix_now())?;
                        journal.write_atomic(&jpath)?;
                        drop(gate);
                        return execute_install(
                            update_dir,
                            &jpath,
                            &mut journal,
                            ops,
                            single,
                            wait_exit,
                        );
                    }
                },
            }
        };
        journal.fail(FailureKind::Prepare, unix_now())?;
        journal.write_atomic(&jpath)?;
        drop(gate);
        ops.cleanup(&journal);
        return match refusal {
            Some(error) => Err(error),
            None => Ok(Outcome::Failed),
        };
    }
    if journal.phase == JournalPhase::Installed && health_confirmed(update_dir, &journal, ops) {
        advance_and_save(
            update_dir,
            &jpath,
            &mut journal,
            JournalPhase::Healthy,
            single,
        )?;
        ops.cleanup(&journal);
        return Ok(Outcome::Healthy);
    }
    let installed = ops.installed_version();
    let is_new = Fact::from_bool(installed.as_deref() == Some(journal.to_version.as_str()));
    // A version marker is written last, so it cannot prove that nothing was
    // replaced; once replacement may have started only the files themselves can.
    let not_started = matches!(
        journal.phase,
        JournalPhase::Downloading | JournalPhase::Verified | JournalPhase::Prepared
    );
    let is_old = ops.matches_backup(&journal)
        || (not_started && installed.as_deref() == Some(journal.from_version.as_str()));
    let facts = RecoveryFacts {
        now_unix: unix_now(),
        installed_matches_old: Fact::from_bool(is_old),
        installed_matches_new: is_new,
        staged_intact: Fact::Unknown,
        running_is_new_version: is_new == Fact::Yes,
    };
    match recover(&journal, &facts) {
        RecoveryAction::Nothing => Ok(Outcome::Nothing),
        RecoveryAction::CleanUpBackup => {
            ops.cleanup(&journal);
            Ok(Outcome::Healthy)
        }
        RecoveryAction::DiscardStagingAndIdle => {
            let kind = match journal.phase {
                JournalPhase::Downloading => FailureKind::Download,
                JournalPhase::Installing => FailureKind::Install,
                JournalPhase::Installed => FailureKind::Relaunch,
                _ => FailureKind::Prepare,
            };
            fail_and_save(update_dir, &jpath, &mut journal, kind, single)?;
            // Past `Installing` a failure means rollback; the files were just
            // proven to be the old ones, so it is already done.
            if journal.phase == JournalPhase::RollingBack {
                return finish_rollback(update_dir, &jpath, &mut journal, ops, single, wait_exit);
            }
            ops.cleanup(&journal);
            Ok(Outcome::Failed)
        }
        RecoveryAction::ReportBrokenInstall => {
            let _ = mark_recovery_broken(update_dir, &journal.tx_id);
            Ok(Outcome::Broken)
        }
        RecoveryAction::AwaitHealthReport => {
            // The install finished before it could be recorded; the application
            // reports health only for an `Installed` transaction.
            if journal.phase == JournalPhase::Installing {
                advance_and_save(
                    update_dir,
                    &jpath,
                    &mut journal,
                    JournalPhase::Installed,
                    single,
                )?;
                ops.on_installed(&journal);
            }
            // An instance that is already running reports for itself.
            let launch = wait_until_closed(ops, wait_exit).is_ok();
            await_health(
                update_dir,
                &jpath,
                &mut journal,
                ops,
                single,
                launch,
                wait_exit,
            )
        }
        RecoveryAction::RestoreBackupAndRelaunchOld => {
            if !ops.backup_loadable(&journal) && !ops.matches_backup(&journal) {
                let _ = mark_recovery_broken(update_dir, &journal.tx_id);
                return Ok(Outcome::Broken);
            }
            if journal.phase != JournalPhase::RollingBack {
                let kind = if journal.phase == JournalPhase::Installing {
                    FailureKind::Install
                } else {
                    FailureKind::Relaunch
                };
                fail_and_save(update_dir, &jpath, &mut journal, kind, single)?;
            }
            rollback_loop(update_dir, &jpath, &mut journal, ops, single, wait_exit)
        }
    }
}

/// Bounded wait for the application to be gone; replacing or restoring files
/// under a running instance fails and must not count as an attempt.
fn wait_until_closed(ops: &mut dyn PlatformHelper, wait: Duration) -> Result<(), TxError> {
    let deadline = Instant::now() + wait;
    while ops.app_running() {
        if Instant::now() >= deadline {
            return Err(TxError::AppStillRunning);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    Ok(())
}

fn execute_install(
    update_dir: &Path,
    jpath: &Path,
    journal: &mut Journal,
    ops: &mut dyn PlatformHelper,
    single: bool,
    wait_exit: Duration,
) -> Result<Outcome, TxError> {
    if ops.apply(journal).is_err()
        || ops.installed_version().as_deref() != Some(journal.to_version.as_str())
    {
        fail_and_save(update_dir, jpath, journal, FailureKind::Install, single)?;
        return rollback_loop(update_dir, jpath, journal, ops, single, wait_exit);
    }
    advance_and_save(update_dir, jpath, journal, JournalPhase::Installed, single)?;
    ops.on_installed(journal);
    await_health(update_dir, jpath, journal, ops, single, true, wait_exit)
}

fn await_health(
    update_dir: &Path,
    jpath: &Path,
    journal: &mut Journal,
    ops: &mut dyn PlatformHelper,
    single: bool,
    launch: bool,
    wait_exit: Duration,
) -> Result<Outcome, TxError> {
    if launch && ops.relaunch(journal).is_err() {
        fail_and_save(update_dir, jpath, journal, FailureKind::Relaunch, single)?;
        return rollback_loop(update_dir, jpath, journal, ops, single, wait_exit);
    }
    let deadline = Instant::now() + Duration::from_secs(HEALTH_SECONDS as u64);
    loop {
        if health_confirmed(update_dir, journal, ops) {
            advance_and_save(update_dir, jpath, journal, JournalPhase::Healthy, single)?;
            ops.cleanup(journal);
            return Ok(Outcome::Healthy);
        }
        if (launch && !ops.launched_alive()) || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    if launch && !ops.stop_launched() {
        return Err(TxError::AppStillRunning);
    }
    fail_and_save(update_dir, jpath, journal, FailureKind::Relaunch, single)?;
    rollback_loop(update_dir, jpath, journal, ops, single, wait_exit)
}

/// The previous version is proven in place: record it, then start it.
fn finish_rollback(
    update_dir: &Path,
    jpath: &Path,
    journal: &mut Journal,
    ops: &mut dyn PlatformHelper,
    single: bool,
    wait_exit: Duration,
) -> Result<Outcome, TxError> {
    advance_and_save(update_dir, jpath, journal, JournalPhase::RolledBack, single)?;
    if wait_until_closed(ops, wait_exit).is_ok() {
        let _ = ops.relaunch(journal);
    }
    ops.cleanup(journal);
    Ok(Outcome::RolledBack)
}

fn rollback_loop(
    update_dir: &Path,
    jpath: &Path,
    journal: &mut Journal,
    ops: &mut dyn PlatformHelper,
    single: bool,
    wait_exit: Duration,
) -> Result<Outcome, TxError> {
    // Already back (or never replaced): restoring again could only do harm.
    if ops.matches_backup(journal) {
        return finish_rollback(update_dir, jpath, journal, ops, single, wait_exit);
    }
    wait_until_closed(ops, wait_exit)?;
    let mut state = read_recovery_state(update_dir, &journal.tx_id)?;
    while state.restore_runs < MAX_RESTORE_RUNS {
        if state.restore_runs > 0 {
            ops.restore_retry_pause(state.restore_runs);
        }
        state.restore_runs += 1;
        // Without a durable count the attempts would not be bounded.
        write_recovery_state(update_dir, &state)?;
        if ops.restore(journal).is_ok() && ops.matches_backup(journal) {
            return finish_rollback(update_dir, jpath, journal, ops, single, wait_exit);
        }
    }
    state.broken = true;
    write_recovery_state(update_dir, &state)?;
    Ok(Outcome::Broken)
}

#[cfg(test)]
mod recovery_tests {
    use super::*;

    const J: &str = "update-journal.json";

    #[derive(Default)]
    struct Mock {
        dir: std::path::PathBuf,
        installed: &'static str,
        /// The live files equal the backup.
        old_files: bool,
        restore_ok: bool,
        /// `app_running` answers `true` this many times.
        running: u32,
        report_on_relaunch: bool,
        close_journal_while_waiting: bool,
        applied: u32,
        restores: u32,
        cleanups: u32,
        relaunches: u32,
        phase_at_cleanup: Option<JournalPhase>,
    }

    impl PlatformHelper for Mock {
        fn reauthorize(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn preflight(&mut self, _: &Journal) -> Result<(), String> {
            Ok(())
        }
        fn apply(&mut self, _: &Journal) -> Result<(), String> {
            self.applied += 1;
            Ok(())
        }
        fn installed_version(&mut self) -> Option<String> {
            Some(self.installed.to_string())
        }
        fn restore(&mut self, _: &Journal) -> Result<(), String> {
            self.restores += 1;
            if !self.restore_ok {
                return Err("locked".into());
            }
            self.old_files = true;
            Ok(())
        }
        fn matches_backup(&mut self, _: &Journal) -> bool {
            self.old_files
        }
        fn backup_loadable(&mut self, _: &Journal) -> bool {
            true
        }
        fn relaunch(&mut self, journal: &Journal) -> Result<(), String> {
            self.relaunches += 1;
            if self.report_on_relaunch {
                let report = HealthReport {
                    tx_id: journal.tx_id.as_str().to_string(),
                    version: journal.to_version.clone(),
                    process: None,
                };
                let bytes = serde_json::to_vec(&report).unwrap();
                std::fs::write(self.dir.join(health_file(&journal.tx_id)), bytes).unwrap();
            }
            Ok(())
        }
        fn launched_alive(&mut self) -> bool {
            true
        }
        fn stop_launched(&mut self) -> bool {
            true
        }
        fn app_running(&mut self) -> bool {
            if self.close_journal_while_waiting {
                self.close_journal_while_waiting = false;
                let path = self.dir.join(J);
                let mut j = Journal::read(&path).unwrap().unwrap();
                j.fail(FailureKind::Prepare, unix_now()).unwrap();
                j.write_atomic(&path).unwrap();
            }
            let running = self.running > 0;
            self.running = self.running.saturating_sub(1);
            running
        }
        fn cleanup(&mut self, journal: &Journal) {
            self.cleanups += 1;
            self.phase_at_cleanup = Some(journal.phase);
        }
    }

    fn journal(dir: &Path, upto: JournalPhase) -> TxId {
        let tx = TxId::from_bytes([0x77; 16]).unwrap();
        let channel = Channel::WindowsInstaller;
        let mut j = Journal::new(channel, "0.5.0", "0.6.0", tx.clone(), unix_now()).unwrap();
        j.record_staged().unwrap();
        for p in [
            JournalPhase::Verified,
            JournalPhase::Prepared,
            JournalPhase::WaitingForExit,
            JournalPhase::Installing,
            JournalPhase::Installed,
        ] {
            if p == JournalPhase::Prepared {
                j.record_backup(true).unwrap();
            }
            j.advance(p, unix_now()).unwrap();
            if p == upto {
                break;
            }
        }
        j.write_atomic(&dir.join(J)).unwrap();
        tx
    }

    fn mock(dir: &Path) -> Mock {
        Mock {
            dir: dir.to_path_buf(),
            installed: "0.5.0",
            restore_ok: true,
            ..Default::default()
        }
    }

    fn run(dir: &Path, tx: &TxId, m: &mut Mock, wait: Duration) -> Result<Outcome, TxError> {
        run_helper_tx(dir, J, tx, m, wait)
    }

    fn phase(dir: &Path) -> JournalPhase {
        Journal::read(&dir.join(J)).unwrap().unwrap().phase
    }

    use agent_usage_monitor_core::update::Channel;

    #[test]
    fn proof_b1_partial_install_with_the_old_marker_is_restored() {
        let d = tempfile::tempdir().unwrap();
        let tx = journal(d.path(), JournalPhase::Installing);
        let mut m = mock(d.path());
        let outcome = run(d.path(), &tx, &mut m, Duration::ZERO);
        assert_eq!(outcome, Ok(Outcome::RolledBack));
        assert_eq!(
            (m.restores, m.phase_at_cleanup),
            (1, Some(JournalPhase::RolledBack))
        );
    }

    #[test]
    fn proof_b1_untouched_install_closes_terminally_before_the_backup_is_dropped() {
        for upto in [JournalPhase::Installing, JournalPhase::Installed] {
            let d = tempfile::tempdir().unwrap();
            let tx = journal(d.path(), upto);
            let mut m = Mock {
                old_files: true,
                ..mock(d.path())
            };
            assert_eq!(
                run(d.path(), &tx, &mut m, Duration::ZERO),
                Ok(Outcome::RolledBack)
            );
            assert_eq!(
                (m.restores, m.phase_at_cleanup),
                (0, Some(JournalPhase::RolledBack))
            );
            // Running recovery again must not turn a finished rollback into `Broken`.
            assert_eq!(
                run(d.path(), &tx, &mut m, Duration::ZERO),
                Ok(Outcome::RolledBack)
            );
        }
    }

    #[test]
    fn proof_b2_completed_install_is_relaunched_and_confirmed() {
        for upto in [JournalPhase::Installing, JournalPhase::Installed] {
            let d = tempfile::tempdir().unwrap();
            let tx = journal(d.path(), upto);
            let mut m = Mock {
                installed: "0.6.0",
                report_on_relaunch: true,
                ..mock(d.path())
            };
            let outcome = run(d.path(), &tx, &mut m, Duration::ZERO);
            assert_eq!(outcome, Ok(Outcome::Healthy), "{upto:?}");
            assert_eq!((m.relaunches, m.restores), (1, 0));
            assert_eq!(phase(d.path()), JournalPhase::Healthy);
        }
    }

    #[test]
    fn proof_b3_recovery_waits_for_exit_without_spending_restore_attempts() {
        let d = tempfile::tempdir().unwrap();
        let tx = journal(d.path(), JournalPhase::Installing);
        let mut m = Mock {
            running: u32::MAX,
            ..mock(d.path())
        };
        let outcome = run(d.path(), &tx, &mut m, Duration::ZERO);
        assert_eq!(outcome, Err(TxError::AppStillRunning));
        assert_eq!((m.restores, m.cleanups), (0, 0));
        assert_eq!(phase(d.path()), JournalPhase::RollingBack);
        assert_eq!(read_recovery_state(d.path(), &tx).unwrap().restore_runs, 0);
        m.running = 2;
        let outcome = run(d.path(), &tx, &mut m, Duration::from_secs(5));
        assert_eq!(outcome, Ok(Outcome::RolledBack));
        assert_eq!(m.restores, 1);
    }

    #[test]
    fn proof_h6_a_journal_closed_during_the_wait_is_left_alone() {
        let d = tempfile::tempdir().unwrap();
        let tx = journal(d.path(), JournalPhase::WaitingForExit);
        let mut m = Mock {
            close_journal_while_waiting: true,
            running: 1,
            ..mock(d.path())
        };
        let outcome = run(d.path(), &tx, &mut m, Duration::from_secs(5));
        assert_eq!(outcome, Ok(Outcome::Nothing));
        assert_eq!(m.applied, 0);
        assert_eq!(phase(d.path()), JournalPhase::Failed);
    }

    #[test]
    fn proof_h7_abandon_closes_a_staged_update_so_the_next_one_can_start() {
        for upto in [
            JournalPhase::Verified,
            JournalPhase::Prepared,
            JournalPhase::WaitingForExit,
        ] {
            let d = tempfile::tempdir().unwrap();
            let tx = journal(d.path(), upto);
            assert!(abandon(d.path(), J, &tx, |_, _| {}));
            let closed = Journal::read(&d.path().join(J)).unwrap().unwrap();
            assert_eq!(closed.phase, JournalPhase::Failed);
            let next = TxId::from_bytes([0x78; 16]).unwrap();
            let channel = Channel::WindowsInstaller;
            let later = unix_now() + 7 * 24 * 3600;
            assert!(Journal::begin(Some(&closed), channel, "0.5.0", "0.6.0", next, later).is_ok());
        }
        // Past the point of replacement it must not be abandoned.
        for upto in [JournalPhase::Installing, JournalPhase::Installed] {
            let d = tempfile::tempdir().unwrap();
            let tx = journal(d.path(), upto);
            assert!(!abandon(d.path(), J, &tx, |_, _| panic!("cleanup")));
            assert_eq!(phase(d.path()), upto);
        }
        let d = tempfile::tempdir().unwrap();
        let tx = journal(d.path(), JournalPhase::Installing);
        let mut j = Journal::read(&d.path().join(J)).unwrap().unwrap();
        j.fail(FailureKind::Install, unix_now()).unwrap();
        j.write_atomic(&d.path().join(J)).unwrap();
        assert!(!abandon(d.path(), J, &tx, |_, _| panic!("cleanup")));
        assert_eq!(phase(d.path()), JournalPhase::RollingBack);
    }

    #[test]
    fn proof_h8_an_already_restored_version_is_not_restored_again() {
        let d = tempfile::tempdir().unwrap();
        let tx = journal(d.path(), JournalPhase::Installing);
        let mut j = Journal::read(&d.path().join(J)).unwrap().unwrap();
        j.fail(FailureKind::Install, unix_now()).unwrap();
        j.write_atomic(&d.path().join(J)).unwrap();
        let mut m = Mock {
            old_files: true,
            restore_ok: false,
            ..mock(d.path())
        };
        assert_eq!(
            run(d.path(), &tx, &mut m, Duration::ZERO),
            Ok(Outcome::RolledBack)
        );
        assert_eq!(m.restores, 0);
    }

    #[test]
    fn an_unwritable_restore_counter_stops_before_restoring() {
        let d = tempfile::tempdir().unwrap();
        let tx = journal(d.path(), JournalPhase::Installing);
        // Blocks the temporary file of the atomic write, not the read.
        let temp = d.path().join(recovery_file(&tx)).with_extension("json.tmp");
        std::fs::create_dir(temp).unwrap();
        let mut m = mock(d.path());
        assert!(run(d.path(), &tx, &mut m, Duration::ZERO).is_err());
        assert_eq!((m.restores, m.cleanups), (0, 0));
    }

    #[test]
    fn proof_b5_health_evidence_stays_readable_by_v0_5_0() {
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct V050Evidence {
            pid: i32,
            start_sec: u64,
            start_usec: u64,
            executable: std::path::PathBuf,
            bundle_id: String,
            team_id: String,
            designated_requirement: String,
        }
        let teamless = HealthProcessEvidence {
            pid: 1,
            start_sec: 2,
            start_usec: 3,
            executable: "/a".into(),
            bundle_id: "b".into(),
            team_id: String::new(),
            designated_requirement: "d".into(),
        };
        let bytes = serde_json::to_vec(&teamless).unwrap();
        assert!(serde_json::from_slice::<V050Evidence>(&bytes).is_ok());
        let old = r#"{"pid":1,"start_sec":2,"start_usec":3,"executable":"/a","bundle_id":"b","team_id":"","designated_requirement":"d"}"#;
        assert_eq!(
            serde_json::from_str::<HealthProcessEvidence>(old).unwrap(),
            teamless
        );
    }

    #[test]
    fn health_report_is_retried_until_it_is_recorded() {
        let mut calls = 0;
        let result = report_health_until(Duration::from_secs(5), || {
            calls += 1;
            match calls {
                1 => Ok(HealthReportResult::Deferred),
                2 => Err(TxError::LockBusy),
                _ => Ok(HealthReportResult::Recorded),
            }
        });
        assert_eq!((result, calls), (Ok(HealthReportResult::Recorded), 3));
        let result = report_health_until(Duration::ZERO, || Ok(HealthReportResult::Deferred));
        assert_eq!(result, Ok(HealthReportResult::Deferred));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed_journal(channel: Channel, tx: TxId) -> Journal {
        let mut j = Journal::new(channel, "0.5.0", "0.6.0", tx, 1_000).unwrap();
        j.record_staged().unwrap();
        j.advance(JournalPhase::Verified, 1_001).unwrap();
        j.record_backup(true).unwrap();
        j.advance(JournalPhase::Prepared, 1_002).unwrap();
        j.advance(JournalPhase::WaitingForExit, 1_003).unwrap();
        j.advance(JournalPhase::Installing, 1_004).unwrap();
        j.advance(JournalPhase::Installed, 1_005).unwrap();
        j
    }

    use agent_usage_monitor_core::update::Channel;

    #[test]
    fn a_blocked_retry_is_reported_as_such_and_leaves_the_journal_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("update-journal.json");
        let staging = JournalStaging {
            update_dir: dir.path().to_path_buf(),
            journal_name: "update-journal.json",
            channel: Channel::WindowsInstaller,
            cleanup: |_, _| {},
        };
        let offer = OfferInfo {
            version: "0.6.0".into(),
            current_revoked: false,
        };
        let day = 24 * 3600;
        let failed = |at: i64, attempt: u32| {
            let mut j = installed_journal(
                Channel::WindowsInstaller,
                TxId::from_bytes([0x55; 16]).unwrap(),
            );
            j.fail(FailureKind::Relaunch, at).unwrap();
            j.advance(JournalPhase::RolledBack, at).unwrap();
            j.attempt = attempt;
            j.write_atomic(&path).unwrap();
            std::fs::read(&path).unwrap()
        };

        // Within 24 hours of the rollback, and for good after three failures.
        for (at, attempt) in [(unix_now(), 1), (unix_now() - 30 * day, 3)] {
            let before = failed(at, attempt);
            assert_eq!(staging.begin(&offer, "0.5.0"), Err(Failure::RetryBlocked));
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
        // The policy itself is unchanged: after a day the version may be retried.
        failed(unix_now() - day - 60, 1);
        assert!(staging.begin(&offer, "0.5.0").is_ok());
        // Any other refusal (here: that transaction is still unfinished) is not a retry block.
        assert_eq!(staging.begin(&offer, "0.5.0"), Err(Failure::Storage));
    }

    #[test]
    fn health_and_recovery_wire_schemas_reject_unknown_fields() {
        let tx = TxId::from_bytes([0x22; 16]).unwrap();
        let raw = format!(
            r#"{{"tx_id":"{}","version":"0.6.0","process":null}}"#,
            tx.as_str()
        );
        let parsed: HealthReport = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed.version, "0.6.0");
        assert!(
            serde_json::from_str::<HealthReport>(&format!(
                r#"{{"tx_id":"{}","version":"0.6.0","extra":1}}"#,
                tx.as_str()
            ))
            .is_err()
        );

        let rec = RecoveryState {
            tx_id: tx.as_str().to_string(),
            restore_runs: 2,
            installer_retry_used: false,
            broken: false,
        };
        let bytes = serde_json::to_vec(&rec).unwrap();
        assert_eq!(
            serde_json::from_slice::<RecoveryState>(&bytes).unwrap(),
            rec
        );
    }

    #[test]
    fn report_health_finalizes_when_helper_dead_and_records_when_helper_alive() {
        let dir = tempfile::tempdir().unwrap();
        let tx = TxId::from_bytes([0x33; 16]).unwrap();
        let j = installed_journal(Channel::WindowsInstaller, tx.clone());
        let jpath = dir.path().join("update-journal.json");
        j.write_atomic(&jpath).unwrap();

        // Live helper holds helper.lock -> Recorded (journal stays Installed).
        let helper_lock =
            FileLock::acquire(&dir.path().join(HELPER_LOCK_FILE), Duration::ZERO).unwrap();
        let res = report_health_in(
            dir.path(),
            "update-journal.json",
            "0.6.0",
            false,
            None,
            |_, p| p.is_none(),
            |_| panic!("must not clean up while helper alive"),
        )
        .unwrap();
        assert_eq!(res, HealthReportResult::Recorded);
        assert_eq!(
            Journal::read(&jpath).unwrap().unwrap().phase,
            JournalPhase::Installed
        );

        // Dead helper -> Finalized (journal advances to Healthy and cleanup runs).
        drop(helper_lock);
        let mut cleaned = false;
        let res = report_health_in(
            dir.path(),
            "update-journal.json",
            "0.6.0",
            false,
            None,
            |_, p| p.is_none(),
            |_| cleaned = true,
        )
        .unwrap();
        assert_eq!(res, HealthReportResult::Finalized);
        assert!(cleaned);
        assert_eq!(
            Journal::read(&jpath).unwrap().unwrap().phase,
            JournalPhase::Healthy
        );
    }

    #[test]
    fn report_health_records_when_single_gate_lock_is_busy() {
        let dir = tempfile::tempdir().unwrap();
        let tx = TxId::from_bytes([0x44; 16]).unwrap();
        let j = installed_journal(Channel::MacDmgArm64, tx);
        j.write_atomic(&dir.path().join("journal.json")).unwrap();
        let _held = FileLock::acquire(&dir.path().join(UPDATE_LOCK_FILE), Duration::ZERO).unwrap();
        let res = report_health_in(
            dir.path(),
            "journal.json",
            "0.6.0",
            true,
            None,
            |_, _| true,
            |_| panic!("must not clean up while single-gate helper alive"),
        )
        .unwrap();
        assert_eq!(res, HealthReportResult::Recorded);
    }
}
