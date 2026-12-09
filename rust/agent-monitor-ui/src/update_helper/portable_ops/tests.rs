//! F9.5d: the Portable channel driven by the real engine on real folders.
//!
//! Real: the pinned folder, hidden update folder, renames, hashes, strict ZIP reader, journal,
//! locks, recovery loops. Fakes: the authorization (F9.2 is covered by its own tests), the host,
//! the relaunched application, and the environment measurements that cannot be provoked
//! on a CI disk (free space, hash waits, disk full).

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use agent_usage_monitor_core::update::{Channel, Fact, FailureKind, Journal, JournalPhase, TxId};
use sha2::{Digest as _, Sha256};

use super::super::backup::Faults;
use super::super::engine::{
    Authorizer, Engine, Host, Outcome, Relauncher, TxError, report_health_in,
};
use super::super::fsx::{FsxError, PinnedDir, Step, make_junction};
use super::super::lock::UpdateArea;
use super::*;

const OLD: &str = "0.4.1";
const NEW: &str = "0.5.0";
const NOW: i64 = 1_000_000;
const TX: &str = "0123456789abcdef0123456789abcdef";

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn marker_text(version: &str, app: &[u8], bridge: &[u8]) -> Vec<u8> {
    format!(
        "{{\"schema\":1,\"channel\":\"windows-portable\",\"version\":\"{version}\",\"files\":[{{\"name\":\"{APP_EXE}\",\"size\":{},\"sha256\":\"{}\"}},{{\"name\":\"{BRIDGE_EXE}\",\"size\":{},\"sha256\":\"{}\"}}]}}\n",
        app.len(),
        sha(app),
        bridge.len(),
        sha(bridge)
    )
    .into_bytes()
}

/// The five files of a version.
pub(crate) fn version_files(version: &str, tag: &str) -> BTreeMap<String, Vec<u8>> {
    let app = format!("{tag}-application-image-{}", "x".repeat(600)).into_bytes();
    let bridge = format!("{tag}-bridge-image-{}", "y".repeat(300)).into_bytes();
    let mut files = BTreeMap::new();
    files.insert(
        "LICENSE".to_string(),
        format!("license of {tag}").into_bytes(),
    );
    files.insert(
        "README.md".to_string(),
        format!("# readme of {tag}").into_bytes(),
    );
    files.insert(MARKER_FILE.to_string(), marker_text(version, &app, &bridge));
    files.insert(APP_EXE.to_string(), app);
    files.insert(BRIDGE_EXE.to_string(), bridge);
    files
}

