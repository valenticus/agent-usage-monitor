//! Snapshot and restore of everything an Inno upgrade touches (architecture 30.4).
//!
//! Captured: every regular file of `{app}` (with SHA-256), the typed values of
//! the uninstall (`_is1`) and migration keys, the Start Menu shortcut, and the
//! `Run` value (so a change by Setup is detected). **Never** touched: the user's
//! settings, provider icons, trust state, journal or the `update` folder itself.
//!
//! Restore is **idempotent and resumable**: it compares before it writes, so
//! running it again after a crash at any step converges to the same state.

use std::path::{Path, PathBuf};

use agent_usage_monitor_core::update::{TxId, TxName};
use serde::{Deserialize, Serialize};

use super::fsx::{FsxError, PinnedDir, Step, plain_name, sha256_hex};
use super::registry::{KeySnapshot, RegError, RegValue, Registry};

pub const SNAPSHOT_SCHEMA: u32 = 1;
pub const SNAPSHOT_FILE: &str = "snapshot.json";
const SHORTCUT_COPY: &str = "shortcut.lnk";
const MAX_SNAPSHOT_BYTES: u64 = 4 * 1024 * 1024;

/// Where everything lives. Production values come from the Inno identity of
/// AgentUsageMonitor; tests use a disposable tree and a memory registry.
#[derive(Debug, Clone)]
pub struct Layout {
    pub app_dir: PathBuf,
    /// The `update` folder: backups and the journal live below it.
    pub update_dir: PathBuf,
    pub shortcut: PathBuf,
    /// `_is1` key first, then the migration key (paths below `HKCU`).
    pub registry_keys: Vec<String>,
    pub run_key: String,
    pub run_value: String,
    /// Where Inno stores the installed version (`DisplayVersion`).
    pub uninstall_key: String,
    /// File name of the application executable inside `app_dir`.
    pub app_exe: String,
}

#[derive(Debug)]
pub enum BackupError {
    Fs(FsxError),
    Registry(RegError),
    /// The recorded backup does not match its hashes or manifest.
    Corrupt(&'static str),
    /// The snapshot folder of this transaction already exists.
    AlreadyExists,
    /// Injected stop that models a killed process (tests).
    Crashed,
}

impl From<FsxError> for BackupError {
    fn from(error: FsxError) -> Self {
        BackupError::Fs(error)
    }
}

impl From<RegError> for BackupError {
    fn from(error: RegError) -> Self {
        BackupError::Registry(error)
    }
}

impl From<std::io::Error> for BackupError {
    fn from(error: std::io::Error) -> Self {
        BackupError::Fs(FsxError::Io(error))
    }
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BackupError::Fs(error) => write!(f, "{error}"),
            BackupError::Registry(error) => write!(f, "{error}"),
            BackupError::Corrupt(reason) => write!(f, "backup is not usable: {reason}"),
            BackupError::AlreadyExists => f.write_str("backup folder already exists"),
            BackupError::Crashed => f.write_str("process stopped"),
        }
    }
}

impl std::error::Error for BackupError {}

/// Failure and crash injection (tests only; the production value is inert).
#[derive(Debug, Default, Clone)]
pub struct Faults {
    /// Stop (as if killed) at the n-th numbered step, counted from 1.
    pub crash_at: Option<u32>,
    /// Fail every copy with "disk full" once this many chunks were written.
    pub disk_full_after_chunks: Option<u32>,
    /// Reading this `{app}` file fails (a locked or unreadable file).
    pub unreadable_file: Option<String>,
    counter: u32,
    chunks: u32,
}

impl Faults {
    pub fn none() -> Self {
        Faults::default()
    }

    pub fn crash_at(step: u32) -> Self {
        Faults {
            crash_at: Some(step),
            ..Faults::default()
        }
    }

    /// A numbered point at which a killed process would stop.
    pub fn point(&mut self) -> Result<(), BackupError> {
        self.counter += 1;
        if self.crash_at == Some(self.counter) {
            Err(BackupError::Crashed)
        } else {
            Ok(())
        }
    }

