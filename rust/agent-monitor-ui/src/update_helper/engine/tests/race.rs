//! Real file-system races (P2) and real cross-process AUM/helper handoff,
//! including the abrupt death of the lock or mutex owner.
//!
//! Children are this test executable re-run for one named test
//! (`child_entry`) with `AUM_TEST_ROLE` set; without it that test does nothing.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

use super::super::super::fsx::{PinnedDir, make_junction};
use super::super::super::host::SystemHost;
use super::super::super::installer_ops::InnoOps;
use super::*;

// ------------------------------------------------------------ file-system races

fn read_marker(dir: &PinnedDir) -> Option<String> {
    let mut text = String::new();
    std::io::Read::read_to_string(&mut dir.open_read("marker.txt").ok()?, &mut text).ok()?;
    Some(text)
}

fn make_tree(base: &Path, label: &str) -> PathBuf {
    let data = base.join(label).join("b").join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("marker.txt"), label).unwrap();
    std::fs::write(data.join("payload.bin"), label.repeat(1000)).unwrap();
    data
}

fn tree_state(path: &Path) -> BTreeMap<String, Vec<u8>> {
    files_of(path)
}

#[test]
fn an_attacker_cannot_swap_an_ancestor_while_operations_run() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let real = make_tree(base, "real");
    let decoy = make_tree(base, "decoy");
    let decoy_before = tree_state(&decoy);
    // The directory is pinned BEFORE the attacker starts.
    let pinned = PinnedDir::open(&real).unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let swapped = std::sync::atomic::AtomicU32::new(0);
    let attempts = std::sync::atomic::AtomicU32::new(0);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                // Try to move an ancestor away and put a junction to the decoy there.
                let ancestor = base.join("real");
                let moved = base.join("real.moved");
                if std::fs::rename(&ancestor, &moved).is_ok() {
                    swapped.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let _ = std::fs::rename(&moved, &ancestor);
                }
                let inner = base.join("real").join("b");
                if std::fs::rename(&inner, base.join("real").join("b2")).is_ok() {
                    swapped.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let _ = std::fs::rename(base.join("real").join("b2"), &inner);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        for round in 0..150 {
            // read, hash, copy, rename (write_atomic), list, delete: all while the attacker runs.
            assert_eq!(read_marker(&pinned).as_deref(), Some("real"));
            let (len, hash) = pinned.hash("payload.bin").unwrap();
            assert_eq!(len, 4000);
            let mut source = pinned.open_read("payload.bin").unwrap();
            pinned
                .copy_in(&mut source, "copy.bin", &hash, &mut |_| Ok(()))
                .unwrap();
            pinned
                .write_atomic("note.txt", format!("{round}").as_bytes())
                .unwrap();
            assert!(
                pinned
                    .list_files()
                    .unwrap()
                    .contains(&"copy.bin".to_string())
            );
            pinned.remove("copy.bin").unwrap();
            pinned.remove("note.txt").unwrap();
        }
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    assert!(
        attempts.load(std::sync::atomic::Ordering::SeqCst) > 5,
        "the attacker really ran"
    );
    assert_eq!(
        swapped.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no ancestor of a pinned directory could be renamed"
    );
    assert_eq!(
        tree_state(&decoy),
        decoy_before,
        "the decoy tree is untouched"
    );
}