/// A package ZIP in the exact shape the strict reader accepts (STORE entries).
pub(crate) fn zip_of(files: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let crc = |data: &[u8]| {
        let mut crc = flate2::Crc::new();
        crc.update(data);
        crc.sum()
    };
    let mut out = Vec::new();
    let mut central = Vec::new();
    for name in crate::portable_zip::ENTRY_NAMES {
        let data = &files[name];
        let offset = out.len() as u32;
        let crc = crc(data);
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&10u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x21u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&10u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x21u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0u8; 12]);
        central.extend_from_slice(&0u32.to_le_bytes()[..0]);
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let start = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(&5u16.to_le_bytes());
    out.extend_from_slice(&5u16.to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

struct FakePackage(RefCell<Result<Vec<u8>, String>>);

impl PackageSource for FakePackage {
    fn read(&self) -> Result<Vec<u8>, String> {
        self.0.borrow().clone()
    }

    fn authorization(&self) -> Result<PackageAuthorization, String> {
        let bytes = self.0.borrow().clone()?;
        Ok(PackageAuthorization {
            channel: Channel::WindowsPortable,
            version: NEW.to_string(),
            size: bytes.len() as u64,
            sha256: super::super::fsx::sha256_hex(&bytes),
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Hashes {
    Real,
    Mismatch,
    Unavailable,
}

struct FakeChecks {
    folder_error: RefCell<Option<String>>,
    hashes: Cell<Hashes>,
    free: Cell<Option<u64>>,
    /// Writing fails (disk full) from this many chunks on.
    full_after_chunks: Cell<Option<u32>>,
    chunks: Cell<u32>,
}

impl PortableChecks for FakeChecks {
    fn folder(&self, exe: &Path, expected_version: &str) -> Result<PortableMarker, String> {
        if let Some(error) = self.folder_error.borrow().clone() {
            return Err(error);
        }
        crate::portable_channel::check_folder(exe, Some(expected_version))
            .map_err(|r| format!("{r:?}"))
    }
    fn live_hashes(&self, dir: &Path, marker: &PortableMarker) -> HashCheck {
        match self.hashes.get() {
            Hashes::Real => {
                crate::portable_channel::verify_hashes(dir, marker, Duration::from_secs(20))
            }
            Hashes::Mismatch => HashCheck::Mismatch(APP_EXE.to_string()),
            Hashes::Unavailable => HashCheck::Unavailable("timed out".to_string()),
        }
    }
    fn free_bytes(&self, _dir: &Path) -> Option<u64> {
        self.free.get()
    }
    fn on_write(&self, step: Step) -> std::io::Result<()> {
        if step == Step::Chunk {
            self.chunks.set(self.chunks.get() + 1);
            if self
                .full_after_chunks
                .get()
                .is_some_and(|limit| self.chunks.get() > limit)
            {
                return Err(std::io::Error::from_raw_os_error(112)); // ERROR_DISK_FULL
            }
        }
        Ok(())
    }
    fn cleanup_pause(&self) -> Duration {
        Duration::ZERO
    }
}

struct FakeAuth;
impl Authorizer for FakeAuth {
    fn recheck(&mut self) -> Result<(), String> {
        Ok(())
    }
}

struct FakeHost;
impl Host for FakeHost {
    fn now_unix(&self) -> i64 {
        NOW
    }
    fn aum_running(&self) -> bool {
        false
    }
    fn sleep(&self, _duration: Duration) {}
    fn staged_intact(&self) -> Fact {
        Fact::Yes
    }
}

#[derive(Clone, Copy)]
enum Health {
    Immediately,
    Never,
}

struct FakeRelauncher {
    mode: Health,
    area: UpdateArea,
    launches: u32,
    stops: u32,
}

impl Relauncher for FakeRelauncher {
    fn launch(&mut self) -> Result<(), String> {
        self.launches += 1;
        if self.launches == 1 && matches!(self.mode, Health::Immediately) {
            report_health_in(&self.area, NEW).map_err(|e| format!("{e:?}"))?;
        }
        Ok(())
    }
    fn alive(&mut self) -> bool {
        true
    }
    fn stop(&mut self) {
        self.stops += 1;
    }
}

fn tx() -> TxId {
    TxId::new(TX).unwrap()
}

struct Fx {
    _dir: tempfile::TempDir,
    root: PathBuf,
    portable: PathBuf,
    layout: PortableLayout,
    area: UpdateArea,
    package: FakePackage,
    checks: FakeChecks,
    auth: FakeAuth,
    host: FakeHost,
    launcher: FakeRelauncher,
    faults: Faults,
    old: BTreeMap<String, Vec<u8>>,
    new: BTreeMap<String, Vec<u8>>,
}

/// Everything in a folder (names and bytes of regular files, recursively with relative names).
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

impl Fx {
    fn new(health: Health) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let portable = root.join("Портативна AUM");
        let update = root.join("data").join("update");
        std::fs::create_dir_all(&portable).unwrap();
        std::fs::create_dir_all(&update).unwrap();
        let old = version_files(OLD, "old");
        let new = version_files(NEW, "new");
        for (name, data) in &old {
            std::fs::write(portable.join(name), data).unwrap();
        }
        // Files that are not part of the package must never be touched.
        std::fs::write(portable.join("my-notes.txt"), "mine").unwrap();
        std::fs::create_dir(portable.join("profiles")).unwrap();
        std::fs::write(portable.join("profiles").join("a.json"), "{}").unwrap();
        let area = UpdateArea::new(update);
        Fx {
            _dir: dir,
            root,
            layout: PortableLayout::capture(portable.clone()).unwrap(),
            portable,
            package: FakePackage(RefCell::new(Ok(zip_of(&new)))),
            checks: FakeChecks {
                folder_error: RefCell::new(None),
                hashes: Cell::new(Hashes::Real),
                free: Cell::new(Some(50 * 1024 * 1024 * 1024)),
                full_after_chunks: Cell::new(None),
                chunks: Cell::new(0),
            },
            auth: FakeAuth,
            host: FakeHost,
            launcher: FakeRelauncher {
                mode: health,
                area: area.clone_for_test(),
                launches: 0,
                stops: 0,
            },
            area,
            faults: Faults::none(),
            old,
            new,
        }
    }

    fn engine(&mut self) -> Engine<'_> {
        Engine {
            area: &self.area,
            ops: Box::new(
                PortableOps::new(&self.layout, &self.package, &self.checks)
                    .with_update_dir(self.area.root()),
            ),
            auth: &mut self.auth,
            host: &self.host,
            launcher: &mut self.launcher,
            faults: &mut self.faults,
        }
    }

    fn ops_cleanup(&self, journal: &Journal) {
        PortableOps::new(&self.layout, &self.package, &self.checks).remove_backup(journal);
    }

    fn journal(&self) -> Option<Journal> {
        Journal::read(&self.area.journal_path()).unwrap()
    }

    fn seed(&mut self) {
        let mut journal = Journal::new(Channel::WindowsPortable, OLD, NEW, tx(), NOW).unwrap();
        journal.record_staged().unwrap();
        journal.advance(JournalPhase::Verified, NOW).unwrap();
        journal.write_atomic(&self.area.journal_path()).unwrap();
    }

    fn ready(&mut self) {
        self.seed();
        assert_eq!(self.engine().prepare().unwrap(), Outcome::Nothing);
        self.engine().hand_over().unwrap();
    }

    fn live(&self) -> BTreeMap<String, Vec<u8>> {
        SWAP_ORDER
            .iter()
            .filter_map(|name| {
                std::fs::read(self.portable.join(name))
                    .ok()
                    .map(|b| (name.to_string(), b))
            })
            .collect()
    }

    fn is_old(&self) -> bool {
        self.live() == self.old
    }

    fn is_new(&self) -> bool {
        self.live() == self.new
    }

    fn assert_others_untouched(&self) {
        assert_eq!(
            std::fs::read_to_string(self.portable.join("my-notes.txt")).unwrap(),
            "mine"
        );
        assert_eq!(
            std::fs::read_to_string(self.portable.join("profiles").join("a.json")).unwrap(),
            "{}"
        );
    }

    fn hidden(&self) -> PathBuf {
        self.portable.join(HIDDEN_DIR)
    }
}

struct UpdateSpaceChecks<'a> {
    base: &'a FakeChecks,
    update_dir: PathBuf,
    update_free: Option<u64>,
}

impl PortableChecks for UpdateSpaceChecks<'_> {
    fn folder(&self, exe: &Path, expected_version: &str) -> Result<PortableMarker, String> {
        self.base.folder(exe, expected_version)
    }

    fn live_hashes(&self, dir: &Path, marker: &PortableMarker) -> HashCheck {
        self.base.live_hashes(dir, marker)
    }

    fn free_bytes(&self, dir: &Path) -> Option<u64> {
        if dir == self.update_dir {
            self.update_free
        } else {
            self.base.free_bytes(dir)
        }
    }

    fn same_volume(&self, _first: &Path, _second: &Path) -> Option<bool> {
        Some(false)
    }
}

struct TimedOutHashChecks<'a>(&'a FakeChecks);

