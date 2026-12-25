//! Minimal Windows Portable channel gate, `target-<tx>.json` sidecar,
//! `_aum-update/<tx>` rename-swap, rollback, and deferred cleanup.
//!
//! Preserves:
//! - exact `aum-portable.json` schema-1 validation (matches `New-PortableZip.ps1`);
//! - positive Portable gate (NTFS/ReFS fixed volume, link-free chain, DELETE right);
//! - rename-to-`old\` then rename-`new\`-into-place in `SWAP_ORDER` (marker last,
//!   tolerating a running `agent-usage-monitor-claude-bridge.exe`);
//! - DP-6 (foreign leftovers in `_aum-update\` block updates untouched);
//! - DP-8 (only explicit `--enable-claude-bridge` carried on restart);
//! - schema-1 `target-<tx>.json` & `_aum-update/<tx>/manifest.json` compatibility.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use agent_usage_monitor_core::update::{
    Channel, Journal, TxId, read_bounded_nofollow, write_atomic_nofollow,
};
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, FILE_READ_ATTRIBUTES,
    GetDiskFreeSpaceExW, GetDriveTypeW, GetVolumeInformationW, SetFileAttributesW,
};

use super::win_fs::{
    Blocked, FileIdentity, dir_identity, hash_file, hash_reader, open_for_move, open_held_readonly,
    pin_dir, reject_reparse_chain, remove_own_empty_dir, remove_tree_nofollow, rename_held,
    rename_no_replace, sha256_bytes, wide,
};
use crate::portable_channel::{APP_EXE, BRIDGE_EXE, MARKER_FILE, PortableMarker, parse_marker};
use crate::portable_zip::{PortablePackage, read_package};
pub const UPDATE_SUBDIR: &str = "_aum-update";
pub const MANIFEST_FILE: &str = "manifest.json";
pub const SWAP_ORDER: [&str; 5] = [BRIDGE_EXE, APP_EXE, "LICENSE", "README.md", MARKER_FILE];
pub const HASH_BUDGET: Duration = Duration::from_secs(90);
const DRIVE_FIXED: u32 = 3;
const MAX_MARKER_BYTES: usize = 4096;
const MAX_TARGET_BYTES: usize = 8192;
const MAX_MANIFEST_BYTES: usize = 16 * 1024;
const SPACE_FLOOR_BYTES: u64 = 64 * 1024 * 1024;

pub fn read_marker(dir: &Path) -> Option<PortableMarker> {
    let bytes = read_bounded_nofollow(&dir.join(MARKER_FILE), MAX_MARKER_BYTES).ok()?;
    parse_marker(&bytes).ok()
}

pub fn free_bytes_available(dir: &Path) -> Option<u64> {
    let mut avail = 0u64;
    let w = wide(dir);
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            w.as_ptr(),
            &mut avail,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(avail)
}

pub fn required_free_bytes(archive_bytes: u64) -> Option<u64> {
    let scaled = archive_bytes.checked_mul(6)?.div_ceil(5);
    scaled.checked_add(SPACE_FLOOR_BYTES)
}

fn volume_ok(dir: &Path) -> bool {
    let Some(root) = dir.components().next() else {
        return false;
    };
    let mut root_path = PathBuf::from(root.as_os_str());
    root_path.push("\\");
    let w = wide(&root_path);
    if unsafe { GetDriveTypeW(w.as_ptr()) } != DRIVE_FIXED {
        return false;
    }
    let mut fs_name = [0u16; 64];
    let ok = unsafe {
        GetVolumeInformationW(
            w.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    };
    if ok == 0 {
        return false;
    }
    let len = fs_name
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(fs_name.len());
    let fs = String::from_utf16_lossy(&fs_name[..len]);
    fs.eq_ignore_ascii_case("NTFS") || fs.eq_ignore_ascii_case("ReFS")
}

/// Why `path` cannot be renamed by an update, if it cannot.
fn rename_access(path: &Path) -> Result<(), String> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let meta = std::fs::OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(0x7)
        .custom_flags(0x0020_0000)
        .open(path)
        .and_then(|file| file.metadata())
        .map_err(|e| format!("cannot open for rename: {e}"))?;
    if !meta.is_file() {
        return Err("not a file".to_string());
    }
    if meta.file_attributes() & FILE_ATTRIBUTE_READONLY != 0 {
        return Err("read-only".to_string());
    }
    Ok(())
}

