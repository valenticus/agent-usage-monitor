//! F9.4c integration tests: the application side (`StagingPolicy`,
//! `WindowsInstallerAdapter`, start-up recovery) and the helper side (`Engine`)
//! working on one real, disposable file tree with an in-memory registry. The
//! real `ProductionAuthorizer` (channel check, held installer, re-hash) runs in
//! every scenario; only the signature check behind it is a stand-in that
//! instead verifies that the four signed documents arrived byte for byte (the
//! core's own tests cover the signatures, and its test anchors are not
//! reachable from this crate).
//!
//! Nothing here touches the installed application, the real registry or the
//! user's settings: everything lives in a temporary folder.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_usage_monitor_core::update::{
    Channel, Fact, FailureKind, Journal, JournalPhase, TxId, expected_backup_name,
    expected_staged_name,
};

use super::adapter::{
    AdapterEnv, ExitRequest, RealClock, WINDOWS_ADAPTER_READY, WaitClock, WindowsInstallerAdapter,
};
use super::authorizer::{ProductionAuthorizer, TrustCheck, bundle_names};
use super::backup::{Faults, Layout};
use super::engine::{
    Authorizer, Engine, Host, NotReady, Outcome, Relauncher, SetupRequest, SetupRunner, TxError,
    report_health_in,
};
use super::fsx::PinnedDir;
use super::installer_ops::InnoOps;
use super::lock::{self, Entry, UpdateArea};
use super::registry::{KeySnapshot, MemoryRegistry, RegError, RegValue, Registry, sz};
use super::setup_runner::HeldInstaller;
use super::staging::{STAGING_DIR, WindowsStaging, helper_copy_name, setup_log_name};
use super::startup::{self, Startup};
use crate::update_service::{
    Failure, InstallError, InstallEvent, InstallerAdapter, OfferInfo, SignedBundle, StagingPolicy,
};

const OLD: &str = "0.4.1";
const NEW: &str = "0.5.0";
const NOW: i64 = 1_000_000;
const UNINSTALL: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\AUM_is1";
const RUN_KEY: &str = "Software\\Run";
const EXE: &str = "AgentUsageMonitor.exe";

fn tx_id(counter: u32) -> TxId {
    TxId::new(&format!("{counter:032x}")).unwrap()
}

fn offer() -> OfferInfo {
    OfferInfo {
        version: NEW.to_string(),
        current_revoked: false,
    }
}

fn bundle() -> SignedBundle {
    SignedBundle {
        manifest: b"{manifest}".to_vec(),
        manifest_sig: b"manifest-signature".to_vec(),
        status: b"{status}".to_vec(),
        status_sig: b"status-signature".to_vec(),
    }
}

/// A registry the application side and the helper side share.
#[derive(Clone, Default)]
pub(crate) struct Shared(pub(crate) Arc<Mutex<MemoryRegistry>>);

impl Registry for Shared {
    fn export_key(&self, key: &str) -> Result<Option<KeySnapshot>, RegError> {
        self.0.lock().unwrap().export_key(key)
    }
    fn restore_key(&mut self, key: &str, snapshot: Option<&KeySnapshot>) -> Result<(), RegError> {
        self.0.lock().unwrap().restore_key(key, snapshot)
    }
    fn read_value(&self, key: &str, name: &str) -> Result<Option<RegValue>, RegError> {
        self.0.lock().unwrap().read_value(key, name)
    }
    fn set_value(&mut self, key: &str, name: &str, value: &RegValue) -> Result<(), RegError> {
        self.0.lock().unwrap().set_value(key, name, value)
    }
    fn delete_value(&mut self, key: &str, name: &str) -> Result<(), RegError> {
        self.0.lock().unwrap().delete_value(key, name)
    }
}

/// What a scenario switches on the "outside world".
#[derive(Default)]
struct Switches {
    /// The signed documents no longer verify (revoked, expired, replaced).
    authorization_lost: AtomicBool,
    /// The installed executable no longer classifies as the installer channel.
    channel_changed: AtomicBool,
    /// The helper process cannot be started.
    helper_cannot_start: AtomicBool,
    /// The application ignores the request to exit (its mutex stays).
    app_cannot_exit: AtomicBool,
    /// How long the helper waits for the application (0: the production value).
    exit_wait_ms: AtomicU64,
}

struct TestHost {
    running: Arc<AtomicBool>,
    switches: Arc<Switches>,
}

impl Host for TestHost {
    fn now_unix(&self) -> i64 {
        NOW
    }
    fn aum_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
    fn sleep(&self, _duration: Duration) {
        std::thread::sleep(Duration::from_millis(1));
    }
    fn staged_intact(&self) -> Fact {
        Fact::Yes
    }
    fn exit_wait(&self) -> Duration {
        match self.switches.exit_wait_ms.load(Ordering::SeqCst) {
            0 => super::engine::EXIT_WAIT,
            ms => Duration::from_millis(ms),
        }
    }
}

/// Stand-in for the signature check: the four signed documents must be next to
/// the package, byte for byte what the check recorded, unless the scenario says
/// that the authorization was lost.
struct BundleCheck {
    staging: PinnedDir,
    staged_name: String,
    switches: Arc<Switches>,
}

