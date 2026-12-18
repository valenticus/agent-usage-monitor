//! Positive Windows Portable channel gate (F9.5b).
//!
//! Core's classifier decides `WindowsPortable` by exclusion (an unpackaged
//! `agent-usage-monitor.exe` somewhere writable with no Inno evidence). A swap
//! updater must not act on a guess, so this module adds a **positive** gate in the
//! UI crate: it can only turn `WindowsPortable` into `Unmanaged`, never the other
//! way round, and it never changes core.
//!
//! A Portable install is positive only when all of these hold:
//! * `aum-portable.json` next to the EXE parses strictly (schema 1, channel
//!   `windows-portable`, exactly the app and the bridge, SHA-256 and size each);
//! * its version equals the running version (the helper's re-classification of the
//!   installed EXE passes no version and skips only this comparison);
//! * both files exist with the recorded sizes (hashes are verified at update start
//!   by [`verify_hashes`], not at every launch);
//! * the folder is reached without any link or reparse point, on a local NTFS/ReFS
//!   volume (REMOTE/UNC refused; REMOVABLE, FAT and exFAT blocked until native QA);
//! * both files can be opened with DELETE access, which proves the rename-based
//!   swap is permitted (nothing is changed by the probe).
//!
//! **The marker and its hashes are provenance evidence, not authorization.** The
//! package is authorized only by the signed manifest of F9.2; a forged marker can
//! at most make the gate say "Portable", and every later step still verifies the
//! signed package. Any doubt is `Unmanaged`: the release link, no self-update, no
//! write.
//!
//! Only Windows Portable installs use it; macOS compiles it but never calls it.
#![cfg_attr(not(windows), allow(dead_code))]

use std::path::Path;

use agent_usage_monitor_core::update::{Channel, Fact};
use serde::Deserialize;

pub const MARKER_FILE: &str = "aum-portable.json";
pub const APP_EXE: &str = "agent-usage-monitor.exe";
pub const BRIDGE_EXE: &str = "agent-usage-monitor-claude-bridge.exe";
const MAX_MARKER_BYTES: u64 = 4096;
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
const SCHEMA: u32 = 1;
const CHANNEL_NAME: &str = "windows-portable";

/// One executable named by the marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkerFile {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

/// A strictly parsed marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortableMarker {
    pub version: String,
    pub app: MarkerFile,
    pub bridge: MarkerFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerError {
    TooLarge,
    NotUtf8,
    Malformed,
    Schema,
    Channel,
    Version,
    Files,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMarker {
    schema: u32,
    channel: String,
    version: String,
    files: Vec<RawFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    name: String,
    size: u64,
    sha256: String,
}

fn plain_release_version(text: &str) -> bool {
    semver::Version::parse(text).is_ok_and(|version| {
        version.pre.is_empty() && version.build.is_empty() && version.to_string() == text
    })
}

fn lower_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Strict marker parser: size cap, UTF-8, no unknown or duplicate keys, no
/// trailing data, exact schema, channel, version shape and file list.
pub fn parse_marker(bytes: &[u8]) -> Result<PortableMarker, MarkerError> {
    if bytes.len() as u64 > MAX_MARKER_BYTES {
        return Err(MarkerError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| MarkerError::NotUtf8)?;
    if text.starts_with('\u{feff}') {
        return Err(MarkerError::Malformed);
    }
    let raw: RawMarker = serde_json::from_str(text).map_err(|_| MarkerError::Malformed)?;
    if raw.schema != SCHEMA {
        return Err(MarkerError::Schema);
    }
    if raw.channel != CHANNEL_NAME {
        return Err(MarkerError::Channel);
    }
    if !plain_release_version(&raw.version) {
        return Err(MarkerError::Version);
    }
    let [app, bridge] = <[RawFile; 2]>::try_from(raw.files).map_err(|_| MarkerError::Files)?;
    let file = |raw: RawFile, expected: &str| {
        if raw.name != expected
            || raw.size == 0
            || raw.size > MAX_FILE_BYTES
            || !lower_sha256(&raw.sha256)
        {
            return Err(MarkerError::Files);
        }
        Ok(MarkerFile {
            name: raw.name,
            size: raw.size,
            sha256: raw.sha256,
        })
    };
    Ok(PortableMarker {
        version: raw.version,
        app: file(app, APP_EXE)?,
        bridge: file(bridge, BRIDGE_EXE)?,
    })
}

// ---------------------------------------------------------------- volumes

/// What the volume under the portable folder allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeClass {
    /// Local fixed NTFS or ReFS.
    Supported,
    /// Network drive or UNC path: refused.
    Remote,
    /// Removable media, FAT, FAT32, exFAT or an unknown file system: blocked
    /// until confirmed native QA exists.
    NeedsQa,
    /// Optical, RAM disk, unknown drive type or no volume information: refused.
    Unsupported,
}

pub const DRIVE_REMOVABLE: u32 = 2;
pub const DRIVE_FIXED: u32 = 3;
pub const DRIVE_REMOTE: u32 = 4;

/// Pure classification of the volume facts.
pub fn classify_volume(unc: bool, drive_type: u32, file_system: &str) -> VolumeClass {
    if unc {
        return VolumeClass::Remote;
    }
    match drive_type {
        DRIVE_REMOTE => VolumeClass::Remote,
        DRIVE_FIXED => {
            if file_system.eq_ignore_ascii_case("NTFS") || file_system.eq_ignore_ascii_case("ReFS")
            {
                VolumeClass::Supported
            } else {
                VolumeClass::NeedsQa
            }
        }
        DRIVE_REMOVABLE => VolumeClass::NeedsQa,
        _ => VolumeClass::Unsupported,
    }
}

// ---------------------------------------------------------------- the gate

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkerState {
    Absent,
    Invalid(MarkerError),
    Valid(PortableMarker),
}

/// Result of the cheap file check against the marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilesState {
    Match,
    Missing,
    SizeDiffers,
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainState {
    Clean,
    /// A link, reparse point, UNC or otherwise unpinnable component.
    Link,
}

/// Everything the gate needs, gathered by the native probes or injected by tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    pub marker: MarkerState,
    pub files: FilesState,
    pub chain: ChainState,
    pub volume: VolumeClass,
    /// Both executables can be opened with DELETE access (the rename right).
    pub rename_permitted: Fact,
}

