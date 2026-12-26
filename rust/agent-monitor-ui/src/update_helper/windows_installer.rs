//! Windows Installer (Inno Setup) backup, HKCU registry snapshot, and silent
//! Job-Object Setup runner.
//!
//! Preserves exact schema-1 `snapshot.json`, exact Inno switches
//! (`/SILENT /SUPPRESSMSGBOXES /NORESTART /NOCANCEL /SP- /LOG=<file>`, no `/DIR`),
//! Job Object `KILL_ON_JOB_CLOSE`, and per-user HKCU isolation.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Seek, SeekFrom};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use agent_usage_monitor_core::update::{
    TxId, expected_backup_name, is_link_or_reparse, read_bounded_nofollow, write_atomic_nofollow,
};
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, RegCloseKey, RegCreateKeyExW, RegDeleteKeyW,
    RegDeleteValueW, RegEnumValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW,
    RegSetValueExW,
};

use super::win_fs::{
    Blocked, hash_file, hash_reader, hex_of, open_held_readonly, pin_dir, reject_reparse_chain,
};

pub const APP_EXE: &str = "agent-usage-monitor.exe";
pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{11666F0A-E4E2-413E-B875-2472A4EFDB84}_is1";
pub const MIGRATION_KEY: &str = r"Software\Valenticus\AgentUsageMonitor\InstallerMigration";
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE: &str = "AgentUsageMonitor";
pub const SHORTCUT_NAME: &str = "AgentUsageMonitor.lnk";
pub const SNAPSHOT_SCHEMA: u32 = 1;
pub const SNAPSHOT_FILE: &str = "snapshot.json";
const SHORTCUT_COPY: &str = "shortcut.lnk";
const MAX_SNAPSHOT_BYTES: usize = 4 * 1024 * 1024;
pub const INNO_SWITCHES: [&str; 5] = [
    "/SILENT",
    "/SUPPRESSMSGBOXES",
    "/NORESTART",
    "/NOCANCEL",
    "/SP-",
];
pub const SETUP_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const CREATE_SUSPENDED: u32 = 0x0000_0004;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtResumeProcess(process: HANDLE) -> i32;
}

// ------------------------------------------------------------ HKCU Registry

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegValue {
    pub kind: u32,
    pub data_hex: String,
}