#[test]
fn opening_races_a_junction_swap_and_never_lands_in_the_decoy() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let real = make_tree(base, "real");
    let _ = real;
    let decoy = make_tree(base, "decoy");
    let decoy_before = tree_state(&decoy);
    if !make_junction(&base.join("probe"), &decoy) {
        eprintln!("skipped: junctions cannot be created here");
        return;
    }
    std::fs::remove_dir(base.join("probe")).unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let swaps = std::sync::atomic::AtomicU32::new(0);
    let (mut ok_real, mut refused, mut ok_decoy) = (0u32, 0u32, 0u32);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            // `base/real/b` is swapped with a junction to the decoy tree's `b` and back.
            let ancestor = base.join("real").join("b");
            let parked = base.join("real").join("b.parked");
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                if std::fs::rename(&ancestor, &parked).is_err() {
                    continue; // pinned by the victim at this instant
                }
                if make_junction(&ancestor, &base.join("decoy").join("b")) {
                    swaps.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(3));
                    let _ = std::fs::remove_dir(&ancestor);
                }
                let _ = std::fs::rename(&parked, &ancestor);
            }
        });
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(6) {
            match PinnedDir::open(&base.join("real").join("b").join("data")) {
                Ok(pinned) => match read_marker(&pinned).as_deref() {
                    Some("real") => ok_real += 1,
                    Some("decoy") => ok_decoy += 1,
                    _ => refused += 1,
                },
                Err(_) => refused += 1,
            }
        }
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    eprintln!(
        "open race: {} swaps, {ok_real} opened the real tree, {refused} refused, {ok_decoy} landed in the decoy",
        swaps.load(std::sync::atomic::Ordering::SeqCst)
    );
    assert_eq!(ok_decoy, 0, "never opened through the junction");
    assert!(ok_real + refused > 50);
    assert_eq!(
        tree_state(&decoy),
        decoy_before,
        "the decoy tree is untouched"
    );
}

#[test]
fn a_file_name_swapped_for_a_junction_is_never_followed_by_read_copy_or_delete() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let real = make_tree(base, "real");
    let decoy = make_tree(base, "decoy");
    let decoy_before = tree_state(&decoy);
    if !make_junction(&base.join("probe"), &decoy) {
        eprintln!("skipped: junctions cannot be created here");
        return;
    }
    std::fs::remove_dir(base.join("probe")).unwrap();
    let pinned = PinnedDir::open(&real).unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                // Replace `payload.bin` by a junction to the whole decoy tree, then restore it.
                let file = real.join("payload.bin");
                let parked = real.join("payload.parked");
                if std::fs::rename(&file, &parked).is_ok() {
                    if make_junction(&file, &decoy) {
                        std::thread::sleep(Duration::from_millis(2));
                        let _ = std::fs::remove_dir(&file);
                    }
                    let _ = std::fs::rename(&parked, &file);
                }
            }
        });
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            if let Ok(mut file) = pinned.open_read("payload.bin") {
                let mut text = String::new();
                if std::io::Read::read_to_string(&mut file, &mut text).is_ok() {
                    // A real read only ever returns the real file's content.
                    assert!(
                        text.starts_with("real"),
                        "read through a link: {:?}",
                        &text[..8.min(text.len())]
                    );
                }
            }
            let _ = pinned.exists("payload.bin");
            let _ = pinned.list_files();
            let mut source = match pinned.open_read("marker.txt") {
                Ok(source) => source,
                Err(_) => continue,
            };
            let _ = pinned.copy_in(
                &mut source,
                "marker-copy.txt",
                &sha256_of("real"),
                &mut |_| Ok(()),
            );
            let _ = pinned.remove("marker-copy.txt");
        }
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    assert_eq!(
        tree_state(&decoy),
        decoy_before,
        "the decoy tree is untouched"
    );
}

fn sha256_of(text: &str) -> String {
    super::super::super::fsx::sha256_hex(text.as_bytes())
}

// ------------------------------------------------------- cross-process helpers

const MUTEX: &str = "Local\\AUMUpdateTest.Singleton.";

struct Proc {
    child: Child,
    lines: Receiver<String>,
}