/// Why a Portable-looking install is not self-updatable. Used for tests and
/// diagnostics; the user-facing result is always the existing `Unmanaged` text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NoMarker,
    BadMarker(MarkerError),
    VersionMismatch,
    FilesMissing,
    FilesDiffer,
    FilesUnreadable,
    Link,
    RemoteVolume,
    VolumeNeedsQa,
    UnsupportedVolume,
    RenameDenied,
}

/// Pure decision. Core's non-Portable channels are returned unchanged: the gate
/// never promotes anything to Portable.
pub fn evaluate(
    core: Channel,
    evidence: &Evidence,
    expected_version: Option<&str>,
) -> Result<Channel, Refusal> {
    if core != Channel::WindowsPortable {
        return Ok(core);
    }
    let marker = match &evidence.marker {
        MarkerState::Absent => return Err(Refusal::NoMarker),
        MarkerState::Invalid(error) => return Err(Refusal::BadMarker(*error)),
        MarkerState::Valid(marker) => marker,
    };
    if let Some(running) = expected_version {
        if marker.version != running {
            return Err(Refusal::VersionMismatch);
        }
    }
    match evidence.chain {
        ChainState::Clean => {}
        ChainState::Link => return Err(Refusal::Link),
    }
    match evidence.volume {
        VolumeClass::Supported => {}
        VolumeClass::Remote => return Err(Refusal::RemoteVolume),
        VolumeClass::NeedsQa => return Err(Refusal::VolumeNeedsQa),
        VolumeClass::Unsupported => return Err(Refusal::UnsupportedVolume),
    }
    match evidence.files {
        FilesState::Match => {}
        FilesState::Missing => return Err(Refusal::FilesMissing),
        FilesState::SizeDiffers => return Err(Refusal::FilesDiffer),
        FilesState::Unreadable => return Err(Refusal::FilesUnreadable),
    }
    if evidence.rename_permitted != Fact::Yes {
        return Err(Refusal::RenameDenied);
    }
    Ok(Channel::WindowsPortable)
}

/// The gate as a `Result`: the marker of a positively Portable folder, or the refusal.
/// Used by the updater's preflight, which needs the marker as well as the verdict.
#[cfg(windows)]
pub fn check_folder(exe: &Path, expected_version: Option<&str>) -> Result<PortableMarker, Refusal> {
    let evidence = native::gather(exe);
    evaluate(Channel::WindowsPortable, &evidence, expected_version)?;
    match evidence.marker {
        MarkerState::Valid(marker) => Ok(marker),
        _ => Err(Refusal::NoMarker),
    }
}

/// Applies the gate to core's verdict for the executable at `exe` (the path the
/// process was started as, not a canonicalized one, so a junction in the chain
/// is seen). Fail closed: anything that is not positively Portable becomes
/// `Unmanaged`.
pub fn apply_gate(core: Channel, exe: &Path, expected_version: Option<&str>) -> Channel {
    if core != Channel::WindowsPortable {
        return core;
    }
    #[cfg(windows)]
    {
        let evidence = native::gather(exe);
        evaluate(core, &evidence, expected_version).unwrap_or(Channel::Unmanaged)
    }
    #[cfg(not(windows))]
    {
        let _ = (exe, expected_version);
        Channel::Unmanaged
    }
}

// ---------------------------------------------------------- space and hashes