impl RegValue {
    pub fn data(&self) -> Option<Vec<u8>> {
        if self.data_hex.len() % 2 != 0 {
            return None;
        }
        (0..self.data_hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&self.data_hex[i..i + 2], 16).ok())
            .collect()
    }

    pub fn as_text(&self) -> Option<String> {
        if self.kind != 1 && self.kind != 2 {
            return None;
        }
        let data = self.data()?;
        let wide: Vec<u16> = data
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        Some(
            String::from_utf16_lossy(&wide)
                .trim_end_matches('\0')
                .to_string(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeySnapshot {
    pub values: BTreeMap<String, RegValue>,
}

fn wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct RegHandle(HKEY);
impl Drop for RegHandle {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn open_hkcu(key: &str, access: u32) -> Result<Option<RegHandle>, String> {
    let mut h: HKEY = std::ptr::null_mut();
    let code =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide_str(key).as_ptr(), 0, access, &mut h) };
    match code {
        0 => Ok(Some(RegHandle(h))),
        2 => Ok(None),
        other => Err(format!("registry open failed ({other})")),
    }
}

pub fn reg_read_value(key: &str, name: &str) -> Result<Option<RegValue>, String> {
    let Some(h) = open_hkcu(key, KEY_READ)? else {
        return Ok(None);
    };
    let name_w = wide_str(name);
    let mut kind = 0u32;
    let mut len = 0u32;
    let code = unsafe {
        RegQueryValueExW(
            h.0,
            name_w.as_ptr(),
            std::ptr::null(),
            &mut kind,
            std::ptr::null_mut(),
            &mut len,
        )
    };
    if code == 2 {
        return Ok(None);
    }
    if code != 0 {
        return Err(format!("registry query failed ({code})"));
    }
    let mut buf = vec![0u8; len as usize];
    let code = unsafe {
        RegQueryValueExW(
            h.0,
            name_w.as_ptr(),
            std::ptr::null(),
            &mut kind,
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    if code != 0 {
        return Err(format!("registry read failed ({code})"));
    }
    buf.truncate(len as usize);
    Ok(Some(RegValue {
        kind,
        data_hex: hex_of(&buf),
    }))
}

pub fn reg_set_value(key: &str, name: &str, value: &RegValue) -> Result<(), String> {
    let data = value
        .data()
        .ok_or_else(|| "invalid registry hex".to_string())?;
    let mut h: HKEY = std::ptr::null_mut();
    let code = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide_str(key).as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_READ | KEY_WRITE,
            std::ptr::null(),
            &mut h,
            std::ptr::null_mut(),
        )
    };
    if code != 0 {
        return Err(format!("registry create failed ({code})"));
    }
    let h = RegHandle(h);
    let code = unsafe {
        RegSetValueExW(
            h.0,
            wide_str(name).as_ptr(),
            0,
            value.kind,
            data.as_ptr(),
            data.len() as u32,
        )
    };
    if code != 0 {
        return Err(format!("registry set failed ({code})"));
    }
    Ok(())
}

pub fn reg_delete_value(key: &str, name: &str) -> Result<(), String> {
    let Some(h) = open_hkcu(key, KEY_WRITE)? else {
        return Ok(());
    };
    let code = unsafe { RegDeleteValueW(h.0, wide_str(name).as_ptr()) };
    if code == 0 || code == 2 {
        Ok(())
    } else {
        Err(format!("registry delete value failed ({code})"))
    }
}

pub fn reg_export_key(key: &str) -> Result<Option<KeySnapshot>, String> {
    let Some(h) = open_hkcu(key, KEY_READ)? else {
        return Ok(None);
    };
    let (mut sub_keys, mut count, mut max_name, mut max_data) = (0u32, 0u32, 0u32, 0u32);
    let code = unsafe {
        RegQueryInfoKeyW(
            h.0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
            &mut sub_keys,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut count,
            &mut max_name,
            &mut max_data,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if code != 0 {
        return Err(format!("registry info failed ({code})"));
    }
    if sub_keys != 0 {
        return Err("registry key has unsupported subkeys".to_string());
    }
    let mut values = BTreeMap::new();
    for i in 0..count {
        let mut name = vec![0u16; max_name as usize + 2];
        let mut name_len = name.len() as u32;
        let mut kind = 0u32;
        let mut data = vec![0u8; max_data as usize + 4];
        let mut data_len = data.len() as u32;
        let code = unsafe {
            RegEnumValueW(
                h.0,
                i,
                name.as_mut_ptr(),
                &mut name_len,
                std::ptr::null(),
                &mut kind,
                data.as_mut_ptr(),
                &mut data_len,
            )
        };
        if code != 0 {
            return Err(format!("registry enum failed ({code})"));
        }
        if !matches!(kind, 1 | 2 | 3 | 4 | 7 | 11) {
            return Err("unsupported registry value type".to_string());
        }
        data.truncate(data_len as usize);
        values.insert(
            String::from_utf16_lossy(&name[..name_len as usize]),
            RegValue {
                kind,
                data_hex: hex_of(&data),
            },
        );
    }
    Ok(Some(KeySnapshot { values }))
}

pub fn reg_restore_key(key: &str, snapshot: Option<&KeySnapshot>) -> Result<(), String> {
    let Some(snap) = snapshot else {
        let code = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, wide_str(key).as_ptr()) };
        return if code == 0 || code == 2 {
            Ok(())
        } else {
            Err(format!("registry delete key failed ({code})"))
        };
    };
    let existing = reg_export_key(key)?;
    if let Some(existing) = existing {
        for name in existing.values.keys() {
            if !snap.values.contains_key(name) {
                reg_delete_value(key, name)?;
            }
        }
    }
    for (name, val) in &snap.values {
        reg_set_value(key, name, val)?;
    }
    Ok(())
}

// ------------------------------------------------------------------ Snapshot

#[derive(Debug, Clone)]
pub struct Layout {
    pub app_dir: PathBuf,
    pub update_dir: PathBuf,
    pub shortcut: PathBuf,
    pub registry_keys: Vec<String>,
    pub run_key: String,
    pub run_value: String,
    pub uninstall_key: String,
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
    pub snapshot: Option<KeySnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub schema: u32,
    pub tx_id: String,
    pub files: Vec<FileRecord>,
    pub registry: Vec<KeyRecord>,
    pub shortcut: Option<FileRecord>,
    pub run: Option<RegValue>,
}

pub fn production_layout(app_dir: PathBuf, update_dir: PathBuf, programs: PathBuf) -> Layout {
    Layout {
        app_dir,
        update_dir,
        shortcut: programs.join(SHORTCUT_NAME),
        registry_keys: vec![UNINSTALL_KEY.to_string(), MIGRATION_KEY.to_string()],
        run_key: RUN_KEY.to_string(),
        run_value: RUN_VALUE.to_string(),
        uninstall_key: UNINSTALL_KEY.to_string(),
    }
}

/// The folder an `InstallLocation` value names.
fn folder_of(location: &str) -> PathBuf {
    PathBuf::from(location.trim_end_matches('\\'))
}

/// A real folder below a drive root with no link anywhere on its path.
fn usable_folder(dir: &Path) -> Result<(), Blocked> {
    if !dir.is_absolute() || dir.parent().is_none() {
        return Err(Blocked::Broken("not a folder path".to_string()));
    }
    reject_reparse_chain(dir, false).map_err(|e| Blocked::io("install folder", &e))?;
    let meta = std::fs::symlink_metadata(dir).map_err(|e| Blocked::io("install folder", &e))?;
    if !meta.is_dir() {
        return Err(Blocked::Broken(
            "install folder is not a folder".to_string(),
        ));
    }
    Ok(())
}

fn holds_application(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir.join(APP_EXE))
        .is_ok_and(|meta| meta.is_file() && !is_link_or_reparse(&meta))
}

/// The live `InstallLocation`, or `None` when there is no such text.
fn live_folder(uninstall_key: &str) -> Result<Option<PathBuf>, String> {
    Ok(reg_read_value(uninstall_key, "InstallLocation")?
        .and_then(|value| value.as_text())
        .filter(|text| !text.is_empty())
        .map(|text| folder_of(&text)))
}

fn programs_dir() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("APPDATA")?)
            .join("Microsoft\\Windows\\Start Menu\\Programs"),
    )
}

