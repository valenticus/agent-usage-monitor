//! F9.5e: the Portable channel through the **application side** (`WindowsInstallerAdapter` with a
//! Portable target, `WindowsStaging`, start-up recovery) and the **helper side** (`Engine`), on
//! one real disposable file tree: a portable folder with the five files of a version, the update
//! area, the staged ZIP held open, the hidden `_aum-update`, the sidecar, the journal and the
//! locks. The F9.2 signature check is a stand-in (core tests it); everything that moves files,
//! the strict ZIP reader, the gate of the folder and the hash checks are the real ones.
//!
//! Nothing here touches the installed application, the real registry or the user's settings.

use std::collections::BTreeMap;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_usage_monitor_core::update::{
    Channel, Fact, FailureKind, Journal, JournalPhase, TxId, expected_staged_name,
};

use super::super::adapter::{
    AdapterEnv, ExitRequest, PortableTarget, RealClock, Target, WaitPolicy, WindowsInstallerAdapter,
};
use super::super::backup::Faults;
use super::super::engine::{
    Authorizer, Engine, Host, NotReady, Outcome, Relauncher, TxError, recovery_marked_broken,
    report_health_in,
};
use super::super::fsx::PinnedDir;
use super::super::lock::UpdateArea;
use super::super::portable_ops::tests::{version_files, zip_of};
use super::super::portable_ops::{
    HIDDEN_DIR, PackageAuthorization, PackageSource, PortableChecks, PortableLayout, PortableOps,
};
use super::super::setup_runner::HeldInstaller;
use super::super::staging::{STAGING_DIR, WindowsStaging};
use super::super::startup::{self, Startup};
use super::*;
use crate::portable_channel::APP_EXE;
use crate::update_service::{
    Failure, InstallError, InstallEvent, InstallerAdapter, OfferInfo, SignedBundle, StagingPolicy,
};

const OLD: &str = "0.4.1";
const NEW: &str = "0.5.0";
const NOW: i64 = 1_000_000;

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

fn tx_id(counter: u32) -> TxId {
    TxId::new(&format!("{counter:032x}")).unwrap()
}

struct Allow;
impl Authorizer for Allow {
    fn recheck(&mut self) -> Result<(), String> {
        Ok(())
    }
}

struct Lost;
impl Authorizer for Lost {
    fn recheck(&mut self) -> Result<(), String> {
        Err("the signed offer is no longer valid".to_string())
    }
}

struct TestPackage(Vec<u8>);

impl PackageSource for TestPackage {
    fn read(&self) -> Result<Vec<u8>, String> {
        Ok(self.0.clone())
    }

    fn authorization(&self) -> Result<PackageAuthorization, String> {
        Ok(PackageAuthorization {
            channel: Channel::WindowsPortable,
            version: NEW.to_string(),
            size: self.0.len() as u64,
            sha256: super::super::fsx::sha256_hex(&self.0),
        })
    }
}

struct TestHost {
    running: Arc<AtomicBool>,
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
        Duration::from_millis(300)
    }
}

/// The checks of the real gate (marker, files, volume, rename right) with a short hash budget.
struct RealChecks;
impl PortableChecks for RealChecks {
    fn folder(
        &self,
        exe: &Path,
        version: &str,
    ) -> Result<crate::portable_channel::PortableMarker, String> {
        super::super::portable_ops::SystemChecks {
            hash_budget: Duration::from_secs(20),
        }
        .folder(exe, version)
    }
    fn live_hashes(
        &self,
        dir: &Path,
        marker: &crate::portable_channel::PortableMarker,
    ) -> crate::portable_channel::HashCheck {
        crate::portable_channel::verify_hashes(dir, marker, Duration::from_secs(20))
    }
    fn free_bytes(&self, dir: &Path) -> Option<u64> {
        crate::portable_channel::free_bytes_available(dir)
    }
    fn cleanup_pause(&self) -> Duration {
        Duration::ZERO
    }
}

#[derive(Clone, Copy)]
enum Health {
    Immediately,
    Never,
}

/// Starts the "application": the first start after an installation is the NEW version.
struct LabLauncher {
    mode: Health,
    area: UpdateArea,
    launches: Arc<Mutex<Vec<Vec<String>>>>,
    args: Vec<String>,
}

impl Relauncher for LabLauncher {
    fn launch(&mut self) -> Result<(), String> {
        let first = {
            let mut launches = self.launches.lock().unwrap();
            launches.push(self.args.clone());
            launches.len() == 1
        };
        if first && matches!(self.mode, Health::Immediately) {
            report_health_in(&self.area, NEW).map_err(|e| format!("{e:?}"))?;
        }
        Ok(())
    }
    fn alive(&mut self) -> bool {
        true
    }
    fn stop(&mut self) {}
}

fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in read.flatten() {
            let path = entry.path();
            let name = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                out.insert(format!("{name}/"), Vec::new());
                walk(base, &path, out);
            } else {
                out.insert(name, std::fs::read(&path).unwrap_or_default());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

struct Lab {
    _dir: tempfile::TempDir,
    portable: PathBuf,
    area: UpdateArea,
    old: BTreeMap<String, Vec<u8>>,
    new: BTreeMap<String, Vec<u8>>,
    running: Arc<AtomicBool>,
    carry_bridge: bool,
    spawned: Arc<Mutex<Vec<TxId>>>,
    spawn_fails: Arc<AtomicBool>,
    exits: Arc<AtomicU32>,
    exit_requests: Arc<Mutex<Vec<ExitRequest>>>,
    launches: Arc<Mutex<Vec<Vec<String>>>>,
    staging: WindowsStaging,
    before: BTreeMap<String, Vec<u8>>,
}

impl Lab {
    fn new(carry_bridge: bool) -> Lab {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let portable = root.join("Портативна AUM");
        let update = root.join("data").join("update");
        std::fs::create_dir_all(&portable).unwrap();
        std::fs::create_dir_all(update.join(STAGING_DIR)).unwrap();
        let old = version_files(OLD, "old");
        let new = version_files(NEW, "new");
        for (name, data) in &old {
            std::fs::write(portable.join(name), data).unwrap();
        }
        std::fs::write(portable.join("my-notes.txt"), "mine").unwrap();
        std::fs::write(
            root.join("data").join("settings.json"),
            "{\"language\":\"uk\"}",
        )
        .unwrap();
        let area = UpdateArea::new(update);
        let next = Arc::new(AtomicU32::new(1));
        let before = tree(&portable);
        Lab {
            staging: WindowsStaging::with(
                area.clone(),
                Box::new(|| NOW),
                Box::new(move || tx_id(next.fetch_add(1, Ordering::SeqCst))),
            ),
            _dir: dir,
            portable,
            area,
            old,
            new,
            running: Arc::new(AtomicBool::new(true)),
            carry_bridge,
            spawned: Arc::new(Mutex::new(Vec::new())),
            spawn_fails: Arc::new(AtomicBool::new(false)),
            exits: Arc::new(AtomicU32::new(0)),
            exit_requests: Arc::new(Mutex::new(Vec::new())),
            launches: Arc::new(Mutex::new(Vec::new())),
            before,
        }
    }

    fn settings_path(&self) -> PathBuf {
        self.area.root().parent().unwrap().join("settings.json")
    }

    /// The download left a `Verified` Portable transaction with the staged ZIP.
    fn stage(&self) -> TxId {
        let staging = self.staging_for_portable();
        let name = staging.begin(&offer(), OLD).unwrap();
        std::fs::write(
            self.area.root().join(STAGING_DIR).join(name.as_str()),
            zip_of(&self.new),
        )
        .unwrap();
        staging.verified(&bundle()).unwrap();
        self.journal().tx_id
    }

    fn staging_for_portable(&self) -> WindowsStaging {
        let counter = Arc::new(AtomicU32::new(1));
        WindowsStaging::with(
            self.area.clone(),
            Box::new(|| NOW),
            Box::new(move || tx_id(counter.fetch_add(1, Ordering::SeqCst))),
        )
        .with_channel(Channel::WindowsPortable)
    }

    fn target(&self) -> PortableTarget {
        let layout = self
            .journal_opt()
            .and_then(|journal| read_target(&self.area, &journal))
            .and_then(|target| {
                PortableLayout::bind(PathBuf::from(target.dir), target.identity).ok()
            })
            .unwrap_or_else(|| PortableLayout::capture(self.portable.clone()).unwrap());
        PortableTarget {
            layout,
            checks: Box::new(|| Box::new(RealChecks)),
            carry_bridge: self.carry_bridge,
        }
    }

    fn env(&self, authorized: bool) -> AdapterEnv {
        let running = self.running.clone();
        let spawned = self.spawned.clone();
        let spawn_fails = self.spawn_fails.clone();
        let exits = self.exits.clone();
        let exit_requests = self.exit_requests.clone();
        let running_for_exit = self.running.clone();
        AdapterEnv {
            area: self.area.clone(),
            target: Target::Portable(self.target()),
            host: Box::new(move || {
                Box::new(TestHost {
                    running: running.clone(),
                })
            }),
            authorizer: Box::new(move |journal, held| {
                if authorized {
                    held.lock()
                        .unwrap()
                        .set_test_verified_artifact(journal.channel, journal.to_version.clone());
                    Box::new(Allow)
                } else {
                    Box::new(Lost)
                }
            }),
            spawn_helper: Box::new(move |tx| {
                if spawn_fails.load(Ordering::SeqCst) {
                    return Err("cannot start the helper".to_string());
                }
                spawned.lock().unwrap().push(tx.clone());
                Ok(())
            }),
            exit_app: Box::new(move |request| {
                exit_requests.lock().unwrap().push(request);
                exits.fetch_add(1, Ordering::SeqCst);
                running_for_exit.store(false, Ordering::SeqCst);
            }),
            faults: Box::new(Faults::none),
            wait: None,
        }
    }

    fn adapter(&self) -> WindowsInstallerAdapter {
        WindowsInstallerAdapter::with_ready(self.env(true), true)
    }

    fn install(&self) -> (Result<(), InstallError>, Vec<InstallEvent>) {
        let mut events = Vec::new();
        let result = self.adapter().install(&offer(), &mut |e| events.push(e));
        (result, events)
    }

    fn journal(&self) -> Journal {
        Journal::read(&self.area.journal_path()).unwrap().unwrap()
    }

    fn hidden(&self) -> PathBuf {
        self.portable.join(HIDDEN_DIR)
    }

    fn live(&self) -> BTreeMap<String, Vec<u8>> {
        self.old
            .keys()
            .filter_map(|name| {
                std::fs::read(self.portable.join(name))
                    .ok()
                    .map(|b| (name.clone(), b))
            })
            .collect()
    }

    fn is_old(&self) -> bool {
        self.live() == self.old
    }

    fn is_new(&self) -> bool {
        self.live() == self.new
    }

    fn sidecar(&self, tx: &TxId) -> PathBuf {
        self.area.root().join(target_name(tx))
    }

    /// The helper process: reads its target from the sidecar, waits for the application to be
    /// gone, then works (the same `Engine::run_helper`; only the authorization is a stand-in).
    fn run_helper(&self, health: Health, faults: Faults) -> (Result<Outcome, TxError>, u32) {
        let package = TestPackage(zip_of(&self.new));
        let mut auth = Allow;
        self.run_helper_with(health, faults, &package, &mut auth)
    }

    fn run_helper_with(
        &self,
        health: Health,
        mut faults: Faults,
        package: &dyn PackageSource,
        auth: &mut dyn Authorizer,
    ) -> (Result<Outcome, TxError>, u32) {
        let journal = self.journal();
        let target = read_target(&self.area, &journal).expect("a bound sidecar");
        let layout =
            PortableLayout::bind(PathBuf::from(&target.dir), target.identity.clone()).unwrap();
        let mut launcher = LabLauncher {
            mode: health,
            area: self.area.clone(),
            launches: self.launches.clone(),
            args: relaunch_arguments(&target),
        };
        let host = TestHost {
            running: self.running.clone(),
        };
        let checks = RealChecks;
        let outcome = Engine {
            area: &self.area,
            ops: Box::new(PortableOps::new(&layout, package, &checks)),
            auth,
            host: &host,
            launcher: &mut launcher,
            faults: &mut faults,
        }
        .run_helper();
        settle(&self.area, &layout, &checks, &journal.tx_id);
        (outcome, faults.points_seen())
    }

    fn interrupt_after_executables_swapped(&self) -> Journal {
        let mut journal = self.journal();
        journal.advance(JournalPhase::Installing, NOW).unwrap();
        journal.write_atomic(&self.area.journal_path()).unwrap();
        let target = read_target(&self.area, &journal).expect("a bound sidecar");
        let layout = PortableLayout::bind(PathBuf::from(target.dir), target.identity).unwrap();
        let root = PinnedDir::open(&layout.dir).unwrap();
        let tx = root
            .open_subdir(HIDDEN_DIR)
            .unwrap()
            .open_subdir(journal.tx_id.as_str())
            .unwrap();
        let new = tx.open_subdir("new").unwrap();
        let old = tx.open_subdir("old").unwrap();
        // Match the production swap prefix: leave the old marker live so recovery sees a mixed
        // state, not a completed target release.
        for name in [crate::portable_channel::BRIDGE_EXE, APP_EXE] {
            root.rename_file_to(name, &old, name).unwrap();
            new.rename_file_to(name, &root, name).unwrap();
        }
        journal
    }

    fn assert_old_and_clean(&self) {
        assert!(self.is_old(), "the old files are back");
        assert_eq!(tree(&self.portable), self.before, "the folder is as before");
    }

    fn recover(&self, running_version: &str, needs_recovery: bool) -> Startup {
        let mut env = self.env(true);
        if let Some(journal) = self.journal_opt()
            && let Some(target) = read_target(&self.area, &journal)
        {
            let layout =
                PortableLayout::bind(PathBuf::from(&target.dir), target.identity.clone()).unwrap();
            env.target = Target::Portable(PortableTarget {
                layout,
                checks: Box::new(|| Box::new(RealChecks)),
                carry_bridge: target.enable_claude_bridge,
            });
        }
        startup::recover_at_start(&env, needs_recovery, running_version)
    }

    fn journal_opt(&self) -> Option<Journal> {
        Journal::read(&self.area.journal_path()).unwrap()
    }
}

/// Holds `path` open without delete sharing: a rename or delete of it fails.
fn hold(path: &Path) -> std::fs::File {
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(path)
        .unwrap()
}

// ------------------------------------------------------------------ the full cycle

#[test]
fn a_portable_update_runs_through_the_whole_architecture_and_leaves_no_trace() {
    let lab = Lab::new(false);
    let tx = lab.stage();
    assert_eq!(
        lab.journal().channel,
        Channel::WindowsPortable,
        "staging is channel aware"
    );
    let (result, events) = lab.install();
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(
        events,
        vec![
            InstallEvent::Preparing,
            InstallEvent::Installing,
            InstallEvent::Restarting
        ]
    );
    assert_eq!(lab.journal().phase, JournalPhase::WaitingForExit);
    assert!(
        lab.sidecar(&tx).exists(),
        "the target is bound to the transaction"
    );
    assert!(lab.is_old(), "the application side replaces nothing");
    assert_eq!(lab.exits.load(Ordering::SeqCst), 1);
    assert!(lab.exit_requests.lock().unwrap()[0].still_wanted());

    let (outcome, _) = lab.run_helper(Health::Immediately, Faults::none());
    assert_eq!(outcome.unwrap(), Outcome::Healthy);
    assert!(lab.is_new());
    assert!(!lab.hidden().exists(), "the hidden folder is gone");
    assert!(!lab.sidecar(&tx).exists(), "the sidecar goes with it");
    assert_eq!(lab.journal().phase, JournalPhase::Healthy);
    assert_eq!(
        std::fs::read_to_string(lab.portable.join("my-notes.txt")).unwrap(),
        "mine"
    );
    assert_eq!(
        std::fs::read_to_string(lab.settings_path()).unwrap(),
        "{\"language\":\"uk\"}",
        "the user's settings are never touched"
    );
    // Without an explicit flag nothing at all is passed to the new application.
    assert_eq!(*lab.launches.lock().unwrap(), vec![Vec::<String>::new()]);
}

#[test]
fn only_an_explicit_bridge_flag_is_carried_to_the_restarted_application() {
    for carry in [false, true] {
        let lab = Lab::new(carry);
        lab.stage();
        lab.install().0.unwrap();
        let target = read_target(&lab.area, &lab.journal()).unwrap();
        assert_eq!(target.enable_claude_bridge, carry);
        let expected: Vec<String> = if carry {
            vec!["--enable-claude-bridge".to_string()]
        } else {
            Vec::new()
        };
        assert_eq!(relaunch_arguments(&target), expected);
        let (outcome, _) = lab.run_helper(Health::Immediately, Faults::none());
        assert_eq!(outcome.unwrap(), Outcome::Healthy);
        assert_eq!(*lab.launches.lock().unwrap(), vec![expected]);
        assert_eq!(
            std::fs::read_to_string(lab.settings_path()).unwrap(),
            "{\"language\":\"uk\"}"
        );
    }
}

#[test]
fn the_real_launcher_passes_exactly_the_given_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("args.txt");
    let cmd = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32")
        .join("cmd.exe");
    let args = vec![
        "/C".to_string(),
        "echo".to_string(),
        "--enable-claude-bridge".to_string(),
        ">".to_string(),
        out.to_string_lossy().into_owned(),
    ];
    let mut launcher = ProcessLauncher::with_args(cmd, args);
    launcher.launch().unwrap();
    for _ in 0..100 {
        if out.exists() && !std::fs::read(&out).unwrap().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    launcher.stop();
    assert_eq!(
        std::fs::read_to_string(&out).unwrap().trim(),
        "--enable-claude-bridge"
    );
}

// ---------------------------------------------------------------- handoff and refusals

#[test]
fn a_helper_that_cannot_start_reverts_and_leaves_nothing_behind() {
    let lab = Lab::new(false);
    let tx = lab.stage();
    lab.spawn_fails.store(true, Ordering::SeqCst);
    let (result, _) = lab.install();
    assert_eq!(result, Err(InstallError::Reverted));
    assert_eq!(lab.journal().phase, JournalPhase::Failed);
    lab.assert_old_and_clean();
    assert!(!lab.sidecar(&tx).exists());
    assert_eq!(
        lab.exits.load(Ordering::SeqCst),
        0,
        "the application was not asked to exit"
    );
}

#[test]
fn a_lost_authorization_stops_the_update_before_any_file_is_touched() {
    let lab = Lab::new(false);
    let tx = lab.stage();
    let adapter = WindowsInstallerAdapter::with_ready(lab.env(false), true);
    let result = adapter.install(&offer(), &mut |_| {});
    assert_eq!(result, Err(InstallError::Reverted));
    lab.assert_old_and_clean();
    assert!(!lab.sidecar(&tx).exists());
    assert!(lab.spawned.lock().unwrap().is_empty());
}

#[test]
fn a_transaction_of_another_channel_is_never_adopted_by_the_portable_adapter() {
    let lab = Lab::new(false);
    // An installer transaction in the journal.
    let installer =
        WindowsStaging::with(lab.area.clone(), Box::new(|| NOW), Box::new(|| tx_id(77)));
    let name = installer.begin(&offer(), OLD).unwrap();
    std::fs::write(lab.area.root().join(STAGING_DIR).join(name.as_str()), b"x").unwrap();
    installer.verified(&bundle()).unwrap();
    let (result, _) = lab.install();
    assert_eq!(result, Err(InstallError::Reverted));
    assert!(lab.spawned.lock().unwrap().is_empty());
    assert!(!lab.hidden().exists());
}

#[test]
fn a_helper_that_never_shows_up_ends_the_wait_instead_of_restarting_forever() {
    let lab = Lab::new(false);
    let tx = lab.stage();
    let mut env = lab.env(true);
    env.wait = Some(WaitPolicy {
        total: Duration::from_secs(5),
        poll: Duration::from_millis(5),
        helper_grace: Duration::from_millis(50),
        clock: RealClock::start(),
    });
    let adapter = WindowsInstallerAdapter::with_ready(env, true);
    let started = std::time::Instant::now();
    let result = adapter.install(&offer(), &mut |_| {});
    assert_eq!(
        result,
        Err(InstallError::Reverted),
        "nothing was replaced: confirmed"
    );
    assert!(started.elapsed() < Duration::from_secs(4), "bounded");
    lab.assert_old_and_clean();
    assert!(!lab.sidecar(&tx).exists());
    // The exit request that may still be queued on the UI thread is void now (F-1).
    assert!(!lab.exit_requests.lock().unwrap()[0].still_wanted());
}

// ------------------------------------------------------- health timeout and rollback

#[test]
fn a_new_version_that_never_reports_health_is_rolled_back_and_cleaned() {
    let lab = Lab::new(true);
    let tx = lab.stage();
    lab.install().0.unwrap();
    let (outcome, _) = lab.run_helper(Health::Never, Faults::none());
    assert_eq!(outcome.unwrap(), Outcome::RolledBack);
    assert!(lab.is_old());
    assert_eq!(lab.journal().phase, JournalPhase::RolledBack);
    // The next start of the (old) application reports and cleans up.
    assert_eq!(lab.recover(OLD, false), Startup::Continue);
    lab.assert_old_and_clean();
    assert!(!lab.sidecar(&tx).exists());
    // The old version came back with the same single explicit flag.
    let launches = lab.launches.lock().unwrap().clone();
    assert!(
        launches
            .iter()
            .all(|args| args == &vec!["--enable-claude-bridge".to_string()])
    );
}

// --------------------------------------------- helper crash, start-up recovery, repeats

#[test]
fn a_helper_killed_at_every_point_is_recovered_by_the_next_start_without_a_mixed_pair() {
    // Count the numbered points of one clean run.
    let points = {
        let lab = Lab::new(false);
        lab.stage();
        lab.install().0.unwrap();
        lab.run_helper(Health::Immediately, Faults::none()).1
    };
    assert!(points > 3, "the run has several crash points ({points})");
    for step in 1..=points {
        let lab = Lab::new(false);
        let tx = lab.stage();
        lab.install().0.unwrap();
        let (first, _) = lab.run_helper(Health::Never, Faults::crash_at(step));
        assert!(
            matches!(first, Err(TxError::Crashed)) || first.is_ok(),
            "step {step}: {first:?}"
        );
        // The application starts again (it is the old or the new one, never mixed) and a
        // helper is handed the recovery, repeatedly, until the transaction is closed.
        for round in 0..6 {
            let journal = lab.journal();
            if journal.phase.is_terminal() {
                break;
            }
            lab.running.store(false, Ordering::SeqCst);
            let startup = lab.recover(OLD, true);
            if startup == Startup::HandedOver {
                let _ = lab.run_helper(Health::Never, Faults::none());
            }
            assert!(round < 5, "step {step}: recovery did not converge");
        }
        let journal = lab.journal();
        assert!(
            journal.phase.is_terminal(),
            "step {step}: {:?}",
            journal.phase
        );
        // Every file of the pair is of one version, and it is the old one (the new never
        // became healthy in this scenario).
        assert!(lab.is_old(), "step {step}: the old version is back");
        assert_eq!(lab.recover(OLD, false), Startup::Continue);
        assert!(!lab.hidden().exists(), "step {step}: cleaned up");
        assert!(!lab.sidecar(&tx).exists(), "step {step}: sidecar gone");
        assert_eq!(
            std::fs::read_to_string(lab.portable.join("my-notes.txt")).unwrap(),
            "mine"
        );
    }
}

#[test]
fn a_second_start_while_the_helper_is_alive_does_not_start_another_one() {
    let lab = Lab::new(false);
    let tx = lab.stage();
    lab.install().0.unwrap();
    // The helper holds its lock: the start-up recovery only continues (the gate says no recovery).
    let _helper = lab.area.try_helper_lock().unwrap().unwrap();
    assert_eq!(lab.recover(OLD, false), Startup::Continue);
    assert!(
        lab.spawned.lock().unwrap().len() == 1,
        "only the original hand-over: {:?}",
        lab.spawned.lock().unwrap()
    );
    assert_eq!(lab.journal().tx_id, tx);
}

// ----------------------------------------- repeated cleanup, leftovers, authority (DP-6)

#[test]
fn a_cleanup_that_could_not_finish_is_retried_at_the_next_start() {
    let lab = Lab::new(false);
    let tx = lab.stage();
    lab.install().0.unwrap();
    // The old bridge image is still held while the helper finishes: its backup cannot go yet.
    let (outcome, _) = lab.run_helper(Health::Immediately, Faults::none());
    assert_eq!(outcome.unwrap(), Outcome::Healthy);
    assert!(lab.is_new());
    // Re-create the pending state: a finished transaction whose folder is still there, locked.
    let tx_dir = lab.hidden().join(tx.as_str());
    std::fs::create_dir_all(tx_dir.join("old")).unwrap();
    let locked = tx_dir
        .join("old")
        .join("agent-usage-monitor-claude-bridge.exe");
    std::fs::write(&locked, b"old image").unwrap();
    let lock = hold(&locked);
    // A sidecar that has to survive until the folder is gone.
    write_target(&lab.env(true), &lab.journal()).unwrap();
    let journal = lab.journal();
    let target = lab.target();
    let checks = RealChecks;
    let ops = PortableOps::new(&target.layout, &NoPackage, &checks);
    assert!(ops.foreign_leftovers(&journal).unwrap().is_empty());
    assert_eq!(lab.recover(NEW, false), Startup::Continue);
    assert!(
        tx_dir.exists(),
        "still locked: not removed, not reported as done"
    );
    assert!(lab.sidecar(&tx).exists(), "the retry is remembered");
    assert!(read_target(&lab.area, &journal).is_some());
    assert_eq!(startup::journal(&lab.area).unwrap().tx_id, tx);
    drop(lock);
    assert_eq!(lab.recover(NEW, false), Startup::Continue);
    assert!(!lab.hidden().exists(), "removed at the retry");
    assert!(!lab.sidecar(&tx).exists());
}

#[test]
fn helper_authorization_refusal_in_waiting_for_exit_closes_as_failed_without_a_recovery_loop() {
    let lab = Lab::new(false);
    lab.stage();
    lab.install().0.unwrap();
    assert_eq!(lab.journal().phase, JournalPhase::WaitingForExit);
    let package = TestPackage(zip_of(&lab.new));
    let mut auth = Lost;

    let (result, _) = lab.run_helper_with(Health::Immediately, Faults::none(), &package, &mut auth);

    assert_eq!(result.unwrap(), Outcome::Failed(FailureKind::Prepare));
    assert_eq!(lab.journal().phase, JournalPhase::Failed);
    lab.assert_old_and_clean();
    assert_eq!(lab.recover(OLD, true), Startup::Continue);
    assert_eq!(lab.recover(OLD, true), Startup::Continue);
}

#[test]
fn a_missing_authorizer_in_waiting_for_exit_closes_as_failed() {
    let lab = Lab::new(false);
    lab.stage();
    lab.install().0.unwrap();
    let mut auth = NotReady;

    let (result, _) =
        lab.run_helper_with(Health::Immediately, Faults::none(), &NoPackage, &mut auth);

    assert_eq!(result.unwrap(), Outcome::Failed(FailureKind::Prepare));
    assert_eq!(lab.journal().phase, JournalPhase::Failed);
    lab.assert_old_and_clean();
}

#[test]
fn a_missing_staged_zip_after_interruption_still_restores_the_verified_old_files() {
    let lab = Lab::new(false);
    lab.stage();
    lab.install().0.unwrap();
    let journal = lab.interrupt_after_executables_swapped();
    let staged =
        expected_staged_name(journal.channel, &journal.to_version, &journal.tx_id).unwrap();
    std::fs::remove_file(lab.area.root().join(STAGING_DIR).join(staged.as_str())).unwrap();
    let mut auth = NotReady;

    let (result, _) =
        lab.run_helper_with(Health::Immediately, Faults::none(), &NoPackage, &mut auth);

    assert_eq!(result.unwrap(), Outcome::RolledBack);
    assert_eq!(lab.journal().phase, JournalPhase::RolledBack);
    assert!(lab.is_old(), "verified old files were restored");
}

#[test]
fn rollback_after_new_package_revocation_does_not_recheck_install_authorization() {
    let lab = Lab::new(false);
    lab.stage();
    lab.install().0.unwrap();
    lab.interrupt_after_executables_swapped();
    let mut auth = Lost;

    let (result, _) =
        lab.run_helper_with(Health::Immediately, Faults::none(), &NoPackage, &mut auth);

    assert_eq!(result.unwrap(), Outcome::RolledBack);
    assert_eq!(lab.journal().phase, JournalPhase::RolledBack);
    assert!(lab.is_old(), "verified old files were restored");
}

#[test]
fn a_failed_target_bind_is_unconfirmed_non_destructive_and_non_repeating_in_the_helper() {
    let lab = Lab::new(false);
    lab.stage();
    lab.install().0.unwrap();
    let journal = lab.journal();
    let sidecar_path = lab.sidecar(&journal.tx_id);
    let mut sidecar: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&sidecar_path).unwrap()).unwrap();
    sidecar["identity"]["directory"]["file_index"] = serde_json::json!(u64::MAX);
    std::fs::write(&sidecar_path, serde_json::to_vec(&sidecar).unwrap()).unwrap();
    let before = tree(&lab.portable);

    assert_eq!(
        super::run_helper(&lab.area, lab.area.root(), &journal)
            .unwrap()
            .unwrap(),
        Outcome::Broken
    );
    assert!(recovery_marked_broken(&lab.area, &journal.tx_id));
    assert_eq!(lab.journal().phase, JournalPhase::WaitingForExit);
    assert_eq!(
        tree(&lab.portable),
        before,
        "failed bind touched no target files"
    );
    assert_eq!(lab.recover(OLD, true), Startup::Continue);
    assert_eq!(lab.recover(OLD, true), Startup::Continue);
}

