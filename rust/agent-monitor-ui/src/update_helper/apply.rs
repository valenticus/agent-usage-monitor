//! `--apply-update --tx <id>`: the helper process of the Windows installer
//! channel (F9.4b). It runs from a **copy** of the application in the update
//! area (the running application's own file must stay replaceable by Setup),
//! rebuilds everything from disk (journal, installed location, held installer,
//! trust store) and runs [`Engine::run_helper`].
//!
//! Nothing starts it in this build (`APP_UPDATES_ENABLED` is false and the
//! user-interface adapter is F9.4c); with the production anchors empty every
//! run ends at the first authorization check, before any file changes.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use agent_usage_monitor_core::update::{
    Channel, Fact, Journal, SystemClock, TrustAnchors, TxId, expected_staged_name,
};

use super::authorizer::{CoreTrust, ProductionAuthorizer};
use super::backup::{Faults, Layout};
use super::engine::{Engine, Outcome, Relauncher};
use super::fsx::PinnedDir;
use super::host::{APP_MUTEX_NAME, SystemHost};
use super::installer_ops::InnoOps;
use super::lock::UpdateArea;
use super::registry::{CurrentUserRegistry, Registry};
use super::setup_runner::{HeldInstaller, InnoSetupRunner};

pub const APP_EXE: &str = "agent-usage-monitor.exe";
pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{11666F0A-E4E2-413E-B875-2472A4EFDB84}_is1";
pub const MIGRATION_KEY: &str = r"Software\Valenticus\AgentUsageMonitor\InstallerMigration";
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE: &str = "AgentUsageMonitor";
pub const SHORTCUT_NAME: &str = "AgentUsageMonitor.lnk";

/// Process exit codes of the helper (for diagnostics only).
pub mod exit {
    pub const HEALTHY: i32 = 0;
    pub const BAD_ARGUMENTS: i32 = 2;
    pub const NOT_PREPARED: i32 = 3;
    pub const FAILED_BEFORE_INSTALL: i32 = 11;
    pub const ROLLED_BACK: i32 = 10;
    pub const BROKEN: i32 = 12;
    pub const OTHER: i32 = 13;
}

/// The layout of the real installation.
pub fn production_layout(app_dir: PathBuf, update_dir: PathBuf, programs: PathBuf) -> Layout {
    Layout {
        app_dir,
        update_dir,
        shortcut: programs.join(SHORTCUT_NAME),
        registry_keys: vec![UNINSTALL_KEY.to_string(), MIGRATION_KEY.to_string()],
        run_key: RUN_KEY.to_string(),
        run_value: RUN_VALUE.to_string(),
        uninstall_key: UNINSTALL_KEY.to_string(),
        app_exe: APP_EXE.to_string(),
    }
}

/// `%APPDATA%\Microsoft\Windows\Start Menu\Programs` (Inno's `{autoprograms}` for a per-user install).
fn start_menu_programs() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs"),
    )
}

/// The layout of the installation named by the Inno uninstall key
/// (`InstallLocation`) and the path of its application executable.
pub fn installed_layout(registry: &dyn Registry, update_dir: &Path) -> Option<(Layout, PathBuf)> {
    let location = registry
        .read_value(UNINSTALL_KEY, "InstallLocation")
        .ok()??
        .as_text()?;
    let app_dir = PathBuf::from(location.trim_end_matches('\\'));
    let installed_exe = app_dir.join(APP_EXE);
    let layout = production_layout(app_dir, update_dir.to_path_buf(), start_menu_programs()?);
    Some((layout, installed_exe))
}

/// The fresh-authorization gate of one transaction, built from what is on disk.
pub fn production_authorizer(
    journal: &Journal,
    update_dir: &Path,
    installed_exe: &Path,
    held: Arc<Mutex<HeldInstaller>>,
) -> Option<ProductionAuthorizer> {
    let staged = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id).ok()?;
    let staging = PinnedDir::open(&update_dir.join(super::staging::STAGING_DIR)).ok()?;
    Some(ProductionAuthorizer {
        expected_channel: journal.channel,
        installed_exe: installed_exe.to_path_buf(),
        detect: Box::new(crate::update_channel::detect_installed),
        installer: held,
        trust: Box::new(CoreTrust {
            anchors: TrustAnchors::production(),
            trust_dir: update_dir.join("trust"),
            staging,
            staged_name: staged.as_str().to_string(),
            installed_version: journal.from_version.clone(),
            target_version: journal.to_version.clone(),
            clock: Box::new(SystemClock::new()),
        }),
    })
}