/// Why [`check_folder`] refuses `dir`, for the diagnostic record. Nothing below a
/// refused (linked) folder or an unsupported volume is touched.
pub fn refusal_detail(dir: &Path, expected_version: Option<&str>) -> String {
    let Err(error) = check_folder(dir, expected_version) else {
        return String::new();
    };
    let detail = match error {
        "missing/invalid marker" => marker_detail(dir),
        "missing exe" | "exe check failed" => exe_check_detail(dir),
        _ => String::new(),
    };
    format!("{error}{detail}")
}

fn marker_detail(dir: &Path) -> String {
    match read_bounded_nofollow(&dir.join(MARKER_FILE), MAX_MARKER_BYTES) {
        Err(e) => format!(" [{MARKER_FILE}: {e}]"),
        Ok(_) => format!(" [{MARKER_FILE}: not a valid marker]"),
    }
}

/// Names the executable and the reason behind a refused executable check.
fn exe_check_detail(dir: &Path) -> String {
    let Some(marker) = read_marker(dir) else {
        return String::new();
    };
    for mf in [&marker.app, &marker.bridge] {
        let path = dir.join(&mf.name);
        let reason = match std::fs::symlink_metadata(&path) {
            Err(e) => e.to_string(),
            Ok(meta) if meta.len() != mf.size => "size differs from the marker".to_string(),
            Ok(_) => match rename_access(&path) {
                Err(reason) => reason,
                Ok(()) => continue,
            },
        };
        return format!(" [{}: {reason}]", mf.name);
    }
    String::new()
}

pub fn check_folder(
    dir: &Path,
    expected_version: Option<&str>,
) -> Result<PortableMarker, &'static str> {
    if reject_reparse_chain(dir, false).is_err() {
        return Err("reparse point");
    }
    if !volume_ok(dir) {
        return Err("unsupported volume");
    }
    let marker = read_marker(dir).ok_or("missing/invalid marker")?;
    if let Some(ver) = expected_version
        && marker.version != ver
    {
        return Err("version mismatch");
    }
    for mf in [&marker.app, &marker.bridge] {
        let p = dir.join(&mf.name);
        let meta = std::fs::symlink_metadata(&p).map_err(|_| "missing exe")?;
        if !meta.is_file() || meta.len() != mf.size || rename_access(&p).is_err() {
            return Err("exe check failed");
        }
    }
    Ok(marker)
}

/// Demotes `Channel::WindowsPortable` to `Unmanaged` unless positive evidence passes.
pub fn apply_gate(channel: Channel, exe: &Path, expected_version: Option<&str>) -> Channel {
    if channel != Channel::WindowsPortable {
        return channel;
    }
    let Some(dir) = exe.parent() else {
        return Channel::Unmanaged;
    };
    if check_folder(dir, expected_version).is_ok() {
        Channel::WindowsPortable
    } else {
        Channel::Unmanaged
    }
}

pub fn verify_hashes(dir: &Path, marker: &PortableMarker, budget: Duration) -> Result<(), String> {
    let deadline = Instant::now() + budget;
    for mf in [&marker.app, &marker.bridge] {
        if Instant::now() >= deadline {
            return Err("hash timeout".to_string());
        }
        let (len, sha) = hash_file(&dir.join(&mf.name)).map_err(|e| e.to_string())?;
        if len != mf.size || sha != mf.sha256 {
            return Err(format!("hash mismatch for {}", mf.name));
        }
    }
    Ok(())
}

