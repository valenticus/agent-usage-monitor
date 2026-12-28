//! Unified Windows update handoff, staging, start gate, startup recovery,
//! health reporting, and `--apply-update` helper entrypoint.
//!
//! Replaces `adapter.rs`, `apply.rs`, `authorizer.rs`, `host.rs`, `lock.rs`,
//! `staging.rs`, `startup.rs`, and `installer_ops.rs`.

use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use agent_usage_monitor_core::update::{
    Channel, FailureKind, FileLock, Journal, JournalPhase, TrustAnchors, TxId,
    expected_backup_name, expected_staged_name, parse_release_version, read_bounded_nofollow,
    write_atomic_nofollow,
};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};

use super::tx::{
    self, EXIT_WAIT, GATE_WAIT, HELPER_LOCK_FILE, HealthReportResult, Outcome, PlatformHelper,
    START_GRACE_SECONDS, TxError, UPDATE_LOCK_FILE, lock_is_held, mark_recovery_broken,
    recovery_marked_broken, unix_now,
};
use super::win_fs::{Blocked, hash_file, hash_reader, open_held_readonly, remove_tree_nofollow};
use super::windows_installer::{self, HeldInstaller, Layout};
use super::windows_portable;
use crate::portable_zip::read_package;
use crate::update_service::{
    CoreEngine, Failure, InstallError, InstallEvent, InstallerAdapter, OfferInfo,
};

pub const UPDATE_DIR: &str = "update";
pub const STAGING_DIR: &str = "staging";
pub const JOURNAL_FILE: &str = "update-journal.json";
const REPORTED_FILE: &str = "update-reported.json";
/// The exact reason of the last failed preparation or refused helper run.
const LAST_ERROR_FILE: &str = "update-last-error.txt";
const MAX_ERROR_CHARS: usize = 512;
const APP_MUTEX_NAME: &str = r"Local\AgentUsageMonitor.Singleton";
const MAX_PACKAGE_BYTES: usize = 64 * 1024 * 1024;
const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

fn cleanup_tx_files(update_dir: &Path, journal: &Journal) {
    let _ = std::fs::remove_file(helper_exe_path(update_dir, &journal.tx_id));
    let _ = std::fs::remove_file(setup_log_path(update_dir, &journal.tx_id));
    let _ = std::fs::remove_file(update_dir.join(tx::health_file(&journal.tx_id)));
    let _ = std::fs::remove_file(update_dir.join(tx::recovery_file(&journal.tx_id)));
    if let Ok(staged) = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id) {
        let _ = std::fs::remove_file(update_dir.join(STAGING_DIR).join(staged.as_str()));
        for p in tx::sidecar_paths(update_dir, &staged) {
            let _ = std::fs::remove_file(p);
        }
    }
    if let Ok(backup) = expected_backup_name(journal.channel, &journal.from_version, &journal.tx_id)
    {
        let _ = remove_tree_nofollow(&update_dir.join(backup.as_str()), 3);
    }
    if journal.channel == Channel::WindowsPortable
        && let Ok(tf) = windows_portable::read_target(update_dir, journal)
    {
        windows_portable::cleanup_swap(Path::new(&tf.dir), update_dir, &journal.tx_id);
    }
}

fn reauthorize_through_handle(
    update_dir: &Path,
    journal: &Journal,
    installed_exe: &Path,
    held: &mut HeldInstaller,
) -> Result<(), String> {
    if crate::update_channel::detect_installed(installed_exe) != journal.channel {
        return Err("installed channel changed".to_string());
    }
    let reader = held.reader().map_err(|e| e.to_string())?;
    let target = tx::reauthorize_sidecars(
        update_dir,
        journal,
        &TrustAnchors::production(),
        reader,
        false,
    )?;
    if target != journal.to_version {
        return Err("manifest target mismatch".to_string());
    }
    Ok(())
}

// ------------------------------------------------------------ Start Gate

pub struct StartGate {
    refused: bool,
    needs_recovery: bool,
    guard: Option<FileLock>,
}

impl StartGate {
    pub fn refused(&self) -> bool {
        self.refused
    }
    pub fn needs_recovery(&self) -> bool {
        self.needs_recovery
    }
    pub fn release(self) {
        drop(self.guard);
    }
}

pub fn start_gate(qa_isolated: bool) -> StartGate {
    let open = StartGate {
        refused: false,
        needs_recovery: false,
        guard: None,
    };
    if qa_isolated || !crate::packaged::is_confirmed_unpackaged() {
        return open;
    }
    let Some(root) = crate::settings::settings_directory() else {
        return open;
    };
    let update_dir = root.join(UPDATE_DIR);
    if !update_dir.join(JOURNAL_FILE).exists() {
        return open;
    }
    let Ok(guard) = FileLock::acquire(&update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT) else {
        return StartGate {
            refused: true,
            needs_recovery: false,
            guard: None,
        };
    };
    let Some(journal) = read_journal(&update_dir) else {
        return StartGate {
            refused: false,
            needs_recovery: false,
            guard: Some(guard),
        };
    };
    if matches!(
        journal.phase,
        JournalPhase::WaitingForExit | JournalPhase::Installing | JournalPhase::RollingBack
    ) {
        let alive = lock_is_held(&update_dir.join(HELPER_LOCK_FILE)).unwrap_or(true);
        let young = unix_now().saturating_sub(journal.updated_unix) < START_GRACE_SECONDS;
        if alive || young {
            return StartGate {
                refused: true,
                needs_recovery: false,
                guard: None,
            };
        }
        return StartGate {
            refused: false,
            needs_recovery: true,
            guard: Some(guard),
        };
    }
    StartGate {
        refused: false,
        needs_recovery: false,
        guard: Some(guard),
    }
}

// ----------------------------------------------------- ExitRequest + Adapter

#[derive(Clone)]
pub struct ExitRequest {
    wanted: Arc<AtomicBool>,
    update_dir: PathBuf,
    tx_id: TxId,
}

impl ExitRequest {
    pub fn still_wanted(&self) -> bool {
        if !self.wanted.load(Ordering::Acquire) {
            return false;
        }
        read_journal(&self.update_dir)
            .is_some_and(|j| j.tx_id == self.tx_id && j.phase == JournalPhase::WaitingForExit)
    }
}

pub type ExitApp = Box<dyn Fn(ExitRequest) + Send + Sync>;

fn mutex_present(name: &str) -> bool {
    let w: Vec<u16> = std::ffi::OsStr::new(name)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let h: HANDLE = unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, w.as_ptr()) };
    if h.is_null() {
        false
    } else {
        unsafe { CloseHandle(h) };
        true
    }
}

/// Diagnostic only: one bounded line, overwritten each time. The text comes from
/// the updater's own checks and from the OS; no settings, tokens or command lines.
fn record_update_error(update_dir: &Path, journal: Option<&Journal>, stage: &str, error: &str) {
    let transaction = journal.map_or_else(String::new, |j| {
        format!(
            " tx={} channel={:?} {}->{}",
            j.tx_id.as_str(),
            j.channel,
            j.from_version,
            j.to_version
        )
    });
    let error: String = error
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_ERROR_CHARS)
        .collect();
    let line = format!("unix={}{transaction} stage={stage}: {error}\n", unix_now());
    let _ = write_atomic_nofollow(&update_dir.join(LAST_ERROR_FILE), line.as_bytes());
}

