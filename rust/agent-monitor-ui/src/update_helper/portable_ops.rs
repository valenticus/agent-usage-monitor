//! `PortableOps`: the Windows Portable channel of the transaction engine (F9.5d).
//!
//! The engine keeps the order of the steps, the journal, the locks, the waits, the
//! health check and the bounded recovery; this module is only the channel: what the
//! installed state is, how it is backed up, swapped, compared and restored.
//!
//! **Swap by rename, never overwrite.** A running image can be renamed but neither
//! overwritten nor deleted (spike S1), so the portable folder `P` is changed only by
//! handle-relative renames inside the pinned folder:
//!
//! 1. *prepare* (application side): preflight, then the verified package is written
//!    to `P\_aum-update\<tx>\new\` (hidden folder, DP-7) and a manifest with the hash of
//!    every old and new file is written next to it;
//! 2. *install* (helper, application gone): for bridge, application, `LICENSE`,
//!    `README.md`, marker: rename the live file to `old\`, then rename the new one into
//!    place. The marker comes last, so the installed version ([`PortableOps::installed_version`],
//!    read from the marker) is the new one only when every file has been swapped;
//! 3. *restore* (rollback and recovery): the same renames in reverse, per file, driven
//!    only by what is on disk and the manifest, so it is idempotent and resumable.
//!
//! The pair of executables is all-or-nothing: any failure restores everything, and a
//! recovery that cannot restore exactly leaves the transaction `Broken` (nothing more
//! is touched automatically). Files that are not in the package are never touched,
//! and nothing is ever deleted except the transaction's own folder after a healthy
//! update (decision DP-6: leftovers without an authoritative journal are neither
//! restored nor deleted, they block a new transaction).

#![allow(dead_code)] // wired into the adapter in F9.5e

use std::path::{Path, PathBuf};
use std::time::Duration;

use agent_usage_monitor_core::update::{Fact, Journal};
use serde::{Deserialize, Serialize};

use super::backup::{BackupError, Faults};
use super::engine::{ChannelOps, SetupRequest, TxError};
use super::fsx::{FsxError, PinnedDir, Step};
use crate::portable_channel::{
    APP_EXE, BRIDGE_EXE, HashCheck, MARKER_FILE, PortableMarker, parse_marker, required_free_bytes,
};
use crate::portable_zip::{PortablePackage, read_package};

pub const HIDDEN_DIR: &str = "_aum-update";
const NEW_DIR: &str = "new";
const OLD_DIR: &str = "old";
const MANIFEST_FILE: &str = "manifest.json";
const MAX_MANIFEST_BYTES: u64 = 16 * 1024;
const MAX_TREE_DEPTH: u32 = 4;
const WRITE_CHUNK: usize = 256 * 1024;
/// Bridge first, then the application, marker last (see the module notes).
pub const SWAP_ORDER: [&str; 5] = [BRIDGE_EXE, APP_EXE, "LICENSE", "README.md", MARKER_FILE];

/// Where the portable install is.
#[derive(Debug, Clone)]
pub struct PortableLayout {
    /// The portable folder (the folder of `agent-usage-monitor.exe`).
    pub dir: PathBuf,
}

/// The verified package bytes (the helper holds the staged ZIP open; tests inject bytes).
pub trait PackageSource {
    fn read(&self) -> Result<Vec<u8>, String>;
}

/// The measurements of the environment; injectable so every refusal is testable.
pub trait PortableChecks {
    /// The folder is a positive Portable install (marker, version, link-free chain,
    /// supported volume, rename right); returns the marker.
    fn folder(&self, exe: &Path, expected_version: &str) -> Result<PortableMarker, String>;
    /// Hash both live executables against the marker, with a bounded wait.
    fn live_hashes(&self, dir: &Path, marker: &PortableMarker) -> HashCheck;
    /// Free bytes on the volume of `dir`.
    fn free_bytes(&self, dir: &Path) -> Option<u64>;
    /// Called for every written chunk and before every rename (disk-full injection).
    fn on_write(&self, _step: Step) -> std::io::Result<()> {
        Ok(())
    }
    /// Pause between attempts to remove the transaction folder.
    fn cleanup_pause(&self) -> Duration {
        Duration::from_millis(150)
    }
}

/// Production measurements: the positive gate of F9.5b, `verify_hashes`, `free_bytes_available`.
pub struct SystemChecks {
    pub hash_budget: Duration,
}