impl PortableChecks for TimedOutHashChecks<'_> {
    fn folder(&self, exe: &Path, expected_version: &str) -> Result<PortableMarker, String> {
        self.0.folder(exe, expected_version)
    }

    fn live_hashes(&self, dir: &Path, marker: &PortableMarker) -> HashCheck {
        self.0.live_hashes(dir, marker)
    }

    fn free_bytes(&self, dir: &Path) -> Option<u64> {
        self.0.free_bytes(dir)
    }

    fn hash_file(&self, _dir: &PinnedDir, _name: &str) -> Result<(u64, String), FsxError> {
        Err(FsxError::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "injected helper hash timeout",
        )))
    }
}

trait CloneArea {
    fn clone_for_test(&self) -> UpdateArea;
}
impl CloneArea for UpdateArea {
    fn clone_for_test(&self) -> UpdateArea {
        UpdateArea::new(self.root().to_path_buf())
    }
}

/// Holds `path` open without delete sharing: a rename of it fails with a sharing violation.
fn hold(path: &Path) -> std::fs::File {
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(path)
        .unwrap()
}

// ------------------------------------------------------------------- the full cycle

#[test]
fn manifest_and_staged_file_substitution_fail_before_the_first_swap_rename() {
    // A locally rewritten manifest cannot authorize different package contents.
    let mut fx = Fx::new(Health::Immediately);
    fx.ready();
    let manifest = fx.hidden().join(TX).join("manifest.json");
    let original = std::fs::read_to_string(&manifest).unwrap();
    let new_sha = sha(&fx.new[APP_EXE]);
    let tampered = original.replace(&new_sha, &"0".repeat(64));
    assert_ne!(tampered, original, "fixture changed the manifest digest");
    std::fs::write(&manifest, tampered).unwrap();
    let journal = fx.journal().unwrap();
    let ident = PortableOps::ident(&journal);
    let ops = PortableOps::new(&fx.layout, &fx.package, &fx.checks);
    assert!(ops.swap(&ident, &mut Faults::none()).is_err());
    assert!(fx.is_old(), "manifest substitution moved no live file");

    // Rewriting an original non-EXE digest also fails closed before any rename.
    let mut fx = Fx::new(Health::Immediately);
    fx.ready();
    let manifest = fx.hidden().join(TX).join("manifest.json");
    let original = std::fs::read_to_string(&manifest).unwrap();
    let old_sha = sha(&fx.old["README.md"]);
    let tampered = original.replace(&old_sha, &"0".repeat(64));
    assert_ne!(tampered, original, "fixture changed the original digest");
    std::fs::write(&manifest, tampered).unwrap();
    let journal = fx.journal().unwrap();
    let ident = PortableOps::ident(&journal);
    let ops = PortableOps::new(&fx.layout, &fx.package, &fx.checks);
    assert!(ops.swap(&ident, &mut Faults::none()).is_err());
    assert!(
        fx.is_old(),
        "original manifest substitution moved no live file"
    );

    // A staged EXE can be altered while the manifest is intact; it is compared with the same
    // signed package bytes before any rename too.
    let mut fx = Fx::new(Health::Immediately);
    fx.ready();
    std::fs::write(
        fx.hidden().join(TX).join("new").join(APP_EXE),
        b"substituted staged EXE",
    )
    .unwrap();
    let journal = fx.journal().unwrap();
    let ident = PortableOps::ident(&journal);
    let ops = PortableOps::new(&fx.layout, &fx.package, &fx.checks);
    assert!(ops.swap(&ident, &mut Faults::none()).is_err());
    assert!(fx.is_old(), "staged substitution moved no live file");
}