/// The layout of the installed application that an update is about to replace.
pub fn installed_layout(update_dir: &Path) -> Result<(Layout, PathBuf), String> {
    let app_dir = live_folder(UNINSTALL_KEY)?.ok_or("no InstallLocation")?;
    usable_folder(&app_dir).map_err(|b| b.reason().to_string())?;
    if !holds_application(&app_dir) {
        return Err("InstallLocation does not hold the application".to_string());
    }
    let programs = programs_dir().ok_or("APPDATA is not set")?;
    let exe = app_dir.join(APP_EXE);
    Ok((
        production_layout(app_dir, update_dir.to_path_buf(), programs),
        exe,
    ))
}

/// The layout used to finish or roll back the current transaction.
pub fn recovery_layout(
    update_dir: &Path,
    from_version: &str,
    tx_id: &TxId,
) -> Result<(Layout, PathBuf), Blocked> {
    let programs =
        programs_dir().ok_or_else(|| Blocked::Unavailable("APPDATA is not set".to_string()))?;
    let base = production_layout(PathBuf::new(), update_dir.to_path_buf(), programs);
    let layout = locate_for_recovery(base, from_version, tx_id)?;
    let exe = layout.app_dir.join(APP_EXE);
    Ok((layout, exe))
}

/// [`recovery_layout`] for a layout whose `app_dir` is still unknown. The live
/// `InstallLocation` wins when it is a usable folder that holds the
/// application. Setup deletes and rewrites the uninstall key and replaces the
/// executable, and can die in between: otherwise the folder comes from this
/// transaction's own verified backup.
pub fn locate_for_recovery(
    mut layout: Layout,
    from_version: &str,
    tx_id: &TxId,
) -> Result<Layout, Blocked> {
    let live = live_folder(&layout.uninstall_key).map_err(Blocked::Unavailable)?;
    let checked = live.map(|dir| (usable_folder(&dir), dir));
    layout.app_dir = match checked {
        Some((Ok(()), dir)) if holds_application(&dir) => dir,
        checked => backup_app_dir(&layout, from_version, tx_id).map_err(|backup| {
            match (checked, &backup) {
                // A live folder that only could not be examined may be fine later.
                (Some((Err(live @ Blocked::Unavailable(_)), _)), Blocked::Broken(_)) => live,
                _ => backup,
            }
        })?,
    };
    Ok(layout)
}

/// The folder recorded by the backup of this transaction: its hashes and names
/// are verified, its uninstall values describe the version being rolled back,
/// and the folder is a real one that holds the application, or, when Setup died
/// while replacing it, at least one file identical to the backup.
fn backup_app_dir(layout: &Layout, from_version: &str, tx_id: &TxId) -> Result<PathBuf, Blocked> {
    let (_, snap) = read_backup(layout, from_version, tx_id)?;
    let refused = |what: &str| Blocked::Broken(format!("backup {what}"));
    let values = &snap
        .registry
        .iter()
        .find(|r| r.key == layout.uninstall_key)
        .and_then(|r| r.snapshot.as_ref())
        .ok_or_else(|| refused("has no uninstall key"))?
        .values;
    let text = |name: &str| values.get(name).and_then(RegValue::as_text);
    if text("DisplayVersion").as_deref() != Some(from_version) {
        return Err(refused("is of another version"));
    }
    if !snap.files.iter().any(|f| f.name == APP_EXE) {
        return Err(refused("has no application"));
    }
    let app_dir = folder_of(&text("InstallLocation").ok_or_else(|| refused("has no folder"))?);
    usable_folder(&app_dir)?;
    let recognised = holds_application(&app_dir)
        || snap.files.iter().any(|f| {
            hash_file(&app_dir.join(&f.name))
                .is_ok_and(|(len, sha)| len == f.len && sha == f.sha256)
        });
    if !recognised {
        return Err(refused("names a folder without the application"));
    }
    Ok(app_dir)
}

fn backup_dir(layout: &Layout, from_version: &str, tx_id: &TxId) -> Result<PathBuf, String> {
    let name = expected_backup_name(
        agent_usage_monitor_core::update::Channel::WindowsInstaller,
        from_version,
        tx_id,
    )
    .map_err(|e| e.to_string())?;
    Ok(layout.update_dir.join(name.as_str()))
}

fn is_transient(name: &str) -> bool {
    name.ends_with(".aum-tmp") || (name.starts_with("is-") && name.ends_with(".tmp"))
}