impl PortableChecks for SystemChecks {
    fn folder(&self, exe: &Path, expected_version: &str) -> Result<PortableMarker, String> {
        crate::portable_channel::check_folder(exe, Some(expected_version))
            .map_err(|r| format!("{r:?}"))
    }
    fn live_hashes(&self, dir: &Path, marker: &PortableMarker) -> HashCheck {
        crate::portable_channel::verify_hashes(dir, marker, self.hash_budget)
    }
    fn free_bytes(&self, dir: &Path) -> Option<u64> {
        crate::portable_channel::free_bytes_available(dir)
    }
}

// ------------------------------------------------------------------ manifest

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Digest {
    size: u64,
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestFile {
    name: String,
    /// `None`: the file did not exist before the update.
    old: Option<Digest>,
    new: Digest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    tx: String,
    from_version: String,
    to_version: String,
    files: Vec<ManifestFile>,
}

impl Manifest {
    fn file(&self, name: &str) -> Option<&ManifestFile> {
        self.files.iter().find(|file| file.name == name)
    }
}

/// What a live file is, compared with the manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Live {
    Absent,
    Old,
    New,
    Other,
}

type Res<T> = Result<T, BackupError>;

/// Which transaction a manifest must belong to.
struct Ident<'a> {
    tx: &'a str,
    from: &'a str,
    to: &'a str,
}

fn io(error: std::io::Error) -> BackupError {
    BackupError::Fs(FsxError::Io(error))
}

fn digest_of(bytes: &[u8]) -> Digest {
    Digest {
        size: bytes.len() as u64,
        sha256: super::fsx::sha256_hex(bytes),
    }
}

pub struct PortableOps<'a> {
    pub layout: &'a PortableLayout,
    pub package: &'a dyn PackageSource,
    pub checks: &'a dyn PortableChecks,
}