fn read_journal(update_dir: &Path) -> Option<Journal> {
    Journal::read(&update_dir.join(JOURNAL_FILE)).ok().flatten()
}

fn helper_exe_path(update_dir: &Path, tx_id: &TxId) -> PathBuf {
    update_dir.join(format!("helper-{}.exe", tx_id.as_str()))
}

fn setup_log_path(update_dir: &Path, tx_id: &TxId) -> PathBuf {
    update_dir.join(format!("setup-{}.log", tx_id.as_str()))
}

pub fn with_windows_staging(engine: CoreEngine, channel: Channel) -> CoreEngine {
    match crate::settings::settings_directory() {
        Some(root) => engine.with_staging(Arc::new(tx::JournalStaging {
            update_dir: root.join(UPDATE_DIR),
            journal_name: JOURNAL_FILE,
            channel,
            cleanup: cleanup_tx_files,
        })),
        None => engine,
    }
}

pub fn windows_installer_adapter(exit_app: ExitApp) -> Arc<dyn InstallerAdapter> {
    windows_adapter(Channel::WindowsInstaller, exit_app, false)
}

pub fn windows_portable_adapter(
    exit_app: ExitApp,
    carry_bridge: bool,
) -> Arc<dyn InstallerAdapter> {
    windows_adapter(Channel::WindowsPortable, exit_app, carry_bridge)
}

fn windows_adapter(
    channel: Channel,
    exit_app: ExitApp,
    carry_bridge: bool,
) -> Arc<dyn InstallerAdapter> {
    let Some(root) = crate::settings::settings_directory() else {
        return Arc::new(crate::update_service::UnavailableInstaller);
    };
    Arc::new(WindowsAdapter {
        update_dir: root.join(UPDATE_DIR),
        channel,
        carry_bridge,
        exit_app,
    })
}

struct WindowsAdapter {
    update_dir: PathBuf,
    channel: Channel,
    carry_bridge: bool,
    exit_app: ExitApp,
}

impl InstallerAdapter for WindowsAdapter {
    fn is_ready(&self) -> bool {
        true
    }

    fn install(
        &self,
        _offer: &OfferInfo,
        events: &mut dyn FnMut(InstallEvent),
    ) -> Result<(), InstallError> {
        events(InstallEvent::Preparing);
        let refused = |journal: Option<&Journal>, reason: &str| {
            record_update_error(&self.update_dir, journal, "prepare", reason);
            InstallError::Reverted
        };
        let mut journal = {
            let _g = FileLock::acquire(&self.update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT)
                .map_err(|e| refused(None, &format!("update lock: {e}")))?;
            read_journal(&self.update_dir).ok_or_else(|| refused(None, "no readable journal"))?
        };
        if journal.phase != JournalPhase::Verified || journal.channel != self.channel {
            let reason = format!("unexpected journal phase {:?}", journal.phase);
            return Err(refused(Some(&journal), &reason));
        }
        let tx_id = journal.tx_id.clone();
        // Every failure before the helper takes over closes the transaction, or
        // it would block all later updates.
        let abandon = || {
            tx::abandon(&self.update_dir, JOURNAL_FILE, &tx_id, cleanup_tx_files);
            InstallError::Reverted
        };
        let mut helper = self
            .prepare_and_spawn(&mut journal, events)
            .map_err(|reason| {
                record_update_error(&self.update_dir, Some(&journal), "prepare", &reason);
                let app_dir = std::env::current_exe()
                    .ok()
                    .and_then(|exe| exe.parent().map(Path::to_path_buf));
                let error = prepare_failure(self.channel, app_dir.as_deref(), &tx_id);
                abandon();
                mark_shown(&self.update_dir, &tx_id);
                error
            })?;

        events(InstallEvent::Restarting);
        let wanted = Arc::new(AtomicBool::new(true));
        (self.exit_app)(ExitRequest {
            wanted: wanted.clone(),
            update_dir: self.update_dir.clone(),
            tx_id: tx_id.clone(),
        });
        let deadline = Instant::now() + EXIT_WAIT + Duration::from_secs(30);
        let result = loop {
            // Probe the lock only after the child is gone: probing earlier could
            // make a starting helper find it taken.
            let helper_gone = matches!(helper.try_wait(), Ok(Some(_)))
                && matches!(
                    lock_is_held(&self.update_dir.join(HELPER_LOCK_FILE)),
                    Ok(false)
                );
            let phase = read_journal(&self.update_dir)
                .filter(|j| j.tx_id == tx_id)
                .map(|j| j.phase);
            if let Some(result) = handoff_verdict(phase, helper_gone) {
                break result;
            }
            if Instant::now() >= deadline {
                break Err(InstallError::Unconfirmed);
            }
            std::thread::sleep(Duration::from_millis(250));
        };
        wanted.store(false, Ordering::Release);
        if result == Err(InstallError::Reverted) {
            abandon();
        }
        if result.is_err() {
            mark_shown(&self.update_dir, &tx_id);
        }
        result
    }
}

impl WindowsAdapter {
    fn prepare_and_spawn(
        &self,
        journal: &mut Journal,
        events: &mut dyn FnMut(InstallEvent),
    ) -> Result<Child, String> {
        let staged = expected_staged_name(self.channel, &journal.to_version, &journal.tx_id)
            .map_err(|e| e.to_string())?;
        let mut held =
            HeldInstaller::open(&self.update_dir.join(STAGING_DIR).join(staged.as_str()))
                .map_err(|e| format!("open staged package: {e}"))?;
        let current_exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
        reauthorize_through_handle(&self.update_dir, journal, &current_exe, &mut held).map_err(
            |e| {
                // The channel check also fails when the portable folder does.
                let detail = current_exe
                    .parent()
                    .filter(|_| self.channel == Channel::WindowsPortable)
                    .map(|dir| windows_portable::refusal_detail(dir, Some(&journal.from_version)))
                    .filter(|detail| !detail.is_empty())
                    .map_or_else(String::new, |detail| format!(" (folder check: {detail})"));
                format!("authorization: {e}{detail}")
            },
        )?;
        let from = parse_release_version(&journal.from_version).map_err(|_| "bad from version")?;
        let to = parse_release_version(&journal.to_version).map_err(|_| "bad to version")?;
        if to <= from {
            return Err("not an upgrade".to_string());
        }
        match self.channel {
            Channel::WindowsInstaller => {
                let (layout, _) = windows_installer::installed_layout(&self.update_dir)
                    .map_err(|e| format!("installed application: {e}"))?;
                windows_installer::create_backup(&layout, &journal.from_version, &journal.tx_id)
                    .map_err(|e| format!("installer backup: {e}"))?;
            }
            Channel::WindowsPortable => {
                let pdir = current_exe.parent().ok_or("missing exe dir")?;
                match windows_portable::leftovers(pdir, Some(&journal.tx_id)) {
                    windows_portable::Leftovers::Clean => {}
                    windows_portable::Leftovers::Foreign => {
                        return Err("foreign leftovers in _aum-update".to_string());
                    }
                    windows_portable::Leftovers::Unreadable => {
                        return Err("_aum-update is a link or cannot be listed".to_string());
                    }
                }
                windows_portable::write_target(&self.update_dir, journal, pdir, self.carry_bridge)
                    .map_err(|e| format!("target sidecar: {e}"))?;
                let zip_bytes = read_bounded_nofollow(&held.path, MAX_PACKAGE_BYTES)
                    .map_err(|e| format!("read staged package: {e}"))?;
                windows_portable::prepare_swap(pdir, &self.update_dir, journal, &zip_bytes)?;
            }
            _ => return Err("unsupported channel".to_string()),
        }
        {
            let _g = FileLock::acquire(&self.update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT)
                .map_err(|e| format!("update lock: {e}"))?;
            journal
                .record_backup(true)
                .map_err(|e| format!("journal: {e}"))?;
            for phase in [JournalPhase::Prepared, JournalPhase::WaitingForExit] {
                journal
                    .advance(phase, unix_now())
                    .map_err(|e| format!("journal: {e}"))?;
            }
            journal
                .write_atomic(&self.update_dir.join(JOURNAL_FILE))
                .map_err(|e| format!("write journal: {e}"))?;
        }
        events(InstallEvent::Installing);
        spawn_helper(&self.update_dir, &journal.tx_id, &current_exe)
            .map_err(|e| format!("start helper: {e}"))
    }
}