pub fn create_backup(
    layout: &Layout,
    from_version: &str,
    tx_id: &TxId,
) -> Result<Snapshot, String> {
    reject_reparse_chain(&layout.app_dir, false).map_err(|e| e.to_string())?;
    let dest = backup_dir(layout, from_version, tx_id)?;
    reject_reparse_chain(&dest, true).map_err(|e| e.to_string())?;
    std::fs::create_dir(&dest).map_err(|e| e.to_string())?;

    let mut files = Vec::new();
    for entry in std::fs::read_dir(&layout.app_dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_transient(&name) {
            continue;
        }
        let meta = std::fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
        if !meta.is_file() {
            continue;
        }
        let bytes =
            read_bounded_nofollow(&entry.path(), 256 * 1024 * 1024).map_err(|e| e.to_string())?;
        write_atomic_nofollow(&dest.join(&name), &bytes).map_err(|e| e.to_string())?;
        let (len, sha256) = hash_file(&dest.join(&name)).map_err(|e| e.to_string())?;
        files.push(FileRecord { name, len, sha256 });
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));

    let shortcut = if layout.shortcut.exists() {
        let bytes =
            read_bounded_nofollow(&layout.shortcut, 1024 * 1024).map_err(|e| e.to_string())?;
        write_atomic_nofollow(&dest.join(SHORTCUT_COPY), &bytes).map_err(|e| e.to_string())?;
        let (len, sha256) = hash_file(&dest.join(SHORTCUT_COPY)).map_err(|e| e.to_string())?;
        Some(FileRecord {
            name: SHORTCUT_COPY.to_string(),
            len,
            sha256,
        })
    } else {
        None
    };

    let mut registry = Vec::new();
    for key in &layout.registry_keys {
        registry.push(KeyRecord {
            key: key.clone(),
            snapshot: reg_export_key(key)?,
        });
    }
    let run = reg_read_value(&layout.run_key, &layout.run_value)?;
    let snap = Snapshot {
        schema: SNAPSHOT_SCHEMA,
        tx_id: tx_id.as_str().to_string(),
        files,
        registry,
        shortcut,
        run,
    };
    let bytes = serde_json::to_vec_pretty(&snap).map_err(|e| e.to_string())?;
    write_atomic_nofollow(&dest.join(SNAPSHOT_FILE), &bytes).map_err(|e| e.to_string())?;
    Ok(snap)
}

/// A single path component that stays inside the folder it is joined to.
fn is_plain_name(name: &str) -> bool {
    !name.contains([':', '\\', '/'])
        && !name.ends_with(['.', ' '])
        && Path::new(name).file_name() == Some(std::ffi::OsStr::new(name))
}

pub fn load_backup(
    layout: &Layout,
    from_version: &str,
    tx_id: &TxId,
) -> Result<(PathBuf, Snapshot), String> {
    read_backup(layout, from_version, tx_id).map_err(|b| b.reason().to_string())
}

/// [`load_backup`] that tells a damaged backup from one that cannot be read now.
fn read_backup(
    layout: &Layout,
    from_version: &str,
    tx_id: &TxId,
) -> Result<(PathBuf, Snapshot), Blocked> {
    let dir = backup_dir(layout, from_version, tx_id).map_err(Blocked::Broken)?;
    let bytes = read_bounded_nofollow(&dir.join(SNAPSHOT_FILE), MAX_SNAPSHOT_BYTES)
        .map_err(|e| Blocked::io("backup snapshot", &e))?;
    let snap: Snapshot = serde_json::from_slice(&bytes)
        .map_err(|e| Blocked::Broken(format!("backup snapshot: {e}")))?;
    if snap.schema != SNAPSHOT_SCHEMA || snap.tx_id != tx_id.as_str() {
        return Err(Blocked::Broken("invalid backup snapshot".to_string()));
    }
    // The snapshot is a file on disk: it must not name anything outside the
    // application folder or the registry keys of this installation.
    if !snap.files.iter().all(|f| is_plain_name(&f.name))
        || snap
            .shortcut
            .as_ref()
            .is_some_and(|s| s.name != SHORTCUT_COPY)
        || !snap
            .registry
            .iter()
            .all(|r| layout.registry_keys.contains(&r.key))
    {
        return Err(Blocked::Broken(
            "backup snapshot names a foreign target".to_string(),
        ));
    }
    for f in &snap.files {
        let (len, sha) =
            hash_file(&dir.join(&f.name)).map_err(|e| Blocked::io("backup file", &e))?;
        if len != f.len || sha != f.sha256 {
            return Err(Blocked::Broken("backup file hash mismatch".to_string()));
        }
    }
    Ok((dir, snap))
}