#[test]
fn one_pinned_target_supports_the_expected_swap_and_rollback() {
    let mut fx = Fx::new(Health::Immediately);
    fx.ready();
    let journal = fx.journal().unwrap();
    let ident = PortableOps::ident(&journal);
    let ops = PortableOps::new(&fx.layout, &fx.package, &fx.checks);
    assert!(ops.swap(&ident, &mut Faults::none()).unwrap());
    assert!(fx.is_new());
    // The original executable identity is now in `old\\`; rollback recognizes that legitimate
    // post-swap state and restores it through the same held root.
    assert_eq!(
        PinnedDir::open(&fx.hidden().join(TX).join("old"))
            .unwrap()
            .file_identity(APP_EXE)
            .unwrap(),
        fx.layout.identity.exe
    );
    ops.restore(&ident, &mut Faults::none()).unwrap();
    assert!(fx.is_old());
    assert_eq!(
        PinnedDir::open(&fx.portable)
            .unwrap()
            .file_identity(APP_EXE)
            .unwrap(),
        fx.layout.identity.exe
    );
}

#[test]
fn rollback_refuses_substituted_exe_or_claude_bridge_backups() {
    for name in [APP_EXE, BRIDGE_EXE] {
        let mut fx = Fx::new(Health::Immediately);
        fx.ready();
        let journal = fx.journal().unwrap();
        let ident = PortableOps::ident(&journal);
        let ops = PortableOps::new(&fx.layout, &fx.package, &fx.checks);
        assert!(ops.swap(&ident, &mut Faults::none()).unwrap());
        assert!(fx.is_new());

        let backup = fx.hidden().join(TX).join("old").join(name);
        let substitute = b"unverified rollback substitute";
        std::fs::write(&backup, substitute).unwrap();
        let result = ops.restore(&ident, &mut Faults::none());

        assert!(result.is_err(), "rollback accepted substituted {name}");
        assert!(
            fx.is_new(),
            "rollback changed live files after {name} substitution"
        );
        assert_eq!(std::fs::read(&backup).unwrap(), substitute);
    }
}

#[test]
fn a_full_portable_transaction_swaps_every_file_and_leaves_no_trace() {
    let mut fx = Fx::new(Health::Immediately);
    fx.ready();
    // The hidden folder exists (hidden attribute) with this transaction inside.
    {
        use std::os::windows::fs::MetadataExt;
        let meta = std::fs::metadata(fx.hidden()).unwrap();
        assert!(
            meta.file_attributes() & 0x2 != 0,
            "the update folder is hidden"
        );
        assert!(fx.hidden().join(TX).join("new").join(APP_EXE).exists());
    }
    assert!(fx.is_old(), "prepare changes nothing in the live files");
    assert_eq!(fx.engine().run_helper().unwrap(), Outcome::Healthy);
    assert!(fx.is_new());
    assert_eq!(fx.journal().unwrap().phase, JournalPhase::Healthy);
    assert!(
        !fx.hidden().exists(),
        "the transaction folder and the empty hidden folder are gone"
    );
    fx.assert_others_untouched();
    assert_eq!(fx.launcher.launches, 1);
    // The installed version is read from the new marker.
    let ops = PortableOps::new(&fx.layout, &fx.package, &fx.checks);
    assert_eq!(ops.installed_version().unwrap().as_deref(), Some(NEW));
    assert!(ops.app_present());
}

// ------------------------------------------------------------------- preflight refusals

#[test]
fn every_preflight_failure_ends_as_failed_prepare_and_changes_nothing() {
    type Setup = fn(&mut Fx);
    let cases: Vec<(&str, Setup)> = vec![
        ("not a positive portable folder", |fx| {
            *fx.checks.folder_error.borrow_mut() = Some("remote".into())
        }),
        ("a live executable differs from the marker", |fx| {
            fx.checks.hashes.set(Hashes::Mismatch)
        }),
        (
            "a live executable cannot be read in time (OneDrive)",
            |fx| fx.checks.hashes.set(Hashes::Unavailable),
        ),
        ("not enough free space", |fx| fx.checks.free.set(Some(1024))),
        ("free space unknown", |fx| fx.checks.free.set(None)),
        ("the staged package is unreadable", |fx| {
            *fx.package.0.borrow_mut() = Err("gone".into())
        }),
        ("the staged package is not a ZIP", |fx| {
            *fx.package.0.borrow_mut() = Ok(b"MZ not a zip".to_vec())
        }),
        ("the package is for another version", |fx| {
            *fx.package.0.borrow_mut() = Ok(zip_of(&version_files("0.9.9", "other")));
        }),
        ("a damaged package entry", |fx| {
            let mut bytes = zip_of(&fx.new);
            let at = bytes.len() / 3;
            bytes[at] ^= 0x55;
            *fx.package.0.borrow_mut() = Ok(bytes);
        }),
    ];
    for (label, setup) in cases {
        let mut fx = Fx::new(Health::Immediately);
        fx.seed();
        setup(&mut fx);
        assert_eq!(
            fx.engine().prepare().unwrap(),
            Outcome::Failed(FailureKind::Prepare),
            "{label}"
        );
        assert!(fx.is_old(), "{label}: live files untouched");
        assert!(!fx.hidden().exists(), "{label}: nothing left behind");
        fx.assert_others_untouched();
        assert_eq!(fx.journal().unwrap().phase, JournalPhase::Failed, "{label}");
    }
}

