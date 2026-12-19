//! Fixtures shared by the Windows channel test labs (`engine`, `integration`,
//! `portable_ops`, `portable_adapter`): one copy of the constants, the offer,
//! the folder snapshots, the in-memory registry, the scripted installer, the
//! relauncher that reports health, and the disposable installer tree.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_usage_monitor_core::update::TxId;

use super::backup::Layout;
use super::engine::{Relauncher, SetupRequest, SetupRunner, TxError, report_health_in};
use super::lock::UpdateArea;
use super::registry::{KeySnapshot, MemoryRegistry, RegError, RegValue, Registry, sz};
use super::staging::STAGING_DIR;
use crate::update_service::{OfferInfo, SignedBundle};

pub(crate) const OLD: &str = "0.4.1";
pub(crate) const NEW: &str = "0.5.0";
pub(crate) const NOW: i64 = 1_000_000;
pub(crate) const UNINSTALL: &str =
    "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\AUM_is1";
pub(crate) const RUN_KEY: &str = "Software\\Run";
pub(crate) const EXE: &str = "AgentUsageMonitor.exe";

pub(crate) fn tx_id(counter: u32) -> TxId {
    TxId::new(&format!("{counter:032x}")).unwrap()
}

pub(crate) fn offer() -> OfferInfo {
    OfferInfo {
        version: NEW.to_string(),
        current_revoked: false,
    }
}

pub(crate) fn bundle() -> SignedBundle {
    SignedBundle {
        manifest: b"{manifest}".to_vec(),
        manifest_sig: b"manifest-signature".to_vec(),
        status: b"{status}".to_vec(),
        status_sig: b"status-signature".to_vec(),
    }
}

/// The regular files directly inside a folder (names and bytes).
pub(crate) fn files_of(dir: &Path) -> BTreeMap<String, Vec<u8>> {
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

/// Everything in a folder (names and bytes of regular files, recursively with relative names).
pub(crate) fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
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

/// A registry shared between the application side, the helper side and the fake Setup.
#[derive(Clone, Default)]
pub(crate) struct Shared(pub(crate) Arc<Mutex<MemoryRegistry>>);

impl Shared {
    /// A debug image of every key, to compare "the registry is untouched".
    pub(crate) fn dump(&self) -> String {
        format!("{:?}", self.0.lock().unwrap().keys)
    }
}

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

/// The disposable installer tree every Inno lab starts from: the old application
/// folder, the update area (with the staging folder when asked), the shortcut, the
/// user's files and a registry holding the old uninstall data.
pub(crate) struct InstallerTree {
    pub(crate) app: PathBuf,
    pub(crate) update: PathBuf,
    pub(crate) user: PathBuf,
    pub(crate) reg: Shared,
}

impl InstallerTree {
    pub(crate) fn seed(root: &Path, with_staging: bool) -> InstallerTree {
        let app = root.join("app");
        let user = root.join("data");
        let update = user.join("update");
        let programs = root.join("programs");
        for folder in [&app, &update, &programs] {
            std::fs::create_dir_all(folder).unwrap();
        }
        if with_staging {
            std::fs::create_dir_all(update.join(STAGING_DIR)).unwrap();
        }
        std::fs::write(app.join(EXE), "old-exe").unwrap();
        std::fs::write(app.join("unins000.exe"), "old-uninstaller").unwrap();
        std::fs::write(app.join("extra.dll"), "old-dll").unwrap();
        std::fs::write(programs.join("Agent Usage Monitor.lnk"), "old-shortcut").unwrap();
        std::fs::write(user.join("settings.json"), "{\"language\":\"uk\"}").unwrap();
        std::fs::write(user.join("update-trust.json"), "trust").unwrap();
        std::fs::write(user.join("provider-icon.png"), "icon").unwrap();
        let mut reg = Shared::default();
        reg.set_value(UNINSTALL, "DisplayVersion", &sz(OLD))
            .unwrap();
        reg.set_value(UNINSTALL, "InstallLocation", &sz("old-location"))
            .unwrap();
        reg.set_value(RUN_KEY, "AgentUsageMonitor", &sz("old-run"))
            .unwrap();
        InstallerTree {
            app,
            update,
            user,
            reg,
        }
    }

    /// The layout of a seeded tree (also rebuilt by cross-process children).
    pub(crate) fn layout_for(root: &Path) -> Layout {
        Layout {
            app_dir: root.join("app"),
            update_dir: root.join("data").join("update"),
            shortcut: root.join("programs").join("Agent Usage Monitor.lnk"),
            registry_keys: vec![UNINSTALL.to_string()],
            run_key: RUN_KEY.to_string(),
            run_value: "AgentUsageMonitor".to_string(),
            uninstall_key: UNINSTALL.to_string(),
            app_exe: EXE.to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Act {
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

/// The scripted Inno Setup: each run takes the next act (an empty script exits 1).
pub(crate) struct FakeSetup {
    pub(crate) reg: Shared,
    pub(crate) app: PathBuf,
    pub(crate) script: VecDeque<Act>,
    pub(crate) runs: u32,
    /// Cross-process tests: how long the "installer" takes, or that it hangs.
    pub(crate) delay_ms: u64,
    pub(crate) hang: bool,
}

impl FakeSetup {
    pub(crate) fn new(reg: Shared, app: PathBuf, script: Vec<Act>) -> FakeSetup {
        FakeSetup {
            reg,
            app,
            script: script.into(),
            runs: 0,
            delay_ms: 0,
            hang: false,
        }
    }

    fn partial(&self) {
        std::fs::write(self.app.join(EXE), "half-new").unwrap();
        let _ = std::fs::remove_file(self.app.join("extra.dll"));
        std::fs::write(self.app.join("is-ABC12.tmp"), "junk").unwrap();
        std::fs::write(self.app.join("unins000.exe.aum-tmp"), "junk").unwrap();
        self.reg
            .clone()
            .set_value(UNINSTALL, "Partial", &sz("yes"))
            .unwrap();
    }

    fn report_new_version(&self) {
        self.reg
            .clone()
            .set_value(UNINSTALL, "DisplayVersion", &sz(NEW))
            .unwrap();
    }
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
        match self.script.pop_front().unwrap_or(Act::Exit(1)) {
            Act::Install => {
                let write = |name: &str, text: &str| {
                    std::fs::write(self.app.join(name), text).unwrap();
                };
                write(EXE, "new-exe");
                write("unins000.exe", "new-uninstaller");
                write("extra.dll", "new-dll");
                write("added.dll", "new-added");
                self.report_new_version();
                Ok(0)
            }
            Act::Exit(code) => Ok(code),
            Act::SuccessWithoutExecutable => {
                let _ = std::fs::remove_file(self.app.join(EXE));
                self.report_new_version();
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

#[derive(Clone, Copy, Debug)]
pub(crate) enum Health {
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

/// Starts the "application": the first start is the NEW version, later ones the old again.
pub(crate) struct FakeRelauncher {
    pub(crate) mode: Health,
    pub(crate) area: UpdateArea,
    pub(crate) launches: u32,
    pub(crate) stops: u32,
    pub(crate) polls: u32,
}

impl FakeRelauncher {
    pub(crate) fn new(mode: Health, area: UpdateArea) -> Self {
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