/// What a failed preparation means. DP-6: entries in `_aum-update` that no journal
/// accounts for are left untouched and reported; nothing was installed or restored
/// by this attempt. A folder that cannot be listed is `Unconfirmed`.
fn prepare_failure(channel: Channel, app_dir: Option<&Path>, tx_id: &TxId) -> InstallError {
    let Some(dir) = app_dir.filter(|_| channel == Channel::WindowsPortable) else {
        return InstallError::Reverted;
    };
    match windows_portable::leftovers(dir, Some(tx_id)) {
        windows_portable::Leftovers::Clean => InstallError::Reverted,
        windows_portable::Leftovers::Foreign => InstallError::ForeignLeftovers,
        windows_portable::Leftovers::Unreadable => InstallError::Unconfirmed,
    }
}

/// What the application may conclude while it waits for the helper to take over.
fn handoff_verdict(
    phase: Option<JournalPhase>,
    helper_gone: bool,
) -> Option<Result<(), InstallError>> {
    use JournalPhase::{Failed, Healthy, Installed, Installing, RolledBack, RollingBack};
    match phase {
        Some(Installing | Installed | Healthy) => Some(Ok(())),
        Some(Failed | RolledBack) => Some(Err(InstallError::Reverted)),
        Some(RollingBack) => Some(Err(InstallError::Unconfirmed)),
        // Nothing was replaced and nobody will replace it.
        Some(_) if helper_gone => Some(Err(InstallError::Reverted)),
        None if helper_gone => Some(Err(InstallError::Unconfirmed)),
        _ => None,
    }
}

fn spawn_helper(update_dir: &Path, tx_id: &TxId, current_exe: &Path) -> Result<Child, String> {
    let helper_path = helper_exe_path(update_dir, tx_id);
    let wanted = hash_file(current_exe).map_err(|e| e.to_string())?;
    // An existing copy is never trusted by name.
    if hash_file(&helper_path).ok().as_ref() != Some(&wanted) {
        let bytes =
            read_bounded_nofollow(current_exe, 128 * 1024 * 1024).map_err(|e| e.to_string())?;
        write_atomic_nofollow(&helper_path, &bytes).map_err(|e| e.to_string())?;
    }
    // Held from this check until the process exists, so it cannot be swapped.
    let mut held = open_held_readonly(&helper_path).map_err(|e| e.to_string())?;
    if hash_reader(&mut held).map_err(|e| e.to_string())? != wanted {
        return Err("helper copy hash mismatch".to_string());
    }
    let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    let mut command = Command::new(&helper_path);
    command.args(["--apply-update", "--tx", tx_id.as_str()]);
    // A job may forbid breaking away; the helper then stays in it.
    if let Ok(child) = command
        .creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB)
        .spawn()
    {
        return Ok(child);
    }
    command
        .creation_flags(flags)
        .spawn()
        .map_err(|e| e.to_string())
}

// ------------------------------------------------ Recovery & Health

/// An `Installed` transaction needs a helper only when this is not the new
/// version and no other helper is still finishing it.
fn wants_helper(
    journal: &Journal,
    running_version: &str,
    needs_recovery: bool,
    helper_alive: bool,
) -> bool {
    if journal.phase == JournalPhase::Installed {
        journal.to_version != running_version && !helper_alive
    } else {
        needs_recovery
    }
}

pub fn recover_at_start(qa_isolated: bool, needs_recovery: bool) -> bool {
    if qa_isolated || !crate::packaged::is_confirmed_unpackaged() {
        return false;
    }
    let Some(root) = crate::settings::settings_directory() else {
        return false;
    };
    let update_dir = root.join(UPDATE_DIR);
    let Some(mut journal) = read_journal(&update_dir) else {
        return false;
    };
    if journal.phase.is_terminal() {
        cleanup_tx_files(&update_dir, &journal);
        return false;
    }
    if matches!(
        journal.phase,
        JournalPhase::Downloading | JournalPhase::Verified | JournalPhase::Prepared
    ) {
        if let Ok(_g) = FileLock::acquire(&update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT) {
            let kind = if journal.phase == JournalPhase::Downloading {
                FailureKind::Download
            } else {
                FailureKind::Prepare
            };
            if journal.fail(kind, unix_now()).is_ok()
                && journal.write_atomic(&update_dir.join(JOURNAL_FILE)).is_ok()
            {
                cleanup_tx_files(&update_dir, &journal);
            }
        }
        return false;
    }
    let helper_alive = lock_is_held(&update_dir.join(HELPER_LOCK_FILE)).unwrap_or(true);
    if wants_helper(
        &journal,
        env!("CARGO_PKG_VERSION"),
        needs_recovery,
        helper_alive,
    ) {
        return hand_over_to_helper(
            &update_dir,
            &journal,
            || match journal.channel {
                Channel::WindowsPortable => {
                    windows_portable::recovery_target(&update_dir, &journal).map(drop)
                }
                Channel::WindowsInstaller => windows_installer::recovery_layout(
                    &update_dir,
                    &journal.from_version,
                    &journal.tx_id,
                )
                .map(drop),
                _ => Ok(()),
            },
            || {
                let exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
                spawn_helper(&update_dir, &journal.tx_id, &exe)
                    .map(drop)
                    .map_err(|e| format!("start helper: {e}"))
            },
        );
    }
    false
}

/// Starts the recovery helper, after which the application must exit (`true`).
/// A transaction no helper could act on is declared broken instead: the
/// application starts and reports it, rather than exiting on every start.
/// [`Blocked::Unavailable`] concludes nothing: the application keeps running and
/// the next start tries again.
fn hand_over_to_helper(
    update_dir: &Path,
    journal: &Journal,
    can_recover: impl FnOnce() -> Result<(), Blocked>,
    spawn: impl FnOnce() -> Result<(), String>,
) -> bool {
    if recovery_marked_broken(update_dir, &journal.tx_id) {
        return false;
    }
    let record = |reason: &str| {
        record_update_error(update_dir, Some(journal), "recovery", reason);
    };
    match can_recover() {
        Ok(()) => spawn().map_err(|reason| record(&reason)).is_ok(),
        Err(blocked) => {
            record(blocked.reason());
            if matches!(blocked, Blocked::Broken(_)) {
                mark_recovery_broken(update_dir, &journal.tx_id);
            }
            false
        }
    }
}