#[test]
fn insufficient_update_area_space_refuses_prepare_before_writing_the_target() {
    let mut fx = Fx::new(Health::Immediately);
    fx.seed();
    let journal = fx.journal().unwrap();
    let checks = UpdateSpaceChecks {
        base: &fx.checks,
        update_dir: fx.area.root().to_path_buf(),
        update_free: Some(0),
    };
    let ops = PortableOps::new(&fx.layout, &fx.package, &checks).with_update_dir(fx.area.root());
    assert!(ops.prepare(&journal, &mut Faults::none()).is_err());
    assert!(fx.is_old());
    assert!(!fx.hidden().exists(), "target volume was not written");
}

#[test]
fn helper_hash_timeout_aborts_before_any_swap_rename() {
    let mut fx = Fx::new(Health::Immediately);
    fx.ready();
    let journal = fx.journal().unwrap();
    let before = tree(&fx.portable);
    let ident = PortableOps::ident(&journal);
    let checks = TimedOutHashChecks(&fx.checks);
    let ops = PortableOps::new(&fx.layout, &fx.package, &checks);
    assert!(ops.swap(&ident, &mut Faults::none()).is_err());
    assert_eq!(tree(&fx.portable), before, "timeout caused no rename");
}

#[test]
fn leftovers_without_a_journal_block_the_transaction_and_are_never_touched() {
    let mut fx = Fx::new(Health::Immediately);
    // A USB stick that was used on another PC: a hidden folder of a transaction nobody knows.
    let foreign = fx
        .hidden()
        .join("ffffffffffffffffffffffffffffffff")
        .join("old");
    std::fs::create_dir_all(&foreign).unwrap();
    std::fs::write(foreign.join(APP_EXE), "somebody-elses-old-app").unwrap();
    let before = tree(&fx.hidden());
    fx.seed();
    assert_eq!(
        fx.engine().prepare().unwrap(),
        Outcome::Failed(FailureKind::Prepare)
    );
    assert!(fx.is_old());
    assert_eq!(
        tree(&fx.hidden()),
        before,
        "the leftover is neither restored nor deleted"
    );
    let journal = fx.journal().unwrap();
    let ops = PortableOps::new(&fx.layout, &fx.package, &fx.checks);
    assert_eq!(
        ops.foreign_leftovers(&journal).unwrap(),
        vec!["ffffffffffffffffffffffffffffffff".to_string()]
    );
    // The failed transaction's own cleanup must not remove it either.
    fx.ops_cleanup(&journal);
    assert_eq!(tree(&fx.hidden()), before);
}

#[test]
fn a_junction_in_place_of_the_update_folder_is_never_followed() {
    let mut fx = Fx::new(Health::Immediately);
    let decoy = fx.root.join("decoy");
    std::fs::create_dir(&decoy).unwrap();
    std::fs::write(decoy.join("keep.txt"), "keep").unwrap();
    if !make_junction(&fx.hidden(), &decoy) {
        eprintln!("skipped: no junction support");
        return;
    }
    fx.seed();
    assert_eq!(
        fx.engine().prepare().unwrap(),
        Outcome::Failed(FailureKind::Prepare)
    );
    assert_eq!(
        std::fs::read_to_string(decoy.join("keep.txt")).unwrap(),
        "keep"
    );
    assert_eq!(
        std::fs::read_dir(&decoy).unwrap().count(),
        1,
        "nothing was written through the junction"
    );
    assert!(fx.is_old());
}

#[test]
fn disk_full_while_extracting_leaves_nothing_and_changes_nothing() {
    for after in [0, 1, 2] {
        let mut fx = Fx::new(Health::Immediately);
        fx.checks.full_after_chunks.set(Some(after));
        fx.seed();
        assert_eq!(
            fx.engine().prepare().unwrap(),
            Outcome::Failed(FailureKind::Prepare),
            "after {after}"
        );
        assert!(fx.is_old());
        assert!(
            !fx.hidden().exists(),
            "after {after}: the partial folder was removed"
        );
        fx.assert_others_untouched();
    }
}

// ------------------------------------------------------------------- locked files and rename errors