// ------------------------------------------------ target-<tx>.json sidecar

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetIdentity {
    pub directory: FileIdentity,
    pub exe: FileIdentity,
    pub marker_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetFile {
    pub schema: u32,
    pub tx: String,
    pub from_version: String,
    pub to_version: String,
    pub dir: String,
    pub identity: TargetIdentity,
    pub enable_claude_bridge: bool,
}

pub fn target_name(tx: &TxId) -> String {
    format!("target-{}.json", tx.as_str())
}

pub fn capture_identity(dir: &Path) -> Result<TargetIdentity, String> {
    let directory = dir_identity(dir).map_err(|e| e.to_string())?;
    let exe_file = open_held_readonly(&dir.join(APP_EXE)).map_err(|e| e.to_string())?;
    let exe = super::win_fs::file_identity_of(&exe_file).map_err(|e| e.to_string())?;
    let marker_bytes = read_bounded_nofollow(&dir.join(MARKER_FILE), MAX_MARKER_BYTES)
        .map_err(|e| e.to_string())?;
    Ok(TargetIdentity {
        directory,
        exe,
        marker_sha256: sha256_bytes(&marker_bytes),
    })
}

pub fn write_target(
    update_dir: &Path,
    journal: &Journal,
    portable_dir: &Path,
    carry_bridge: bool,
) -> Result<TargetFile, String> {
    let identity = capture_identity(portable_dir)?;
    let tf = TargetFile {
        schema: 1,
        tx: journal.tx_id.as_str().to_string(),
        from_version: journal.from_version.clone(),
        to_version: journal.to_version.clone(),
        dir: portable_dir.to_string_lossy().into_owned(),
        identity,
        enable_claude_bridge: carry_bridge,
    };
    let bytes = serde_json::to_vec(&tf).map_err(|e| e.to_string())?;
    write_atomic_nofollow(&update_dir.join(target_name(&journal.tx_id)), &bytes)
        .map_err(|e| e.to_string())?;
    Ok(tf)
}

pub fn read_target(update_dir: &Path, journal: &Journal) -> Result<TargetFile, String> {
    let bytes = read_bounded_nofollow(
        &update_dir.join(target_name(&journal.tx_id)),
        MAX_TARGET_BYTES,
    )
    .map_err(|e| e.to_string())?;
    let tf = parse_target(&bytes, journal)?;
    let dir = Path::new(&tf.dir);
    if dir_identity(dir).map_err(|e| e.to_string())? != tf.identity.directory {
        return Err("portable directory identity changed".to_string());
    }
    Ok(tf)
}

fn parse_target(bytes: &[u8], journal: &Journal) -> Result<TargetFile, String> {
    let tf: TargetFile = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if tf.schema != 1
        || tf.tx != journal.tx_id.as_str()
        || tf.from_version != journal.from_version
        || tf.to_version != journal.to_version
    {
        return Err("target sidecar mismatch".to_string());
    }
    Ok(tf)
}

/// The sidecar and executable a recovery of this transaction acts on. Only an
/// answer about the folder or its files is final; anything else is retried.
pub fn recovery_target(
    update_dir: &Path,
    journal: &Journal,
) -> Result<(TargetFile, PathBuf), Blocked> {
    let bytes = read_bounded_nofollow(
        &update_dir.join(target_name(&journal.tx_id)),
        MAX_TARGET_BYTES,
    )
    .map_err(|e| Blocked::io("target sidecar", &e))?;
    let tf = parse_target(&bytes, journal).map_err(Blocked::Broken)?;
    let dir = PathBuf::from(&tf.dir);
    let identity = dir_identity(&dir).map_err(|e| Blocked::io("portable folder", &e))?;
    if identity != tf.identity.directory {
        return Err(Blocked::Broken(
            "portable directory identity changed".to_string(),
        ));
    }
    let exe = dir.join(APP_EXE);
    reject_reparse_chain(&exe, true).map_err(|e| Blocked::io("portable application", &e))?;
    if let Err(error) = open_held_readonly(&exe) {
        // An interrupted swap has moved the old executable to `old\`.
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(Blocked::io("portable application", &error));
        }
        let manifest = dir
            .join(UPDATE_SUBDIR)
            .join(journal.tx_id.as_str())
            .join(MANIFEST_FILE);
        reject_reparse_chain(&manifest, false)
            .and_then(|()| read_bounded_nofollow(&manifest, MAX_MANIFEST_BYTES))
            .map_err(|e| Blocked::io("swap manifest", &e))?;
        load_manifest(&dir, journal).map_err(Blocked::Broken)?;
    }
    Ok((tf, exe))
}

/// What `_aum-update` holds besides the folder of transaction `own_tx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leftovers {
    Clean,
    Foreign,
    /// It exists and cannot be listed: never taken for clean.
    Unreadable,
}