#[test]
fn leftovers_without_an_authoritative_journal_are_never_deleted_or_restored() {
    let lab = Lab::new(false);
    let tx = lab.stage();
    lab.install().0.unwrap();
    let (outcome, _) = lab.run_helper(Health::Immediately, Faults::none());
    assert_eq!(outcome.unwrap(), Outcome::Healthy);
    // A folder of ANOTHER transaction and a stray file in the hidden folder.
    let foreign = lab.hidden().join(tx_id(99).as_str());
    std::fs::create_dir_all(foreign.join("old")).unwrap();
    std::fs::write(
        foreign.join("old").join("agent-usage-monitor.exe"),
        b"foreign",
    )
    .unwrap();
    std::fs::write(lab.hidden().join("stray.bin"), b"stray").unwrap();
    let before = tree(&lab.hidden());
    assert_eq!(lab.recover(NEW, false), Startup::Continue);
    assert_eq!(
        tree(&lab.hidden()),
        before,
        "only this transaction's own folder may go"
    );
    assert!(lab.is_new());
    let _ = tx;
}

#[test]
fn recovery_needs_a_sidecar_bound_to_the_journal_or_it_touches_nothing() {
    let lab = Lab::new(false);
    let tx = lab.stage();
    lab.install().0.unwrap();
    let journal = lab.journal();
    assert!(recovery_env(&lab.area, &journal).is_some());
    // Missing.
    std::fs::remove_file(lab.sidecar(&tx)).unwrap();
    assert!(recovery_env(&lab.area, &journal).is_none());
    // Bound to another version, unknown fields, a relative folder, an oversize file: all refused.
    let write = |text: String| std::fs::write(lab.sidecar(&tx), text).unwrap();
    let identity = serde_json::to_string(&lab.target().layout.identity).unwrap();
    let good = |dir: &str, to: &str| {
        format!(
            "{{\"schema\":1,\"tx\":\"{}\",\"from_version\":\"{OLD}\",\"to_version\":\"{to}\",\"dir\":{},\"identity\":{identity},\"enable_claude_bridge\":false}}",
            tx.as_str(),
            serde_json::to_string(dir).unwrap()
        )
    };
    let dir = lab.target().layout.dir.to_string_lossy().into_owned();
    write(good(&dir, "9.9.9"));
    assert!(
        recovery_env(&lab.area, &journal).is_none(),
        "another version"
    );
    write(good("relative\\dir", NEW));
    assert!(
        recovery_env(&lab.area, &journal).is_none(),
        "relative folder"
    );
    write(good(&dir, NEW).replace("\"schema\":1", "\"schema\":1,\"extra\":true"));
    assert!(recovery_env(&lab.area, &journal).is_none(), "unknown field");
    write(good(&dir, NEW).replace(tx.as_str(), tx_id(5).as_str()));
    assert!(
        recovery_env(&lab.area, &journal).is_none(),
        "another transaction"
    );
    write("x".repeat(20_000));
    assert!(recovery_env(&lab.area, &journal).is_none(), "oversize");
    write(good(&dir, NEW));
    assert!(
        recovery_env(&lab.area, &journal).is_some(),
        "the well-formed one"
    );
    // Without a bound sidecar nothing is started and nothing moves.
    std::fs::remove_file(lab.sidecar(&tx)).unwrap();
    assert!(read_target(&lab.area, &journal).is_none());
    assert!(lab.is_old());
}