pub fn report_health_if_pending(qa_isolated: bool) {
    if qa_isolated || !crate::packaged::is_confirmed_unpackaged() {
        return;
    }
    let Some(root) = crate::settings::settings_directory() else {
        return;
    };
    let update_dir = root.join(UPDATE_DIR);
    if !update_dir.join(JOURNAL_FILE).exists() {
        return;
    }
    std::thread::spawn(move || {
        for attempt in 0..5 {
            match tx::report_health_in(
                &update_dir,
                JOURNAL_FILE,
                env!("CARGO_PKG_VERSION"),
                false,
                None,
                |_, p| p.is_none(),
                |j| cleanup_tx_files(&update_dir, j),
            ) {
                Ok(HealthReportResult::Recorded | HealthReportResult::Finalized) => return,
                Ok(HealthReportResult::Deferred) | Err(TxError::LockBusy | TxError::LockIo(_)) => {}
                Err(_) => return,
            }
            if attempt < 4 {
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    });
}

pub fn take_unreported_outcome() -> Option<Failure> {
    let root = crate::settings::settings_directory()?;
    take_unreported_in(&root.join(UPDATE_DIR))
}

/// How a transaction ended, when the journal already tells that it ended badly.
fn bad_outcome(update_dir: &Path, journal: &Journal) -> Option<Failure> {
    if recovery_marked_broken(update_dir, &journal.tx_id) {
        Some(Failure::Unconfirmed)
    } else if matches!(
        journal.phase,
        JournalPhase::RolledBack | JournalPhase::Failed
    ) {
        Some(Failure::Reverted)
    } else {
        None
    }
}

fn mark_reported(update_dir: &Path, tx_id: &TxId) {
    let _ = write_atomic_nofollow(&update_dir.join(REPORTED_FILE), tx_id.as_str().as_bytes());
}

/// The running application is showing the failure of `tx_id`: the next start
/// does not repeat it. A transaction without a final verdict yet stays
/// unmarked, so that its outcome is still told.
fn mark_shown(update_dir: &Path, tx_id: &TxId) {
    if read_journal(update_dir)
        .is_some_and(|j| j.tx_id == *tx_id && bad_outcome(update_dir, &j).is_some())
    {
        mark_reported(update_dir, tx_id);
    }
}

fn take_unreported_in(update_dir: &Path) -> Option<Failure> {
    if !update_dir.join(JOURNAL_FILE).exists() {
        return None;
    }
    let Some(journal) = read_journal(update_dir) else {
        return Some(Failure::CorruptJournal);
    };
    let reported = read_bounded_nofollow(&update_dir.join(REPORTED_FILE), 128)
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .unwrap_or_default();
    if reported.trim() == journal.tx_id.as_str() {
        return None;
    }
    let failure = bad_outcome(update_dir, &journal);
    if failure.is_some() {
        mark_reported(update_dir, &journal.tx_id);
    }
    failure
}

// ------------------------------------------------ Helper Process

/// Pauses before the second and third restore run, so that a scanner can let go
/// of a file. A copy of AUM started meanwhile is refused by [`start_gate`].
const RESTORE_BACKOFF: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(4)];

struct WinPlatformHelper {
    update_dir: PathBuf,
    channel: Channel,
    inno: Option<Layout>,
    portable_dir: Option<PathBuf>,
    carry_bridge: bool,
    installed_exe: PathBuf,
    held: Option<HeldInstaller>,
    /// Why `held` is missing.
    held_error: String,
    child: Option<Child>,
}

impl PlatformHelper for WinPlatformHelper {
    fn reauthorize(&mut self) -> Result<(), String> {
        let journal = read_journal(&self.update_dir).ok_or("missing journal")?;
        let held = self
            .held
            .as_mut()
            .ok_or_else(|| format!("open staged package: {}", self.held_error))?;
        reauthorize_through_handle(&self.update_dir, &journal, &self.installed_exe, held)
    }

    fn preflight(&mut self, journal: &Journal) -> Result<(), String> {
        let from = parse_release_version(&journal.from_version).map_err(|_| "bad from")?;
        let to = parse_release_version(&journal.to_version).map_err(|_| "bad to")?;
        if to <= from {
            return Err("not an upgrade".to_string());
        }
        if self.installed_version().as_deref() != Some(journal.from_version.as_str()) {
            return Err("installed version mismatch".to_string());
        }
        if self.channel == Channel::WindowsPortable {
            let pdir = self.portable_dir.as_deref().ok_or("missing portable dir")?;
            let target = windows_portable::read_target(&self.update_dir, journal)?;
            if windows_portable::capture_identity(pdir)? != target.identity {
                return Err("portable application changed since it was prepared".to_string());
            }
        }
        Ok(())
    }

    fn apply(&mut self, journal: &Journal) -> Result<(), String> {
        match self.channel {
            Channel::WindowsInstaller => {
                let held = self.held.as_ref().ok_or("missing installer")?;
                let log = setup_log_path(&self.update_dir, &journal.tx_id);
                let code = windows_installer::run_inno_setup(
                    &held.path,
                    &log,
                    windows_installer::SETUP_TIMEOUT,
                )?;
                if code != 0 {
                    return Err(format!("setup exited {code}"));
                }
                Ok(())
            }
            Channel::WindowsPortable => {
                let pdir = self.portable_dir.as_deref().ok_or("missing portable dir")?;
                let held = self.held.as_mut().ok_or("missing package")?;
                let mut zip = Vec::new();
                held.reader()
                    .map_err(|e| e.to_string())?
                    .take(MAX_PACKAGE_BYTES as u64 + 1)
                    .read_to_end(&mut zip)
                    .map_err(|e| e.to_string())?;
                let package =
                    read_package(&zip, &journal.to_version).map_err(|e| format!("{e:?}"))?;
                windows_portable::apply_swap(pdir, journal, &package)
            }
            _ => Err("unsupported channel".to_string()),
        }
    }

    fn installed_version(&mut self) -> Option<String> {
        match self.channel {
            Channel::WindowsInstaller => self
                .inno
                .as_ref()
                .and_then(windows_installer::installed_version),
            Channel::WindowsPortable => {
                let pdir = self.portable_dir.as_deref()?;
                windows_portable::read_marker(pdir).map(|m| m.version)
            }
            _ => None,
        }
    }

    fn restore(&mut self, journal: &Journal) -> Result<(), String> {
        match self.channel {
            Channel::WindowsInstaller => {
                let layout = self.inno.as_ref().ok_or("missing layout")?;
                windows_installer::restore_backup(layout, &journal.from_version, &journal.tx_id)
            }
            Channel::WindowsPortable => {
                let pdir = self.portable_dir.as_deref().ok_or("missing portable dir")?;
                windows_portable::restore_swap(pdir, journal)
            }
            _ => Err("unsupported channel".to_string()),
        }
    }

    fn matches_backup(&mut self, journal: &Journal) -> bool {
        match self.channel {
            Channel::WindowsInstaller => self.inno.as_ref().is_some_and(|l| {
                windows_installer::matches_backup(l, &journal.from_version, &journal.tx_id)
            }),
            Channel::WindowsPortable => self
                .portable_dir
                .as_deref()
                .is_some_and(|p| windows_portable::matches_old_backup(p, journal)),
            _ => false,
        }
    }

    fn backup_loadable(&mut self, journal: &Journal) -> bool {
        match self.channel {
            Channel::WindowsInstaller => self.inno.as_ref().is_some_and(|l| {
                windows_installer::load_backup(l, &journal.from_version, &journal.tx_id).is_ok()
            }),
            Channel::WindowsPortable => self
                .portable_dir
                .as_deref()
                .is_some_and(|p| windows_portable::backup_loadable(p, journal)),
            _ => false,
        }
    }

    fn relaunch(&mut self, _journal: &Journal) -> Result<(), String> {
        let mut cmd = Command::new(&self.installed_exe);
        if self.carry_bridge {
            cmd.arg("--enable-claude-bridge");
        }
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        let child = cmd.spawn().map_err(|e| e.to_string())?;
        self.child = Some(child);
        Ok(())
    }

    fn launched_alive(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    fn stop_launched(&mut self) -> bool {
        if let Some(c) = self.child.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
        true
    }

    fn app_running(&mut self) -> bool {
        mutex_present(APP_MUTEX_NAME)
    }

    fn restore_retry_pause(&mut self, completed_runs: u32) {
        let index = completed_runs.saturating_sub(1) as usize;
        if let Some(pause) = RESTORE_BACKOFF.get(index) {
            std::thread::sleep(*pause);
        }
    }

    fn cleanup(&mut self, journal: &Journal) {
        cleanup_tx_files(&self.update_dir, journal);
    }
}

pub fn run_apply_update(args: &[String]) -> i32 {
    let tx_id = args
        .windows(2)
        .find(|w| w[0] == "--tx")
        .and_then(|w| TxId::new(&w[1]).ok());
    let Some(tx_id) = tx_id else {
        return 2;
    };
    let Some(root) = crate::settings::settings_directory() else {
        return 3;
    };
    let update_dir = root.join(UPDATE_DIR);
    let Ok(_helper_lock) = FileLock::acquire(&update_dir.join(HELPER_LOCK_FILE), Duration::ZERO)
    else {
        return 0;
    };
    let Some(journal) = read_journal(&update_dir) else {
        record_update_error(&update_dir, None, "helper", "no readable journal");
        return 3;
    };
    if journal.tx_id != tx_id {
        return 3;
    }
    let staged = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
        .map_err(|e| e.to_string())
        .and_then(|name| {
            HeldInstaller::open(&update_dir.join(STAGING_DIR).join(name.as_str()))
                .map_err(|e| e.to_string())
        });
    let (held, held_error) = match staged {
        Ok(held) => (Some(held), String::new()),
        Err(error) => (None, error),
    };
    let blocked = |blocked: Blocked| {
        record_update_error(&update_dir, Some(&journal), "helper", blocked.reason());
        if matches!(blocked, Blocked::Broken(_)) {
            mark_recovery_broken(&update_dir, &journal.tx_id);
            12
        } else {
            3
        }
    };

    let (inno, portable_dir, carry_bridge, installed_exe) = match journal.channel {
        Channel::WindowsInstaller => match windows_installer::recovery_layout(
            &update_dir,
            &journal.from_version,
            &journal.tx_id,
        ) {
            Ok((layout, exe)) => (Some(layout), None, false, exe),
            Err(reason) => return blocked(reason),
        },
        Channel::WindowsPortable => {
            match windows_portable::recovery_target(&update_dir, &journal) {
                Ok((tf, exe)) => {
                    let dir = PathBuf::from(&tf.dir);
                    (None, Some(dir), tf.enable_claude_bridge, exe)
                }
                Err(reason) => return blocked(reason),
            }
        }
        _ => return 3,
    };
    let mut helper = WinPlatformHelper {
        update_dir: update_dir.clone(),
        channel: journal.channel,
        inno,
        portable_dir,
        carry_bridge,
        installed_exe,
        held,
        held_error,
        child: None,
    };
    match tx::run_helper_tx(&update_dir, JOURNAL_FILE, &tx_id, &mut helper, EXIT_WAIT) {
        Ok(Outcome::Healthy | Outcome::Nothing) => 0,
        Ok(Outcome::RolledBack) => 10,
        Ok(Outcome::Failed) => {
            // The one refusal without an error: the application never closed.
            if journal.phase == JournalPhase::WaitingForExit {
                let reason = "the application did not exit in time";
                record_update_error(&update_dir, Some(&journal), "helper", reason);
            }
            11
        }
        Ok(Outcome::Broken) => 12,
        Err(error) => {
            record_update_error(&update_dir, Some(&journal), "helper", &format!("{error:?}"));
            12
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update_helper::win_fs::test_support::{make_junction, set_readonly};

    fn system_exe(name: &str) -> PathBuf {
        PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32")
            .join(name)
    }

    fn spawn_in(dir: &Path, byte: u8) -> (PathBuf, PathBuf, TxId) {
        let tx = TxId::from_bytes([byte; 16]).unwrap();
        let source = dir.join("current.exe");
        std::fs::copy(system_exe("hostname.exe"), &source).unwrap();
        (helper_exe_path(dir, &tx), source, tx)
    }

    #[test]
    fn foreign_leftovers_are_reported_as_such_and_left_alone() {
        let app = tempfile::tempdir().unwrap();
        let tx = TxId::new("0123456789abcdef0123456789abcdef").unwrap();
        let of = |channel| prepare_failure(channel, Some(app.path()), &tx);
        let root = app.path().join(windows_portable::UPDATE_SUBDIR);
        assert_eq!(of(Channel::WindowsPortable), InstallError::Reverted);

        // The folder of this transaction alone is not foreign.
        std::fs::create_dir_all(root.join(tx.as_str())).unwrap();
        assert_eq!(of(Channel::WindowsPortable), InstallError::Reverted);

        std::fs::write(root.join("stray.bin"), b"stray").unwrap();
        assert_eq!(of(Channel::WindowsPortable), InstallError::ForeignLeftovers);
        assert_eq!(of(Channel::WindowsInstaller), InstallError::Reverted);
        assert_eq!(std::fs::read(root.join("stray.bin")).unwrap(), b"stray");
    }

    #[test]
    fn an_update_folder_that_cannot_be_listed_is_unconfirmed_not_clean() {
        let app = tempfile::tempdir().unwrap();
        let tx = TxId::new("0123456789abcdef0123456789abcdef").unwrap();
        let root = app.path().join(windows_portable::UPDATE_SUBDIR);
        let check = |what: &str| {
            assert!(
                windows_portable::has_foreign_leftovers(app.path(), Some(&tx)),
                "{what}"
            );
            let error = prepare_failure(Channel::WindowsPortable, Some(app.path()), &tx);
            assert_eq!(error, InstallError::Unconfirmed, "{what}");
        };

        std::fs::write(&root, b"not a folder").unwrap();
        check("a file in its place");
        assert_eq!(std::fs::read(&root).unwrap(), b"not a folder");
        std::fs::remove_file(&root).unwrap();

        let target = app.path().join("gone");
        std::fs::create_dir(&target).unwrap();
        make_junction(&root, &target);
        std::fs::remove_dir(&target).unwrap();
        check("a junction that leads nowhere");
        std::fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn proof_h3_a_planted_helper_copy_is_replaced_before_it_runs() {
        let d = tempfile::tempdir().unwrap();
        let (helper, source, tx) = spawn_in(d.path(), 0x78);
        std::fs::copy(system_exe("whoami.exe"), &helper).unwrap();
        spawn_helper(d.path(), &tx, &source)
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(
            std::fs::read(&helper).unwrap(),
            std::fs::read(&source).unwrap()
        );
    }

    #[test]
    fn proof_h2_the_helper_starts_inside_a_job_that_forbids_breaking_away() {
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // Leaked on purpose: a job without limits only removes the breakaway right.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        assert_ne!(
            unsafe { AssignProcessToJobObject(job, GetCurrentProcess()) },
            0
        );
        let denied = Command::new(system_exe("hostname.exe"))
            .creation_flags(CREATE_BREAKAWAY_FROM_JOB)
            .spawn();
        assert!(denied.is_err());
        let d = tempfile::tempdir().unwrap();
        let (_, source, tx) = spawn_in(d.path(), 0x79);
        spawn_helper(d.path(), &tx, &source)
            .unwrap()
            .wait()
            .unwrap();
    }

    #[test]
    fn proof_h4_a_failed_or_dead_helper_is_not_reported_as_a_success() {
        use JournalPhase as P;
        for gone in [false, true] {
            for phase in [P::Failed, P::RolledBack] {
                let verdict = handoff_verdict(Some(phase), gone);
                assert_eq!(verdict, Some(Err(InstallError::Reverted)));
            }
            assert_eq!(handoff_verdict(Some(P::Installing), gone), Some(Ok(())));
        }
        assert_eq!(
            handoff_verdict(Some(P::RollingBack), false),
            Some(Err(InstallError::Unconfirmed))
        );
        assert_eq!(handoff_verdict(Some(P::WaitingForExit), false), None);
        assert_eq!(
            handoff_verdict(Some(P::WaitingForExit), true),
            Some(Err(InstallError::Reverted))
        );
    }

    #[test]
    fn a_missing_installed_version_fails_preflight() {
        let d = tempfile::tempdir().unwrap();
        let tx = TxId::from_bytes([2; 16]).unwrap();
        let channel = Channel::WindowsInstaller;
        let journal = Journal::new(channel, "0.5.0", "0.6.0", tx, 1).unwrap();
        let mut helper = WinPlatformHelper {
            update_dir: d.path().to_path_buf(),
            channel,
            inno: None,
            portable_dir: None,
            carry_bridge: false,
            installed_exe: PathBuf::new(),
            held: None,
            held_error: String::new(),
            child: None,
        };
        assert!(helper.preflight(&journal).is_err());
    }

    #[test]
    fn a_live_helper_is_not_duplicated_for_an_installed_update() {
        let tx = TxId::from_bytes([3; 16]).unwrap();
        let channel = Channel::WindowsInstaller;
        let mut journal = Journal::new(channel, "0.5.0", "0.6.0", tx, 1).unwrap();
        journal.phase = JournalPhase::Installed;
        assert!(!wants_helper(&journal, "0.5.0", false, true));
        assert!(wants_helper(&journal, "0.5.0", false, false));
        assert!(!wants_helper(&journal, "0.6.0", true, false));
        journal.phase = JournalPhase::RollingBack;
        assert!(wants_helper(&journal, "0.5.0", true, false));
        assert!(!wants_helper(&journal, "0.5.0", false, false));
    }

    #[test]
    fn a_shown_failure_is_not_repeated_and_an_unshown_one_is_not_lost() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path();
        let channel = Channel::WindowsInstaller;
        let write = |byte: u8, phase: JournalPhase| {
            let tx = TxId::from_bytes([byte; 16]).unwrap();
            let mut journal = Journal::new(channel, "0.5.0", "0.6.0", tx.clone(), 1).unwrap();
            journal.record_staged().unwrap();
            journal.advance(JournalPhase::Verified, 2).unwrap();
            if phase != JournalPhase::Verified {
                journal.record_backup(true).unwrap();
                journal.advance(JournalPhase::Prepared, 3).unwrap();
                journal.advance(JournalPhase::WaitingForExit, 4).unwrap();
                journal.advance(JournalPhase::Installing, 5).unwrap();
                journal.fail(FailureKind::Install, 6).unwrap();
                assert_eq!(journal.phase, JournalPhase::RollingBack);
                if phase == JournalPhase::RolledBack {
                    journal.advance(phase, 7).unwrap();
                }
            }
            journal.write_atomic(&dir.join(JOURNAL_FILE)).unwrap();
            tx
        };

        // Shown in the running session: the install fails before the hand-over
        // (there is no staged package) and the next start stays quiet.
        write(4, JournalPhase::Verified);
        let adapter = WindowsAdapter {
            update_dir: dir.to_path_buf(),
            channel,
            carry_bridge: false,
            exit_app: Box::new(|_| {}),
        };
        let offer = OfferInfo {
            version: "0.6.0".to_string(),
            current_revoked: false,
        };
        assert_eq!(
            adapter.install(&offer, &mut |_| {}),
            Err(InstallError::Reverted)
        );
        assert_eq!(take_unreported_in(dir), None);

        // Never shown: told at the next start, once.
        write(5, JournalPhase::RolledBack);
        assert_eq!(take_unreported_in(dir), Some(Failure::Reverted));
        assert_eq!(take_unreported_in(dir), None);

        // No final verdict while the application was told: still told later.
        let tx = write(6, JournalPhase::RollingBack);
        mark_shown(dir, &tx);
        write(6, JournalPhase::RolledBack);
        assert_eq!(take_unreported_in(dir), Some(Failure::Reverted));

        // A shown broken recovery is not repeated either.
        let tx = write(7, JournalPhase::RollingBack);
        assert!(mark_recovery_broken(dir, &tx));
        mark_shown(dir, &tx);
        assert_eq!(take_unreported_in(dir), None);
    }

    fn unfinished(dir: &Path, byte: u8) -> Journal {
        let tx = TxId::from_bytes([byte; 16]).unwrap();
        let channel = Channel::WindowsInstaller;
        let mut journal = Journal::new(channel, "0.5.0", "0.6.0", tx, 1).unwrap();
        journal.record_staged().unwrap();
        journal.advance(JournalPhase::Verified, 2).unwrap();
        journal.record_backup(true).unwrap();
        journal.advance(JournalPhase::Prepared, 3).unwrap();
        journal.advance(JournalPhase::WaitingForExit, 4).unwrap();
        journal.advance(JournalPhase::Installing, 5).unwrap();
        journal.write_atomic(&dir.join(JOURNAL_FILE)).unwrap();
        journal
    }

    fn last_error(dir: &Path) -> String {
        std::fs::read_to_string(dir.join(LAST_ERROR_FILE)).unwrap()
    }

    #[test]
    fn an_impossible_recovery_is_reported_instead_of_looping() {
        let d = tempfile::tempdir().unwrap();
        let journal = unfinished(d.path(), 0x51);
        let spawned = std::cell::Cell::new(0);
        let spawn = || {
            spawned.set(spawned.get() + 1);
            Ok(())
        };
        let broken = || Err(Blocked::Broken("backup file hash mismatch".to_string()));
        // Every later start must keep the application running.
        for _ in 0..3 {
            assert!(!hand_over_to_helper(d.path(), &journal, broken, spawn));
        }
        assert_eq!(spawned.get(), 0);
        assert!(recovery_marked_broken(d.path(), &journal.tx_id));
        assert!(last_error(d.path()).contains("backup file hash mismatch"));
        assert_eq!(take_unreported_in(d.path()), Some(Failure::Unconfirmed));
    }

    #[test]
    fn an_unreadable_state_concludes_nothing_and_a_possible_recovery_is_handed_over() {
        let d = tempfile::tempdir().unwrap();
        let journal = unfinished(d.path(), 0x52);
        let unread = || {
            Err(Blocked::Unavailable(
                "registry query failed (5)".to_string(),
            ))
        };
        assert!(!hand_over_to_helper(d.path(), &journal, unread, || Ok(())));
        assert!(!recovery_marked_broken(d.path(), &journal.tx_id));
        assert!(last_error(d.path()).contains("registry query failed (5)"));
        // A helper that cannot be started keeps the application running too.
        let refused = || Err("start helper: access is denied".to_string());
        assert!(!hand_over_to_helper(d.path(), &journal, || Ok(()), refused));
        assert!(last_error(d.path()).contains("start helper: access is denied"));
        assert!(!recovery_marked_broken(d.path(), &journal.tx_id));
        assert!(hand_over_to_helper(
            d.path(),
            &journal,
            || Ok(()),
            || Ok(())
        ));
    }

    /// The real Windows helper, except for the two things a test cannot own: the
    /// application's single-instance mutex and starting it again.
    struct Unlaunched(WinPlatformHelper);

    impl PlatformHelper for Unlaunched {
        fn reauthorize(&mut self) -> Result<(), String> {
            self.0.reauthorize()
        }
        fn preflight(&mut self, journal: &Journal) -> Result<(), String> {
            self.0.preflight(journal)
        }
        fn apply(&mut self, journal: &Journal) -> Result<(), String> {
            self.0.apply(journal)
        }
        fn installed_version(&mut self) -> Option<String> {
            self.0.installed_version()
        }
        fn restore(&mut self, journal: &Journal) -> Result<(), String> {
            self.0.restore(journal)
        }
        fn matches_backup(&mut self, journal: &Journal) -> bool {
            self.0.matches_backup(journal)
        }
        fn backup_loadable(&mut self, journal: &Journal) -> bool {
            self.0.backup_loadable(journal)
        }
        fn relaunch(&mut self, _journal: &Journal) -> Result<(), String> {
            Ok(())
        }
        fn launched_alive(&mut self) -> bool {
            true
        }
        fn stop_launched(&mut self) -> bool {
            true
        }
        fn app_running(&mut self) -> bool {
            false
        }
        fn cleanup(&mut self, _journal: &Journal) {}
        fn restore_retry_pause(&mut self, completed_runs: u32) {
            self.0.restore_retry_pause(completed_runs);
        }
    }

    #[test]
    fn an_interrupted_setup_without_the_executable_is_rolled_back_to_the_old_version() {
        use windows_installer::{APP_EXE, reg_restore_key, reg_set_value};
        let d = tempfile::tempdir().unwrap();
        let (app, update) = (d.path().join("app"), d.path().join("update"));
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&update).unwrap();
        std::fs::write(app.join(APP_EXE), b"old-exe").unwrap();
        std::fs::write(app.join("LICENSE"), b"licence").unwrap();
        let key = format!(r"Software\Valenticus\AUMTest-E2E-{}", std::process::id());
        let text = |value: &str| windows_installer::RegValue {
            kind: 1,
            data_hex: super::super::win_fs::hex_of(
                &value
                    .encode_utf16()
                    .chain(Some(0))
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<u8>>(),
            ),
        };
        struct TestKey(String);
        impl Drop for TestKey {
            fn drop(&mut self) {
                let _ = windows_installer::reg_restore_key(&self.0, None);
            }
        }
        let _guard = TestKey(key.clone());
        let _ = reg_restore_key(&key, None);
        reg_set_value(&key, "InstallLocation", &text(&app.display().to_string())).unwrap();
        reg_set_value(&key, "DisplayVersion", &text("0.5.0")).unwrap();
        let layout = Layout {
            app_dir: app.clone(),
            update_dir: update.clone(),
            shortcut: d.path().join("s.lnk"),
            registry_keys: vec![key.clone()],
            run_key: key.clone(),
            run_value: "Run".to_string(),
            uninstall_key: key.clone(),
        };
        let journal = unfinished(&update, 0x56);
        windows_installer::create_backup(&layout, "0.5.0", &journal.tx_id).unwrap();

        // Setup died: the executable is gone and the key is half written.
        std::fs::remove_file(app.join(APP_EXE)).unwrap();
        reg_restore_key(&key, None).unwrap();
        reg_set_value(&key, "Inno Setup: Setup Version", &text("6.7.3")).unwrap();

        let mut unknown = layout.clone();
        unknown.app_dir = PathBuf::new();
        let found =
            windows_installer::locate_for_recovery(unknown, "0.5.0", &journal.tx_id).unwrap();
        let mut helper = Unlaunched(WinPlatformHelper {
            update_dir: update.clone(),
            channel: Channel::WindowsInstaller,
            installed_exe: found.app_dir.join(APP_EXE),
            inno: Some(found),
            portable_dir: None,
            carry_bridge: false,
            held: None,
            held_error: String::new(),
            child: None,
        });
        let outcome = tx::run_helper_tx(
            &update,
            JOURNAL_FILE,
            &journal.tx_id,
            &mut helper,
            EXIT_WAIT,
        );
        let restored = std::fs::read(app.join(APP_EXE));
        let version = windows_installer::installed_version(&layout);

        assert!(matches!(outcome, Ok(Outcome::RolledBack)), "{outcome:?}");
        assert_eq!(restored.unwrap(), b"old-exe");
        assert_eq!(version.as_deref(), Some("0.5.0"));
    }

    #[test]
    fn a_briefly_locked_file_is_restored_on_the_third_paced_run() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_installer::APP_EXE;
        let d = tempfile::tempdir().unwrap();
        let (app, update) = (d.path().join("app"), d.path().join("update"));
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&update).unwrap();
        let exe = app.join(APP_EXE);
        std::fs::write(&exe, b"old-exe").unwrap();
        // No registry keys: the lock is the only thing in the way.
        let layout = Layout {
            app_dir: app.clone(),
            update_dir: update.clone(),
            shortcut: d.path().join("s.lnk"),
            registry_keys: Vec::new(),
            run_key: r"Software\Valenticus\AUMTest-Absent".to_string(),
            run_value: "Run".to_string(),
            uninstall_key: r"Software\Valenticus\AUMTest-Absent".to_string(),
        };
        let mut journal = unfinished(&update, 0x57);
        windows_installer::create_backup(&layout, "0.5.0", &journal.tx_id).unwrap();
        journal.fail(FailureKind::Install, 6).unwrap();
        journal.write_atomic(&update.join(JOURNAL_FILE)).unwrap();
        std::fs::write(&exe, b"new-exe").unwrap();

        // Readable but not replaceable, past the second run and short of the third.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&exe)
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(2500));
            drop(held);
        });
        let mut helper = Unlaunched(WinPlatformHelper {
            update_dir: update.clone(),
            channel: Channel::WindowsInstaller,
            installed_exe: exe.clone(),
            inno: Some(layout),
            portable_dir: None,
            carry_bridge: false,
            held: None,
            held_error: String::new(),
            child: None,
        });
        let started = std::time::Instant::now();
        let outcome = tx::run_helper_tx(
            &update,
            JOURNAL_FILE,
            &journal.tx_id,
            &mut helper,
            EXIT_WAIT,
        );
        let elapsed = started.elapsed();
        release.join().unwrap();

        assert!(matches!(outcome, Ok(Outcome::RolledBack)), "{outcome:?}");
        assert!(elapsed >= Duration::from_secs(5), "{elapsed:?}");
        let state = tx::read_recovery_state(&update, &journal.tx_id).unwrap();
        assert_eq!((state.restore_runs, state.broken), (3, false));
        assert_eq!(std::fs::read(&exe).unwrap(), b"old-exe");
    }

    /// A portable folder in the middle of an update, with its sidecar.
    fn portable_recovery(root: &Path) -> (PathBuf, PathBuf, Journal) {
        let (pdir, update) = (root.join("portable"), root.join("update"));
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::create_dir_all(&update).unwrap();
        std::fs::write(pdir.join(crate::portable_channel::APP_EXE), b"exe").unwrap();
        std::fs::write(pdir.join(crate::portable_channel::MARKER_FILE), b"{}").unwrap();
        let tx = TxId::from_bytes([0x55; 16]).unwrap();
        let channel = Channel::WindowsPortable;
        let journal = Journal::new(channel, "0.5.2", "0.6.0", tx, 1).unwrap();
        windows_portable::write_target(&update, &journal, &pdir, false).unwrap();
        (pdir, update, journal)
    }

    #[test]
    fn a_busy_portable_file_is_retried_and_a_lost_one_is_final() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = tempfile::tempdir().unwrap();
        let (pdir, update, journal) = portable_recovery(d.path());
        let check = || windows_portable::recovery_target(&update, &journal);
        assert!(check().is_ok());

        let sidecar = update.join(windows_portable::target_name(&journal.tx_id));
        let exe = pdir.join(crate::portable_channel::APP_EXE);
        for path in [&sidecar, &exe] {
            let held = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap();
            let blocked = check().unwrap_err();
            assert!(matches!(blocked, Blocked::Unavailable(_)), "{blocked:?}");
            drop(held);
        }
        assert!(check().is_ok());

        // No executable and no swap backup: nothing can bring it back.
        std::fs::remove_file(&exe).unwrap();
        assert!(matches!(check(), Err(Blocked::Broken(_))));
        // With the swap manifest the old files can still be restored.
        let tx_dir = pdir
            .join(windows_portable::UPDATE_SUBDIR)
            .join(journal.tx_id.as_str());
        std::fs::create_dir_all(&tx_dir).unwrap();
        let file = serde_json::json!({
            "name": "x", "old": null, "new": { "size": 0, "sha256": "" }
        });
        let manifest = serde_json::json!({
            "schema": 1, "tx": journal.tx_id.as_str(),
            "from_version": "0.5.2", "to_version": "0.6.0",
            "files": vec![file; windows_portable::SWAP_ORDER.len()],
        });
        std::fs::write(
            tx_dir.join(windows_portable::MANIFEST_FILE),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        assert!(check().is_ok());

        std::fs::remove_file(&sidecar).unwrap();
        assert!(matches!(check(), Err(Blocked::Broken(_))));
    }

    #[test]
    fn a_linked_update_folder_is_neither_listed_nor_removed() {
        let d = tempfile::tempdir().unwrap();
        let (pdir, update, journal) = portable_recovery(d.path());
        let foreign = d.path().join("foreign");
        std::fs::create_dir(&foreign).unwrap();
        let root = pdir.join(windows_portable::UPDATE_SUBDIR);
        make_junction(&root, &foreign);

        // Its empty target is not taken for a clean folder.
        assert_eq!(
            windows_portable::leftovers(&pdir, Some(&journal.tx_id)),
            windows_portable::Leftovers::Unreadable
        );
        windows_portable::cleanup_swap(&pdir, &update, &journal.tx_id);
        assert!(std::fs::symlink_metadata(&root).is_ok() && foreign.exists());
        std::fs::remove_dir(&root).unwrap();
    }

    #[test]
    fn a_refused_portable_folder_is_named_in_the_record() {
        let d = tempfile::tempdir().unwrap();
        let (pdir, _, _) = portable_recovery(d.path());
        let detail = windows_portable::refusal_detail(&pdir, None);
        assert!(
            detail.starts_with("missing/invalid marker [aum-portable.json:"),
            "{detail}"
        );
        // Nothing is read through a linked folder.
        let link = d.path().join("link");
        make_junction(&link, &pdir);
        assert_eq!(
            windows_portable::refusal_detail(&link, None),
            "reparse point"
        );
        std::fs::remove_dir(&link).unwrap();
    }

    #[test]
    fn a_failed_preparation_records_its_exact_cause_on_one_bounded_line() {
        let d = tempfile::tempdir().unwrap();
        let tx = TxId::from_bytes([0x53; 16]).unwrap();
        let channel = Channel::WindowsInstaller;
        let mut journal = Journal::new(channel, "0.5.0", "0.6.0", tx.clone(), 1).unwrap();
        journal.record_staged().unwrap();
        journal.advance(JournalPhase::Verified, 2).unwrap();
        journal.write_atomic(&d.path().join(JOURNAL_FILE)).unwrap();
        let adapter = WindowsAdapter {
            update_dir: d.path().to_path_buf(),
            channel,
            carry_bridge: false,
            exit_app: Box::new(|_| {}),
        };
        let offer = OfferInfo {
            version: "0.6.0".to_string(),
            current_revoked: false,
        };
        assert_eq!(
            adapter.install(&offer, &mut |_| {}),
            Err(InstallError::Reverted)
        );
        let line = last_error(d.path());
        assert!(
            line.contains("stage=prepare: open staged package:"),
            "{line}"
        );
        assert!(line.contains(tx.as_str()));

        record_update_error(d.path(), None, "prepare", &"x\r\n".repeat(1000));
        let line = last_error(d.path());
        assert_eq!(line.lines().count(), 1);
        assert!(line.len() < MAX_ERROR_CHARS + 100);
    }

    #[test]
    fn a_finished_transaction_retries_the_cleanup_of_leftovers_from_0_5_2() {
        let d = tempfile::tempdir().unwrap();
        let (pdir, update) = (d.path().join("portable"), d.path().join("update"));
        let tx = TxId::from_bytes([0x54; 16]).unwrap();
        let channel = Channel::WindowsPortable;
        let journal = Journal::new(channel, "0.5.2", "0.6.0", tx.clone(), 1).unwrap();
        let root = pdir.join(windows_portable::UPDATE_SUBDIR);
        let tx_dir = root.join(tx.as_str());
        std::fs::create_dir_all(tx_dir.join("new")).unwrap();
        std::fs::create_dir_all(&update).unwrap();
        std::fs::write(pdir.join(crate::portable_channel::APP_EXE), b"exe").unwrap();
        std::fs::write(pdir.join(crate::portable_channel::MARKER_FILE), b"{}").unwrap();
        // The sidecar as 0.5.2 writes it: the same schema 1 fields.
        let id = windows_portable::capture_identity(&pdir).unwrap();
        let sidecar = serde_json::json!({
            "schema": 1, "tx": tx.as_str(), "from_version": "0.5.2", "to_version": "0.6.0",
            "dir": pdir.to_str().unwrap(),
            "identity": {
                "directory": { "volume_serial": id.directory.volume_serial,
                               "file_index": id.directory.file_index },
                "exe": { "volume_serial": id.exe.volume_serial, "file_index": id.exe.file_index },
                "marker_sha256": id.marker_sha256,
            },
            "enable_claude_bridge": false,
        });
        let target = update.join(windows_portable::target_name(&tx));
        std::fs::write(&target, serde_json::to_vec(&sidecar).unwrap()).unwrap();
        for dir in [tx_dir.join("new"), tx_dir.clone(), root.clone()] {
            set_readonly(&dir, true);
        }

        cleanup_tx_files(&update, &journal);

        assert!(!root.exists() && !target.exists());
    }
}