pub fn leftovers(portable_dir: &Path, own_tx: Option<&TxId>) -> Leftovers {
    let root = portable_dir.join(UPDATE_SUBDIR);
    // A link is never followed, not even to look at what is behind it.
    if reject_reparse_chain(&root, true).is_err() {
        return Leftovers::Unreadable;
    }
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(_) => {
            return match std::fs::symlink_metadata(&root) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Leftovers::Clean,
                _ => Leftovers::Unreadable,
            };
        }
    };
    let own = own_tx.map(TxId::as_str);
    for entry in entries {
        let Ok(entry) = entry else {
            return Leftovers::Unreadable;
        };
        if own != Some(entry.file_name().to_string_lossy().as_ref()) {
            return Leftovers::Foreign;
        }
    }
    Leftovers::Clean
}

pub fn has_foreign_leftovers(portable_dir: &Path, own_tx: Option<&TxId>) -> bool {
    leftovers(portable_dir, own_tx) != Leftovers::Clean
}

// ------------------------------------------------ _aum-update/<tx> swap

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
    old: Option<Digest>,
    new: Digest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SwapManifest {
    schema: u32,
    tx: String,
    from_version: String,
    to_version: String,
    files: Vec<ManifestFile>,
}

fn entry_bytes<'a>(pkg: &'a PortablePackage, name: &str) -> &'a [u8] {
    match name {
        BRIDGE_EXE => &pkg.bridge,
        APP_EXE => &pkg.app,
        "LICENSE" => &pkg.license,
        "README.md" => &pkg.readme,
        MARKER_FILE => &pkg.marker,
        _ => &[],
    }
}

fn digest_of(bytes: &[u8]) -> Digest {
    Digest {
        size: bytes.len() as u64,
        sha256: sha256_bytes(bytes),
    }
}

fn digest_of_file(path: &Path) -> Option<Digest> {
    let (size, sha256) = hash_file(path).ok()?;
    Some(Digest { size, sha256 })
}

pub fn prepare_swap(
    portable_dir: &Path,
    update_dir: &Path,
    journal: &Journal,
    zip_bytes: &[u8],
) -> Result<(), String> {
    let version = Some(journal.from_version.as_str());
    let marker = check_folder(portable_dir, version)
        .map_err(|_| format!("folder check: {}", refusal_detail(portable_dir, version)))?;
    verify_hashes(portable_dir, &marker, HASH_BUDGET)
        .map_err(|e| format!("installed files: {e}"))?;
    if has_foreign_leftovers(portable_dir, Some(&journal.tx_id)) {
        return Err("foreign leftovers in _aum-update".to_string());
    }
    let pkg =
        read_package(zip_bytes, &journal.to_version).map_err(|e| format!("package: {e:?}"))?;
    let need = required_free_bytes(zip_bytes.len() as u64).ok_or("size overflow")?;
    if free_bytes_available(portable_dir).is_none_or(|b| b < need) {
        return Err("insufficient free space".to_string());
    }
    let _ = update_dir;

    let root = portable_dir.join(UPDATE_SUBDIR);
    std::fs::create_dir_all(&root).map_err(|e| format!("create _aum-update: {e}"))?;
    let w = wide(&root);
    unsafe { SetFileAttributesW(w.as_ptr(), FILE_ATTRIBUTE_HIDDEN) };

    let tx_dir = root.join(journal.tx_id.as_str());
    let new_dir = tx_dir.join("new");
    let old_dir = tx_dir.join("old");
    std::fs::create_dir_all(&new_dir).map_err(|e| format!("create new: {e}"))?;
    std::fs::create_dir_all(&old_dir).map_err(|e| format!("create old: {e}"))?;

    let mut files = Vec::new();
    for name in SWAP_ORDER {
        let bytes = entry_bytes(&pkg, name);
        write_atomic_nofollow(&new_dir.join(name), bytes)
            .map_err(|e| format!("write new\\{name}: {e}"))?;
        let old = digest_of_file(&portable_dir.join(name));
        let new = digest_of(bytes);
        let (len, sha) =
            hash_file(&new_dir.join(name)).map_err(|e| format!("re-read new\\{name}: {e}"))?;
        if len != new.size || sha != new.sha256 {
            return Err("staged file hash mismatch".to_string());
        }
        files.push(ManifestFile {
            name: name.to_string(),
            old,
            new,
        });
    }
    let manifest = SwapManifest {
        schema: 1,
        tx: journal.tx_id.as_str().to_string(),
        from_version: journal.from_version.clone(),
        to_version: journal.to_version.clone(),
        files,
    };
    let bytes = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    write_atomic_nofollow(&tx_dir.join(MANIFEST_FILE), &bytes)
        .map_err(|e| format!("write swap manifest: {e}"))
}