/// Starts the helper for `tx` from a verified copy of this executable in the
/// update folder, detached from this process (it survives this process's exit
/// and is not part of any job this process runs in).
pub fn spawn_helper(update_dir: &Path, tx_id: &TxId) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    let copy = prepare_helper_copy(update_dir, tx_id)?;
    let mut command = std::process::Command::new(&copy);
    command
        .arg("--apply-update")
        .arg("--tx")
        .arg(tx_id.as_str())
        .current_dir(update_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // Breaking away is only allowed when the job permits it; try without it
    // when it does not (the helper then simply stays in the parent's job).
    let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    match command
        .creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB)
        .spawn()
    {
        Ok(_) => Ok(()),
        Err(_) => command
            .creation_flags(flags)
            .spawn()
            .map(|_| ())
            .map_err(|error| error.to_string()),
    }
}

pub fn parse_transaction(args: &[String]) -> Option<TxId> {
    let position = args.iter().position(|arg| arg == "--tx")?;
    TxId::new(args.get(position + 1)?).ok()
}

/// Starts the installed application detached from the helper.
pub struct ProcessLauncher {
    pub exe: PathBuf,
    /// The arguments of the start. Empty for the installer channel; Portable carries at most
    /// the explicit `--enable-claude-bridge` of the original start (DP-8).
    args: Vec<String>,
    child: Option<std::process::Child>,
}

impl ProcessLauncher {
    pub fn new(exe: PathBuf) -> Self {
        Self::with_args(exe, Vec::new())
    }

    pub fn with_args(exe: PathBuf, args: Vec<String>) -> Self {
        ProcessLauncher {
            exe,
            args,
            child: None,
        }
    }
}