impl Proc {
    fn spawn(role: &str, root: &Path, mutex: &str, extra: &[(&str, &str)]) -> Proc {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "update_helper::engine::tests::race::child_entry",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("AUM_TEST_ROLE", role)
            .env("AUM_TEST_ROOT", root)
            .env("AUM_TEST_MUTEX", mutex)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null());
        for (key, value) in extra {
            command.env(key, value);
        }
        let mut child = command.spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                // libtest prints "test <name> ... " before the child's own output.
                if let Some(at) = line.find("RESULT ") {
                    let _ = sender.send(line[at + 7..].to_string());
                }
            }
        });
        Proc { child, lines }
    }

    fn result(&self, wait: Duration) -> Option<String> {
        self.lines.recv_timeout(wait).ok()
    }

    /// Abrupt death: no destructor, no unlock, no mutex release by the process itself.
    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn finished(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn unique_mutex(tag: &str) -> String {
    format!("{MUTEX}{}.{tag}", std::process::id())
}

/// The child side. A normal run of the test suite has no role and returns.
#[test]
pub(crate) fn child_entry() {
    let Ok(role) = std::env::var("AUM_TEST_ROLE") else {
        return;
    };
    let root = PathBuf::from(std::env::var("AUM_TEST_ROOT").unwrap_or_default());
    let mutex = std::env::var("AUM_TEST_MUTEX").unwrap_or_default();
    let layout = Fx::layout_for(&root);
    let area = UpdateArea::new(layout.update_dir.clone());
    let say = |text: String| {
        println!("RESULT {text}");
        use std::io::Write;
        let _ = std::io::stdout().flush();
    };
    let forever = || loop {
        std::thread::sleep(Duration::from_secs(60));
    };
    match role.as_str() {
        "aum" => {
            // The test journals use a fake clock in places: measure "how long ago" from
            // the journal itself, so the grace window behaves as in production.
            let offset: i64 = std::env::var("AUM_TEST_NOW_OFFSET")
                .ok()
                .and_then(|text| text.parse().ok())
                .unwrap_or(1);
            let base = Journal::read(&area.journal_path())
                .ok()
                .flatten()
                .map(|journal| journal.updated_unix)
                .unwrap_or_else(super::super::super::host::unix_now);
            let now = base + offset;
            match lock::enter(&area, now) {
                Entry::Proceed(guard) => {
                    let name: Vec<u16> = mutex.encode_utf16().chain(std::iter::once(0)).collect();
                    let handle = unsafe {
                        windows_sys::Win32::System::Threading::CreateMutexW(
                            std::ptr::null(),
                            0,
                            name.as_ptr(),
                        )
                    };
                    assert!(!handle.is_null());
                    let phase = Journal::read(&area.journal_path())
                        .ok()
                        .flatten()
                        .map(|journal| format!("{:?}", journal.phase))
                        .unwrap_or_else(|| "NoJournal".to_string());
                    drop(guard);
                    say(format!("STARTED {phase}"));
                    forever();
                }
                Entry::Refuse => say("REFUSED".to_string()),
                Entry::NeedsRecovery(_) => say("RECOVERY".to_string()),
            }
        }
        "helper" => {
            let reg = SharedReg::default();
            {
                let mut writer = reg.clone();
                writer
                    .set_value(UNINSTALL, "DisplayVersion", &sz(OLD))
                    .unwrap();
            }
            let mut setup = FakeSetup {
                reg: reg.clone(),
                app: layout.app_dir.clone(),
                script: vec![Act::Install].into(),
                runs: 0,
                delay_ms: std::env::var("AUM_TEST_SETUP_DELAY_MS")
                    .ok()
                    .and_then(|text| text.parse().ok())
                    .unwrap_or(0),
                hang: std::env::var("AUM_TEST_SETUP_HANG").is_ok(),
            };
            let mut auth = FakeAuth {
                calls: 0,
                ok_calls: u32::MAX,
            };
            let host = SystemHost::new(&mutex, Box::new(|| Fact::Yes));
            let mut faults = Faults::none();
            let mut launcher = FakeRelauncher::new(Health::Immediately, area.clone());
            let mut registry = reg.clone();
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
            say(format!(
                "{:?}",
                engine.run_helper().map_err(|e| format!("{e:?}"))
            ));
        }
        "gate-lock" => {
            let _lock = area.lock_gate(Duration::from_secs(5)).unwrap();
            say("HELD".to_string());
            forever();
        }
        "helper-lock" => {
            let _lock = area.try_helper_lock().unwrap().unwrap();
            say("HELD".to_string());
            forever();
        }
        // Stand-ins for Setup (F9.4b runner tests).
        "setup-exit" => {
            let code: i32 = std::env::var("AUM_TEST_EXIT").unwrap().parse().unwrap();
            std::process::exit(code);
        }
        "setup-sleep" => {
            if let Ok(file) = std::env::var("AUM_TEST_PIDFILE") {
                let _ = std::fs::write(file, std::process::id().to_string());
            }
            forever();
        }
        "setup-tree" | "setup-orphan" => {
            let mut grandchild = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "update_helper::engine::tests::race::child_entry",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("AUM_TEST_ROLE", "setup-sleep")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            if role == "setup-orphan" {
                std::process::exit(0);
            }
            let _ = grandchild.wait();
        }
        other => panic!("unknown role {other}"),
    }
}

/// Backup done (`Prepared`); the application has not handed over yet.
fn prepared() -> Fx {
    let mut fx = Fx::new(vec![Act::Install]);
    fx.seed();
    assert_eq!(fx.engine().prepare().unwrap(), Outcome::Nothing);
    fx
}

fn assert_installed_files(fx: &Fx) {
    assert_eq!(fx.phase(), JournalPhase::Healthy);
    assert_eq!(
        fx.app_files().get("AgentUsageMonitor.exe").unwrap(),
        b"new-exe"
    );
    assert!(fx.app_files().contains_key("added.dll"));
}

// ------------------------------------------------------- cross-process tests

#[test]
fn a_live_application_blocks_the_helper_and_its_abrupt_death_releases_it() {
    let mut fx = prepared();
    let mutex = unique_mutex("block");
    // The application is running (journal `Prepared`) ...
    let mut aum = Proc::spawn("aum", &fx.root, &mutex, &[]);
    assert!(
        aum.result(Duration::from_secs(60))
            .unwrap()
            .starts_with("STARTED")
    );
    // ... and hands over the transaction (it would exit next, but it does not).
    fx.engine().hand_over().unwrap();
    let helper = Proc::spawn("helper", &fx.root, &mutex, &[]);
    // The application owns the mutex: the helper must wait, not install.
    assert!(helper.result(Duration::from_millis(1500)).is_none());
    assert_eq!(fx.phase(), JournalPhase::WaitingForExit);
    assert_eq!(fx.app_files(), fx.files_before);
    // Abrupt end of the application (no clean shutdown, no mutex release by it).
    aum.kill();
    let outcome = helper
        .result(Duration::from_secs(60))
        .expect("the helper finished");
    assert_eq!(outcome, "Ok(Healthy)");
    assert_installed_files(&fx);
}

#[test]
fn an_application_start_during_setup_is_refused_in_another_process() {
    let mut fx = prepared();
    fx.engine().hand_over().unwrap();
    let mutex = unique_mutex("setup");
    let mut helper = Proc::spawn("helper", &fx.root, &mutex, &[("AUM_TEST_SETUP_HANG", "1")]);
    // Wait until the journal says Installing (the helper is inside Setup).
    let started = Instant::now();
    while fx.phase() != JournalPhase::Installing {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "never reached Installing"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut aum = Proc::spawn("aum", &fx.root, &mutex, &[]);
    assert_eq!(aum.result(Duration::from_secs(60)).unwrap(), "REFUSED");
    // The helper is killed abruptly: both OS locks are released by the system.
    helper.kill();
    assert_eq!(
        fx.phase(),
        JournalPhase::Installing,
        "the journal still says so"
    );
    // A start soon after is still refused (the helper may only be starting) ...
    let mut early = Proc::spawn("aum", &fx.root, &mutex, &[]);
    assert_eq!(early.result(Duration::from_secs(60)).unwrap(), "REFUSED");
    // ... a start long after finds no live helper and asks for recovery.
    let mut late = Proc::spawn("aum", &fx.root, &mutex, &[("AUM_TEST_NOW_OFFSET", "3600")]);
    assert_eq!(late.result(Duration::from_secs(60)).unwrap(), "RECOVERY");
    aum.kill();
    early.kill();
    late.kill();
}

#[test]
fn locks_of_a_killed_owner_are_released_by_the_system() {
    let fx = prepared();
    let mutex = unique_mutex("locks");
    for role in ["gate-lock", "helper-lock"] {
        let mut owner = Proc::spawn(role, &fx.root, &mutex, &[]);
        assert_eq!(owner.result(Duration::from_secs(60)).unwrap(), "HELD");
        if role == "gate-lock" {
            assert_eq!(
                fx.area.lock_gate(Duration::from_millis(100)).err(),
                Some(super::super::super::lock::LockError::Busy)
            );
        } else {
            assert!(fx.area.helper_alive().unwrap());
        }
        owner.kill();
        if role == "gate-lock" {
            assert!(fx.area.lock_gate(Duration::from_secs(5)).is_ok());
        } else {
            assert!(!fx.area.helper_alive().unwrap());
        }
    }
}

/// A new application process and the hand-over race: whoever takes
/// `update.lock` first wins, and they are never both "in charge".
#[test]
fn application_and_helper_never_overlap_across_processes() {
    let (mut started_first, mut refused_first) = (0, 0);
    for round in 0..14u64 {
        let mut fx = prepared();
        let mutex = unique_mutex(&format!("race{round}"));
        let mut aum = Proc::spawn("aum", &fx.root, &mutex, &[]);
        // The hand-over happens at a different moment relative to the start each round.
        std::thread::sleep(Duration::from_millis(round * 23 % 140));
        fx.engine().hand_over().unwrap();
        let mut helper = Proc::spawn(
            "helper",
            &fx.root,
            &mutex,
            &[("AUM_TEST_SETUP_DELAY_MS", &(round % 3 * 40).to_string())],
        );
        let aum_result = aum
            .result(Duration::from_secs(60))
            .expect("the application answered");
        if let Some(phase) = aum_result.strip_prefix("STARTED ") {
            started_first += 1;
            assert!(
                matches!(phase, "Prepared" | "Verified"),
                "round {round}: the application started in phase {phase}"
            );
            // It owns the mutex, so the helper has to wait for it.
            assert!(
                helper.result(Duration::from_millis(500)).is_none(),
                "round {round}: the helper installed while the application ran"
            );
            aum.kill();
        } else {
            refused_first += 1;
            assert_eq!(aum_result, "REFUSED", "round {round}");
        }
        let outcome = helper
            .result(Duration::from_secs(60))
            .expect("the helper finished");
        assert_eq!(outcome, "Ok(Healthy)", "round {round}: {aum_result}");
        assert_installed_files(&fx);
        helper.kill();
        aum.kill();
    }
    eprintln!(
        "cross-process race: application first {started_first}, hand-over first {refused_first}"
    );
}

// ------------------------------------------------- F9.4c: adapter -> real helper

struct AlwaysAuthorized;

impl Authorizer for AlwaysAuthorized {
    fn recheck(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// The application side of the hand-over (`WindowsInstallerAdapter` in this
/// process, holding the single-instance mutex) against the helper in a real
/// child process: the helper must wait while the application owns the mutex and
/// install once it is gone (here: its handle is closed, as when the process ends).
#[test]
fn f9_4c_the_adapter_hands_over_to_a_real_helper_that_waits_for_the_application_to_go() {
    use crate::update_helper::adapter::{AdapterEnv, WindowsInstallerAdapter};
    use crate::update_helper::integration::Shared;
    use crate::update_helper::staging::{STAGING_DIR, WindowsStaging};
    use crate::update_service::{
        InstallEvent, InstallerAdapter, OfferInfo, SignedBundle, StagingPolicy,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    let fx = Fx::new(vec![Act::Install]);
    let layout = Fx::layout_for(&fx.root);
    std::fs::create_dir_all(layout.update_dir.join(STAGING_DIR)).unwrap();
    let mutex = unique_mutex("adapter");

    // This process is "the application": it owns the single-instance mutex.
    let wide: Vec<u16> = mutex.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = unsafe {
        windows_sys::Win32::System::Threading::CreateMutexW(std::ptr::null(), 0, wide.as_ptr())
    };
    assert!(!handle.is_null());
    let handle = Arc::new(Mutex::new(Some(handle as usize)));
    let release_on_exit = Arc::new(AtomicBool::new(false));
    let exit_requested = Arc::new(AtomicBool::new(false));

    let reg = Shared::default();
    {
        let mut writer = reg.clone();
        writer
            .set_value(UNINSTALL, "DisplayVersion", &sz(OLD))
            .unwrap();
        writer
            .set_value(UNINSTALL, "InstallLocation", &sz("old-location"))
            .unwrap();
        writer
            .set_value("Software\\Run", "AgentUsageMonitor", &sz("old-run"))
            .unwrap();
    }
    let helper: Arc<Mutex<Option<Proc>>> = Arc::new(Mutex::new(None));
    let area = UpdateArea::new(layout.update_dir.clone());
    let env = AdapterEnv {
        area: area.clone(),
        target: crate::update_helper::adapter::Target::Installer {
            layout: layout.clone(),
            registry: {
                let reg = reg.clone();
                Box::new(move || Box::new(reg.clone()))
            },
        },
        host: {
            let mutex = mutex.clone();
            Box::new(move || Box::new(SystemHost::new(&mutex, Box::new(|| Fact::Yes))))
        },
        authorizer: Box::new(|_, _| Box::new(AlwaysAuthorized)),
        spawn_helper: {
            let helper = helper.clone();
            let root = fx.root.clone();
            let mutex = mutex.clone();
            Box::new(move |_tx| {
                *helper.lock().unwrap() = Some(Proc::spawn("helper", &root, &mutex, &[]));
                Ok(())
            })
        },
        exit_app: {
            let handle = handle.clone();
            let release = release_on_exit.clone();
            let requested = exit_requested.clone();
            Box::new(move |_request| {
                requested.store(true, Ordering::SeqCst);
                if release.load(Ordering::SeqCst)
                    && let Some(raw) = handle.lock().unwrap().take()
                {
                    unsafe {
                        windows_sys::Win32::Foundation::CloseHandle(raw as _);
                    }
                }
            })
        },
        faults: Box::new(Faults::none),
        wait: None,
    };

    // The download's result: the transaction at `Verified`, package and documents staged.
    let staging = WindowsStaging::new(area.clone());
    let offer = OfferInfo {
        version: NEW.to_string(),
        current_revoked: false,
    };
    let name = staging.begin(&offer, OLD).unwrap();
    std::fs::write(
        layout.update_dir.join(STAGING_DIR).join(name.as_str()),
        b"installer bytes",
    )
    .unwrap();
    staging
        .verified(&SignedBundle {
            manifest: b"m".to_vec(),
            manifest_sig: b"ms".to_vec(),
            status: b"s".to_vec(),
            status_sig: b"ss".to_vec(),
        })
        .unwrap();

    let adapter = WindowsInstallerAdapter::with_ready(env, true);
    let mut events = Vec::new();
    assert_eq!(adapter.install(&offer, &mut |e| events.push(e)), Ok(()));
    assert_eq!(
        events,
        vec![
            InstallEvent::Preparing,
            InstallEvent::Installing,
            InstallEvent::Restarting
        ]
    );
    assert!(exit_requested.load(Ordering::SeqCst));
    assert_eq!(fx.phase(), JournalPhase::WaitingForExit);

    // The application has not really gone yet (its mutex exists): the helper waits.
    let helper = helper
        .lock()
        .unwrap()
        .take()
        .expect("the helper was started");
    assert!(helper.result(Duration::from_millis(1500)).is_none());
    assert_eq!(fx.phase(), JournalPhase::WaitingForExit);
    assert_eq!(fx.app_files(), fx.files_before);

    // The application is gone (abruptly: nothing but its handle closes).
    let raw = handle.lock().unwrap().take().unwrap();
    unsafe {
        windows_sys::Win32::Foundation::CloseHandle(raw as _);
    }
    assert_eq!(
        helper
            .result(Duration::from_secs(60))
            .expect("the helper finished"),
        "Ok(Healthy)"
    );
    assert_installed_files(&fx);
    fx.assert_user_data_untouched();
}