    pub fn points_seen(&self) -> u32 {
        self.counter
    }

    fn copy_hook(&mut self) -> impl FnMut(Step) -> std::io::Result<()> + '_ {
        move |step| {
            if step == Step::Chunk {
                self.chunks += 1;
                if self
                    .disk_full_after_chunks
                    .is_some_and(|limit| self.chunks > limit)
                {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::StorageFull,
                        "injected: no space left on device",
                    ));
                }
            }
            Ok(())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    pub name: String,
    pub len: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyRecord {
    pub key: String,
    /// `None`: the key did not exist.
    pub snapshot: Option<KeySnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub schema: u32,
    pub tx_id: String,
    pub files: Vec<FileRecord>,
    pub registry: Vec<KeyRecord>,
    /// The Start Menu shortcut as a file copy (`None`: absent).
    pub shortcut: Option<FileRecord>,
    /// The autostart value (`None`: absent). Restored only if it changed.
    pub run: Option<RegValue>,
}

/// Temporary files of Inno and of this code; never part of a snapshot.
pub fn is_transient(name: &str) -> bool {
    name.ends_with(".aum-tmp") || (name.starts_with("is-") && name.ends_with(".tmp"))
}

fn list_app_files(app: &PinnedDir) -> Result<Vec<String>, BackupError> {
    Ok(app
        .list_files()?
        .into_iter()
        .filter(|name| !is_transient(name))
        .collect())
}

fn shortcut_dir_and_name(shortcut: &Path) -> Result<(PathBuf, String), BackupError> {
    let dir = shortcut
        .parent()
        .ok_or(BackupError::Corrupt("shortcut path"))?;
    let name = shortcut
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(BackupError::Corrupt("shortcut name"))?;
    plain_name(name)?;
    Ok((dir.to_path_buf(), name.to_string()))
}

/// Opens a directory that may legitimately not exist (the Start-menu folder).
fn open_optional(path: &Path) -> Result<Option<PinnedDir>, BackupError> {
    match PinnedDir::open(path) {
        Ok(dir) => Ok(Some(dir)),
        Err(error) if error.is_not_found() => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Opens the directory, creating a missing LAST component one level at a time
/// (parents are never created through a link).
fn ensure_dir(path: &Path) -> Result<PinnedDir, BackupError> {
    match PinnedDir::open(path) {
        Ok(dir) => Ok(dir),
        Err(error) if error.is_not_found() => {
            let parent = path.parent().ok_or(BackupError::Corrupt("shortcut path"))?;
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or(BackupError::Corrupt("shortcut path"))?;
            let parent = ensure_dir(parent)?;
            match parent.create_subdir(name) {
                Ok(dir) => Ok(dir),
                Err(FsxError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    Ok(parent.open_subdir(name)?)
                }
                Err(error) => Err(error.into()),
            }
        }
        Err(error) => Err(error.into()),
    }
}

/// Creates the backup of this transaction under `layout.update_dir`.
/// A half-written folder is removed on every failure and never reported as complete.
pub fn create(
    layout: &Layout,
    registry: &dyn Registry,
    backup_name: &TxName,
    tx_id: &TxId,
    faults: &mut Faults,
) -> Result<Snapshot, BackupError> {
    let parent = PinnedDir::open(&layout.update_dir)?;
    let store = match parent.create_subdir(backup_name.as_str()) {
        Ok(store) => store,
        Err(FsxError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(BackupError::AlreadyExists);
        }
        Err(error) => return Err(error.into()),
    };
    let result = fill(layout, registry, &store, tx_id, faults);
    drop(store);
    if result.is_err() {
        // Remove only this transaction's own folder, and only its flat content.
        let _ = parent.remove_subdir(backup_name.as_str());
    }
    result
}

fn fill(
    layout: &Layout,
    registry: &dyn Registry,
    store: &PinnedDir,
    tx_id: &TxId,
    faults: &mut Faults,
) -> Result<Snapshot, BackupError> {
    let app = PinnedDir::open(&layout.app_dir)?;
    let mut files = Vec::new();
    for name in list_app_files(&app)? {
        faults.point()?;
        if faults.unreadable_file.as_deref() == Some(name.as_str()) {
            return Err(BackupError::Fs(FsxError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "injected: file is locked",
            ))));
        }
        let (len, sha256) = app.hash(&name)?;
        let mut source = app.open_read(&name)?;
        let written = {
            let mut hook = faults.copy_hook();
            store.copy_in(&mut source, &name, &sha256, &mut hook)?
        };
        if written != len {
            return Err(BackupError::Corrupt("length changed while copying"));
        }
        files.push(FileRecord { name, len, sha256 });
    }
    faults.point()?;
    let shortcut = {
        let (dir, name) = shortcut_dir_and_name(&layout.shortcut)?;
        match open_optional(&dir)? {
            Some(dir) if dir.exists(&name)? => {
                let (len, sha256) = dir.hash(&name)?;
                let mut source = dir.open_read(&name)?;
                let mut hook = faults.copy_hook();
                store.copy_in(&mut source, SHORTCUT_COPY, &sha256, &mut hook)?;
                Some(FileRecord { name, len, sha256 })
            }
            _ => None,
        }
    };
    faults.point()?;
    let mut keys = Vec::new();
    for key in &layout.registry_keys {
        keys.push(KeyRecord {
            key: key.clone(),
            snapshot: registry.export_key(key)?,
        });
    }
    let run = registry.read_value(&layout.run_key, &layout.run_value)?;
    let snapshot = Snapshot {
        schema: SNAPSHOT_SCHEMA,
        tx_id: tx_id.as_str().to_string(),
        files,
        registry: keys,
        shortcut,
        run,
    };
    faults.point()?;
    let bytes =
        serde_json::to_vec_pretty(&snapshot).map_err(|_| BackupError::Corrupt("manifest"))?;
    store.write_atomic(SNAPSHOT_FILE, &bytes)?;
    Ok(snapshot)
}