#[test]
fn an_unbound_unfinished_recovery_is_unconfirmed_non_destructive_and_non_repeating() {
    for tamper in ["missing", "corrupt", "mismatched"] {
        let lab = Lab::new(false);
        let tx = lab.stage();
        lab.install().0.unwrap();
        let journal = lab.journal();
        assert_eq!(journal.phase, JournalPhase::WaitingForExit);
        let journal_bytes = std::fs::read(lab.area.journal_path()).unwrap();
        let installed_before = tree(&lab.portable);
        match tamper {
            "missing" => std::fs::remove_file(lab.sidecar(&tx)).unwrap(),
            "corrupt" => std::fs::write(lab.sidecar(&tx), b"{invalid").unwrap(),
            "mismatched" => {
                let mut value: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(lab.sidecar(&tx)).unwrap()).unwrap();
                value["tx"] = serde_json::json!(tx_id(88).as_str());
                std::fs::write(lab.sidecar(&tx), serde_json::to_vec(&value).unwrap()).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(recovery_env(&lab.area, &journal).is_none(), "{tamper}");
        assert!(startup::refuse_unbound_portable_recovery(
            &lab.area, &journal, true
        ));
        assert!(recovery_marked_broken(&lab.area, &tx), "{tamper}");
        assert_eq!(
            startup::unreported_outcome(&lab.area),
            Some((tx.clone(), Failure::Unconfirmed)),
            "{tamper} is reported as Unconfirmed"
        );
        assert_eq!(lab.recover(OLD, true), Startup::Continue, "{tamper}");
        assert_eq!(
            lab.recover(OLD, true),
            Startup::Continue,
            "no recovery loop"
        );
        assert_eq!(
            std::fs::read(lab.area.journal_path()).unwrap(),
            journal_bytes
        );
        assert_eq!(
            tree(&lab.portable),
            installed_before,
            "no install file touched"
        );
        assert!(
            lab.staging_for_portable().begin(&offer(), OLD).is_err(),
            "unfinished authoritative journal blocks another update"
        );
    }
}

#[test]
fn an_unreadable_recovery_marker_is_unconfirmed_non_repeating_and_blocks_a_new_update() {
    let lab = Lab::new(false);
    let tx = lab.stage();
    lab.install().0.unwrap();
    let journal = lab.journal();
    assert_eq!(journal.phase, JournalPhase::WaitingForExit);
    let journal_before = std::fs::read(lab.area.journal_path()).unwrap();
    let installed_before = tree(&lab.portable);
    let handoffs_before = lab.spawned.lock().unwrap().len();
    let exits_before = lab.exits.load(Ordering::SeqCst);

    // A directory at the transaction marker's name makes the pinned file read fail.
    std::fs::create_dir(
        lab.area
            .root()
            .join(format!("recovery-{}.json", tx.as_str())),
    )
    .unwrap();
    assert!(recovery_marked_broken(&lab.area, &tx));
    assert_eq!(
        startup::unreported_outcome(&lab.area),
        Some((tx.clone(), Failure::Unconfirmed))
    );

    assert_eq!(lab.recover(OLD, true), Startup::Continue);
    assert_eq!(lab.recover(OLD, true), Startup::Continue, "no helper loop");
    assert_eq!(
        lab.spawned.lock().unwrap().len(),
        handoffs_before,
        "unsafe helper not started"
    );
    assert_eq!(
        lab.exits.load(Ordering::SeqCst),
        exits_before,
        "application is not exited again"
    );
    assert_eq!(
        std::fs::read(lab.area.journal_path()).unwrap(),
        journal_before
    );
    assert_eq!(
        tree(&lab.portable),
        installed_before,
        "live files untouched"
    );
    assert!(
        lab.staging_for_portable().begin(&offer(), OLD).is_err(),
        "authoritative unfinished journal blocks a second update"
    );
}

#[test]
fn a_foreign_dp6_leftover_reports_unconfirmed_and_is_never_changed() {
    let lab = Lab::new(false);
    lab.stage();
    let foreign = lab.hidden().join(tx_id(77).as_str());
    std::fs::create_dir_all(foreign.join("old")).unwrap();
    std::fs::write(foreign.join("old").join(APP_EXE), b"foreign old executable").unwrap();
    std::fs::write(lab.hidden().join("stray.bin"), b"foreign stray").unwrap();
    let before = tree(&lab.hidden());

    let (result, events) = lab.install();
    assert_eq!(result, Err(InstallError::Unconfirmed));
    assert_eq!(events, vec![InstallEvent::Preparing]);
    assert!(lab.spawned.lock().unwrap().is_empty());
    assert!(lab.is_old());
    assert_eq!(tree(&lab.hidden()), before, "foreign leftovers untouched");
    assert_eq!(lab.journal().phase, JournalPhase::Failed);
}

#[test]
fn a_replaced_target_directory_is_refused_by_the_sidecar_identity() {
    let lab = Lab::new(false);
    let tx = lab.stage();
    lab.install().0.unwrap();
    let journal = lab.journal();
    let original = lab.portable.clone();
    let moved = original.with_file_name("portable-original");
    std::fs::rename(&original, &moved).unwrap();
    std::fs::create_dir(&original).unwrap();
    for (name, bytes) in &lab.old {
        std::fs::write(original.join(name), bytes).unwrap();
    }
    let replacement_before = tree(&original);
    assert!(read_target(&lab.area, &journal).is_none());
    assert!(recovery_env(&lab.area, &journal).is_none());
    assert_eq!(tree(&original), replacement_before, "replacement untouched");
    assert!(
        lab.sidecar(&tx).exists(),
        "mismatched target is not adopted"
    );
}

#[test]
fn a_sidecar_with_a_different_executable_identity_is_refused() {
    let lab = Lab::new(false);
    let tx = lab.stage();
    lab.install().0.unwrap();
    let journal = lab.journal();
    let path = lab.sidecar(&tx);
    let mut sidecar: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    sidecar["identity"]["exe"]["file_index"] = serde_json::json!(u64::MAX);
    std::fs::write(&path, serde_json::to_vec(&sidecar).unwrap()).unwrap();
    assert!(read_target(&lab.area, &journal).is_none());
    assert!(recovery_env(&lab.area, &journal).is_none());
    assert!(lab.is_old(), "sidecar mismatch moved no live file");
}

// --------------------------------------------------------------- authorization and gates

#[test]
fn the_production_portable_adapter_is_ready_and_a_not_ready_one_refuses() {
    const { assert!(PORTABLE_ADAPTER_READY) };
    let lab = Lab::new(false);
    let mut env = lab.env(true);
    let adapter_env = AdapterEnv {
        area: env.area.clone(),
        target: Target::Portable(lab.target()),
        host: std::mem::replace(&mut env.host, Box::new(|| unreachable!())),
        authorizer: std::mem::replace(&mut env.authorizer, Box::new(|_, _| unreachable!())),
        spawn_helper: std::mem::replace(&mut env.spawn_helper, Box::new(|_| unreachable!())),
        exit_app: std::mem::replace(&mut env.exit_app, Box::new(|_| {})),
        faults: Box::new(Faults::none),
        wait: None,
    };
    assert!(WindowsInstallerAdapter::production(adapter_env).is_ready());
    // The refusal path of a not-ready adapter stays covered.
    let mut env = lab.env(true);
    let adapter = WindowsInstallerAdapter::with_ready(
        AdapterEnv {
            area: env.area.clone(),
            target: Target::Portable(lab.target()),
            host: std::mem::replace(&mut env.host, Box::new(|| unreachable!())),
            authorizer: std::mem::replace(&mut env.authorizer, Box::new(|_, _| unreachable!())),
            spawn_helper: std::mem::replace(&mut env.spawn_helper, Box::new(|_| unreachable!())),
            exit_app: std::mem::replace(&mut env.exit_app, Box::new(|_| {})),
            faults: Box::new(Faults::none),
            wait: None,
        },
        false,
    );
    assert!(!adapter.is_ready());
    assert_eq!(
        adapter.install(&offer(), &mut |_| {}),
        Err(InstallError::NotReady)
    );
}

#[test]
fn production_authorization_cannot_succeed_without_signed_documents_for_a_portable_transaction() {
    let lab = Lab::new(false);
    let tx = lab.stage();
    let journal = lab.journal();
    let staging = PinnedDir::open(&lab.area.root().join(STAGING_DIR)).unwrap();
    let staged = expected_staged_name(journal.channel, &journal.to_version, &tx).unwrap();
    let held = Arc::new(Mutex::new(
        HeldInstaller::open(&staging, staged.as_str()).unwrap(),
    ));
    let mut auth = super::super::apply::production_authorizer(
        &journal,
        lab.area.root(),
        &lab.portable.join(super::super::apply::APP_EXE),
        held,
    )
    .unwrap();
    // The channel check (a temporary folder is not a positive Portable install in a test
    // build) and, behind it, the missing signed documents under the production
    // anchors both refuse.
    assert!(auth.recheck().is_err());
}

#[test]
fn the_held_package_is_read_through_its_handle_and_checked_against_the_verified_hash() {
    let lab = Lab::new(false);
    let tx = lab.stage();
    let journal = lab.journal();
    let staging = PinnedDir::open(&lab.area.root().join(STAGING_DIR)).unwrap();
    let staged = expected_staged_name(journal.channel, &journal.to_version, &tx).unwrap();
    let held = Arc::new(Mutex::new(
        HeldInstaller::open(&staging, staged.as_str()).unwrap(),
    ));
    held.lock()
        .unwrap()
        .set_test_verified_artifact(journal.channel, journal.to_version.clone());
    let package = HeldPackage(held.clone());
    assert_eq!(package.read().unwrap(), zip_of(&lab.new));
    // A hash that no longer matches what was verified is refused.
    held.lock().unwrap().sha256 = "0".repeat(64);
    assert!(package.read().unwrap_err().contains("changed"));
    assert!(NoPackage.read().is_err());
    let _ = NotReady;
}