const SPACE_FLOOR: u64 = 64 * 1024 * 1024;

/// Free bytes required on the portable volume for a swap that adds
/// `new_files_total` bytes (the old files are renamed, not copied): the new
/// files, 20 % headroom and a fixed floor.
pub fn required_free_bytes(new_files_total: u64) -> u64 {
    new_files_total
        .saturating_add(new_files_total / 5)
        .saturating_add(SPACE_FLOOR)
}

/// Checks combined future writes on the Portable target and the application-owned update area.
/// The already-downloaded package is accounted for by the volume's current free-space reading.
pub fn has_required_update_space(
    target_free: u64,
    update_free: u64,
    same_volume: bool,
    new_files_total: u64,
    helper_copy_size: u64,
) -> bool {
    if same_volume {
        required_free_bytes(new_files_total.saturating_add(helper_copy_size)) <= target_free
    } else {
        required_free_bytes(new_files_total) <= target_free
            && required_free_bytes(helper_copy_size) <= update_free
    }
}

/// Outcome of the full hash check done at update start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HashCheck {
    Match,
    Mismatch(String),
    /// A read did not finish inside the budget (for example a OneDrive
    /// placeholder being downloaded) or failed: the update is refused for now,
    /// the UI is never blocked.
    Unavailable(String),
}

#[cfg(windows)]
#[allow(unused_imports)]
pub use native::{free_bytes_available, verify_hashes};

#[cfg(windows)]
mod native {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::{Component, Path, Prefix};
    use std::sync::mpsc;
    use std::time::Duration;