/// Reads and validates the manifest of a backup folder (untrusted input).
pub fn load(layout: &Layout, backup_name: &TxName, tx_id: &TxId) -> Result<Snapshot, BackupError> {
    let parent = PinnedDir::open(&layout.update_dir)?;
    let store = parent.open_subdir(backup_name.as_str())?;
    let mut file = store.open_read(SNAPSHOT_FILE)?;
    if file.metadata()?.len() > MAX_SNAPSHOT_BYTES {
        return Err(BackupError::Corrupt("manifest too large"));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut bytes)?;
    let snapshot: Snapshot =
        serde_json::from_slice(&bytes).map_err(|_| BackupError::Corrupt("manifest"))?;
    if snapshot.schema != SNAPSHOT_SCHEMA || snapshot.tx_id != tx_id.as_str() {
        return Err(BackupError::Corrupt(
            "manifest belongs to another transaction",
        ));
    }
    for record in snapshot.files.iter().chain(snapshot.shortcut.iter()) {
        plain_name(&record.name).map_err(|_| BackupError::Corrupt("file name"))?;
        if record.sha256.len() != 64 || !record.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(BackupError::Corrupt("hash"));
        }
    }
    Ok(snapshot)
}

/// Re-hashes every stored file: a backup is complete only when this passes.
pub fn verify(
    layout: &Layout,
    backup_name: &TxName,
    snapshot: &Snapshot,
) -> Result<(), BackupError> {
    let parent = PinnedDir::open(&layout.update_dir)?;
    let store = parent.open_subdir(backup_name.as_str())?;
    for record in &snapshot.files {
        let (len, hash) = store.hash(&record.name)?;
        if len != record.len || hash != record.sha256 {
            return Err(BackupError::Corrupt("stored file does not match its hash"));
        }
    }
    if let Some(record) = &snapshot.shortcut {
        let (len, hash) = store.hash(SHORTCUT_COPY)?;
        if len != record.len || hash != record.sha256 {
            return Err(BackupError::Corrupt(
                "stored shortcut does not match its hash",
            ));
        }
    }
    Ok(())
}