impl TrustCheck for BundleCheck {
    fn check(&self, _installer: &mut HeldInstaller, channel: Channel) -> Result<(), String> {
        if channel != Channel::WindowsInstaller {
            return Err("wrong channel".to_string());
        }
        if self.switches.authorization_lost.load(Ordering::SeqCst) {
            return Err("the signed offer is no longer valid".to_string());
        }
        let expected = bundle();
        let [manifest, manifest_sig, status, status_sig] = bundle_names(&self.staged_name);
        for (name, bytes) in [
            (manifest, expected.manifest),
            (manifest_sig, expected.manifest_sig),
            (status, expected.status),
            (status_sig, expected.status_sig),
        ] {
            let mut file = self
                .staging
                .open_read(&name)
                .map_err(|_| format!("{name} is missing"))?;
            let mut found = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut found).map_err(|e| e.to_string())?;
            if found != bytes {
                return Err(format!("{name} is not what was verified"));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Act {
    Install,
    /// Exits with the code after replacing part of the files.
    Partial(i32),
    Exit(i32),
}

struct LabSetup {
    reg: Shared,
    app: PathBuf,
    script: VecDeque<Act>,
    runs: u32,
}

impl SetupRunner for LabSetup {
    fn run(&mut self, _request: &SetupRequest) -> Result<i32, TxError> {
        self.runs += 1;
        let write = |name: &str, text: &str| std::fs::write(self.app.join(name), text).unwrap();
        match self.script.pop_front().unwrap_or(Act::Exit(1)) {
            Act::Install => {
                write(EXE, "new-exe");
                write("unins000.exe", "new-uninstaller");
                write("extra.dll", "new-dll");
                write("added.dll", "new-added");
                self.reg
                    .clone()
                    .set_value(UNINSTALL, "DisplayVersion", &sz(NEW))
                    .unwrap();
                Ok(0)
            }
            Act::Partial(code) => {
                write(EXE, "half-new");
                let _ = std::fs::remove_file(self.app.join("extra.dll"));
                write("is-ABC12.tmp", "junk");
                self.reg
                    .clone()
                    .set_value(UNINSTALL, "Partial", &sz("yes"))
                    .unwrap();
                Ok(code)
            }
            Act::Exit(code) => Ok(code),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Health {
    Immediately,
    Never,
}

struct LabLauncher {
    mode: Health,
    area: UpdateArea,
    launches: Arc<AtomicU32>,
}

impl Relauncher for LabLauncher {
    fn launch(&mut self) -> Result<(), String> {
        // The first start after an installation is the NEW version.
        if self.launches.fetch_add(1, Ordering::SeqCst) == 0
            && matches!(self.mode, Health::Immediately)
        {
            report_health_in(&self.area, NEW).map_err(|e| format!("{e:?}"))?;
        }
        Ok(())
    }
    fn alive(&mut self) -> bool {
        true
    }
    fn stop(&mut self) {}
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

struct Lab {
    _dir: tempfile::TempDir,
    root: PathBuf,
    area: UpdateArea,
    layout: Layout,
    reg: Shared,
    running: Arc<AtomicBool>,
    switches: Arc<Switches>,
    spawned: Arc<Mutex<Vec<TxId>>>,
    install_returned: AtomicBool,
    exit_requests: Arc<Mutex<Vec<ExitRequest>>>,
    exits: Arc<AtomicU32>,
    launches: Arc<AtomicU32>,
    staging: WindowsStaging,
    files_before: BTreeMap<String, Vec<u8>>,
    reg_before: String,
    user_before: BTreeMap<String, Vec<u8>>,
}

impl Lab {
    fn new() -> Lab {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let app = root.join("app");
        let update = root.join("data").join("update");
        let user = root.join("data");
        let programs = root.join("programs");
        for folder in [&app, &update.join(STAGING_DIR), &programs] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(app.join(EXE), "old-exe").unwrap();
        std::fs::write(app.join("unins000.exe"), "old-uninstaller").unwrap();
        std::fs::write(app.join("extra.dll"), "old-dll").unwrap();
        std::fs::write(programs.join("Agent Usage Monitor.lnk"), "old-shortcut").unwrap();
        std::fs::write(user.join("settings.json"), "{\"language\":\"uk\"}").unwrap();
        std::fs::write(user.join("update-trust.json"), "trust").unwrap();
        let reg = Shared::default();
        {
            let mut reg = reg.clone();
            reg.set_value(UNINSTALL, "DisplayVersion", &sz(OLD))
                .unwrap();
            reg.set_value(UNINSTALL, "InstallLocation", &sz("old-location"))
                .unwrap();
            reg.set_value(RUN_KEY, "AgentUsageMonitor", &sz("old-run"))
                .unwrap();
        }
        let layout = Layout {
            app_dir: app.clone(),
            update_dir: update.clone(),
            shortcut: programs.join("Agent Usage Monitor.lnk"),
            registry_keys: vec![UNINSTALL.to_string()],
            run_key: RUN_KEY.to_string(),
            run_value: "AgentUsageMonitor".to_string(),
            uninstall_key: UNINSTALL.to_string(),
            app_exe: EXE.to_string(),
        };
        let area = UpdateArea::new(update);
        let next = Arc::new(AtomicU32::new(1));
        Lab {
            staging: WindowsStaging::with(
                area.clone(),
                Box::new(|| NOW),
                Box::new(move || tx_id(next.fetch_add(1, Ordering::SeqCst))),
            ),
            files_before: files_of(&app),
            reg_before: format!("{:?}", reg.0.lock().unwrap().keys),
            user_before: files_of(&user),
            _dir: dir,
            root,
            area,
            layout,
            reg,
            running: Arc::new(AtomicBool::new(true)),
            switches: Arc::new(Switches::default()),
            spawned: Arc::new(Mutex::new(Vec::new())),
            install_returned: AtomicBool::new(false),
            exit_requests: Arc::new(Mutex::new(Vec::new())),
            exits: Arc::new(AtomicU32::new(0)),
            launches: Arc::new(AtomicU32::new(0)),
        }
    }

    fn update_dir(&self) -> &Path {
        self.area.root()
    }

    /// What the download leaves: the transaction at `Verified`, the package and
    /// the signed documents in staging.
    fn stage(&self) -> TxId {
        let name = self.staging.begin(&offer(), OLD).unwrap();
        std::fs::write(
            self.update_dir().join(STAGING_DIR).join(name.as_str()),
            b"installer bytes",
        )
        .unwrap();
        self.staging.verified(&bundle()).unwrap();
        self.journal().tx_id
    }

    fn authorizer(
        &self,
        journal: &Journal,
        held: Arc<Mutex<HeldInstaller>>,
    ) -> Box<dyn Authorizer> {
        authorizer_for(self.update_dir(), &self.switches, journal, held)
    }

    fn env(&self) -> AdapterEnv {
        let reg = self.reg.clone();
        let running = self.running.clone();
        let switches = self.switches.clone();
        let update = self.update_dir().to_path_buf();
        let spawned = self.spawned.clone();
        let exits = self.exits.clone();
        let exit_requests = self.exit_requests.clone();
        let running_for_exit = self.running.clone();
        let cannot_exit = self.switches.clone();
        let host_switches = self.switches.clone();
        AdapterEnv {
            area: self.area.clone(),
            target: super::adapter::Target::Installer {
                layout: self.layout.clone(),
                registry: Box::new(move || Box::new(reg.clone())),
            },
            host: Box::new(move || {
                Box::new(TestHost {
                    running: running.clone(),
                    switches: host_switches.clone(),
                })
            }),
            authorizer: {
                let switches = switches.clone();
                Box::new(move |journal, held| authorizer_for(&update, &switches, journal, held))
            },
            spawn_helper: {
                let switches = self.switches.clone();
                Box::new(move |tx| {
                    if switches.helper_cannot_start.load(Ordering::SeqCst) {
                        return Err("cannot start the helper".to_string());
                    }
                    spawned.lock().unwrap().push(tx.clone());
                    Ok(())
                })
            },
            exit_app: Box::new(move |request| {
                exit_requests.lock().unwrap().push(request);
                exits.fetch_add(1, Ordering::SeqCst);
                // The application exits: its single-instance mutex goes away.
                if !cannot_exit.app_cannot_exit.load(Ordering::SeqCst) {
                    running_for_exit.store(false, Ordering::SeqCst);
                }
            }),
            faults: Box::new(Faults::none),
            wait: None,
        }
    }

    fn adapter(&self) -> WindowsInstallerAdapter {
        WindowsInstallerAdapter::with_ready(self.env(), true)
    }

    fn install(&self) -> (Result<(), InstallError>, Vec<InstallEvent>) {
        let mut events = Vec::new();
        let result = self.adapter().install(&offer(), &mut |e| events.push(e));
        (result, events)
    }

    fn journal(&self) -> Journal {
        Journal::read(&self.area.journal_path()).unwrap().unwrap()
    }

    /// Forces the journal phase (a test stand-in for what a helper would have written).
    fn set_phase_for_test(&self, phase: JournalPhase) {
        let path = self.area.journal_path();
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        value["phase"] = serde_json::to_value(phase).unwrap();
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    }

    fn phase(&self) -> JournalPhase {
        self.journal().phase
    }

    /// The helper process: waits for the application to be gone, then works.
    fn run_helper(
        &self,
        script: Vec<Act>,
        health: Health,
        faults: Faults,
    ) -> (Result<Outcome, TxError>, u32) {
        let journal = self.journal();
        let mut auth: Box<dyn Authorizer> = match HeldInstaller::open(
            &PinnedDir::open(&self.update_dir().join(STAGING_DIR)).unwrap(),
            expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
                .unwrap()
                .as_str(),
        ) {
            Ok(held) => self.authorizer(&journal, Arc::new(Mutex::new(held))),
            // A finished or cleaned-up package: nothing may be re-installed.
            Err(_) => Box::new(NotReady),
        };
        let mut reg = self.reg.clone();
        let mut setup = LabSetup {
            reg: self.reg.clone(),
            app: self.layout.app_dir.clone(),
            script: script.into(),
            runs: 0,
        };
        let mut launcher = LabLauncher {
            mode: health,
            area: self.area.clone(),
            launches: self.launches.clone(),
        };
        let host = TestHost {
            running: self.running.clone(),
            switches: self.switches.clone(),
        };
        let mut faults = faults;
        let outcome = Engine {
            area: &self.area,
            ops: Box::new(InnoOps {
                layout: &self.layout,
                registry: &mut reg,
                setup: &mut setup,
            }),
            auth: &mut *auth,
            host: &host,
            launcher: &mut launcher,
            faults: &mut faults,
        }
        .run_helper();
        (outcome, faults.points_seen())
    }

    fn version(&self) -> String {
        self.reg
            .read_value(UNINSTALL, "DisplayVersion")
            .unwrap()
            .unwrap()
            .as_text()
            .unwrap()
    }

    fn app_files(&self) -> BTreeMap<String, Vec<u8>> {
        files_of(&self.layout.app_dir)
    }

    fn assert_old(&self) {
        assert_eq!(
            self.app_files(),
            self.files_before,
            "files are the old ones"
        );
        assert_eq!(
            format!("{:?}", self.reg.0.lock().unwrap().keys),
            self.reg_before,
            "registry is the old one"
        );
        assert_eq!(self.version(), OLD);
    }

    fn assert_new(&self) {
        assert_eq!(self.version(), NEW);
        assert_eq!(self.app_files().get(EXE).unwrap(), b"new-exe");
        assert!(self.app_files().contains_key("added.dll"));
    }

    fn assert_user_data_untouched(&self) {
        assert_eq!(
            files_of(&self.root.join("data")),
            self.user_before,
            "settings, trust state and every other user file are untouched"
        );
    }

    /// Nothing of a finished transaction remains but its journal.
    fn assert_clean(&self, tx: &TxId) {
        let update = self.update_dir();
        assert!(!update.join(helper_copy_name(tx)).exists(), "helper copy");
        assert!(!update.join(setup_log_name(tx)).exists(), "setup log");
        assert!(
            !update.join(format!("health-{}.json", tx.as_str())).exists(),
            "health marker"
        );
        assert!(
            !update
                .join(format!("recovery-{}.json", tx.as_str()))
                .exists(),
            "recovery marker"
        );
        let backup = expected_backup_name(Channel::WindowsInstaller, OLD, tx).unwrap();
        assert!(!update.join(backup.as_str()).exists(), "backup folder");
        assert_eq!(
            std::fs::read_dir(update.join(STAGING_DIR)).unwrap().count(),
            0,
            "staged package and documents"
        );
    }

    /// The application starts again: the gate decides, the start-up recovery acts.
    fn restart_application(&self, running_version: &str) -> Startup {
        let journal = self.journal();
        let now = journal.updated_unix + 3600;
        self.running.store(true, Ordering::SeqCst);
        let needs = match lock::enter(&self.area, now) {
            Entry::Refuse => panic!("the gate refused a start long after the helper died"),
            Entry::Proceed(_) => false,
            Entry::NeedsRecovery(_) => true,
        };
        let result = startup::recover_at_start(&self.env(), needs, running_version);
        if result == Startup::HandedOver {
            // The application exits for the helper.
            self.running.store(false, Ordering::SeqCst);
        }
        result
    }
}

fn authorizer_for(
    update_dir: &Path,
    switches: &Arc<Switches>,
    journal: &Journal,
    held: Arc<Mutex<HeldInstaller>>,
) -> Box<dyn Authorizer> {
    let staged = expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id)
        .unwrap()
        .as_str()
        .to_string();
    let Ok(staging) = PinnedDir::open(&update_dir.join(STAGING_DIR)) else {
        return Box::new(NotReady);
    };
    let changed = switches.clone();
    Box::new(ProductionAuthorizer {
        expected_channel: Channel::WindowsInstaller,
        installed_exe: PathBuf::from("C:\\x\\agent-usage-monitor.exe"),
        detect: Box::new(move |_| {
            if changed.channel_changed.load(Ordering::SeqCst) {
                Channel::Unmanaged
            } else {
                Channel::WindowsInstaller
            }
        }),
        installer: held,
        trust: Box::new(BundleCheck {
            staging,
            staged_name: staged,
            switches: switches.clone(),
        }),
    })
}

// ------------------------------------------------------------------ tests

#[test]
fn f9_4c_the_production_adapter_is_ready_and_a_not_ready_one_does_nothing() {
    const { assert!(WINDOWS_ADAPTER_READY) };
    let lab = Lab::new();
    lab.stage();
    assert!(WindowsInstallerAdapter::production(lab.env()).is_ready());
    // The refusal path of a not-ready adapter stays covered: it touches nothing.
    let not_ready = WindowsInstallerAdapter::with_ready(lab.env(), false);
    assert!(!not_ready.is_ready());
    let mut events = Vec::new();
    assert_eq!(
        not_ready.install(&offer(), &mut |e| events.push(e)),
        Err(InstallError::NotReady)
    );
    assert!(events.is_empty());
    assert_eq!(lab.phase(), JournalPhase::Verified);
    assert_eq!(lab.exits.load(Ordering::SeqCst), 0);
    assert!(lab.spawned.lock().unwrap().is_empty());
    lab.assert_old();
}

#[test]
fn f9_4c_a_normal_update_goes_from_download_to_a_healthy_new_version() {
    let lab = Lab::new();
    let tx = lab.stage();
    assert_eq!(lab.phase(), JournalPhase::Verified);

    // Application side: re-authorize, back up, hand over, start the helper, exit.
    let (result, events) = lab.install();
    assert_eq!(result, Ok(()));
    assert_eq!(
        events,
        vec![
            InstallEvent::Preparing,
            InstallEvent::Installing,
            InstallEvent::Restarting
        ],
        "only real stages, in order"
    );
    assert_eq!(lab.phase(), JournalPhase::WaitingForExit);
    assert_eq!(*lab.spawned.lock().unwrap(), vec![tx.clone()]);
    assert_eq!(lab.exits.load(Ordering::SeqCst), 1);
    lab.assert_old();
    let backup = expected_backup_name(Channel::WindowsInstaller, OLD, &tx).unwrap();
    assert!(
        lab.update_dir().join(backup.as_str()).is_dir(),
        "a backup exists"
    );

    // The start gate now refuses a second application.
    assert!(matches!(
        lock::enter(&lab.area, lab.journal().updated_unix + 1),
        Entry::Refuse
    ));

    // Helper side: Setup runs, the new version starts and reports.
    let (outcome, _) = lab.run_helper(vec![Act::Install], Health::Immediately, Faults::none());
    assert_eq!(outcome.unwrap(), Outcome::Healthy);
    assert_eq!(lab.phase(), JournalPhase::Healthy);
    lab.assert_new();
    assert_eq!(lab.launches.load(Ordering::SeqCst), 1);
    lab.assert_user_data_untouched();

    // The new application's next start removes the leftovers (installer, copy, log).
    std::fs::write(lab.update_dir().join(helper_copy_name(&tx)), b"helper").unwrap();
    assert_eq!(lab.restart_application(NEW), Startup::Continue);
    lab.assert_clean(&tx);
    assert!(startup::unreported_outcome(&lab.area).is_none());
}

#[test]
fn f9_4c_every_loss_of_authorization_before_the_hand_over_changes_nothing() {
    type Break = fn(&Lab);
    let breaks: [(&str, Break); 3] = [
        ("signed offer revoked", |lab| {
            lab.switches
                .authorization_lost
                .store(true, Ordering::SeqCst)
        }),
        ("channel changed", |lab| {
            lab.switches.channel_changed.store(true, Ordering::SeqCst)
        }),
        ("signed document replaced", |lab| {
            let name =
                expected_staged_name(Channel::WindowsInstaller, NEW, &lab.journal().tx_id).unwrap();
            let documents = bundle_names(name.as_str());
            std::fs::write(
                lab.update_dir().join(STAGING_DIR).join(&documents[0]),
                b"{another manifest}",
            )
            .unwrap();
        }),
    ];
    for (label, break_it) in breaks {
        let lab = Lab::new();
        let tx = lab.stage();
        break_it(&lab);
        let (result, events) = lab.install();
        assert_eq!(result, Err(InstallError::Reverted), "{label}");
        assert_eq!(events, vec![InstallEvent::Preparing], "{label}");
        assert_eq!(lab.phase(), JournalPhase::Failed, "{label}");
        assert_eq!(lab.journal().failure, Some(FailureKind::Prepare), "{label}");
        assert_eq!(lab.exits.load(Ordering::SeqCst), 0, "{label}: no exit");
        assert!(lab.spawned.lock().unwrap().is_empty(), "{label}: no helper");
        lab.assert_old();
        lab.assert_user_data_untouched();
        lab.assert_clean(&tx);
    }
}

#[test]
fn f9_4c_a_helper_that_cannot_be_started_ends_the_transaction_with_the_old_version_intact() {
    let lab = Lab::new();
    let tx = lab.stage();
    lab.switches
        .helper_cannot_start
        .store(true, Ordering::SeqCst);
    let (result, events) = lab.install();
    assert_eq!(result, Err(InstallError::Reverted));
    assert_eq!(
        events,
        vec![InstallEvent::Preparing, InstallEvent::Installing]
    );
    assert_eq!(lab.phase(), JournalPhase::Failed);
    assert_eq!(
        lab.exits.load(Ordering::SeqCst),
        0,
        "the application keeps running"
    );
    lab.assert_old();
    lab.assert_user_data_untouched();
    lab.assert_clean(&tx);
    // The application may start again at once.
    assert!(matches!(
        lock::enter(&lab.area, lab.journal().updated_unix + 1),
        Entry::Proceed(_)
    ));
}

#[test]
fn a_corrupt_journal_is_reportable_and_startup_leaves_it_untouched() {
    let lab = Lab::new();
    let path = lab.area.journal_path();
    let corrupt = b"{not a journal";
    std::fs::write(&path, corrupt).unwrap();

    assert!(startup::journal_present(&lab.area));
    assert!(startup::journal_corrupt(&lab.area));
    assert_eq!(
        startup::recover_at_start(&lab.env(), true, OLD),
        Startup::Continue
    );
    assert_eq!(std::fs::read(path).unwrap(), corrupt);
}

#[test]
fn abandon_does_not_clean_up_when_the_terminal_journal_write_fails() {
    let lab = Lab::new();
    let tx = lab.stage();
    let journal_path = lab.area.journal_path();
    let blocked_temp = journal_path.with_extension("json.tmp");
    let mut env = lab.env();
    env.spawn_helper = Box::new(move |_| {
        // Create the obstruction only after handoff has written WaitingForExit,
        // so this fails specifically when abandon writes its terminal journal.
        std::fs::create_dir(&blocked_temp).unwrap();
        Err("injected helper spawn failure".to_string())
    });
    let adapter = WindowsInstallerAdapter::with_ready(env, true);
    let result = adapter.install(&offer(), &mut |_| {});

    assert_eq!(result, Err(InstallError::Reverted));
    let journal = lab.journal();
    assert_eq!(journal.tx_id, tx);
    assert_eq!(journal.phase, JournalPhase::WaitingForExit);
    let staged = expected_staged_name(journal.channel, &journal.to_version, &tx).unwrap();
    assert!(
        lab.update_dir()
            .join(STAGING_DIR)
            .join(staged.as_str())
            .exists()
    );
    let backup = agent_usage_monitor_core::update::expected_backup_name(
        journal.channel,
        &journal.from_version,
        &tx,
    )
    .unwrap();
    assert!(lab.update_dir().join(backup.as_str()).exists());
    lab.assert_old();
}

#[test]
fn f9_4c_a_missing_or_foreign_transaction_is_refused_without_side_effects() {
    let lab = Lab::new();
    // No transaction at all.
    let (result, _) = lab.install();
    assert_eq!(result, Err(InstallError::Reverted));
    assert!(!lab.area.journal_path().exists());
    // A transaction for another version.
    lab.stage();
    let mut other = offer();
    other.version = "0.5.1".to_string();
    assert_eq!(
        lab.adapter().install(&other, &mut |_| {}),
        Err(InstallError::Reverted)
    );
    assert_eq!(lab.exits.load(Ordering::SeqCst), 0);
    assert!(lab.spawned.lock().unwrap().is_empty());
    lab.assert_old();
    // The stale transaction is closed by the next start.
    assert_eq!(lab.phase(), JournalPhase::Verified);
    assert_eq!(lab.restart_application(OLD), Startup::Continue);
    assert!(lab.phase().is_terminal());
}

#[test]
fn f9_4c_a_failed_setup_is_rolled_back_reported_once_and_the_old_version_returns() {
    for script in [vec![Act::Exit(5)], vec![Act::Partial(5)]] {
        let lab = Lab::new();
        let tx = lab.stage();
        assert_eq!(lab.install().0, Ok(()));
        // Setup fails; the verified installer is retried once (O7) and fails again.
        let (outcome, _) = lab.run_helper(script.clone(), Health::Immediately, Faults::none());
        let outcome = outcome.unwrap();
        // The restore itself succeeds, so the retry is never needed.
        assert_eq!(outcome, Outcome::RolledBack, "{script:?}");
        assert_eq!(lab.phase(), JournalPhase::RolledBack);
        lab.assert_old();
        lab.assert_user_data_untouched();
        assert_eq!(
            lab.launches.load(Ordering::SeqCst),
            1,
            "the old version is started again"
        );
        // The next start tells the user once, then never again.
        let reported = startup::unreported_outcome(&lab.area).unwrap();
        assert_eq!(reported, (tx.clone(), Failure::Reverted));
        startup::mark_reported(&lab.area, &tx);
        assert!(startup::unreported_outcome(&lab.area).is_none());
        assert_eq!(lab.restart_application(OLD), Startup::Continue);
        lab.assert_clean(&tx);
    }
}

#[test]
fn f9_4c_a_new_version_that_never_reports_healthy_is_rolled_back() {
    let lab = Lab::new();
    let tx = lab.stage();
    assert_eq!(lab.install().0, Ok(()));
    let (outcome, _) = lab.run_helper(vec![Act::Install], Health::Never, Faults::none());
    assert_eq!(outcome.unwrap(), Outcome::RolledBack);
    assert_eq!(lab.journal().failure, Some(FailureKind::Relaunch));
    lab.assert_old();
    lab.assert_user_data_untouched();
    assert_eq!(
        lab.launches.load(Ordering::SeqCst),
        2,
        "new, then old again"
    );
    assert_eq!(
        startup::unreported_outcome(&lab.area).unwrap().1,
        Failure::Reverted
    );
    let _ = tx;
}

#[test]
fn f9_4c_the_new_application_ends_a_transaction_whose_helper_died_after_setup() {
    let lab = Lab::new();
    let tx = lab.stage();
    assert_eq!(lab.install().0, Ok(()));
    // The helper is killed right after it recorded `Installed` (point 4).
    let (outcome, _) = lab.run_helper(vec![Act::Install], Health::Never, Faults::crash_at(4));
    assert!(matches!(outcome, Err(TxError::Crashed)), "{outcome:?}");
    assert_eq!(lab.phase(), JournalPhase::Installed);
    lab.assert_new();
    // The user starts the new version: it must not be handed to a helper, and its
    // own health report ends the transaction.
    assert_eq!(lab.restart_application(NEW), Startup::Continue);
    assert_eq!(lab.phase(), JournalPhase::Installed);
    assert!(report_health_in(&lab.area, NEW).unwrap());
    assert_eq!(lab.phase(), JournalPhase::Healthy);
    // The next start cleans up.
    assert_eq!(lab.restart_application(NEW), Startup::Continue);
    lab.assert_clean(&tx);
    lab.assert_new();
}

#[test]
fn f9_4c_an_installed_transaction_with_a_dead_helper_and_another_running_version_is_handed_to_a_helper()
 {
    let lab = Lab::new();
    lab.stage();
    assert_eq!(lab.install().0, Ok(()));
    let (outcome, _) = lab.run_helper(vec![Act::Install], Health::Never, Faults::crash_at(4));
    assert!(matches!(outcome, Err(TxError::Crashed)));
    // The OLD executable somehow runs while the new files are installed.
    assert_eq!(lab.restart_application(OLD), Startup::HandedOver);
    assert_eq!(lab.spawned.lock().unwrap().len(), 2);
    let (outcome, _) = lab.run_helper(vec![], Health::Never, Faults::none());
    assert_eq!(outcome.unwrap(), Outcome::RolledBack);
    lab.assert_old();
    lab.assert_user_data_untouched();
}

#[test]
fn f9_4c_interrupting_the_helper_at_every_point_always_ends_consistently() {
    // Learn how many points a complete run has.
    let points = {
        let lab = Lab::new();
        lab.stage();
        assert_eq!(lab.install().0, Ok(()));
        let (outcome, points) =
            lab.run_helper(vec![Act::Install], Health::Immediately, Faults::none());
        assert_eq!(outcome.unwrap(), Outcome::Healthy);
        points
    };
    assert!(points >= 4, "{points}");
    for step in 1..=points {
        for script in [vec![Act::Install], vec![Act::Partial(5)]] {
            let lab = Lab::new();
            let tx = lab.stage();
            assert_eq!(lab.install().0, Ok(()));
            let label = format!("crash at {step}, {script:?}");
            let (outcome, _) =
                lab.run_helper(script.clone(), Health::Immediately, Faults::crash_at(step));
            assert!(
                matches!(outcome, Err(TxError::Crashed)),
                "{label}: {outcome:?}"
            );
            // Restarts until the transaction is over, as a user would start the application.
            for round in 0..8 {
                if lab.phase().is_terminal() {
                    break;
                }
                let running = lab.version();
                match lab.restart_application(&running) {
                    Startup::HandedOver => {
                        let (next, _) =
                            lab.run_helper(vec![Act::Install], Health::Immediately, Faults::none());
                        next.unwrap_or_else(|e| panic!("{label}: round {round}: {e:?}"));
                    }
                    Startup::Continue => {
                        // A running new version reports on its own.
                        if lab.version() == NEW {
                            let _ = report_health_in(&lab.area, NEW);
                        }
                    }
                }
            }
            let phase = lab.phase();
            assert!(phase.is_terminal(), "{label}: ended in {phase:?}");
            if phase == JournalPhase::Healthy {
                lab.assert_new();
            } else {
                lab.assert_old();
            }
            lab.assert_user_data_untouched();
            // One more start removes whatever is left.
            let running = lab.version();
            assert_eq!(
                lab.restart_application(&running),
                Startup::Continue,
                "{label}"
            );
            lab.assert_clean(&tx);
        }
    }
}

#[test]
fn f9_4c_an_application_that_died_before_the_hand_over_is_closed_by_the_next_start() {
    // The application dies with the backup made but the helper not yet started.
    let lab = Lab::new();
    let tx = lab.stage();
    {
        let held = Arc::new(Mutex::new(
            HeldInstaller::open(
                &PinnedDir::open(&lab.update_dir().join(STAGING_DIR)).unwrap(),
                lab.journal().staged.unwrap().as_str(),
            )
            .unwrap(),
        ));
        let journal = lab.journal();
        let mut auth = lab.authorizer(&journal, held);
        let mut reg = lab.reg.clone();
        let host = TestHost {
            running: lab.running.clone(),
            switches: lab.switches.clone(),
        };
        let (mut setup, mut launcher) = (NotReady, NotReady);
        let mut faults = Faults::none();
        let outcome = Engine {
            area: &lab.area,
            ops: Box::new(InnoOps {
                layout: &lab.layout,
                registry: &mut reg,
                setup: &mut setup,
            }),
            auth: &mut *auth,
            host: &host,
            launcher: &mut launcher,
            faults: &mut faults,
        }
        .prepare()
        .unwrap();
        assert_eq!(outcome, Outcome::Nothing);
    }
    assert_eq!(lab.phase(), JournalPhase::Prepared);
    assert_eq!(lab.restart_application(OLD), Startup::Continue);
    assert!(lab.phase().is_terminal());
    lab.assert_old();
    lab.assert_user_data_untouched();
    lab.assert_clean(&tx);
    // And a new update may begin.
    lab.staging.begin(&offer(), OLD).unwrap_err();
}

#[test]
fn f9_4c_a_broken_recovery_is_reported_as_unconfirmed() {
    let lab = Lab::new();
    let tx = lab.stage();
    assert_eq!(lab.install().0, Ok(()));
    // Setup fails, the restore is made to fail every time, and the retry fails too.
    std::fs::write(
        lab.update_dir()
            .join(format!("recovery-{}.json", tx.as_str())),
        serde_json::to_vec(&serde_json::json!({
            "tx_id": tx.as_str(),
            "restore_runs": 3,
            "installer_retry_used": true,
            "broken": true
        }))
        .unwrap(),
    )
    .unwrap();
    let mut journal = lab.journal();
    journal.advance(JournalPhase::Installing, NOW).unwrap();
    journal.fail(FailureKind::Install, NOW).unwrap();
    journal.write_atomic(&lab.area.journal_path()).unwrap();
    assert_eq!(lab.phase(), JournalPhase::RollingBack);
    let reported = startup::unreported_outcome(&lab.area).unwrap();
    assert_eq!(reported, (tx.clone(), Failure::Unconfirmed));
    // The broken transaction is never cleaned up behind the user's back.
    startup::recover_at_start(&lab.env(), false, OLD);
    assert_eq!(lab.phase(), JournalPhase::RollingBack);

    // F9.5f (native finding): the start gate says "recovery needed" on every start of a
    // blocking phase whose helper is gone. For a transaction declared broken there is nothing
    // left to recover: the application must start (and report Unconfirmed), not hand over to a
    // helper that does nothing and exit again, which would lock the user out for good.
    let spawned_before = lab.spawned.lock().unwrap().len();
    for _ in 0..3 {
        assert_eq!(
            startup::recover_at_start(&lab.env(), true, OLD),
            Startup::Continue
        );
    }
    assert_eq!(
        lab.spawned.lock().unwrap().len(),
        spawned_before,
        "no helper for a broken transaction"
    );
    assert_eq!(lab.phase(), JournalPhase::RollingBack);
}

#[test]
fn f9_4c_without_a_journal_start_up_recovery_touches_and_creates_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let area = UpdateArea::new(dir.path().join("never-created"));
    assert!(!startup::journal_present(&area));
    assert!(startup::unreported_outcome(&area).is_none());
    // An existing but empty update folder stays empty.
    let lab = Lab::new();
    let before: Vec<_> = std::fs::read_dir(lab.update_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(lab.restart_application_without_journal(), Startup::Continue);
    let after: Vec<_> = std::fs::read_dir(lab.update_dir())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(before, after);
}

impl Lab {
    fn restart_application_without_journal(&self) -> Startup {
        startup::recover_at_start(&self.env(), false, OLD)
    }
}

// ------------------------------------------- P2: no endless "Restarting"

use super::adapter::WaitPolicy;
use std::time::Instant;

fn quick() -> WaitPolicy {
    WaitPolicy {
        total: Duration::from_secs(4),
        poll: Duration::from_millis(5),
        helper_grace: Duration::from_millis(250),
        clock: RealClock::start(),
    }
}

impl Lab {
    /// The application side (waiting for the verdict, as in production) in this
    /// thread, the helper in another one once it has been started.
    fn install_with_helper(
        &self,
        policy: WaitPolicy,
        helper: impl FnOnce(&Lab) + Send,
    ) -> (Result<(), InstallError>, Vec<InstallEvent>, Duration) {
        let mut env = self.env();
        env.wait = Some(policy);
        let adapter = WindowsInstallerAdapter::with_ready(env, true);
        self.install_returned.store(false, Ordering::SeqCst);
        let mut events = Vec::new();
        let started = Instant::now();
        let result = std::thread::scope(|scope| {
            let handle = scope.spawn(|| {
                let until = Instant::now() + Duration::from_secs(10);
                while self.spawned.lock().unwrap().is_empty() && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(2));
                }
                if !self.spawned.lock().unwrap().is_empty() {
                    helper(self);
                }
            });
            let result = adapter.install(&offer(), &mut |e| events.push(e));
            let took = started.elapsed();
            self.install_returned.store(true, Ordering::SeqCst);
            handle.join().unwrap();
            (result, took)
        });
        (result.0, events, result.1)
    }
}

#[test]
fn p2_a_normal_exit_ends_in_the_helpers_confirmed_success() {
    let lab = Lab::new();
    lab.stage();
    let (result, events, took) = lab.install_with_helper(quick(), |lab| {
        let (outcome, _) = lab.run_helper(vec![Act::Install], Health::Immediately, Faults::none());
        assert_eq!(outcome.unwrap(), Outcome::Healthy);
    });
    // Success is reported only because the helper wrote `Healthy`; the old
    // process is asked to exit once more.
    assert_eq!(result, Ok(()));
    assert_eq!(events.last(), Some(&InstallEvent::Restarting));
    assert_eq!(lab.phase(), JournalPhase::Healthy);
    assert!(lab.exits.load(Ordering::SeqCst) >= 2);
    // F-1: a successful update keeps its exit requests alive (the old process must go).
    assert!(
        lab.exit_requests
            .lock()
            .unwrap()
            .iter()
            .all(|r| r.still_wanted())
    );
    lab.assert_new();
    assert!(took < Duration::from_secs(30), "{took:?}");
}

#[test]
fn p2_an_application_that_does_not_exit_ends_in_a_confirmed_reverted() {
    let lab = Lab::new();
    let tx = lab.stage();
    lab.switches.app_cannot_exit.store(true, Ordering::SeqCst);
    lab.switches.exit_wait_ms.store(300, Ordering::SeqCst);
    let (result, events, took) = lab.install_with_helper(quick(), |lab| {
        let (outcome, _) = lab.run_helper(vec![Act::Install], Health::Immediately, Faults::none());
        // The helper gave up waiting: nothing was installed.
        assert!(
            matches!(outcome, Ok(Outcome::Failed(FailureKind::Prepare))),
            "{outcome:?}"
        );
    });
    assert_eq!(result, Err(InstallError::Reverted));
    assert_eq!(events.last(), Some(&InstallEvent::Restarting));
    assert_eq!(lab.phase(), JournalPhase::Failed);
    assert!(took < Duration::from_secs(30), "{took:?}");
    lab.assert_old();
    lab.assert_user_data_untouched();
    lab.assert_clean(&tx);
    // The outcome was shown now; it is not shown again, and the transaction is closed.
    assert!(startup::unreported_outcome(&lab.area).is_none());
    // (The core still applies its own retry delay to the same version.)
    assert_eq!(
        lab.staging.begin(&offer(), OLD).unwrap_err(),
        Failure::Blocked
    );
    // F-1: the exit that was queued for the application that could not leave is
    // void now. When its (blocked) UI thread finally runs it, nothing happens.
    let requests = lab.exit_requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].tx_id(), &tx);
    assert!(
        !requests[0].still_wanted(),
        "a late exit would close an application whose update was abandoned"
    );
}

#[test]
fn f1_an_exit_request_is_void_for_every_outcome_that_is_not_a_success() {
    // Helper never ran (abandoned), restore declared broken (the helper that died mid-way is\n    // covered in its own test).
    for case in ["never-ran", "broken"] {
        let lab = Lab::new();
        let tx = lab.stage();
        let (result, _, _) = match case {
            "never-ran" => lab.install_with_helper(quick(), |_| {}),
            _ => lab.install_with_helper(quick(), |lab| {
                std::fs::write(
                    lab.update_dir()
                        .join(format!("recovery-{}.json", tx.as_str())),
                    serde_json::to_vec(&serde_json::json!({
                        "tx_id": tx.as_str(),
                        "restore_runs": 3,
                        "installer_retry_used": true,
                        "broken": true
                    }))
                    .unwrap(),
                )
                .unwrap();
            }),
        };
        assert!(result.is_err(), "{case}: {result:?}");
        let requests = lab.exit_requests.lock().unwrap();
        assert!(
            requests.iter().all(|request| !request.still_wanted()),
            "{case}: a queued exit would still run"
        );
    }
}

#[test]
fn f1_an_exit_request_belongs_to_one_transaction_and_to_the_live_phases() {
    let lab = Lab::new();
    let tx = lab.stage();
    let path = lab.area.journal_path();
    // A request for another transaction is never wanted, whatever the journal says.
    let other = TxId::new("ffffffffffffffffffffffffffffffff").unwrap();
    assert!(!ExitRequest::new(&other, path.clone()).still_wanted());
    // For this transaction it is wanted only while the update is really under way.
    let request = ExitRequest::new(&tx, path.clone());
    assert!(!request.still_wanted(), "Verified: not handed over yet");
    lab.set_phase_for_test(JournalPhase::WaitingForExit);
    assert!(request.still_wanted());
    // The helper gave up: the same journal call the real code uses.
    let mut journal = Journal::read(&path).unwrap().unwrap();
    journal
        .fail(FailureKind::Prepare, super::host::unix_now())
        .unwrap();
    journal.write_atomic(&path).unwrap();
    assert_eq!(lab.phase(), JournalPhase::Failed);
    assert!(!request.still_wanted(), "the helper gave up");
    // Cancelled by the adapter: void even while the journal still looks active.
    let fresh = Lab::new();
    let tx2 = fresh.stage();
    fresh.set_phase_for_test(JournalPhase::WaitingForExit);
    let live = ExitRequest::new(&tx2, fresh.area.journal_path());
    assert!(live.still_wanted());
    live.cancel();
    assert!(!live.still_wanted());
    // A missing journal never keeps a conditional request alive.
    std::fs::remove_file(&path).unwrap();
    assert!(!ExitRequest::new(&tx, path).still_wanted());
    // After the new version is healthy the old process must go whatever the journal says.
    assert!(ExitRequest::unconditional(&tx).still_wanted());
}

#[test]
fn p2_a_helper_that_never_runs_times_out_in_a_confirmed_reverted() {
    let lab = Lab::new();
    let tx = lab.stage();
    // The helper process was "started" but never takes its lock.
    let (result, _, took) = lab.install_with_helper(quick(), |_| {});
    assert_eq!(result, Err(InstallError::Reverted));
    assert_eq!(lab.phase(), JournalPhase::Failed);
    assert_eq!(lab.journal().failure, Some(FailureKind::Prepare));
    assert!(took < Duration::from_secs(30), "{took:?}");
    lab.assert_old();
    lab.assert_clean(&tx);
    // A helper that starts after the transaction was closed does nothing.
    let (outcome, _) = lab.run_helper(vec![Act::Install], Health::Immediately, Faults::none());
    assert!(outcome.is_err(), "{outcome:?}");
    lab.assert_old();
}

#[test]
fn p2_a_helper_that_dies_mid_setup_is_unconfirmed_and_blocks_a_second_update() {
    let lab = Lab::new();
    lab.stage();
    let (result, _, took) = lab.install_with_helper(quick(), |lab| {
        // Killed right after Setup replaced part of the files (point 3).
        let (outcome, _) = lab.run_helper(
            vec![Act::Partial(5)],
            Health::Immediately,
            Faults::crash_at(3),
        );
        assert!(matches!(outcome, Err(TxError::Crashed)), "{outcome:?}");
    });
    assert_eq!(result, Err(InstallError::Unconfirmed));
    assert!(took < Duration::from_secs(30), "{took:?}");
    // The transaction is still active: no second update can begin ...
    assert_eq!(lab.phase(), JournalPhase::Installing);
    assert_eq!(lab.staging.begin(&offer(), OLD).unwrap_err(), Failure::Busy);
    // F-1: the exit asked for in this attempt is void, a late UI thread does not run it.
    assert!(
        lab.exit_requests
            .lock()
            .unwrap()
            .iter()
            .all(|r| !r.still_wanted())
    );
    // ... until the next start recovers it and the files are exactly the old ones.
    assert_eq!(lab.restart_application(NEW), Startup::HandedOver);
    let (outcome, _) = lab.run_helper(vec![], Health::Immediately, Faults::none());
    assert_eq!(outcome.unwrap(), Outcome::RolledBack);
    lab.assert_old();
    lab.assert_user_data_untouched();
}

/// Time that only moves when the wait pauses: the bound is exact and does not
/// depend on how fast or loaded the machine is.
struct VirtualClock {
    now: Mutex<Duration>,
    pauses: AtomicU32,
}

impl VirtualClock {
    fn new() -> Arc<VirtualClock> {
        Arc::new(VirtualClock {
            now: Mutex::new(Duration::ZERO),
            pauses: AtomicU32::new(0),
        })
    }
}

impl WaitClock for VirtualClock {
    fn elapsed(&self) -> Duration {
        *self.now.lock().unwrap()
    }
    fn pause(&self, duration: Duration) {
        *self.now.lock().unwrap() += duration;
        self.pauses.fetch_add(1, Ordering::SeqCst);
        // Yield so a helper thread is not starved; no real time is waited.
        std::thread::yield_now();
    }
}

#[test]
fn p2_a_helper_that_hangs_cannot_keep_restarting_forever() {
    let lab = Lab::new();
    lab.stage();
    let clock = VirtualClock::new();
    let policy = WaitPolicy {
        total: Duration::from_secs(90),
        poll: Duration::from_millis(250),
        helper_grace: Duration::from_secs(20),
        clock: clock.clone(),
    };
    let (result, _, _) = lab.install_with_helper(policy, |lab| {
        // Alive (owns `helper.lock`) and never finishing: it holds the lock
        // until the application side has given up.
        // The application side probes the same lock now and then, so a try can
        // meet that probe: retry until it is ours.
        let _alive = loop {
            if let Some(lock) = lab.area.try_helper_lock().unwrap() {
                break lock;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let until = Instant::now() + Duration::from_secs(60);
        while !lab.install_returned.load(Ordering::SeqCst) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    assert_eq!(result, Err(InstallError::Unconfirmed));
    // The exact upper bound: the wait ended after the configured total and
    // not one poll later, and it read the journal once per poll.
    let elapsed = clock.elapsed();
    assert!(
        elapsed >= Duration::from_secs(90)
            && elapsed < Duration::from_secs(90) + Duration::from_millis(250),
        "virtual time spent: {elapsed:?}"
    );
    assert_eq!(clock.pauses.load(Ordering::SeqCst), 360);
    // Still active: it blocks a second update and is recovered at the next start.
    assert_eq!(lab.phase(), JournalPhase::WaitingForExit);
    assert_eq!(lab.staging.begin(&offer(), OLD).unwrap_err(), Failure::Busy);
}

#[test]
fn p2_a_restore_that_was_declared_broken_is_unconfirmed() {
    let lab = Lab::new();
    let tx = lab.stage();
    let (result, _, took) = lab.install_with_helper(quick(), |lab| {
        // The helper reports a rollback it could not complete.
        std::fs::write(
            lab.update_dir()
                .join(format!("recovery-{}.json", tx.as_str())),
            serde_json::to_vec(&serde_json::json!({
                "tx_id": tx.as_str(),
                "restore_runs": 3,
                "installer_retry_used": true,
                "broken": true
            }))
            .unwrap(),
        )
        .unwrap();
        let mut journal = lab.journal();
        journal.advance(JournalPhase::Installing, NOW).unwrap();
        journal.fail(FailureKind::Install, NOW).unwrap();
        journal.write_atomic(&lab.area.journal_path()).unwrap();
    });
    assert_eq!(result, Err(InstallError::Unconfirmed));
    assert!(took < Duration::from_secs(30), "{took:?}");
    assert_eq!(
        lab.phase(),
        JournalPhase::RollingBack,
        "kept for the next start"
    );
}