fn load_manifest(
    portable_dir: &Path,
    journal: &Journal,
) -> Result<(PathBuf, SwapManifest), String> {
    let tx_dir = portable_dir
        .join(UPDATE_SUBDIR)
        .join(journal.tx_id.as_str());
    let bytes = read_bounded_nofollow(&tx_dir.join(MANIFEST_FILE), MAX_MANIFEST_BYTES)
        .map_err(|e| e.to_string())?;
    let m: SwapManifest = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if m.schema != 1
        || m.tx != journal.tx_id.as_str()
        || m.from_version != journal.from_version
        || m.to_version != journal.to_version
        || m.files.len() != SWAP_ORDER.len()
    {
        return Err("invalid swap manifest".to_string());
    }
    Ok((tx_dir, m))
}

/// Keeps the three directories of a swap in place while files are moved.
fn pin_swap(portable_dir: &Path, tx_dir: &Path) -> Result<[std::fs::File; 3], String> {
    let pin = |path: &Path| pin_dir(path).map_err(|e| e.to_string());
    Ok([
        pin(portable_dir)?,
        pin(&tx_dir.join("new"))?,
        pin(&tx_dir.join("old"))?,
    ])
}

/// `package` comes from the signature-verified ZIP the helper still holds. All of
/// manifest, live and staged files are checked against it before the first
/// rename, and each staged file is moved through the handle that verified it.
pub fn apply_swap(
    portable_dir: &Path,
    journal: &Journal,
    package: &PortablePackage,
) -> Result<(), String> {
    let (tx_dir, manifest) = load_manifest(portable_dir, journal)?;
    let new_dir = tx_dir.join("new");
    let old_dir = tx_dir.join("old");
    let _pins = pin_swap(portable_dir, &tx_dir)?;
    let mut staged = Vec::new();
    for name in SWAP_ORDER {
        let mf = manifest
            .files
            .iter()
            .find(|f| f.name == name)
            .ok_or("missing entry")?;
        if mf.new != digest_of(entry_bytes(package, name)) {
            return Err(format!("manifest does not match the package: {name}"));
        }
        if digest_of_file(&portable_dir.join(name)) != mf.old {
            return Err(format!("installed file changed: {name}"));
        }
        if mf.old.as_ref() == Some(&mf.new) {
            continue;
        }
        let mut file = open_for_move(&new_dir.join(name)).map_err(|e| e.to_string())?;
        let (size, sha256) = hash_reader(&mut file).map_err(|e| e.to_string())?;
        if (Digest { size, sha256 }) != mf.new {
            return Err(format!("staged file changed: {name}"));
        }
        staged.push((name, file));
    }
    for (name, file) in staged {
        let live = portable_dir.join(name);
        if live.exists() {
            rename_no_replace(&live, &old_dir.join(name)).map_err(|e| e.to_string())?;
        }
        rename_held(&file, &live).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn restore_swap(portable_dir: &Path, journal: &Journal) -> Result<(), String> {
    let (tx_dir, manifest) = load_manifest(portable_dir, journal)?;
    let new_dir = tx_dir.join("new");
    let old_dir = tx_dir.join("old");
    let _pins = pin_swap(portable_dir, &tx_dir)?;
    for name in SWAP_ORDER.iter().rev() {
        let mf = manifest
            .files
            .iter()
            .find(|f| f.name == *name)
            .ok_or("missing entry")?;
        if mf.old.as_ref() == Some(&mf.new) {
            continue;
        }
        let live = portable_dir.join(name);
        let live_d = digest_of_file(&live);
        if live_d.as_ref() == Some(&mf.new) {
            rename_no_replace(&live, &new_dir.join(name)).map_err(|e| e.to_string())?;
        } else if live_d.is_some() && live_d != mf.old {
            return Err(format!("unknown live file {name}; refusing to overwrite"));
        }
        if let Some(old_d) = &mf.old
            && digest_of_file(&live).as_ref() != Some(old_d)
        {
            let bak = old_dir.join(name);
            if digest_of_file(&bak).as_ref() != Some(old_d) {
                return Err(format!("backup missing/corrupt for {name}"));
            }
            rename_no_replace(&bak, &live).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

pub fn matches_old_backup(portable_dir: &Path, journal: &Journal) -> bool {
    let Ok((_, manifest)) = load_manifest(portable_dir, journal) else {
        return false;
    };
    manifest.files.iter().all(|f| {
        let live_d = digest_of_file(&portable_dir.join(&f.name));
        live_d == f.old
    })
}

pub fn backup_loadable(portable_dir: &Path, journal: &Journal) -> bool {
    load_manifest(portable_dir, journal).is_ok()
}

pub fn cleanup_swap(portable_dir: &Path, update_dir: &Path, tx_id: &TxId) {
    let root = portable_dir.join(UPDATE_SUBDIR);
    let tx_dir = root.join(tx_id.as_str());
    // A linked `_aum-update` is not ours: neither it nor its target is touched.
    if reject_reparse_chain(&root, true).is_err() {
        return;
    }
    let mut removed = false;
    for attempt in 0..3 {
        if !tx_dir.exists() || remove_tree_nofollow(&tx_dir, 4).is_ok() {
            removed = true;
            break;
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(150));
        }
    }
    if removed {
        let _ = remove_own_empty_dir(&root);
        let _ = std::fs::remove_file(update_dir.join(target_name(tx_id)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_matches_packaging_script_format() {
        let script = include_str!("../../../../packaging/windows/New-PortableZip.ps1");
        assert!(script.contains("windows-portable"));
        let sha = "a".repeat(64);
        let json = format!(
            r#"{{"schema":1,"channel":"windows-portable","version":"0.5.0","files":[{{"name":"{APP_EXE}","size":10,"sha256":"{sha}"}},{{"name":"{BRIDGE_EXE}","size":20,"sha256":"{sha}"}}]}}"#
        );
        let m = parse_marker(json.as_bytes()).unwrap();
        assert_eq!(m.version, "0.5.0");
        assert!(parse_marker(format!("\u{feff}{json}").as_bytes()).is_err());
    }

    #[test]
    fn swap_restore_dp6_and_unknown_live_file_refusal() {
        let temp = tempfile::tempdir().unwrap();
        let pdir = temp.path().join("portable");
        let udir = temp.path().join("update");
        std::fs::create_dir_all(&pdir).unwrap();
        std::fs::create_dir_all(&udir).unwrap();
        let tx = TxId::from_bytes([0x66; 16]).unwrap();
        let mut journal = Journal::new(
            Channel::WindowsPortable,
            "0.5.0",
            "0.5.1",
            tx.clone(),
            1_000,
        )
        .unwrap();
        journal.record_staged().unwrap();
        journal.record_backup(true).unwrap();

        // Write initial live files + _aum-update/<tx>/{new,old,manifest.json}.
        let tx_dir = pdir.join(UPDATE_SUBDIR).join(tx.as_str());
        let new_dir = tx_dir.join("new");
        let old_dir = tx_dir.join("old");
        std::fs::create_dir_all(&new_dir).unwrap();
        std::fs::create_dir_all(&old_dir).unwrap();
        let mut files = Vec::new();
        for name in SWAP_ORDER {
            let old_b = format!("old-{name}");
            let new_b = format!("new-{name}");
            std::fs::write(pdir.join(name), old_b.as_bytes()).unwrap();
            std::fs::write(new_dir.join(name), new_b.as_bytes()).unwrap();
            files.push(ManifestFile {
                name: name.to_string(),
                old: Some(digest_of(old_b.as_bytes())),
                new: digest_of(new_b.as_bytes()),
            });
        }
        let manifest = SwapManifest {
            schema: 1,
            tx: tx.as_str().to_string(),
            from_version: "0.5.0".into(),
            to_version: "0.5.1".into(),
            files,
        };
        std::fs::write(
            tx_dir.join(MANIFEST_FILE),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();

        // DP-6: foreign entry in _aum-update blocks.
        assert!(!has_foreign_leftovers(&pdir, Some(&tx)));
        std::fs::create_dir(pdir.join(UPDATE_SUBDIR).join("foreign")).unwrap();
        assert!(has_foreign_leftovers(&pdir, Some(&tx)));
        std::fs::remove_dir(pdir.join(UPDATE_SUBDIR).join("foreign")).unwrap();

        // Forward swap moves all 5 files; marker swaps last.
        assert_eq!(SWAP_ORDER[4], MARKER_FILE);
        let new = |name: &str| format!("new-{name}").into_bytes();
        let package = PortablePackage {
            version: "0.5.1".into(),
            bridge: new(BRIDGE_EXE),
            app: new(APP_EXE),
            license: new("LICENSE"),
            readme: new("README.md"),
            marker: new(MARKER_FILE),
        };
        // H1: a staged or installed file changed after `prepare` installs nothing.
        for tampered in [new_dir.join(APP_EXE), pdir.join(APP_EXE)] {
            let original = std::fs::read(&tampered).unwrap();
            std::fs::write(&tampered, b"TAMPERED").unwrap();
            assert!(apply_swap(&pdir, &journal, &package).is_err());
            for name in SWAP_ORDER.iter().filter(|n| **n != APP_EXE) {
                assert_eq!(
                    std::fs::read_to_string(pdir.join(name)).unwrap(),
                    format!("old-{name}")
                );
            }
            std::fs::write(&tampered, original).unwrap();
        }
        // A manifest rewritten to match a tampered staged file is refused too.
        let mut forged = manifest.clone();
        forged.files[1].new = digest_of(b"TAMPERED");
        let manifest_path = tx_dir.join(MANIFEST_FILE);
        std::fs::write(&manifest_path, serde_json::to_vec(&forged).unwrap()).unwrap();
        std::fs::write(new_dir.join(APP_EXE), b"TAMPERED").unwrap();
        assert!(apply_swap(&pdir, &journal, &package).is_err());
        std::fs::write(new_dir.join(APP_EXE), new(APP_EXE)).unwrap();
        std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();

        apply_swap(&pdir, &journal, &package).unwrap();
        for name in SWAP_ORDER {
            assert_eq!(
                std::fs::read_to_string(pdir.join(name)).unwrap(),
                format!("new-{name}")
            );
        }

        // Rollback restores exact old files without requiring forward authorization.
        restore_swap(&pdir, &journal).unwrap();
        assert!(matches_old_backup(&pdir, &journal));
        for name in SWAP_ORDER {
            assert_eq!(
                std::fs::read_to_string(pdir.join(name)).unwrap(),
                format!("old-{name}")
            );
        }

        // Unknown live file is never overwritten by rollback.
        std::fs::write(pdir.join(APP_EXE), b"user-modified").unwrap();
        assert!(restore_swap(&pdir, &journal).is_err());
        assert_eq!(std::fs::read(pdir.join(APP_EXE)).unwrap(), b"user-modified");

        // Cleanup removes tx directory and empty _aum-update root.
        cleanup_swap(&pdir, &udir, &tx);
        assert!(!pdir.join(UPDATE_SUBDIR).exists());
    }

    fn set_readonly(path: &Path, on: bool) {
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_readonly(on);
        std::fs::set_permissions(path, permissions).unwrap();
    }

    fn is_readonly(path: &Path) -> bool {
        std::fs::metadata(path).unwrap().permissions().readonly()
    }

    fn junction(link: &Path, target: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(made.status.success());
    }

    /// A finished transaction's folders and sidecar, as a cloud-sync folder leaves them.
    fn leftover(base: &Path) -> (PathBuf, PathBuf, TxId, PathBuf) {
        let (pdir, udir) = (base.join("portable"), base.join("update"));
        let tx = TxId::from_bytes([0x31; 16]).unwrap();
        let tx_dir = pdir.join(UPDATE_SUBDIR).join(tx.as_str());
        std::fs::create_dir_all(tx_dir.join("new")).unwrap();
        std::fs::create_dir_all(tx_dir.join("old")).unwrap();
        std::fs::write(tx_dir.join("old").join(APP_EXE), b"old").unwrap();
        std::fs::create_dir_all(&udir).unwrap();
        std::fs::write(udir.join(target_name(&tx)), b"{}").unwrap();
        (pdir, udir, tx, tx_dir)
    }

    #[test]
    fn cleanup_removes_the_updater_folders_that_onedrive_marked_read_only() {
        // Every folder, and only the hidden root (both were seen in OneDrive).
        for every_folder in [true, false] {
            let temp = tempfile::tempdir().unwrap();
            let (pdir, udir, tx, tx_dir) = leftover(temp.path());
            let root = pdir.join(UPDATE_SUBDIR);
            if every_folder {
                for dir in [tx_dir.join("new"), tx_dir.join("old"), tx_dir.clone()] {
                    set_readonly(&dir, true);
                }
            }
            set_readonly(&root, true);

            cleanup_swap(&pdir, &udir, &tx);

            assert!(!root.exists(), "every_folder={every_folder}");
            assert!(!udir.join(target_name(&tx)).exists());
            let next = TxId::from_bytes([0x32; 16]).unwrap();
            assert!(!has_foreign_leftovers(&pdir, Some(&next)));
        }
    }

    #[test]
    fn cleanup_leaves_foreign_entries_and_their_attributes_alone() {
        let temp = tempfile::tempdir().unwrap();
        let (pdir, udir, tx, tx_dir) = leftover(temp.path());
        let root = pdir.join(UPDATE_SUBDIR);
        let foreign = root.join("user-folder");
        std::fs::create_dir(&foreign).unwrap();
        set_readonly(&foreign, true);
        set_readonly(&root, true);

        cleanup_swap(&pdir, &udir, &tx);

        assert!(!tx_dir.exists());
        assert!(foreign.exists() && is_readonly(&foreign));
        assert!(
            is_readonly(&root),
            "a root that is not empty keeps its attribute"
        );
        set_readonly(&foreign, false);
        set_readonly(&root, false);
    }

    #[test]
    fn a_junction_is_never_followed_or_re_attributed() {
        let temp = tempfile::tempdir().unwrap();
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
        set_readonly(&outside, true);

        // A junction inside the transaction folder goes away, its target does not.
        let (pdir, udir, tx, tx_dir) = leftover(temp.path());
        junction(&tx_dir.join("new").join("link"), &outside);
        cleanup_swap(&pdir, &udir, &tx);
        assert!(!tx_dir.exists());
        assert_eq!(std::fs::read(outside.join("keep.txt")).unwrap(), b"keep");
        assert!(is_readonly(&outside));

        // The ReadOnly fallback refuses a junction in the place of an updater folder.
        let empty = temp.path().join("empty-target");
        std::fs::create_dir(&empty).unwrap();
        set_readonly(&empty, true);
        let link = temp.path().join("link-to-empty");
        junction(&link, &empty);
        set_readonly(&link, true);
        let _ = remove_own_empty_dir(&link);
        assert!(empty.exists() && is_readonly(&empty));

        set_readonly(&empty, false);
        set_readonly(&outside, false);
        if link.exists() {
            set_readonly(&link, false);
        }
    }

    #[test]
    fn a_read_only_folder_with_content_is_not_touched() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("full");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("x"), b"x").unwrap();
        set_readonly(&dir, true);
        assert!(remove_own_empty_dir(&dir).is_err());
        assert!(is_readonly(&dir));
        set_readonly(&dir, false);
    }

    #[test]
    fn a_refused_folder_check_names_the_executable_and_the_reason() {
        use std::os::windows::fs::OpenOptionsExt;
        let temp = tempfile::tempdir().unwrap();
        let sha = "a".repeat(64);
        let marker = format!(
            r#"{{"schema":1,"channel":"windows-portable","version":"0.5.0","files":[{{"name":"{APP_EXE}","size":3,"sha256":"{sha}"}},{{"name":"{BRIDGE_EXE}","size":3,"sha256":"{sha}"}}]}}"#
        );
        std::fs::write(temp.path().join(MARKER_FILE), marker).unwrap();
        std::fs::write(temp.path().join(APP_EXE), b"app").unwrap();
        std::fs::write(temp.path().join(BRIDGE_EXE), b"brg").unwrap();
        assert_eq!(exe_check_detail(temp.path()), "");
        // Held without delete sharing, as a sync or antivirus scan can do.
        let _held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(temp.path().join(APP_EXE))
            .unwrap();
        let detail = exe_check_detail(temp.path());
        assert!(
            detail.contains(APP_EXE) && detail.contains("os error 32"),
            "{detail}"
        );
    }
}