/// Restores the snapshot; safe to run again after a crash at any step.
pub fn restore(
    layout: &Layout,
    registry: &mut dyn Registry,
    backup_name: &TxName,
    snapshot: &Snapshot,
    faults: &mut Faults,
) -> Result<(), BackupError> {
    // Nothing is touched unless the backup itself is intact.
    verify(layout, backup_name, snapshot)?;
    let parent = PinnedDir::open(&layout.update_dir)?;
    let store = parent.open_subdir(backup_name.as_str())?;
    let app = PinnedDir::open(&layout.app_dir)?;
    // 1. files
    for record in &snapshot.files {
        faults.point()?;
        let current = if app.exists(&record.name)? {
            Some(app.hash(&record.name)?)
        } else {
            None
        };
        if current.as_ref().map(|(len, hash)| (*len, hash.as_str()))
            != Some((record.len, record.sha256.as_str()))
        {
            let mut source = store.open_read(&record.name)?;
            let mut hook = faults.copy_hook();
            app.copy_in(&mut source, &record.name, &record.sha256, &mut hook)?;
        }
    }
    // 2. files that the new version added (and temporary leftovers)
    for name in app.list_files()? {
        faults.point()?;
        let kept = snapshot.files.iter().any(|record| record.name == name);
        if !kept {
            app.remove(&name)?;
        }
    }
    // 3. registry
    for record in &snapshot.registry {
        faults.point()?;
        registry.restore_key(&record.key, record.snapshot.as_ref())?;
    }
    // 4. shortcut
    faults.point()?;
    let (dir, name) = shortcut_dir_and_name(&layout.shortcut)?;
    match &snapshot.shortcut {
        Some(record) => {
            let dir = ensure_dir(&dir)?;
            let same = dir.exists(&name)? && dir.hash(&name)?.1 == record.sha256;
            if !same {
                let mut source = store.open_read(SHORTCUT_COPY)?;
                let mut hook = faults.copy_hook();
                dir.copy_in(&mut source, &name, &record.sha256, &mut hook)?;
            }
        }
        None => {
            if let Some(dir) = open_optional(&dir)? {
                dir.remove(&name)?;
            }
        }
    }
    // 5. autostart value, only if it changed
    faults.point()?;
    let current = registry.read_value(&layout.run_key, &layout.run_value)?;
    if current != snapshot.run {
        match &snapshot.run {
            Some(value) => registry.set_value(&layout.run_key, &layout.run_value, value)?,
            None => registry.delete_value(&layout.run_key, &layout.run_value)?,
        }
    }
    Ok(())
}

/// What differs between the installed state and a snapshot (empty = identical).
pub fn differences(
    layout: &Layout,
    registry: &dyn Registry,
    snapshot: &Snapshot,
) -> Result<Vec<String>, BackupError> {
    let mut out = Vec::new();
    let app = PinnedDir::open(&layout.app_dir)?;
    let present = list_app_files(&app)?;
    for record in &snapshot.files {
        if !app.exists(&record.name)? {
            out.push(format!("missing {}", record.name));
        } else if app.hash(&record.name)?.1 != record.sha256 {
            out.push(format!("changed {}", record.name));
        }
    }
    for name in present {
        if !snapshot.files.iter().any(|record| record.name == name) {
            out.push(format!("extra {name}"));
        }
    }
    for record in &snapshot.registry {
        if registry.export_key(&record.key)? != record.snapshot {
            out.push(format!("registry {}", record.key));
        }
    }
    if registry.read_value(&layout.run_key, &layout.run_value)? != snapshot.run {
        out.push("run value".to_string());
    }
    let (dir, name) = shortcut_dir_and_name(&layout.shortcut)?;
    let current = match open_optional(&dir)? {
        Some(dir) if dir.exists(&name)? => Some(dir.hash(&name)?.1),
        _ => None,
    };
    if current
        != snapshot
            .shortcut
            .as_ref()
            .map(|record| record.sha256.clone())
    {
        out.push("shortcut".to_string());
    }
    Ok(out)
}

/// SHA-256 of a text, for fixtures.
pub fn hash_text(text: &str) -> String {
    sha256_hex(text.as_bytes())
}