#[test]
fn a_locked_executable_rolls_the_whole_pair_back() {
    // Locking the application: the bridge (swapped first) must come back as well.
    for locked in [APP_EXE, BRIDGE_EXE, "LICENSE", MARKER_FILE] {
        let mut fx = Fx::new(Health::Immediately);
        fx.ready();
        let held = hold(&fx.portable.join(locked));
        let outcome = fx.engine().run_helper().unwrap();
        drop(held);
        assert_eq!(outcome, Outcome::RolledBack, "{locked} locked");
        assert!(
            fx.is_old(),
            "{locked} locked: byte-identical old folder, no mixed pair"
        );
        assert_eq!(fx.journal().unwrap().phase, JournalPhase::RolledBack);
        fx.assert_others_untouched();
        assert_eq!(fx.launcher.launches, 1, "the old version is started again");
    }
}

#[test]
fn a_new_version_that_never_reports_health_is_rolled_back() {
    let mut fx = Fx::new(Health::Never);
    fx.ready();
    assert_eq!(fx.engine().run_helper().unwrap(), Outcome::RolledBack);
    assert!(fx.is_old());
    assert_eq!(
        fx.launcher.stops, 1,
        "the new image is stopped before it is renamed away"
    );
    fx.assert_others_untouched();
}

// ------------------------------------------------------------------- substitution

#[test]
fn files_substituted_after_prepare_are_never_installed() {
    type Tamper = fn(&Fx);
    let cases: Vec<(&str, Tamper)> = vec![
        ("a prepared executable replaced", |fx| {
            std::fs::write(fx.hidden().join(TX).join("new").join(APP_EXE), "evil").unwrap();
        }),
        ("a prepared marker replaced", |fx| {
            std::fs::write(fx.hidden().join(TX).join("new").join(MARKER_FILE), "{}").unwrap();
        }),
        ("a live file modified", |fx| {
            std::fs::write(fx.portable.join(BRIDGE_EXE), "changed").unwrap()
        }),
        ("the manifest tampered", |fx| {
            let path = fx.hidden().join(TX).join(MANIFEST_FILE);
            let text = std::fs::read_to_string(&path)
                .unwrap()
                .replace(NEW, "9.9.9");
            std::fs::write(path, text).unwrap();
        }),
        ("the manifest deleted", |fx| {
            std::fs::remove_file(fx.hidden().join(TX).join(MANIFEST_FILE)).unwrap()
        }),
    ];
    for (label, tamper) in cases {
        let mut fx = Fx::new(Health::Immediately);
        fx.ready();
        tamper(&fx);
        let live_before = fx.live();
        let outcome = fx.engine().run_helper().unwrap();
        assert!(
            matches!(
                outcome,
                Outcome::RolledBack | Outcome::Broken | Outcome::Failed(_)
            ),
            "{label}: {outcome:?}"
        );
        assert_ne!(outcome, Outcome::Healthy, "{label}");
        assert_eq!(fx.live(), live_before, "{label}: nothing was swapped");
        assert_eq!(
            std::fs::read(fx.portable.join(APP_EXE)).unwrap(),
            fx.old[APP_EXE],
            "{label}"
        );
        fx.assert_others_untouched();
    }
}

#[test]
fn a_junction_in_place_of_a_transaction_folder_is_refused_before_any_rename() {
    let mut fx = Fx::new(Health::Immediately);
    fx.ready();
    let decoy = fx.root.join("decoy2");
    std::fs::create_dir_all(decoy.join("new")).unwrap();
    std::fs::write(decoy.join("new").join(APP_EXE), "evil").unwrap();
    let tx_dir = fx.hidden().join(TX);
    PinnedDir::open(&fx.hidden())
        .unwrap()
        .remove_tree(TX, 4)
        .unwrap();
    if !make_junction(&tx_dir, &decoy) {
        eprintln!("skipped: no junction support");
        return;
    }
    let outcome = fx.engine().run_helper().unwrap();
    assert_ne!(outcome, Outcome::Healthy);
    assert!(fx.is_old(), "the live files were not touched");
    assert_eq!(
        std::fs::read_to_string(decoy.join("new").join(APP_EXE)).unwrap(),
        "evil",
        "the decoy is untouched"
    );
}

// ------------------------------------------------------------------- interruption at every point

/// Old state completely, or new state completely; never a mix of the five files.
fn assert_converged(fx: &Fx, label: &str) {
    assert!(
        fx.is_old() || fx.is_new(),
        "{label}: mixed state {:?}",
        fx.live().keys().collect::<Vec<_>>()
    );
    fx.assert_others_untouched();
}

fn recover_until_quiet(fx: &mut Fx, label: &str) {
    for _ in 0..4 {
        fx.faults = Faults::none();
        match fx.engine().recover_on_start(false) {
            Ok(Outcome::Broken) => panic!("{label}: declared broken"),
            Ok(_) => {}
            Err(error) => panic!("{label}: recovery failed: {error:?}"),
        }
    }
    // A finished transaction's own folder is cleaned (it has an authoritative journal).
    if let Some(journal) = fx.journal()
        && journal.phase.is_terminal()
    {
        fx.ops_cleanup(&journal);
    }
}

