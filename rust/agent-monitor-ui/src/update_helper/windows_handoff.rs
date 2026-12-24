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
use super::win_fs::{
    hash_file, hash_reader, open_held_readonly, reject_reparse_chain, remove_tree_nofollow,
};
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
        let mut journal = {
            let _g = FileLock::acquire(&self.update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT)
                .map_err(|_| InstallError::Reverted)?;
            read_journal(&self.update_dir).ok_or(InstallError::Reverted)?
        };
        if journal.phase != JournalPhase::Verified || journal.channel != self.channel {
            return Err(InstallError::Reverted);
        }
        let tx_id = journal.tx_id.clone();
        // Every failure before the helper takes over closes the transaction, or
        // it would block all later updates.
        let abandon = || {
            tx::abandon(&self.update_dir, JOURNAL_FILE, &tx_id, cleanup_tx_files);
            InstallError::Reverted
        };
        let mut helper = self.prepare_and_spawn(&mut journal, events).map_err(|_| {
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
                .map_err(|e| e.to_string())?;
        let current_exe = std::env::current_exe().map_err(|e| e.to_string())?;
        reauthorize_through_handle(&self.update_dir, journal, &current_exe, &mut held)?;
        let from = parse_release_version(&journal.from_version).map_err(|_| "bad from version")?;
        let to = parse_release_version(&journal.to_version).map_err(|_| "bad to version")?;
        if to <= from {
            return Err("not an upgrade".to_string());
        }
        match self.channel {
            Channel::WindowsInstaller => {
                let (layout, _) = windows_installer::installed_layout(&self.update_dir)
                    .ok_or("missing Inno layout")?;
                windows_installer::create_backup(&layout, &journal.from_version, &journal.tx_id)?;
            }
            Channel::WindowsPortable => {
                let pdir = current_exe.parent().ok_or("missing exe dir")?;
                if windows_portable::has_foreign_leftovers(pdir, Some(&journal.tx_id)) {
                    return Err("foreign leftovers in _aum-update".to_string());
                }
                windows_portable::write_target(&self.update_dir, journal, pdir, self.carry_bridge)?;
                let zip_bytes = read_bounded_nofollow(&held.path, MAX_PACKAGE_BYTES)
                    .map_err(|e| e.to_string())?;
                windows_portable::prepare_swap(pdir, &self.update_dir, journal, &zip_bytes)?;
            }
            _ => return Err("unsupported channel".to_string()),
        }
        {
            let _g = FileLock::acquire(&self.update_dir.join(UPDATE_LOCK_FILE), GATE_WAIT)
                .map_err(|e| e.to_string())?;
            journal.record_backup(true).map_err(|e| e.to_string())?;
            for phase in [JournalPhase::Prepared, JournalPhase::WaitingForExit] {
                journal
                    .advance(phase, unix_now())
                    .map_err(|e| e.to_string())?;
            }
            journal
                .write_atomic(&self.update_dir.join(JOURNAL_FILE))
                .map_err(|e| e.to_string())?;
        }
        events(InstallEvent::Installing);
        spawn_helper(&self.update_dir, &journal.tx_id, &current_exe)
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
        if recovery_marked_broken(&update_dir, &journal.tx_id) {
            return false;
        }
        if journal.channel == Channel::WindowsPortable
            && windows_portable::read_target(&update_dir, &journal).is_err()
        {
            mark_recovery_broken(&update_dir, &journal.tx_id);
            return false;
        }
        if let Ok(exe) = std::env::current_exe()
            && spawn_helper(&update_dir, &journal.tx_id, &exe).is_ok()
        {
            return true;
        }
    }
    false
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

struct WinPlatformHelper {
    update_dir: PathBuf,
    channel: Channel,
    inno: Option<Layout>,
    portable_dir: Option<PathBuf>,
    carry_bridge: bool,
    installed_exe: PathBuf,
    held: Option<HeldInstaller>,
    child: Option<Child>,
}

impl PlatformHelper for WinPlatformHelper {
    fn reauthorize(&mut self) -> Result<(), String> {
        let journal = read_journal(&self.update_dir).ok_or("missing journal")?;
        let held = self.held.as_mut().ok_or("missing staged package")?;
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
        return 3;
    };
    if journal.tx_id != tx_id {
        return 3;
    }
    let staged = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
        .ok()
        .map(|s| update_dir.join(STAGING_DIR).join(s.as_str()));
    let held = staged.and_then(|p| HeldInstaller::open(&p).ok());

    let (inno, portable_dir, carry_bridge, installed_exe) = match journal.channel {
        Channel::WindowsInstaller => {
            let Some((layout, exe)) = windows_installer::installed_layout(&update_dir) else {
                return 3;
            };
            (Some(layout), None, false, exe)
        }
        Channel::WindowsPortable => {
            let Ok(tf) = windows_portable::read_target(&update_dir, &journal) else {
                mark_recovery_broken(&update_dir, &journal.tx_id);
                return 12;
            };
            let dir = PathBuf::from(&tf.dir);
            let exe = dir.join(crate::portable_channel::APP_EXE);
            if reject_reparse_chain(&exe, false).is_err() || open_held_readonly(&exe).is_err() {
                mark_recovery_broken(&update_dir, &journal.tx_id);
                return 12;
            }
            (None, Some(dir), tf.enable_claude_bridge, exe)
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
        child: None,
    };
    match tx::run_helper_tx(&update_dir, JOURNAL_FILE, &tx_id, &mut helper, EXIT_WAIT) {
        Ok(Outcome::Healthy | Outcome::Nothing) => 0,
        Ok(Outcome::RolledBack) => 10,
        Ok(Outcome::Failed) => 11,
        Ok(Outcome::Broken) | Err(_) => 12,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let made = std::process::Command::new(system_exe("cmd.exe"))
            .args(["/c", "mklink", "/J"])
            .arg(&root)
            .arg(&target)
            .output()
            .unwrap();
        assert!(made.status.success());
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
    fn proof_h5_the_exit_request_can_be_made_again() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = calls.clone();
        let exit: ExitApp = Box::new(move |_| {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        for _ in 0..2 {
            exit(ExitRequest {
                wanted: Arc::new(AtomicBool::new(true)),
                update_dir: PathBuf::new(),
                tx_id: TxId::from_bytes([1; 16]).unwrap(),
            });
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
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
}