    use agent_usage_monitor_core::update::Fact;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetVolumeInformationW,
    };

    use super::*;
    use crate::update_helper::fsx::{FsxError, PinnedDir};

    const DELETE: u32 = 0x0001_0000;
    const SHARE_ALL: u32 = 0x7;

    fn wide(text: &str) -> Vec<u16> {
        std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(Some(0))
            .collect()
    }

    /// `(unc, drive type, file system)` of the volume of `path`.
    pub(super) fn volume_facts(path: &Path) -> Option<(bool, u32, String)> {
        let mut letter = None;
        for component in path.components() {
            match component {
                Component::Prefix(prefix) => match prefix.kind() {
                    Prefix::Disk(byte) | Prefix::VerbatimDisk(byte) => letter = Some(byte as char),
                    Prefix::UNC(..) | Prefix::VerbatimUNC(..) => {
                        return Some((true, 0, String::new()));
                    }
                    _ => return None,
                },
                _ => break,
            }
        }
        let root = wide(&format!("{}:\\", letter?));
        // SAFETY: `root` is a NUL-terminated wide string that outlives both calls and the
        // output buffer is a local array whose length is passed with it.
        unsafe {
            let drive_type = GetDriveTypeW(root.as_ptr());
            let mut name = [0u16; 64];
            let ok = GetVolumeInformationW(
                root.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                name.as_mut_ptr(),
                name.len() as u32,
            );
            if ok == 0 {
                return Some((false, drive_type, String::new()));
            }
            let len = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            Some((false, drive_type, String::from_utf16_lossy(&name[..len])))
        }
    }

    /// Free bytes available to the caller on the volume of `dir`.
    pub fn free_bytes_available(dir: &Path) -> Option<u64> {
        let path = wide(&dir.to_string_lossy());
        let mut available = 0u64;
        // SAFETY: `path` is NUL-terminated and `available` is a valid out pointer; the
        // two other out pointers are optional and null.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                path.as_ptr(),
                &mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(available)
    }

    fn can_open_for_delete(path: &Path) -> Fact {
        match std::fs::OpenOptions::new()
            .access_mode(DELETE | 0x80) // DELETE | FILE_READ_ATTRIBUTES
            .share_mode(SHARE_ALL)
            .open(path)
        {
            Ok(handle) => match handle.metadata() {
                // A read-only file can be renamed but not deleted afterwards (the backup
                // cleanup would fail), so it is treated as "no right" and stays Unmanaged.
                Ok(meta) if meta.permissions().readonly() => Fact::No,
                Ok(_) => Fact::Yes,
                Err(_) => Fact::Unknown,
            },
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => Fact::No,
            Err(_) => Fact::Unknown,
        }
    }

    fn read_marker(dir: &PinnedDir) -> MarkerState {
        use std::io::Read;
        match dir.exists(MARKER_FILE) {
            Ok(false) => return MarkerState::Absent,
            Ok(true) => {}
            Err(_) => return MarkerState::Invalid(MarkerError::Malformed),
        }
        let Ok(file) = dir.open_read(MARKER_FILE) else {
            return MarkerState::Invalid(MarkerError::Malformed);
        };
        let mut bytes = Vec::new();
        if file
            .take(MAX_MARKER_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
        {
            return MarkerState::Invalid(MarkerError::Malformed);
        }
        match parse_marker(&bytes) {
            Ok(marker) => MarkerState::Valid(marker),
            Err(error) => MarkerState::Invalid(error),
        }
    }

    fn check_sizes(dir: &PinnedDir, marker: &PortableMarker) -> FilesState {
        let mut state = FilesState::Match;
        for file in [&marker.app, &marker.bridge] {
            match dir.open_read(&file.name) {
                Ok(handle) => match handle.metadata() {
                    Ok(meta) if meta.len() == file.size => {}
                    Ok(_) => state = FilesState::SizeDiffers,
                    Err(_) => return FilesState::Unreadable,
                },
                Err(error) if error.is_not_found() => return FilesState::Missing,
                Err(_) => return FilesState::Unreadable,
            }
        }
        state
    }

    /// Gathers the evidence for the executable at `exe`.
    pub(super) fn gather(exe: &Path) -> Evidence {
        let unmanaged = |chain, volume| Evidence {
            marker: MarkerState::Absent,
            files: FilesState::Unreadable,
            chain,
            volume,
            rename_permitted: Fact::Unknown,
        };
        let Some(dir_path) = exe.parent() else {
            return unmanaged(ChainState::Link, VolumeClass::Unsupported);
        };
        let volume = match volume_facts(dir_path) {
            Some((unc, drive_type, fs)) => classify_volume(unc, drive_type, &fs),
            None => VolumeClass::Unsupported,
        };
        let dir = match PinnedDir::open(dir_path) {
            Ok(dir) => dir,
            Err(FsxError::Io(_)) | Err(FsxError::BadName) => {
                return unmanaged(ChainState::Link, volume);
            }
            Err(_) => return unmanaged(ChainState::Link, volume),
        };
        let marker = read_marker(&dir);
        let (files, rename_permitted) = match &marker {
            MarkerState::Valid(marker) => (
                check_sizes(&dir, marker),
                match (
                    can_open_for_delete(&dir_path.join(&marker.app.name)),
                    can_open_for_delete(&dir_path.join(&marker.bridge.name)),
                ) {
                    (Fact::Yes, Fact::Yes) => Fact::Yes,
                    (Fact::No, _) | (_, Fact::No) => Fact::No,
                    _ => Fact::Unknown,
                },
            ),
            _ => (FilesState::Unreadable, Fact::Unknown),
        };
        Evidence {
            marker,
            files,
            chain: ChainState::Clean,
            volume,
            rename_permitted,
        }
    }

    /// Full SHA-256 check of both executables against the marker, run at update
    /// start. Each file is hashed on a worker thread and waited for at most
    /// `budget`, so a OneDrive placeholder that is still downloading never blocks
    /// the caller indefinitely; the worker keeps its own handle and ends alone.
    pub fn verify_hashes(dir_path: &Path, marker: &PortableMarker, budget: Duration) -> HashCheck {
        let dir = match PinnedDir::open(dir_path) {
            Ok(dir) => dir,
            Err(error) => return HashCheck::Unavailable(error.to_string()),
        };
        for file in [&marker.app, &marker.bridge] {
            let Ok(worker_dir) = dir.try_clone() else {
                return HashCheck::Unavailable("cannot pin the folder".into());
            };
            let (sender, receiver) = mpsc::channel();
            let name = file.name.clone();
            std::thread::spawn(move || {
                let _ = sender.send(worker_dir.hash(&name));
            });
            match receiver.recv_timeout(budget) {
                Ok(Ok((size, sha))) if size == file.size && sha == file.sha256 => {}
                Ok(Ok(_)) => return HashCheck::Mismatch(file.name.clone()),
                Ok(Err(error)) => return HashCheck::Unavailable(error.to_string()),
                Err(_) => {
                    return HashCheck::Unavailable(format!(
                        "{} did not finish reading in time",
                        file.name
                    ));
                }
            }
        }
        HashCheck::Match
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    /// The exact shape `packaging/windows/New-PortableZip.ps1` writes.
    fn golden(version: &str) -> String {
        format!(
            "{{\"schema\":1,\"channel\":\"windows-portable\",\"version\":\"{version}\",\"files\":[{{\"name\":\"agent-usage-monitor.exe\",\"size\":7340032,\"sha256\":\"{SHA_A}\"}},{{\"name\":\"agent-usage-monitor-claude-bridge.exe\",\"size\":1048576,\"sha256\":\"{SHA_B}\"}}]}}\n"
        )
    }

    fn valid_marker() -> PortableMarker {
        parse_marker(golden("0.4.1").as_bytes()).expect("golden marker parses")
    }

    #[test]
    fn the_packagers_marker_shape_parses() {
        let marker = valid_marker();
        assert_eq!(marker.version, "0.4.1");
        assert_eq!(marker.app.name, APP_EXE);
        assert_eq!(marker.app.size, 7_340_032);
        assert_eq!(marker.bridge.name, BRIDGE_EXE);
        assert_eq!(marker.bridge.sha256, SHA_B);
    }

    #[test]
    fn the_packager_script_writes_what_this_parser_expects() {
        // Source guard: the script and the parser must agree on names and key order.
        let script = include_str!("../../../packaging/windows/New-PortableZip.ps1");
        for needle in [
            "'aum-portable.json'",
            "'agent-usage-monitor.exe'",
            "'agent-usage-monitor-claude-bridge.exe'",
            "\"schema\":1,\"channel\":\"windows-portable\",\"version\":\"",
            "\"files\":[",
            "\"name\":\"",
            ",\"size\":",
            ",\"sha256\":\"",
        ] {
            assert!(
                script.contains(needle),
                "packager no longer writes {needle}"
            );
        }
        assert_eq!(MARKER_FILE, "aum-portable.json");
    }

    fn mutate(from: &str, to: &str) -> String {
        let text = golden("0.4.1");
        assert!(text.contains(from), "fixture needs {from}");
        text.replacen(from, to, 1)
    }

    #[test]
    fn hostile_markers_are_rejected() {
        let long = format!("{} ", golden("0.4.1")).repeat(80);
        let cases: Vec<(&str, Vec<u8>, MarkerError)> = vec![
            ("oversized", long.into_bytes(), MarkerError::TooLarge),
            ("not utf-8", vec![0xff, 0xfe, 0x7b], MarkerError::NotUtf8),
            (
                "bom",
                format!("\u{feff}{}", golden("0.4.1")).into_bytes(),
                MarkerError::Malformed,
            ),
            (
                "not json",
                b"channel=windows-portable".to_vec(),
                MarkerError::Malformed,
            ),
            (
                "trailing data",
                format!("{}x", golden("0.4.1")).into_bytes(),
                MarkerError::Malformed,
            ),
            (
                "unknown key",
                mutate("\"schema\":1,", "\"schema\":1,\"extra\":1,").into_bytes(),
                MarkerError::Malformed,
            ),
            (
                "duplicate key",
                mutate("\"schema\":1,", "\"schema\":1,\"schema\":1,").into_bytes(),
                MarkerError::Malformed,
            ),
            (
                "unknown file key",
                mutate("\"size\":7340032,", "\"size\":7340032,\"mode\":1,").into_bytes(),
                MarkerError::Malformed,
            ),
            (
                "missing key",
                mutate("\"channel\":\"windows-portable\",", "").into_bytes(),
                MarkerError::Malformed,
            ),
            (
                "schema 2",
                mutate("\"schema\":1", "\"schema\":2").into_bytes(),
                MarkerError::Schema,
            ),
            (
                "other channel",
                mutate("windows-portable", "windows-installer").into_bytes(),
                MarkerError::Channel,
            ),
            (
                "prerelease",
                mutate("0.4.1", "0.4.1-rc1").into_bytes(),
                MarkerError::Version,
            ),
            (
                "build metadata",
                mutate("0.4.1", "0.4.1+x").into_bytes(),
                MarkerError::Version,
            ),
            (
                "leading zero",
                mutate("0.4.1", "0.04.1").into_bytes(),
                MarkerError::Version,
            ),
            (
                "v prefix",
                mutate("0.4.1", "v0.4.1").into_bytes(),
                MarkerError::Version,
            ),
            (
                "path in name",
                mutate(
                    "\"agent-usage-monitor.exe\"",
                    "\"..\\\\agent-usage-monitor.exe\"",
                )
                .into_bytes(),
                MarkerError::Files,
            ),
            (
                "swapped files",
                golden("0.4.1")
                    .replace("agent-usage-monitor.exe", "TMP")
                    .replace(
                        "agent-usage-monitor-claude-bridge.exe",
                        "agent-usage-monitor.exe",
                    )
                    .replace("TMP", "agent-usage-monitor-claude-bridge.exe")
                    .into_bytes(),
                MarkerError::Files,
            ),
            (
                "zero size",
                mutate("7340032", "0").into_bytes(),
                MarkerError::Files,
            ),
            (
                "huge size",
                mutate("7340032", "999999999999").into_bytes(),
                MarkerError::Files,
            ),
            (
                "uppercase hash",
                mutate(SHA_A, &SHA_A.to_uppercase()).into_bytes(),
                MarkerError::Files,
            ),
            (
                "short hash",
                mutate(SHA_A, "abc").into_bytes(),
                MarkerError::Files,
            ),
            (
                "non-hex hash",
                mutate(SHA_A, &"g".repeat(64)).into_bytes(),
                MarkerError::Files,
            ),
        ];
        for (label, bytes, expected) in cases {
            assert_eq!(parse_marker(&bytes), Err(expected), "{label}");
        }
        // Three files (a third, foreign entry) and one file.
        let one = golden("0.4.1").replace(
            &format!(",{{\"name\":\"agent-usage-monitor-claude-bridge.exe\",\"size\":1048576,\"sha256\":\"{SHA_B}\"}}"),
            "",
        );
        assert_eq!(parse_marker(one.as_bytes()), Err(MarkerError::Files));
        let three = golden("0.4.1").replace(
            "]}\n",
            &format!(",{{\"name\":\"evil.exe\",\"size\":1,\"sha256\":\"{SHA_A}\"}}]}}\n"),
        );
        assert_eq!(parse_marker(three.as_bytes()), Err(MarkerError::Files));
    }

    #[test]
    fn marker_parser_never_panics_on_mutated_input() {
        let base = golden("0.4.1").into_bytes();
        // Deterministic xorshift: every byte flipped, truncated and spliced.
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for index in 0..base.len() {
            let mut bytes = base.clone();
            bytes[index] ^= (next() % 255 + 1) as u8;
            let _ = parse_marker(&bytes);
            let _ = parse_marker(&base[..index]);
        }
        for _ in 0..4000 {
            let mut bytes = base.clone();
            for _ in 0..(next() % 6 + 1) {
                let at = (next() as usize) % bytes.len();
                bytes[at] = next() as u8;
            }
            let _ = parse_marker(&bytes);
        }
    }

    fn good() -> Evidence {
        Evidence {
            marker: MarkerState::Valid(valid_marker()),
            files: FilesState::Match,
            chain: ChainState::Clean,
            volume: VolumeClass::Supported,
            rename_permitted: Fact::Yes,
        }
    }

    #[test]
    fn full_evidence_is_positive_portable() {
        assert_eq!(
            evaluate(Channel::WindowsPortable, &good(), Some("0.4.1")),
            Ok(Channel::WindowsPortable)
        );
        // The helper re-classifies without a version.
        assert_eq!(
            evaluate(Channel::WindowsPortable, &good(), None),
            Ok(Channel::WindowsPortable)
        );
    }

    #[test]
    fn every_missing_piece_of_evidence_refuses() {
        let cases: Vec<(&str, Evidence, Refusal)> = vec![
            (
                "no marker",
                Evidence {
                    marker: MarkerState::Absent,
                    ..good()
                },
                Refusal::NoMarker,
            ),
            (
                "bad marker",
                Evidence {
                    marker: MarkerState::Invalid(MarkerError::Schema),
                    ..good()
                },
                Refusal::BadMarker(MarkerError::Schema),
            ),
            (
                "files missing",
                Evidence {
                    files: FilesState::Missing,
                    ..good()
                },
                Refusal::FilesMissing,
            ),
            (
                "size differs",
                Evidence {
                    files: FilesState::SizeDiffers,
                    ..good()
                },
                Refusal::FilesDiffer,
            ),
            (
                "unreadable",
                Evidence {
                    files: FilesState::Unreadable,
                    ..good()
                },
                Refusal::FilesUnreadable,
            ),
            (
                "link in chain",
                Evidence {
                    chain: ChainState::Link,
                    ..good()
                },
                Refusal::Link,
            ),
            (
                "remote",
                Evidence {
                    volume: VolumeClass::Remote,
                    ..good()
                },
                Refusal::RemoteVolume,
            ),
            (
                "needs QA",
                Evidence {
                    volume: VolumeClass::NeedsQa,
                    ..good()
                },
                Refusal::VolumeNeedsQa,
            ),
            (
                "unsupported volume",
                Evidence {
                    volume: VolumeClass::Unsupported,
                    ..good()
                },
                Refusal::UnsupportedVolume,
            ),
            (
                "rename denied",
                Evidence {
                    rename_permitted: Fact::No,
                    ..good()
                },
                Refusal::RenameDenied,
            ),
            (
                "rename unknown",
                Evidence {
                    rename_permitted: Fact::Unknown,
                    ..good()
                },
                Refusal::RenameDenied,
            ),
        ];
        for (label, evidence, refusal) in cases {
            assert_eq!(
                evaluate(Channel::WindowsPortable, &evidence, Some("0.4.1")),
                Err(refusal),
                "{label}"
            );
        }
        assert_eq!(
            evaluate(Channel::WindowsPortable, &good(), Some("0.4.2")),
            Err(Refusal::VersionMismatch),
            "marker of another version"
        );
    }

    #[test]
    fn the_gate_never_promotes_another_channel() {
        for channel in [
            Channel::Unmanaged,
            Channel::WindowsInstaller,
            Channel::Msix,
            Channel::MacDmgIntel,
            Channel::MacDmgArm64,
            Channel::Homebrew,
            Channel::Unknown,
        ] {
            assert_eq!(evaluate(channel, &good(), Some("0.4.1")), Ok(channel));
            assert_eq!(
                evaluate(
                    channel,
                    &Evidence {
                        marker: MarkerState::Absent,
                        ..good()
                    },
                    Some("0.4.1")
                ),
                Ok(channel),
                "the gate only ever demotes Portable"
            );
        }
        // Without a verified marker, apply_gate on a non-Portable verdict is the identity too.
        assert_eq!(
            apply_gate(
                Channel::WindowsInstaller,
                Path::new("C:\\none\\agent-usage-monitor.exe"),
                None
            ),
            Channel::WindowsInstaller
        );
    }

    #[test]
    fn volumes_are_classified_by_policy() {
        use VolumeClass::*;
        assert_eq!(classify_volume(false, DRIVE_FIXED, "NTFS"), Supported);
        assert_eq!(classify_volume(false, DRIVE_FIXED, "ntfs"), Supported);
        assert_eq!(classify_volume(false, DRIVE_FIXED, "ReFS"), Supported);
        assert_eq!(classify_volume(false, DRIVE_FIXED, "exFAT"), NeedsQa);
        assert_eq!(classify_volume(false, DRIVE_FIXED, "FAT32"), NeedsQa);
        assert_eq!(classify_volume(false, DRIVE_FIXED, ""), NeedsQa);
        assert_eq!(classify_volume(false, DRIVE_REMOVABLE, "NTFS"), NeedsQa);
        assert_eq!(classify_volume(false, DRIVE_REMOVABLE, "exFAT"), NeedsQa);
        assert_eq!(classify_volume(false, DRIVE_REMOTE, "NTFS"), Remote);
        assert_eq!(classify_volume(true, DRIVE_FIXED, "NTFS"), Remote);
        assert_eq!(classify_volume(false, 5, "CDFS"), Unsupported);
        assert_eq!(classify_volume(false, 6, "NTFS"), Unsupported);
        assert_eq!(classify_volume(false, 0, "NTFS"), Unsupported);
    }

    #[test]
    fn free_space_requirement_has_headroom_and_never_overflows() {
        assert_eq!(required_free_bytes(0), 64 * 1024 * 1024);
        assert_eq!(
            required_free_bytes(10_000_000),
            12_000_000 + 64 * 1024 * 1024
        );
        assert!(required_free_bytes(u64::MAX) >= u64::MAX / 2);
    }

    #[test]
    fn update_space_is_checked_per_volume_and_aggregated_when_shared() {
        let new_files = 100 * 1024 * 1024;
        let helper = 20 * 1024 * 1024;
        let target_need = required_free_bytes(new_files);
        let helper_need = required_free_bytes(helper);
        assert!(has_required_update_space(
            target_need,
            helper_need,
            false,
            new_files,
            helper
        ));
        assert!(!has_required_update_space(
            target_need,
            helper_need - 1,
            false,
            new_files,
            helper
        ));
        assert!(!has_required_update_space(
            required_free_bytes(new_files),
            u64::MAX,
            true,
            new_files,
            helper
        ));
        assert!(has_required_update_space(
            required_free_bytes(new_files + helper),
            0,
            true,
            new_files,
            helper
        ));
    }

    #[cfg(windows)]
    mod native_tests {
        use super::*;
        use std::time::Duration;

        use sha2::{Digest, Sha256};

        fn hex(bytes: &[u8]) -> String {
            Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        }

        /// A real folder with the two files and a marker that matches them.
        fn portable_folder(
            version: &str,
        ) -> (tempfile::TempDir, std::path::PathBuf, PortableMarker) {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path().join("Портативна AUM");
            std::fs::create_dir(&dir).unwrap();
            let (app, bridge) = (b"app image bytes".to_vec(), b"bridge image".to_vec());
            std::fs::write(dir.join(APP_EXE), &app).unwrap();
            std::fs::write(dir.join(BRIDGE_EXE), &bridge).unwrap();
            let marker = format!(
                "{{\"schema\":1,\"channel\":\"windows-portable\",\"version\":\"{version}\",\"files\":[{{\"name\":\"{APP_EXE}\",\"size\":{},\"sha256\":\"{}\"}},{{\"name\":\"{BRIDGE_EXE}\",\"size\":{},\"sha256\":\"{}\"}}]}}\n",
                app.len(),
                hex(&app),
                bridge.len(),
                hex(&bridge)
            );
            std::fs::write(dir.join(MARKER_FILE), &marker).unwrap();
            let parsed = parse_marker(marker.as_bytes()).unwrap();
            (temp, dir, parsed)
        }

        fn gate(dir: &Path, version: Option<&str>) -> Channel {
            apply_gate(Channel::WindowsPortable, &dir.join(APP_EXE), version)
        }

        fn volume_of_temp(dir: &Path) -> VolumeClass {
            let (unc, drive_type, fs) = native::volume_facts(dir).expect("volume facts");
            classify_volume(unc, drive_type, &fs)
        }

        #[test]
        fn a_real_marked_folder_is_portable_and_every_defect_is_unmanaged() {
            let (_temp, dir, _marker) = portable_folder("0.4.1");
            if volume_of_temp(&dir) != VolumeClass::Supported {
                eprintln!("skipped: the temp volume is not local NTFS/ReFS");
                return;
            }
            assert_eq!(gate(&dir, Some("0.4.1")), Channel::WindowsPortable);
            assert_eq!(gate(&dir, None), Channel::WindowsPortable);
            assert_eq!(
                gate(&dir, Some("0.4.2")),
                Channel::Unmanaged,
                "version mismatch"
            );

            // Size changed on disk.
            std::fs::write(dir.join(BRIDGE_EXE), b"tampered").unwrap();
            assert_eq!(gate(&dir, Some("0.4.1")), Channel::Unmanaged);
            std::fs::write(dir.join(BRIDGE_EXE), b"bridge image").unwrap();
            assert_eq!(gate(&dir, Some("0.4.1")), Channel::WindowsPortable);

            // Missing bridge.
            std::fs::remove_file(dir.join(BRIDGE_EXE)).unwrap();
            assert_eq!(gate(&dir, Some("0.4.1")), Channel::Unmanaged);
            std::fs::write(dir.join(BRIDGE_EXE), b"bridge image").unwrap();

            // Forged marker (not JSON) and missing marker.
            std::fs::write(dir.join(MARKER_FILE), b"forged").unwrap();
            assert_eq!(gate(&dir, Some("0.4.1")), Channel::Unmanaged);
            std::fs::remove_file(dir.join(MARKER_FILE)).unwrap();
            assert_eq!(gate(&dir, Some("0.4.1")), Channel::Unmanaged);
        }

        #[test]
        fn a_read_only_executable_blocks_the_rename_probe() {
            let (_temp, dir, _marker) = portable_folder("0.4.1");
            if volume_of_temp(&dir) != VolumeClass::Supported {
                return;
            }
            let path = dir.join(APP_EXE);
            let mut permissions = std::fs::metadata(&path).unwrap().permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(&path, permissions.clone()).unwrap();
            let verdict = gate(&dir, Some("0.4.1"));
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            std::fs::set_permissions(&path, permissions).unwrap();
            assert_eq!(
                verdict,
                Channel::Unmanaged,
                "read-only means no rename right"
            );
        }

        #[test]
        fn a_junction_in_the_chain_is_unmanaged() {
            let (temp, dir, _marker) = portable_folder("0.4.1");
            if volume_of_temp(&dir) != VolumeClass::Supported {
                return;
            }
            let link = temp.path().join("link");
            if !crate::update_helper::fsx::make_junction(&link, &dir) {
                eprintln!("skipped: could not create a junction");
                return;
            }
            assert_eq!(gate(&dir, Some("0.4.1")), Channel::WindowsPortable);
            assert_eq!(
                gate(&link, Some("0.4.1")),
                Channel::Unmanaged,
                "a junction is never followed"
            );
        }

        #[test]
        fn unc_and_relative_paths_are_unmanaged() {
            assert_eq!(
                apply_gate(
                    Channel::WindowsPortable,
                    Path::new(r"\\server\share\aum\agent-usage-monitor.exe"),
                    None
                ),
                Channel::Unmanaged
            );
            assert_eq!(
                apply_gate(
                    Channel::WindowsPortable,
                    Path::new(r"aum\agent-usage-monitor.exe"),
                    None
                ),
                Channel::Unmanaged
            );
            assert_eq!(
                apply_gate(
                    Channel::WindowsPortable,
                    Path::new(r"C:\no\such\dir\agent-usage-monitor.exe"),
                    None
                ),
                Channel::Unmanaged
            );
        }

        #[test]
        fn full_hash_check_detects_a_same_size_substitution() {
            let (_temp, dir, marker) = portable_folder("0.4.1");
            assert_eq!(
                verify_hashes(&dir, &marker, Duration::from_secs(10)),
                HashCheck::Match
            );
            std::fs::write(dir.join(APP_EXE), b"APP IMAGE BYTES").unwrap();
            assert_eq!(
                verify_hashes(&dir, &marker, Duration::from_secs(10)),
                HashCheck::Mismatch(APP_EXE.to_string()),
                "same length, different bytes"
            );
            std::fs::remove_file(dir.join(APP_EXE)).unwrap();
            assert!(matches!(
                verify_hashes(&dir, &marker, Duration::from_secs(10)),
                HashCheck::Unavailable(_)
            ));
        }

        #[test]
        fn free_space_probe_answers_for_a_real_folder() {
            let (_temp, dir, _marker) = portable_folder("0.4.1");
            let free = free_bytes_available(&dir).expect("free space");
            assert!(free > 0);
        }
    }
}