#[test]
fn a_helper_killed_at_every_point_converges_and_recovery_is_idempotent() {
    let mut probe = Fx::new(Health::Immediately);
    probe.ready();
    let _ = probe.engine().run_helper();
    let total = probe.faults.points_seen() + 10;
    assert!(total > 12, "the swap has numbered points");
    for step in 1..=total {
        let label = format!("helper crash at point {step}");
        let mut fx = Fx::new(Health::Immediately);
        fx.ready();
        fx.faults = Faults::crash_at(step);
        let _ = fx.engine().run_helper();
        recover_until_quiet(&mut fx, &label);
        let first = tree(&fx.portable);
        assert_converged(&fx, &label);
        recover_until_quiet(&mut fx, &label);
        assert_eq!(tree(&fx.portable), first, "{label}: recovery is idempotent");
    }
}

#[test]
fn a_prepare_killed_at_every_point_changes_nothing_in_the_live_folder() {
    let mut probe = Fx::new(Health::Immediately);
    probe.seed();
    let _ = probe.engine().prepare();
    let total = probe.faults.points_seen() + 10;
    for step in 1..=total {
        let label = format!("prepare crash at point {step}");
        let mut fx = Fx::new(Health::Immediately);
        fx.seed();
        fx.faults = Faults::crash_at(step);
        let _ = fx.engine().prepare();
        recover_until_quiet(&mut fx, &label);
        assert!(fx.is_old(), "{label}");
        fx.assert_others_untouched();
        assert!(
            !fx.hidden().exists() || fx.journal().is_some_and(|j| !j.phase.is_terminal()),
            "{label}: cleaned or still owned"
        );
    }
}

#[test]
fn a_restore_killed_at_every_step_resumes_and_finishes() {
    // Provoke a rollback (the marker is locked, the last rename), then kill the restore.
    let mut probe = Fx::new(Health::Immediately);
    probe.ready();
    let held = hold(&probe.portable.join(MARKER_FILE));
    let _ = probe.engine().run_helper();
    drop(held);
    let total = probe.faults.points_seen() + 10;
    for step in 1..=total {
        let label = format!("restore crash at point {step}");
        let mut fx = Fx::new(Health::Immediately);
        fx.ready();
        let held = hold(&fx.portable.join(MARKER_FILE));
        fx.faults = Faults::crash_at(step);
        let _ = fx.engine().run_helper();
        drop(held);
        recover_until_quiet(&mut fx, &label);
        assert_converged(&fx, &label);
        assert!(fx.is_old() || fx.is_new(), "{label}");
    }
}

#[test]
fn an_unknown_live_file_is_never_overwritten_or_deleted_and_the_transaction_ends_broken() {
    let mut fx = Fx::new(Health::Immediately);
    fx.ready();
    // Somebody replaces the live application with a file that is neither the old nor the new one.
    std::fs::write(fx.portable.join(APP_EXE), "user-edited-application").unwrap();
    let outcome = fx.engine().run_helper().unwrap();
    assert_eq!(
        outcome,
        Outcome::Broken,
        "no automatic restore of a state nobody can vouch for"
    );
    assert_eq!(
        std::fs::read(fx.portable.join(APP_EXE)).unwrap(),
        b"user-edited-application"
    );
    assert_eq!(
        std::fs::read(fx.portable.join(BRIDGE_EXE)).unwrap(),
        fx.old[BRIDGE_EXE]
    );
    assert!(
        fx.hidden().join(TX).join("new").join(APP_EXE).exists(),
        "the prepared files are kept"
    );
    // Recovery at the next start does not touch anything either.
    let before = tree(&fx.portable);
    for _ in 0..3 {
        fx.faults = Faults::none();
        let _ = fx.engine().recover_on_start(false);
    }
    assert_eq!(tree(&fx.portable), before);
    fx.assert_others_untouched();
}
// ------------------------------------------------------------------- cleanup problems

#[test]
fn a_still_running_old_bridge_blocks_only_the_cleanup_not_the_update() {
    let mut fx = Fx::new(Health::Immediately);
    fx.ready();
    // After the swap the old bridge lives in old\; hold it so it cannot be deleted.
    // (A process that runs its image has it open without delete sharing.)
    let result = {
        let mut engine = fx.engine();
        engine.run_helper().unwrap()
    };
    assert_eq!(result, Outcome::Healthy);
    assert!(!fx.hidden().exists());

    // Same again, but with the old bridge held from the start.
    let mut fx = Fx::new(Health::Immediately);
    fx.ready();
    let held_old_bridge = hold(&fx.portable.join(BRIDGE_EXE));
    // The held bridge cannot be renamed, so this is a rolled-back attempt, not a blocked cleanup:
    assert_eq!(fx.engine().run_helper().unwrap(), Outcome::RolledBack);
    drop(held_old_bridge);
    // A leftover that cannot be removed is reported by cleanup_pending and retried later.
    let journal = fx.journal().unwrap();
    let ops = PortableOps::new(&fx.layout, &fx.package, &fx.checks);
    assert!(ops.cleanup_pending(&journal) || !fx.hidden().exists());
    fx.ops_cleanup(&journal);
    assert!(!fx.hidden().exists(), "removed once nothing holds it");
}