impl Relauncher for ProcessLauncher {
    fn launch(&mut self) -> Result<(), String> {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        // A previous start is ended first; two copies must never run.
        self.stop();
        let parent = self.exe.parent().ok_or("no application folder")?;
        let name = self
            .exe
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("no application name")?;
        let dir = PinnedDir::open(parent).map_err(|error| error.to_string())?;
        if !dir.exists(name).map_err(|error| error.to_string())? {
            return Err("the application file is missing".to_string());
        }
        let child = std::process::Command::new(&self.exe)
            .args(&self.args)
            .current_dir(parent)
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|error| error.to_string())?;
        self.child = Some(child);
        Ok(())
    }

    fn alive(&mut self) -> bool {
        match &mut self.child {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Copies the running executable into the update area as the helper (verified
/// by hash after the copy) and returns its path. The caller launches it.
pub fn prepare_helper_copy(update_dir: &Path, tx_id: &TxId) -> Result<PathBuf, String> {
    let current = std::env::current_exe().map_err(|error| error.to_string())?;
    let parent = current.parent().ok_or("no application folder")?;
    let name = current
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("no application name")?;
    let source_dir = PinnedDir::open(parent).map_err(|error| error.to_string())?;
    let (_, sha256) = source_dir.hash(name).map_err(|error| error.to_string())?;
    let mut source = source_dir
        .open_read(name)
        .map_err(|error| error.to_string())?;
    let target = PinnedDir::open(update_dir).map_err(|error| error.to_string())?;
    let copy_name = format!("helper-{}.exe", tx_id.as_str());
    target
        .copy_in(&mut source, &copy_name, &sha256, &mut |_| Ok(()))
        .map_err(|error| error.to_string())?;
    Ok(target.path().join(copy_name))
}

fn outcome_code(outcome: Outcome) -> i32 {
    match outcome {
        Outcome::Healthy => exit::HEALTHY,
        Outcome::RolledBack => exit::ROLLED_BACK,
        Outcome::Failed(_) => exit::FAILED_BEFORE_INSTALL,
        Outcome::Broken => exit::BROKEN,
        _ => exit::OTHER,
    }
}

/// Entry of `--apply-update`.
pub fn run(args: &[String]) -> i32 {
    let Some(tx_id) = parse_transaction(args) else {
        return exit::BAD_ARGUMENTS;
    };
    match run_transaction(&tx_id) {
        Some(code) => code,
        None => exit::NOT_PREPARED,
    }
}

fn run_transaction(tx_id: &TxId) -> Option<i32> {
    let update_dir = crate::settings::settings_directory()?.join(super::lock::UPDATE_DIR);
    let area = UpdateArea::new(update_dir.clone());
    let journal = {
        let _lock = area.lock_gate(super::lock::GATE_WAIT).ok()?;
        Journal::read(&area.journal_path()).ok()??
    };
    if journal.tx_id != *tx_id {
        return None;
    }
    match journal.channel {
        Channel::WindowsInstaller => {}
        Channel::WindowsPortable => {
            return Some(
                match super::portable_adapter::run_helper(&area, &update_dir, &journal)? {
                    Ok(outcome) => outcome_code(outcome),
                    Err(_) => exit::OTHER,
                },
            );
        }
        _ => return None,
    }
    let mut registry = CurrentUserRegistry;
    let (layout, installed_exe) = installed_layout(&registry, &update_dir)?;

    let staged = expected_staged_name(journal.channel, &journal.to_version, tx_id).ok()?;
    let staging = PinnedDir::open(&update_dir.join(super::staging::STAGING_DIR)).ok()?;
    let held = Arc::new(Mutex::new(
        HeldInstaller::open(&staging, staged.as_str()).ok()?,
    ));
    let mut auth = production_authorizer(&journal, &update_dir, &installed_exe, held.clone())?;
    let mut setup = InnoSetupRunner::new(
        held,
        update_dir.join(format!("setup-{}.log", tx_id.as_str())),
    );
    let host = SystemHost::new(APP_MUTEX_NAME, Box::new(|| Fact::Yes));
    let mut launcher = ProcessLauncher::new(installed_exe);
    let mut faults = Faults::none();
    let mut engine = Engine {
        area: &area,
        ops: Box::new(InnoOps {
            layout: &layout,
            registry: &mut registry,
            setup: &mut setup,
        }),
        auth: &mut auth,
        host: &host,
        launcher: &mut launcher,
        faults: &mut faults,
    };
    Some(match engine.run_helper() {
        Ok(outcome) => outcome_code(outcome),
        Err(_) => exit::OTHER,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_transaction_argument_is_validated() {
        let id = "0123456789abcdef0123456789abcdef";
        let args = |list: &[&str]| list.iter().map(|text| text.to_string()).collect::<Vec<_>>();
        assert!(parse_transaction(&args(&["--apply-update", "--tx", id])).is_some());
        assert!(parse_transaction(&args(&["--apply-update"])).is_none());
        assert!(parse_transaction(&args(&["--apply-update", "--tx"])).is_none());
        assert!(parse_transaction(&args(&["--apply-update", "--tx", "../x"])).is_none());
        assert_eq!(run(&args(&["--apply-update"])), exit::BAD_ARGUMENTS);
    }

    #[test]
    fn the_production_layout_names_the_inno_identity() {
        let layout = production_layout("C:\\a".into(), "C:\\u".into(), "C:\\p".into());
        assert!(
            layout
                .uninstall_key
                .ends_with("{11666F0A-E4E2-413E-B875-2472A4EFDB84}_is1")
        );
        assert_eq!(layout.registry_keys.len(), 2);
        assert!(layout.shortcut.ends_with("AgentUsageMonitor.lnk"));
        assert_eq!(layout.run_value, "AgentUsageMonitor");
    }

    #[test]
    fn the_helper_copy_is_an_identical_verified_copy_in_the_update_area() {
        let dir = tempfile::tempdir().unwrap();
        let tx = TxId::new("0123456789abcdef0123456789abcdef").unwrap();
        let path = prepare_helper_copy(dir.path(), &tx).unwrap();
        assert!(path.ends_with(format!("helper-{}.exe", tx.as_str())));
        let original = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }

    #[test]
    fn without_a_prepared_transaction_the_helper_changes_nothing_and_says_so() {
        // Test builds have no settings folder transaction for this id.
        let args = vec![
            "--apply-update".to_string(),
            "--tx".to_string(),
            "00000000000000000000000000000001".to_string(),
        ];
        assert_ne!(run(&args), exit::HEALTHY);
    }

    #[test]
    fn a_missing_application_cannot_be_started() {
        let mut launcher = ProcessLauncher::new(PathBuf::from(
            "C:\\definitely\\missing\\agent-usage-monitor.exe",
        ));
        assert!(launcher.launch().is_err());
        assert!(!launcher.alive());
        launcher.stop();
    }
}