pub fn restore_backup(layout: &Layout, from_version: &str, tx_id: &TxId) -> Result<(), String> {
    let (dir, snap) = load_backup(layout, from_version, tx_id)?;
    let _pin = pin_dir(&layout.app_dir).map_err(|e| e.to_string())?;
    for f in &snap.files {
        let dst = layout.app_dir.join(&f.name);
        let ok = hash_file(&dst).is_ok_and(|(l, s)| l == f.len && s == f.sha256);
        if !ok {
            let bytes = read_bounded_nofollow(&dir.join(&f.name), 256 * 1024 * 1024)
                .map_err(|e| e.to_string())?;
            write_atomic_nofollow(&dst, &bytes).map_err(|e| e.to_string())?;
        }
    }
    // Remove extra files added by the failed install.
    for entry in std::fs::read_dir(&layout.app_dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_transient(&name) && !snap.files.iter().any(|f| f.name == name) {
            let meta = std::fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
            if meta.is_file() {
                std::fs::remove_file(entry.path()).map_err(|e| e.to_string())?;
            }
        }
    }
    if let Some(sc) = &snap.shortcut {
        let bytes =
            read_bounded_nofollow(&dir.join(&sc.name), 1024 * 1024).map_err(|e| e.to_string())?;
        write_atomic_nofollow(&layout.shortcut, &bytes).map_err(|e| e.to_string())?;
    } else if layout.shortcut.exists() {
        let _ = std::fs::remove_file(&layout.shortcut);
    }
    for rec in &snap.registry {
        reg_restore_key(&rec.key, rec.snapshot.as_ref())?;
    }
    if reg_read_value(&layout.run_key, &layout.run_value)? != snap.run {
        match &snap.run {
            Some(v) => reg_set_value(&layout.run_key, &layout.run_value, v)?,
            None => reg_delete_value(&layout.run_key, &layout.run_value)?,
        }
    }
    Ok(())
}

/// Whether everything [`restore_backup`] would write is already in place.
pub fn matches_backup(layout: &Layout, from_version: &str, tx_id: &TxId) -> bool {
    let Ok((_, snap)) = load_backup(layout, from_version, tx_id) else {
        return false;
    };
    let same = |path: &Path, f: &FileRecord| {
        hash_file(path).is_ok_and(|(l, s)| l == f.len && s == f.sha256)
    };
    let Ok(mut entries) = std::fs::read_dir(&layout.app_dir) else {
        return false;
    };
    // A file the failed install added counts as a difference.
    let no_extras = entries.all(|entry| {
        entry.is_ok_and(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            is_transient(&name)
                || snap.files.iter().any(|f| f.name == name)
                || entry.file_type().is_ok_and(|t| !t.is_file())
        })
    });
    no_extras
        && snap
            .files
            .iter()
            .all(|f| same(&layout.app_dir.join(&f.name), f))
        && match &snap.shortcut {
            Some(f) => same(&layout.shortcut, f),
            None => !layout.shortcut.exists(),
        }
        && snap
            .registry
            .iter()
            .all(|r| reg_export_key(&r.key).is_ok_and(|now| now == r.snapshot))
        && reg_read_value(&layout.run_key, &layout.run_value).is_ok_and(|now| now == snap.run)
}

pub fn installed_version(layout: &Layout) -> Option<String> {
    reg_read_value(&layout.uninstall_key, "DisplayVersion")
        .ok()??
        .as_text()
}

// ------------------------------------------------------- HeldInstaller + Job

pub struct HeldInstaller {
    pub file: File,
    pub path: PathBuf,
}

impl HeldInstaller {
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut file = open_held_readonly(path)?;
        let _ = hash_reader(&mut file)?;
        file.seek(SeekFrom::Start(0))?;
        Ok(Self {
            file,
            path: path.to_path_buf(),
        })
    }

    pub fn reader(&mut self) -> io::Result<&mut File> {
        self.file.seek(SeekFrom::Start(0))?;
        Ok(&mut self.file)
    }
}