impl PortableOps<'_> {
    fn exe_path(&self) -> PathBuf {
        self.layout.dir.join(APP_EXE)
    }

    fn open_dir(&self) -> Res<PinnedDir> {
        Ok(PinnedDir::open(&self.layout.dir)?)
    }

    fn tx_name(journal: &Journal) -> &str {
        journal.tx_id.as_str()
    }

    fn ident(journal: &Journal) -> Ident<'_> {
        Ident {
            tx: journal.tx_id.as_str(),
            from: &journal.from_version,
            to: &journal.to_version,
        }
    }

    /// `P\_aum-update\<tx>` (pinned), when it exists.
    fn open_tx(&self, ident: &Ident<'_>) -> Res<PinnedDir> {
        let hidden = self.open_dir()?.open_subdir(HIDDEN_DIR)?;
        Ok(hidden.open_subdir(ident.tx)?)
    }

    fn read_manifest(&self, tx: &PinnedDir, ident: &Ident<'_>) -> Res<Manifest> {
        use std::io::Read;
        let file = tx.open_read(MANIFEST_FILE)?;
        let mut bytes = Vec::new();
        file.take(MAX_MANIFEST_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(BackupError::Corrupt("manifest is too large"));
        }
        let manifest: Manifest = serde_json::from_slice(&bytes)
            .map_err(|_| BackupError::Corrupt("manifest is damaged"))?;
        let names: Vec<&str> = manifest.files.iter().map(|f| f.name.as_str()).collect();
        if manifest.schema != 1
            || manifest.tx != ident.tx
            || manifest.from_version != ident.from
            || manifest.to_version != ident.to
            || names != SWAP_ORDER
        {
            return Err(BackupError::Corrupt(
                "manifest does not belong to this transaction",
            ));
        }
        Ok(manifest)
    }

    fn classify(&self, dir: &PinnedDir, entry: &ManifestFile) -> Res<Live> {
        if !dir.exists(&entry.name)? {
            return Ok(Live::Absent);
        }
        let (size, sha256) = dir.hash(&entry.name)?;
        let live = Digest { size, sha256 };
        if entry.old.as_ref() == Some(&live) {
            return Ok(Live::Old);
        }
        if entry.new == live {
            return Ok(Live::New);
        }
        Ok(Live::Other)
    }

    fn matches_old(&self, ident: &Ident<'_>) -> Res<bool> {
        let tx = self.open_tx(ident)?;
        let manifest = self.read_manifest(&tx, ident)?;
        let dir = self.open_dir()?;
        for entry in &manifest.files {
            let live = self.classify(&dir, entry)?;
            let ok = matches!((live, &entry.old), (Live::Old, _) | (Live::Absent, None));
            if !ok {
                return Ok(false);
            }
        }
        Ok(true)
    }

    // -------------------------------------------------------------- prepare

    fn prepare(&self, journal: &Journal, faults: &mut Faults) -> Res<()> {
        let refuse = |reason: &'static str| BackupError::Corrupt(reason);
        // Channel, marker, version, volume, rename right.
        let marker = self
            .checks
            .folder(&self.exe_path(), &journal.from_version)
            .map_err(|_| refuse("this folder is not a supported Portable install"))?;
        if marker.version != journal.from_version {
            return Err(refuse("the marker does not describe the running version"));
        }
        // Both live executables are what the marker says.
        match self.checks.live_hashes(&self.layout.dir, &marker) {
            HashCheck::Match => {}
            HashCheck::Mismatch(_) => {
                return Err(refuse("a live executable differs from the marker"));
            }
            HashCheck::Unavailable(_) => {
                return Err(refuse("a live executable could not be read in time"));
            }
        }
        // The package: the strict reader verifies every byte before anything is written.
        let bytes = self
            .package
            .read()
            .map_err(|_| refuse("the staged package cannot be read"))?;
        let package = read_package(&bytes, &journal.to_version)
            .map_err(|_| refuse("the staged package is not a valid Portable package"))?;
        drop(bytes);
        let files = package_files(&package);
        // Space for the new files (the old ones are renamed, not copied).
        let needed: u64 = files.iter().map(|(_, data)| data.len() as u64).sum();
        match self.checks.free_bytes(&self.layout.dir) {
            Some(free) if free >= required_free_bytes(needed) => {}
            _ => return Err(refuse("not enough free space on the portable volume")),
        }
        faults.point()?;

        // The hidden folder. Anything in it that is not this transaction's own folder is a
        // leftover without an authoritative journal: reported, never touched (DP-6).
        let dir = self.open_dir()?;
        let hidden = match dir.open_subdir(HIDDEN_DIR) {
            Ok(hidden) => hidden,
            Err(error) if error.is_not_found() => dir.create_hidden_subdir(HIDDEN_DIR)?,
            Err(error) => return Err(error.into()),
        };
        if !hidden.list_entries()?.is_empty() {
            return Err(refuse("leftovers of an earlier update are still there"));
        }
        let tx = match hidden.create_subdir(Self::tx_name(journal)) {
            Ok(tx) => tx,
            Err(FsxError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(BackupError::AlreadyExists);
            }
            Err(error) => return Err(error.into()),
        };
        let new = tx.create_subdir(NEW_DIR)?;
        let _old = tx.create_subdir(OLD_DIR)?;
        faults.point()?;

        // Old state: the executables are known from the verified marker, the rest is hashed.
        let mut manifest_files = Vec::new();
        for name in SWAP_ORDER {
            let new_digest = digest_of(data_of(&files, name));
            let old = if !dir.exists(name)? {
                None
            } else if name == APP_EXE {
                Some(Digest {
                    size: marker.app.size,
                    sha256: marker.app.sha256.clone(),
                })
            } else if name == BRIDGE_EXE {
                Some(Digest {
                    size: marker.bridge.size,
                    sha256: marker.bridge.sha256.clone(),
                })
            } else {
                let (size, sha256) = dir.hash(name)?;
                Some(Digest { size, sha256 })
            };
            manifest_files.push(ManifestFile {
                name: name.to_string(),
                old,
                new: new_digest,
            });
        }
        // New files into `new\`, each written whole or not at all, then re-hashed.
        for name in SWAP_ORDER {
            faults.point()?;
            let data = data_of(&files, name);
            let mut hooks = |step: Step| self.checks.on_write(step);
            new.write_stream(name, &mut hooks, &mut |sink, hooks| {
                for chunk in data.chunks(WRITE_CHUNK) {
                    hooks(Step::Chunk)?;
                    sink.write_all(chunk)?;
                }
                Ok(())
            })?;
            let entry = manifest_files
                .iter()
                .find(|f| f.name == name)
                .expect("built above");
            let (size, sha256) = new.hash(name)?;
            if (Digest { size, sha256 }) != entry.new {
                return Err(BackupError::Corrupt(
                    "a written file does not match the package",
                ));
            }
        }
        faults.point()?;
        let manifest = Manifest {
            schema: 1,
            tx: journal.tx_id.as_str().to_string(),
            from_version: journal.from_version.clone(),
            to_version: journal.to_version.clone(),
            files: manifest_files,
        };
        let bytes = serde_json::to_vec(&manifest).map_err(|_| BackupError::Corrupt("manifest"))?;
        tx.write_atomic(MANIFEST_FILE, &bytes)?;
        Ok(())
    }

    // -------------------------------------------------------------- install

    /// The swap. `Ok(true)` when every file is in place.
    fn swap(&self, ident: &Ident<'_>, faults: &mut Faults) -> Result<bool, BackupError> {
        let tx = self.open_tx(ident)?;
        let manifest = self.read_manifest(&tx, ident)?;
        let new = tx.open_subdir(NEW_DIR)?;
        let old = tx.open_subdir(OLD_DIR)?;
        let dir = self.open_dir()?;
        // Nothing moves unless the live files are still the old ones and the new ones intact.
        for entry in &manifest.files {
            if new.hash(&entry.name).map_err(BackupError::from)?
                != (entry.new.size, entry.new.sha256.clone())
            {
                return Err(BackupError::Corrupt("a prepared file changed"));
            }
            match self.classify(&dir, entry)? {
                Live::Old | Live::Absent => {}
                _ => return Err(BackupError::Corrupt("a live file changed since the backup")),
            }
        }
        for entry in &manifest.files {
            if entry.old.as_ref() == Some(&entry.new) {
                continue; // identical content: left alone
            }
            faults.point()?;
            if entry.old.is_some() {
                dir.rename_file_to(&entry.name, &old, &entry.name)?;
            }
            faults.point()?;
            new.rename_file_to(&entry.name, &dir, &entry.name)?;
        }
        Ok(true)
    }

    // -------------------------------------------------------------- restore

    fn restore(&self, ident: &Ident<'_>, faults: &mut Faults) -> Res<()> {
        let tx = self.open_tx(ident)?;
        let manifest = self.read_manifest(&tx, ident)?;
        let new = tx.open_subdir(NEW_DIR)?;
        let old = tx.open_subdir(OLD_DIR)?;
        let dir = self.open_dir()?;
        for name in SWAP_ORDER.iter().rev() {
            let entry = manifest.file(name).expect("validated names");
            faults.point()?;
            match self.classify(&dir, entry)? {
                Live::New if entry.old.as_ref() != Some(&entry.new) => {
                    // The new file back to `new\`, then the old one back in place.
                    dir.rename_file_to(name, &new, name)?;
                    faults.point()?;
                    if entry.old.is_some() {
                        old.rename_file_to(name, &dir, name)?;
                    }
                }
                Live::Old => {}
                Live::Absent => match entry.old {
                    None => {}
                    Some(_) => old.rename_file_to(name, &dir, name)?,
                },
                // Identical old and new content is classified `Old` above; this is the
                // unreachable remainder and, for a file that matches neither, a refusal:
                // an unknown file is never overwritten or deleted.
                Live::New | Live::Other => {
                    return Err(BackupError::Corrupt(
                        "a live file is neither the old nor the new one",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Removes the transaction folder (and the hidden folder when it is then empty).
    /// Best effort and bounded: an old image that is still running cannot be deleted.
    fn remove_tx(&self, journal: &Journal) -> Res<()> {
        let dir = self.open_dir()?;
        let hidden = match dir.open_subdir(HIDDEN_DIR) {
            Ok(hidden) => hidden,
            Err(error) if error.is_not_found() => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let mut last = Ok(());
        for attempt in 0..3 {
            last = hidden.remove_tree(Self::tx_name(journal), MAX_TREE_DEPTH);
            if last.is_ok() {
                break;
            }
            if attempt < 2 {
                std::thread::sleep(self.checks.cleanup_pause());
            }
        }
        last?;
        if hidden.list_entries()?.is_empty() {
            drop(hidden);
            let _ = dir.remove_tree(HIDDEN_DIR, 1);
        }
        Ok(())
    }

    /// True while the transaction folder of `journal` still exists (cleanup pending).
    pub fn cleanup_pending(&self, journal: &Journal) -> bool {
        self.open_tx(&Self::ident(journal)).is_ok()
    }

    /// Entries of the hidden folder that do not belong to `journal`: leftovers without an
    /// authoritative journal. They are reported (`Unconfirmed`), never restored or deleted.
    pub fn foreign_leftovers(&self, journal: &Journal) -> Vec<String> {
        let Ok(dir) = self.open_dir() else {
            return Vec::new();
        };
        let Ok(hidden) = dir.open_subdir(HIDDEN_DIR) else {
            return Vec::new();
        };
        hidden
            .list_entries()
            .unwrap_or_default()
            .into_iter()
            .filter(|name| name != Self::tx_name(journal))
            .collect()
    }
}

fn package_files(package: &PortablePackage) -> Vec<(&'static str, &[u8])> {
    vec![
        (APP_EXE, package.app.as_slice()),
        (BRIDGE_EXE, package.bridge.as_slice()),
        ("LICENSE", package.license.as_slice()),
        ("README.md", package.readme.as_slice()),
        (MARKER_FILE, package.marker.as_slice()),
    ]
}

fn data_of<'a>(files: &[(&'static str, &'a [u8])], name: &str) -> &'a [u8] {
    files
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, d)| *d)
        .expect("all five names")
}

impl ChannelOps for PortableOps<'_> {
    fn app_present(&self) -> bool {
        PinnedDir::open(&self.layout.dir)
            .and_then(|dir| dir.exists(APP_EXE))
            .unwrap_or(false)
    }

    /// The version in the live marker; `None` when there is no readable marker.
    fn installed_version(&self) -> Result<Option<String>, TxError> {
        use std::io::Read;
        let Ok(dir) = PinnedDir::open(&self.layout.dir) else {
            return Ok(None);
        };
        let Ok(file) = dir.open_read(MARKER_FILE) else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        if file.take(4097).read_to_end(&mut bytes).is_err() {
            return Ok(None);
        }
        Ok(parse_marker(&bytes).ok().map(|marker| marker.version))
    }

    fn create_backup(&mut self, journal: &Journal, faults: &mut Faults) -> Result<(), TxError> {
        Ok(self.prepare(journal, faults)?)
    }

    fn remove_backup(&self, journal: &Journal) {
        let _ = self.remove_tx(journal);
    }

    fn backup_loadable(&self, journal: &Journal) -> Result<bool, TxError> {
        let loadable = (|| -> Res<()> {
            let ident = Self::ident(journal);
            let tx = self.open_tx(&ident)?;
            self.read_manifest(&tx, &ident)?;
            tx.open_subdir(NEW_DIR)?;
            tx.open_subdir(OLD_DIR)?;
            Ok(())
        })();
        match loadable {
            Ok(()) => Ok(true),
            Err(BackupError::Crashed) => Err(TxError::Crashed),
            Err(_) => Ok(false),
        }
    }

    fn restore_backup(&mut self, journal: &Journal, faults: &mut Faults) -> Result<(), TxError> {
        Ok(self.restore(&Self::ident(journal), faults)?)
    }

    fn matches_backup(&self, journal: &Journal) -> Result<bool, TxError> {
        Ok(self.matches_old(&Self::ident(journal))?)
    }

    fn installed_matches_old(&self, journal: &Journal) -> Fact {
        match self.matches_old(&Self::ident(journal)) {
            Ok(true) => Fact::Yes,
            Ok(false) => Fact::No,
            Err(_) => Fact::Unknown,
        }
    }

    /// The swap. A rename that fails ends in a non-zero "exit" so the engine rolls back;
    /// only a killed process (an injected crash) propagates as such.
    fn run_install(&mut self, request: &SetupRequest, faults: &mut Faults) -> Result<i32, TxError> {
        let ident = Ident {
            tx: request.tx_id.as_str(),
            from: &request.from_version,
            to: &request.to_version,
        };
        match self.swap(&ident, faults) {
            Ok(_) => Ok(0),
            Err(BackupError::Crashed) => Err(TxError::Crashed),
            Err(_) => Ok(1),
        }
    }

    /// A portable swap is not retried: after a failed restore the transaction is `Broken`.
    fn install_retry_allowed(&self) -> bool {
        false
    }
}

#[cfg(test)]
pub(crate) mod tests;