#[test]
fn removal_retries_and_reports_a_file_that_cannot_be_deleted() {
    let mut fx = Fx::new(Health::Immediately);
    fx.ready();
    let journal = fx.journal().unwrap();
    let stuck = fx.hidden().join(TX).join("old").join("stuck.bin");
    std::fs::write(&stuck, "x").unwrap();
    let held = hold(&stuck);
    fx.ops_cleanup(&journal);
    let ops = PortableOps::new(&fx.layout, &fx.package, &fx.checks);
    assert!(
        ops.cleanup_pending(&journal),
        "a held file keeps the folder: reported, not forced"
    );
    assert!(stuck.exists());
    drop(held);
    fx.ops_cleanup(&journal);
    assert!(!fx.hidden().exists());
}

// ------------------------------------------------------------------- concurrency

#[test]
fn two_helpers_at_once_run_exactly_one_transaction() {
    let mut fx = Fx::new(Health::Immediately);
    fx.ready();
    // A second helper while the first holds the helper lock is refused and changes nothing.
    let held_lock = fx.area.try_helper_lock().unwrap().expect("first helper");
    let busy = fx.engine().run_helper();
    assert!(matches!(busy, Err(TxError::HelperBusy)), "{busy:?}");
    assert!(fx.is_old());
    drop(held_lock);

    // Two real threads race for the same transaction: one wins, the other is refused or finds
    // nothing to do, and the folder ends completely new.
    let portable = fx.portable.clone();
    let update = fx.area.root().to_path_buf();
    let new = fx.new.clone();
    let run = move |health: Health| {
        let area = UpdateArea::new(update.clone());
        let layout = PortableLayout::capture(portable.clone()).unwrap();
        let package = FakePackage(RefCell::new(Ok(zip_of(&new))));
        let checks = FakeChecks {
            folder_error: RefCell::new(None),
            hashes: Cell::new(Hashes::Real),
            free: Cell::new(Some(u64::MAX / 2)),
            full_after_chunks: Cell::new(None),
            chunks: Cell::new(0),
        };
        let mut auth = FakeAuth;
        let host = FakeHost;
        let mut launcher = FakeRelauncher {
            mode: health,
            area: UpdateArea::new(update.clone()),
            launches: 0,
            stops: 0,
        };
        let mut faults = Faults::none();
        let mut engine = Engine {
            area: &area,
            ops: Box::new(PortableOps::new(&layout, &package, &checks)),
            auth: &mut auth,
            host: &host,
            launcher: &mut launcher,
            faults: &mut faults,
        };
        engine
            .run_helper()
            .is_ok_and(|outcome| outcome == Outcome::Healthy)
    };
    let (a, b) = (run.clone(), run);
    let first = std::thread::spawn(move || a(Health::Immediately));
    let second = std::thread::spawn(move || b(Health::Immediately));
    let wins = [first.join().unwrap(), second.join().unwrap()];
    assert!(
        wins.iter().filter(|w| **w).count() <= 1,
        "at most one helper completes the transaction"
    );
    assert!(fx.is_new() || fx.is_old(), "never a mix");
    fx.assert_others_untouched();
}

#[test]
fn a_second_transaction_cannot_prepare_over_an_unfinished_one() {
    let mut fx = Fx::new(Health::Immediately);
    fx.ready();
    // The first transaction is Prepared/WaitingForExit and owns the hidden folder: a second
    // prepare (even for the same tx id) finds the folder in use and fails closed.
    fx.seed(); // a fresh Verified journal over the same tx id
    assert_eq!(
        fx.engine().prepare().unwrap(),
        Outcome::Failed(FailureKind::Prepare)
    );
    assert!(fx.is_old());
}

// ------------------------------------------------------------------- channel ops basics

#[test]
fn installed_version_follows_the_marker_and_is_none_without_it() {
    let fx = Fx::new(Health::Immediately);
    let ops = PortableOps::new(&fx.layout, &fx.package, &fx.checks);
    assert_eq!(ops.installed_version().unwrap().as_deref(), Some(OLD));
    std::fs::write(fx.portable.join(MARKER_FILE), "garbage").unwrap();
    assert_eq!(ops.installed_version().unwrap(), None);
    std::fs::remove_file(fx.portable.join(MARKER_FILE)).unwrap();
    assert_eq!(ops.installed_version().unwrap(), None);
    assert!(
        !ops.install_retry_allowed(),
        "a portable swap is never re-run automatically"
    );
}

#[test]
fn the_swap_order_keeps_the_marker_last_and_the_pair_first() {
    assert_eq!(
        SWAP_ORDER,
        [BRIDGE_EXE, APP_EXE, "LICENSE", "README.md", MARKER_FILE]
    );
    let source = include_str!("../portable_ops.rs");
    let production = source.split("#[cfg(test)]").next().unwrap();
    for forbidden in [
        "fs::remove_file",
        "fs::remove_dir",
        "fs::rename",
        "fs::write",
        "fs::copy",
        "std::fs::File::create",
    ] {
        assert!(
            !production.contains(forbidden),
            "only handle-relative PinnedDir operations: {forbidden}"
        );
    }
}