struct Job(HANDLE);
impl Drop for Job {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

/// Runs the verified Inno installer in a `KILL_ON_JOB_CLOSE` Job Object.
pub fn run_inno_setup(installer: &Path, log_path: &Path, timeout: Duration) -> Result<i32, String> {
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err("CreateJobObjectW failed".to_string());
    }
    let job = Job(job);
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    } == 0
    {
        return Err("SetInformationJobObject failed".to_string());
    }
    let mut cmd = Command::new(installer);
    cmd.args(INNO_SWITCHES)
        .arg(format!("/LOG={}", log_path.display()))
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let proc_handle = child.as_raw_handle();
    if unsafe { AssignProcessToJobObject(job.0, proc_handle) } == 0 {
        let _ = child.kill();
        let _ = child.wait();
        return Err("AssignProcessToJobObject failed".to_string());
    }
    if unsafe { NtResumeProcess(proc_handle) } != 0 {
        unsafe { TerminateJobObject(job.0, 1) };
        let _ = child.wait();
        return Err("NtResumeProcess failed".to_string());
    }
    let deadline = Instant::now() + timeout;
    let mut exit_code = None;
    loop {
        if exit_code.is_none()
            && let Some(status) = child.try_wait().map_err(|e| e.to_string())?
        {
            exit_code = Some(status.code().unwrap_or(1));
        }
        if exit_code.is_some() {
            let mut acct: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
            let ok = unsafe {
                QueryInformationJobObject(
                    job.0,
                    JobObjectBasicAccountingInformation,
                    (&mut acct as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    std::ptr::null_mut(),
                )
            };
            if ok != 0 && acct.ActiveProcesses == 0 {
                return Ok(exit_code.unwrap_or(1));
            }
        }
        if Instant::now() >= deadline {
            unsafe { TerminateJobObject(job.0, 1) };
            let _ = child.wait();
            return Err("Inno Setup timed out".to_string());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inno_switches_never_use_verysilent_or_dir() {
        assert!(INNO_SWITCHES.contains(&"/SILENT"));
        assert!(
            !INNO_SWITCHES
                .iter()
                .any(|s| s.eq_ignore_ascii_case("/VERYSILENT"))
        );
        assert!(
            !INNO_SWITCHES
                .iter()
                .any(|s| s.to_ascii_uppercase().starts_with("/DIR="))
        );
    }

    #[test]
    fn hkcu_round_trip_on_isolated_test_key() {
        let key = format!(r"Software\Valenticus\AUMTest-Min-{}", std::process::id());
        let _ = reg_restore_key(&key, None);
        let v_sz = RegValue {
            kind: 1,
            data_hex: hex_of(&[b'0', 0, b'.', 0, b'5', 0, 0, 0]),
        };
        let v_dw = RegValue {
            kind: 4,
            data_hex: hex_of(&42u32.to_le_bytes()),
        };
        reg_set_value(&key, "DisplayVersion", &v_sz).unwrap();
        reg_set_value(&key, "Count", &v_dw).unwrap();
        let snap = reg_export_key(&key).unwrap().unwrap();
        assert_eq!(
            snap.values
                .get("DisplayVersion")
                .unwrap()
                .as_text()
                .as_deref(),
            Some("0.5")
        );
        reg_set_value(&key, "Extra", &v_dw).unwrap();
        reg_restore_key(&key, Some(&snap)).unwrap();
        assert!(reg_read_value(&key, "Extra").unwrap().is_none());
        reg_restore_key(&key, None).unwrap();
        assert!(reg_export_key(&key).unwrap().is_none());
    }

    #[test]
    fn snapshot_and_restore_recover_modified_missing_and_extra_files() {
        let temp = tempfile::tempdir().unwrap();
        let app_dir = temp.path().join("app");
        let update_dir = temp.path().join("update");
        let programs = temp.path().join("programs");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::create_dir_all(&update_dir).unwrap();
        std::fs::create_dir_all(&programs).unwrap();
        let shortcut = programs.join(SHORTCUT_NAME);
        std::fs::write(app_dir.join(APP_EXE), b"old-exe").unwrap();
        std::fs::write(app_dir.join("LICENSE"), b"mit").unwrap();
        std::fs::write(&shortcut, b"lnk-old").unwrap();

        let key = format!(r"Software\Valenticus\AUMTest-Snap-{}", std::process::id());
        let _ = reg_restore_key(&key, None);
        let layout = Layout {
            app_dir: app_dir.clone(),
            update_dir,
            shortcut: shortcut.clone(),
            registry_keys: vec![key.clone()],
            run_key: key.clone(),
            run_value: "AgentUsageMonitor".to_string(),
            uninstall_key: key.clone(),
        };
        let tx = TxId::from_bytes([0x55; 16]).unwrap();
        create_backup(&layout, "0.5.0", &tx).unwrap();

        // Simulate failed upgrade: overwrite exe, remove LICENSE, add extra file, mutate shortcut.
        std::fs::write(app_dir.join(APP_EXE), b"broken-exe").unwrap();
        std::fs::remove_file(app_dir.join("LICENSE")).unwrap();
        std::fs::write(app_dir.join("junk.dll"), b"extra").unwrap();
        std::fs::write(&shortcut, b"lnk-new").unwrap();
        assert!(!matches_backup(&layout, "0.5.0", &tx));

        restore_backup(&layout, "0.5.0", &tx).unwrap();
        assert!(matches_backup(&layout, "0.5.0", &tx));
        assert_eq!(std::fs::read(app_dir.join(APP_EXE)).unwrap(), b"old-exe");
        assert_eq!(std::fs::read(app_dir.join("LICENSE")).unwrap(), b"mit");
        assert!(!app_dir.join("junk.dll").exists());
        assert_eq!(std::fs::read(&shortcut).unwrap(), b"lnk-old");
        let _ = reg_restore_key(&key, None);
    }

    #[test]
    fn proof_restore_refuses_traversal_names_and_foreign_keys_from_the_snapshot() {
        let t = tempfile::tempdir().unwrap();
        let (app, upd) = (t.path().join("app"), t.path().join("update"));
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(&upd).unwrap();
        std::fs::write(app.join(APP_EXE), b"old").unwrap();
        let key = format!(r"Software\Valenticus\AUMTest-Trav-{}", std::process::id());
        let layout = Layout {
            app_dir: app.clone(),
            update_dir: upd.clone(),
            shortcut: t.path().join("s.lnk"),
            registry_keys: vec![],
            run_key: key.clone(),
            run_value: "x".into(),
            uninstall_key: key.clone(),
        };
        let tx = TxId::from_bytes([0x7a; 16]).unwrap();
        let snapshot = create_backup(&layout, "0.5.0", &tx).unwrap();
        assert!(matches_backup(&layout, "0.5.0", &tx));
        std::fs::write(app.join("added.dll"), b"extra").unwrap();
        assert!(!matches_backup(&layout, "0.5.0", &tx));

        std::fs::write(upd.join("outside.txt"), b"payload").unwrap();
        let (len, sha256) = hash_file(&upd.join("outside.txt")).unwrap();
        let dir = backup_dir(&layout, "0.5.0", &tx).unwrap();
        let write = |snap: &Snapshot| {
            std::fs::write(dir.join(SNAPSHOT_FILE), serde_json::to_vec(snap).unwrap()).unwrap();
        };
        let mut traversal = snapshot.clone();
        let name = r"..\outside.txt".to_string();
        traversal.files.push(FileRecord { name, len, sha256 });
        write(&traversal);
        assert!(restore_backup(&layout, "0.5.0", &tx).is_err());
        assert!(!t.path().join("outside.txt").exists());

        let mut foreign = snapshot;
        foreign.registry.push(KeyRecord {
            key: key.clone(),
            snapshot: Some(KeySnapshot::default()),
        });
        write(&foreign);
        assert!(restore_backup(&layout, "0.5.0", &tx).is_err());
    }

    #[test]
    fn job_object_runner_captures_exit_code_and_terminates_on_timeout() {
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("setup.log");
        let code = run_inno_setup(Path::new("cmd.exe"), &log, Duration::from_millis(200));
        // cmd.exe with Inno switches prints help/exits quickly or times out cleanly without leaking.
        assert!(code.is_ok() || code.unwrap_err().contains("timed out"));
    }

    fn sz(text: &str) -> RegValue {
        let bytes: Vec<u8> = text
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        RegValue {
            kind: 1,
            data_hex: hex_of(&bytes),
        }
    }

    /// An installed 0.5.0 with a test uninstall key and its backup.
    struct Installed {
        temp: tempfile::TempDir,
        layout: Layout,
        key: String,
        tx: TxId,
    }

    impl Installed {
        fn new(name: &str) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let (app, update) = (temp.path().join("app"), temp.path().join("update"));
            std::fs::create_dir_all(&app).unwrap();
            std::fs::create_dir_all(&update).unwrap();
            std::fs::write(app.join(APP_EXE), b"old-exe").unwrap();
            let key = format!(r"Software\Valenticus\AUMTest-{name}-{}", std::process::id());
            let _ = reg_restore_key(&key, None);
            reg_set_value(
                &key,
                "InstallLocation",
                &sz(&format!("{}\\", app.display())),
            )
            .unwrap();
            reg_set_value(&key, "DisplayVersion", &sz("0.5.0")).unwrap();
            let layout = Layout {
                app_dir: app,
                update_dir: update,
                shortcut: temp.path().join("s.lnk"),
                registry_keys: vec![key.clone()],
                run_key: key.clone(),
                run_value: "Run".to_string(),
                uninstall_key: key.clone(),
            };
            let tx = TxId::from_bytes([0x44; 16]).unwrap();
            create_backup(&layout, "0.5.0", &tx).unwrap();
            Self {
                temp,
                layout,
                key,
                tx,
            }
        }

        fn examine(&self) -> Result<Layout, Blocked> {
            let mut unknown = self.layout.clone();
            unknown.app_dir = PathBuf::new();
            locate_for_recovery(unknown, "0.5.0", &self.tx)
        }

        fn locate(&self) -> Option<Layout> {
            self.examine().ok()
        }

        fn set_location(&self, value: &str) {
            reg_set_value(&self.key, "InstallLocation", &sz(value)).unwrap();
        }

        /// What Inno leaves between deleting the uninstall key and rewriting it.
        fn key_being_rewritten(&self) {
            reg_restore_key(&self.key, None).unwrap();
            let key = &self.key;
            reg_set_value(key, "Inno Setup: Setup Version", &sz("6.7.3")).unwrap();
        }
    }

    impl Drop for Installed {
        fn drop(&mut self) {
            let _ = reg_restore_key(&self.key, None);
        }
    }

    #[test]
    fn a_lost_install_location_is_recovered_from_this_transactions_backup() {
        for partial_key in [false, true] {
            let t = Installed::new(if partial_key { "Partial" } else { "Absent" });
            if partial_key {
                t.key_being_rewritten();
            } else {
                reg_restore_key(&t.key, None).unwrap();
            }
            std::fs::write(t.layout.app_dir.join(APP_EXE), b"new-exe").unwrap();

            let found = t.locate().expect("backup names the folder");
            assert_eq!(found.app_dir, t.layout.app_dir);
            restore_backup(&found, "0.5.0", &t.tx).unwrap();
            assert!(matches_backup(&found, "0.5.0", &t.tx));
            assert_eq!(installed_version(&found).as_deref(), Some("0.5.0"));
            assert_eq!(
                std::fs::read(found.app_dir.join(APP_EXE)).unwrap(),
                b"old-exe"
            );
        }
    }

    #[test]
    fn a_live_install_location_wins_and_a_lost_display_version_is_restored() {
        let t = Installed::new("Live");
        let elsewhere = t.temp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::write(elsewhere.join(APP_EXE), b"other").unwrap();
        t.set_location(&elsewhere.display().to_string());
        assert_eq!(t.locate().unwrap().app_dir, elsewhere);

        t.set_location(&t.layout.app_dir.display().to_string());
        reg_delete_value(&t.key, "DisplayVersion").unwrap();
        let found = t.locate().unwrap();
        restore_backup(&found, "0.5.0", &t.tx).unwrap();
        assert_eq!(installed_version(&found).as_deref(), Some("0.5.0"));
    }

    #[test]
    fn a_damaged_live_install_location_does_not_block_the_backup() {
        let t = Installed::new("Damaged");
        let file = t.temp.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        let empty = t.temp.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        let link = t.temp.path().join("link");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&t.layout.app_dir)
            .output()
            .unwrap();
        assert!(made.status.success());
        let damaged = [
            "relative\\folder".to_string(),
            "C:\\".to_string(),
            "C:\\a<b>|c".to_string(),
            t.temp.path().join("gone").display().to_string(),
            file.display().to_string(),
            empty.display().to_string(),
            link.display().to_string(),
        ];
        for value in &damaged {
            // The backup was made before the value was damaged.
            t.set_location(value);
            let found = t.locate().unwrap_or_else(|| panic!("{value}"));
            assert_eq!(found.app_dir, t.layout.app_dir, "{value}");
        }
        // A value that is not text at all.
        let number = RegValue {
            kind: 4,
            data_hex: "01000000".to_string(),
        };
        reg_set_value(&t.key, "InstallLocation", &number).unwrap();
        assert_eq!(t.locate().unwrap().app_dir, t.layout.app_dir);
    }

    #[test]
    fn a_setup_that_died_without_the_executable_is_still_rolled_back() {
        let t = Installed::new("NoExe");
        std::fs::write(t.layout.app_dir.join("LICENSE"), b"licence").unwrap();
        std::fs::remove_dir_all(backup_dir(&t.layout, "0.5.0", &t.tx).unwrap()).unwrap();
        create_backup(&t.layout, "0.5.0", &t.tx).unwrap();
        std::fs::remove_file(t.layout.app_dir.join(APP_EXE)).unwrap();

        // With the key intact and with the key being rewritten.
        for lost_key in [false, true] {
            if lost_key {
                t.key_being_rewritten();
            }
            let found = t.locate().expect("an unchanged file identifies the folder");
            assert_eq!(found.app_dir, t.layout.app_dir);
        }
        let found = t.locate().unwrap();
        restore_backup(&found, "0.5.0", &t.tx).unwrap();
        assert!(matches_backup(&found, "0.5.0", &t.tx));

        // Without the executable or any file of the backup it is not trusted.
        t.key_being_rewritten();
        std::fs::remove_file(t.layout.app_dir.join(APP_EXE)).unwrap();
        std::fs::write(t.layout.app_dir.join("LICENSE"), b"changed").unwrap();
        assert!(matches!(t.examine(), Err(Blocked::Broken(_))));
    }

    #[test]
    fn a_backup_that_cannot_be_read_now_is_not_declared_broken() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = Installed::new("Busy");
        t.key_being_rewritten();
        let snapshot = backup_dir(&t.layout, "0.5.0", &t.tx)
            .unwrap()
            .join(SNAPSHOT_FILE);
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&snapshot)
            .unwrap();
        assert!(matches!(t.examine(), Err(Blocked::Unavailable(_))));
        drop(held);
        assert!(t.locate().is_some());
    }

    #[test]
    fn an_untrustworthy_backup_names_no_folder() {
        let rewrite = |t: &Installed, edit: &dyn Fn(&mut Snapshot)| {
            let dir = backup_dir(&t.layout, "0.5.0", &t.tx).unwrap();
            let bytes = std::fs::read(dir.join(SNAPSHOT_FILE)).unwrap();
            let mut snap: Snapshot = serde_json::from_slice(&bytes).unwrap();
            edit(&mut snap);
            std::fs::write(dir.join(SNAPSHOT_FILE), serde_json::to_vec(&snap).unwrap()).unwrap();
        };
        let set = |snap: &mut Snapshot, name: &str, value: RegValue| {
            let values = &mut snap.registry[0].snapshot.as_mut().unwrap().values;
            values.insert(name.to_string(), value);
        };

        let t = Installed::new("Untrusted");
        t.key_being_rewritten();
        assert!(t.locate().is_some());
        let dir = backup_dir(&t.layout, "0.5.0", &t.tx).unwrap();

        // A folder without the application.
        let other = t.temp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        rewrite(&t, &|s| {
            set(s, "InstallLocation", sz(&other.display().to_string()))
        });
        assert!(t.locate().is_none());

        // A junction to a folder that does hold the application.
        let link = t.temp.path().join("link");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&t.layout.app_dir)
            .output()
            .unwrap();
        assert!(made.status.success());
        rewrite(&t, &|s| {
            set(s, "InstallLocation", sz(&link.display().to_string()))
        });
        assert!(t.locate().is_none());

        // Another version than the one this transaction rolls back to.
        rewrite(&t, &|s| {
            set(
                s,
                "InstallLocation",
                sz(&t.layout.app_dir.display().to_string()),
            );
            set(s, "DisplayVersion", sz("0.4.0"));
        });
        assert!(t.locate().is_none());

        // A damaged backup file.
        rewrite(&t, &|s| set(s, "DisplayVersion", sz("0.5.0")));
        assert!(t.locate().is_some());
        std::fs::write(dir.join(APP_EXE), b"damaged").unwrap();
        assert!(t.locate().is_none());

        // No backup at all.
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(t.locate().is_none());
    }
}
