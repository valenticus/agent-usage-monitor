//! Typed path contract of an update transaction.
//!
//! A journal never stores a path. It stores [`TxName`] values: single, validated
//! file-name components that an adapter resolves **below a transaction root the
//! application itself controls**. Everything that would let a hostile or
//! corrupted journal point elsewhere (separators, `..`, drive letters, UNC and
//! device paths, alternate streams, reserved device names, control characters)
//! cannot even be represented.
//!
//! The names are also derived from the channel and the versions, so a journal
//! cannot name a staging or backup folder that does not belong to its own
//! transaction.
//!
//! Every attempt also has a unique [`TxId`] that is part of each staging and
//! backup name, so a second attempt to the same version never collides with,
//! or adopts, the leftovers of another one.
//!
//! # Contract for every future file adapter (F9.4-F9.6)
//!
//! 1. Resolve names only through [`TransactionRoot::resolve_checked`]. It
//!    checks **every** component from the volume root down (not just the root
//!    and the last element) and refuses links, junctions and other reparse
//!    points, missing or unreadable ancestors.
//! 2. **That check is a snapshot, not a guarantee.** A plain `PathBuf` that was
//!    valid a moment ago says nothing about the file system now: another
//!    process can swap a component for a link between the check and the open,
//!    rename or delete (TOCTOU). [`PathSnapshot`] therefore deliberately is not
//!    a path type that file APIs accept.
//! 3. Adapters must perform the actual operation race-free (acceptance gate in
//!    `docs/f9-updater-architecture.md`, section 17): open the root once and
//!    operate relative to that handle with no-follow semantics
//!    (`openat`/`O_NOFOLLOW`/`O_DIRECTORY`, `renameat`, `unlinkat` on macOS;
//!    `NtCreateFile` relative to a root handle or `CreateFileW` with
//!    `FILE_FLAG_OPEN_REPARSE_POINT`, then verify the final handle path, on
//!    Windows), or document an equally strong mechanism. No adapter exists yet.

use std::fs::Metadata;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::channel::Channel;

/// Lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    super::trust::hex_encode(&Sha256::digest(bytes))
}

/// Reads a regular, non-symlink/non-reparse file up to `max_bytes`.
pub fn read_bounded_nofollow(path: &Path, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?
    };
    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        let f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(0x0020_0000) // FILE_FLAG_OPEN_REPARSE_POINT
            .open(path)?;
        if f.metadata()?.file_attributes() & 0x400 != 0 {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        }
        f
    };
    #[cfg(not(any(unix, windows)))]
    let file = std::fs::OpenOptions::new().read(true).open(path)?;

    let meta = file.metadata()?;
    if !meta.file_type().is_file() {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidData));
    }
    Ok(bytes)
}

/// Atomically writes `bytes` to `target` via a sibling temp file (`create_new`,
/// `sync_all`, rename). Uses mode `0600` on Unix and refuses symlinks.
pub fn write_atomic_nofollow(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temp = target.with_extension(format!(
        "{}.tmp",
        target
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("file")
    ));
    let _ = std::fs::remove_file(&temp);
    let result = (|| -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        }
        let mut file = opts.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

pub const MAX_NAME_BYTES: usize = 128;
pub const MAX_VERSION_BYTES: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    /// Not a single, plain file-name component.
    InvalidName,
    /// A Windows reserved device name such as `CON` or `NUL.txt`.
    ReservedName,
    /// The version cannot be used in a name.
    InvalidVersion,
    /// The channel never owns transaction folders.
    ChannelNotSelfUpdating,
    /// The transaction root is not an absolute, normalized, non-device path.
    InvalidRoot,
    /// Not a 32-digit lowercase hex transaction id.
    InvalidTransactionId,
    /// A component on the path is a symbolic link, junction or reparse point.
    LinkOrReparsePoint,
    Io,
}

impl std::fmt::Display for PathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            PathError::InvalidName => "not a plain file-name component",
            PathError::ReservedName => "reserved device name",
            PathError::InvalidVersion => "version cannot be used in a name",
            PathError::ChannelNotSelfUpdating => "channel has no transaction folders",
            PathError::InvalidRoot => "invalid transaction root",
            PathError::InvalidTransactionId => "invalid transaction id",
            PathError::LinkOrReparsePoint => "symbolic link or reparse point",
            PathError::Io => "file system error",
        })
    }
}

impl std::error::Error for PathError {}

/// One validated file-name component.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TxName(String);

impl TxName {
    pub fn new(name: &str) -> Result<Self, PathError> {
        let bytes = name.as_bytes();
        let allowed = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_');
        if bytes.is_empty()
            || bytes.len() > MAX_NAME_BYTES
            || !bytes.iter().copied().all(allowed)
            || name.starts_with('.')
            || name.ends_with('.')
            || name.contains("..")
        {
            return Err(PathError::InvalidName);
        }
        if is_reserved_device_name(name) {
            return Err(PathError::ReservedName);
        }
        Ok(TxName(name.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for TxName {
    type Error = PathError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        TxName::new(&value)
    }
}

impl From<TxName> for String {
    fn from(name: TxName) -> String {
        name.0
    }
}

/// `CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9`, with or without an
/// extension, in any case.
fn is_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix)
                .is_some_and(|digit| matches!(digit.as_bytes(), [b'1'..=b'9']))
        })
}

/// A version as it may appear in a name: SemVer characters only.
pub fn validate_version(version: &str) -> Result<(), PathError> {
    let ok = !version.is_empty()
        && version.len() <= MAX_VERSION_BYTES
        && version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+'))
        && !version.starts_with(['.', '-', '+'])
        && !version.ends_with(['.', '-', '+'])
        && !version.contains("..");
    if ok {
        Ok(())
    } else {
        Err(PathError::InvalidVersion)
    }
}

fn channel_slug(channel: Channel) -> Result<&'static str, PathError> {
    match channel {
        Channel::WindowsInstaller => Ok("windows_installer"),
        Channel::WindowsPortable => Ok("windows_portable"),
        Channel::MacDmgIntel => Ok("mac_dmg_intel"),
        Channel::MacDmgArm64 => Ok("mac_dmg_arm64"),
        Channel::Msix | Channel::Homebrew | Channel::Unmanaged | Channel::Unknown => {
            Err(PathError::ChannelNotSelfUpdating)
        }
    }
}

/// Unique identifier of one transaction attempt: 32 lowercase hex digits
/// (128 bits). The application generates it from the operating system's random
/// source when an attempt begins (F9.4+); the core never reuses one. Every
/// staging and backup name contains it, so two attempts to the same version
/// can never share, or silently adopt, each other's leftovers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TxId(String);

impl TxId {
    pub const LEN: usize = 32;

    pub fn new(id: &str) -> Result<Self, PathError> {
        let ok = id.len() == Self::LEN
            && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            && id.bytes().any(|b| b != b'0');
        if ok {
            Ok(TxId(id.to_string()))
        } else {
            Err(PathError::InvalidTransactionId)
        }
    }

    /// From 16 random bytes. An all-zero value is rejected (an unseeded RNG).
    pub fn from_bytes(bytes: [u8; 16]) -> Result<Self, PathError> {
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        TxId::new(&hex)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for TxId {
    type Error = PathError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        TxId::new(&value)
    }
}

impl From<TxId> for String {
    fn from(id: TxId) -> String {
        id.0
    }
}

fn derived(
    prefix: &str,
    channel: Channel,
    version: &str,
    tx_id: &TxId,
) -> Result<TxName, PathError> {
    validate_version(version)?;
    // `+` (build metadata) is not a name character.
    TxName::new(&format!(
        "{prefix}-{}-{}-{}",
        channel_slug(channel)?,
        version.replace('+', "_"),
        tx_id.as_str()
    ))
}

/// The only staging folder name a journal of `channel`, target `version` and
/// attempt `tx_id` may use.
pub fn expected_staged_name(
    channel: Channel,
    to_version: &str,
    tx_id: &TxId,
) -> Result<TxName, PathError> {
    derived("staged", channel, to_version, tx_id)
}

/// The only backup folder name a journal of `channel`, previous `version` and
/// attempt `tx_id` may use.
pub fn expected_backup_name(
    channel: Channel,
    from_version: &str,
    tx_id: &TxId,
) -> Result<TxName, PathError> {
    derived("backup", channel, from_version, tx_id)
}

/// True for symbolic links on every platform and for any reparse point
/// (junction, mount point, cloud placeholder) on Windows.
pub fn is_link_or_reparse(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_type().is_symlink()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

/// A path that passed [`TransactionRoot::resolve_checked`] **at one instant**.
///
/// This is a *snapshot*, not a capability. Between the check and any later
/// open, rename or delete, another process may replace a component with a
/// symbolic link, junction or mount point (time-of-check to time-of-use). The
/// type deliberately offers only [`PathSnapshot::as_path`] for diagnostics and
/// for adapters that pair it with a race-free operation (see the contract in
/// the module documentation); it is never proof that a plain `std::fs` call on
/// it is safe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathSnapshot(PathBuf);

impl PathSnapshot {
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

/// A folder the application controls, under which all transaction names resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionRoot(PathBuf);

impl TransactionRoot {
    /// Lexical validation only: the root must be absolute, free of `.`/`..`,
    /// and an ordinary path (no verbatim `\?\`, device `\.\` or UNC prefix).
    /// It is **not** resolved: every ancestor of it is re-checked, so a root
    /// below an operating-system alias (macOS `/var`, a Windows junction) is
    /// refused by [`Self::resolve_checked`]. Production code uses
    /// [`Self::from_canonical`].
    pub fn new(root: &Path) -> Result<Self, PathError> {
        if !root.is_absolute() {
            return Err(PathError::InvalidRoot);
        }
        for component in root.components() {
            match component {
                Component::Prefix(prefix) => {
                    use std::path::Prefix;
                    if !matches!(prefix.kind(), Prefix::Disk(_)) {
                        return Err(PathError::InvalidRoot);
                    }
                }
                Component::RootDir | Component::Normal(_) => {}
                Component::CurDir | Component::ParentDir => return Err(PathError::InvalidRoot),
            }
        }
        Ok(TransactionRoot(root.to_path_buf()))
    }

    /// Resolves the operating-system aliases of an existing root **once**, at
    /// the moment the application establishes it (macOS `/var` to
    /// `/private/var`, a redirected Windows profile folder), and keeps only the
    /// canonical path. From then on no component of the root may be a link:
    /// anything that changes afterwards is refused by `resolve_checked`. An
    /// unreadable or missing root fails closed.
    pub fn from_canonical(root: &Path) -> Result<Self, PathError> {
        let canonical = std::fs::canonicalize(root).map_err(|_| PathError::Io)?;
        Self::new(&strip_verbatim_prefix(&canonical)?)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Joins without touching the file system. Adapters must use
    /// [`Self::resolve_checked`] and then a race-free operation.
    pub fn resolve(&self, name: &TxName) -> PathBuf {
        self.0.join(name.as_str())
    }

    /// Re-reads the file system and checks **every** component from the
    /// volume root down to the resolved path, not only the root and the last
    /// element. A symbolic link, junction or other reparse point anywhere on
    /// the way, a missing or unreadable ancestor (including the root), or any
    /// error other than "the final element does not exist yet" fails closed.
    /// The final element may be missing: it is about to be created.
    ///
    /// **This is a point-in-time check, not a guard against races** (see
    /// [`PathSnapshot`]). It narrows the window and detects planted links; it
    /// does not close it.
    pub fn resolve_checked(&self, name: &TxName) -> Result<PathSnapshot, PathError> {
        let resolved = self.resolve(name);
        let mut chain: Vec<&Path> = resolved.ancestors().collect();
        chain.reverse();
        for path in chain {
            // A bare prefix (`C:`) names the drive's current directory: skip it.
            if path.parent().is_none() && path.file_name().is_none() && !path.has_root() {
                continue;
            }
            match std::fs::symlink_metadata(path) {
                Ok(metadata) => {
                    if is_link_or_reparse(&metadata) {
                        return Err(PathError::LinkOrReparsePoint);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound && path == resolved => {
                    // Only the final element may be missing.
                }
                Err(_) => return Err(PathError::Io),
            }
        }
        Ok(PathSnapshot(resolved))
    }
}

/// `\?\C:\x` (what `canonicalize` returns on Windows) to `C:\x`. Any other
/// verbatim, UNC or device form is refused.
fn strip_verbatim_prefix(path: &Path) -> Result<PathBuf, PathError> {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        let mut components = path.components();
        if let Some(Component::Prefix(prefix)) = components.next() {
            return match prefix.kind() {
                Prefix::VerbatimDisk(letter) => {
                    let mut out = PathBuf::from(format!("{}:\\", letter as char));
                    out.extend(components.filter(|c| !matches!(c, Component::RootDir)));
                    Ok(out)
                }
                Prefix::Disk(_) => Ok(path.to_path_buf()),
                _ => Err(PathError::InvalidRoot),
            };
        }
        Err(PathError::InvalidRoot)
    }
    #[cfg(not(windows))]
    {
        Ok(path.to_path_buf())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_names_are_accepted() {
        for name in [
            "backup-0.5.0",
            "staged-windows_installer-0.5.1",
            "a",
            "x_y-1.2",
        ] {
            assert_eq!(TxName::new(name).unwrap().as_str(), name);
        }
    }

    #[test]
    fn hostile_names_cannot_be_represented() {
        let long = "a".repeat(MAX_NAME_BYTES + 1);
        let hostile = [
            "",
            ".",
            "..",
            "../x",
            "..\\x",
            "x/y",
            "x\\y",
            "/etc/passwd",
            "\\windows",
            "C:\\x",
            "C:x",
            "c:",
            "\\\\server\\share",
            "//server/share",
            "\\\\?\\C:\\x",
            "\\\\.\\PhysicalDrive0",
            "\\\\.\\pipe\\x",
            "x:stream",
            "x::$DATA",
            ".hidden",
            "trailing.",
            "trailing ",
            " leading",
            "a..b",
            "a\0b",
            "a\nb",
            "a\u{7f}b",
            "ünicode",
            "a b",
            "a*b",
            "a?b",
            "a<b",
            "a|b",
            "a\"b",
            long.as_str(),
        ];
        for name in hostile {
            assert_eq!(TxName::new(name), Err(PathError::InvalidName), "{name:?}");
        }
    }

    #[test]
    fn windows_device_names_are_reserved_in_any_case_and_with_extensions() {
        for name in [
            "CON", "con", "Prn", "AUX", "nul", "NUL.txt", "com1", "COM9.log", "LPT1", "lpt9.x",
        ] {
            assert_eq!(TxName::new(name), Err(PathError::ReservedName), "{name}");
        }
        for name in ["COM0", "COM10", "LPT0", "console", "nullable", "com1x"] {
            assert!(TxName::new(name).is_ok(), "{name}");
        }
    }

    #[test]
    fn names_are_derived_from_channel_version_and_attempt() {
        let id = test_id(1);
        assert_eq!(
            expected_staged_name(Channel::WindowsInstaller, "0.5.1", &id)
                .unwrap()
                .as_str(),
            format!("staged-windows_installer-0.5.1-{}", id.as_str())
        );
        assert_eq!(
            expected_backup_name(Channel::MacDmgArm64, "0.5.0+build.7", &id)
                .unwrap()
                .as_str(),
            format!("backup-mac_dmg_arm64-0.5.0_build.7-{}", id.as_str())
        );
        for channel in [
            Channel::Msix,
            Channel::Homebrew,
            Channel::Unmanaged,
            Channel::Unknown,
        ] {
            assert_eq!(
                expected_backup_name(channel, "0.5.0", &id),
                Err(PathError::ChannelNotSelfUpdating)
            );
        }
        for version in [
            "",
            "../1",
            "1/2",
            "1\\2",
            "a b",
            "1..2",
            ".1",
            "1.",
            "-1",
            "1+",
            &"1".repeat(33),
        ] {
            assert_eq!(
                expected_staged_name(Channel::WindowsPortable, version, &id),
                Err(PathError::InvalidVersion),
                "{version:?}"
            );
        }
    }

    fn test_id(n: u8) -> TxId {
        TxId::from_bytes([n; 16]).unwrap()
    }

    #[test]
    fn two_attempts_to_the_same_version_never_share_names() {
        let (a, b) = (test_id(1), test_id(2));
        for channel in [Channel::WindowsInstaller, Channel::MacDmgIntel] {
            assert_ne!(
                expected_staged_name(channel, "0.5.1", &a).unwrap(),
                expected_staged_name(channel, "0.5.1", &b).unwrap()
            );
            assert_ne!(
                expected_backup_name(channel, "0.5.0", &a).unwrap(),
                expected_backup_name(channel, "0.5.0", &b).unwrap()
            );
        }
        // Staging and backup of one attempt are different folders too.
        assert_ne!(
            expected_staged_name(Channel::WindowsPortable, "0.5.0", &a).unwrap(),
            expected_backup_name(Channel::WindowsPortable, "0.5.0", &a).unwrap()
        );
    }

    #[test]
    fn transaction_ids_are_strict_lowercase_hex_and_never_zero() {
        assert!(TxId::new(&"a1".repeat(16)).is_ok());
        assert!(TxId::from_bytes([0; 16]).is_err());
        for bad in [
            "",
            "0",
            &"0".repeat(32),
            &"A".repeat(32),
            &"g".repeat(32),
            &"a".repeat(31),
            &"a".repeat(33),
            "../aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n",
        ] {
            assert_eq!(
                TxId::new(bad),
                Err(PathError::InvalidTransactionId),
                "{bad:?}"
            );
        }
        assert!(serde_json::from_str::<TxId>("\"../x\"").is_err());
        assert_eq!(
            serde_json::to_string(&test_id(0xab)).unwrap(),
            format!("\"{}\"", "ab".repeat(16))
        );
    }

    #[test]
    fn serde_rejects_hostile_names() {
        assert_eq!(
            serde_json::from_str::<TxName>("\"backup-1\"")
                .unwrap()
                .as_str(),
            "backup-1"
        );
        for hostile in [
            "\"../x\"",
            "\"C:\\\\x\"",
            "\"\\\\\\\\.\\\\C:\"",
            "\"CON\"",
            "\"\"",
        ] {
            assert!(
                serde_json::from_str::<TxName>(hostile).is_err(),
                "{hostile}"
            );
        }
        assert_eq!(
            serde_json::to_string(&TxName::new("ok-1").unwrap()).unwrap(),
            "\"ok-1\""
        );
    }

    #[test]
    fn transaction_root_must_be_an_ordinary_absolute_path() {
        let dir = tempfile::tempdir().unwrap();
        assert!(TransactionRoot::new(dir.path()).is_ok());
        for bad in ["relative/dir", ".", "..", "", "./x"] {
            assert_eq!(
                TransactionRoot::new(Path::new(bad)),
                Err(PathError::InvalidRoot),
                "{bad}"
            );
        }
        let escaping = dir.path().join("a").join("..").join("b");
        assert_eq!(TransactionRoot::new(&escaping), Err(PathError::InvalidRoot));
        #[cfg(windows)]
        for bad in [
            r"\\server\share\x",
            r"\\?\C:\x",
            r"\\.\C:\x",
            r"\\?\UNC\server\share",
        ] {
            assert_eq!(
                TransactionRoot::new(Path::new(bad)),
                Err(PathError::InvalidRoot),
                "{bad}"
            );
        }
    }

    /// A canonical root in a fresh temp folder (resolves aliases such as
    /// macOS `/var`, so a valid ordinary path has no link in any component).
    fn canonical_root(dir: &Path) -> TransactionRoot {
        TransactionRoot::from_canonical(dir).unwrap()
    }

    /// Creates a directory link: a symlink, or on Windows a junction (needs no
    /// privilege) first. Returns false when links cannot be created here.
    fn make_dir_link(link: &Path, target: &Path) -> bool {
        #[cfg(windows)]
        {
            let junction = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .is_ok_and(|out| out.status.success());
            junction || std::os::windows::fs::symlink_dir(target, link).is_ok()
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
    }

    #[test]
    fn a_valid_ordinary_path_passes_and_a_missing_final_element_is_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical_root(dir.path());
        let name = TxName::new("backup-1").unwrap();
        let resolved = root.resolve(&name);
        assert_eq!(resolved.parent(), Some(root.path()));
        assert_eq!(root.resolve_checked(&name).unwrap().as_path(), resolved);
        std::fs::create_dir(&resolved).unwrap();
        assert_eq!(root.resolve_checked(&name).unwrap().as_path(), resolved);
    }

    #[test]
    fn a_link_as_the_final_element_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = canonical_root(dir.path());
        let name = TxName::new("staged-1").unwrap();
        if !make_dir_link(&root.resolve(&name), outside.path()) {
            eprintln!("skipped: could not create a link");
            return;
        }
        assert_eq!(
            root.resolve_checked(&name),
            Err(PathError::LinkOrReparsePoint)
        );
    }

    #[test]
    fn a_link_in_the_root_itself_is_refused() {
        let real = tempfile::tempdir().unwrap();
        let holder = tempfile::tempdir().unwrap();
        let link = holder.path().join("root");
        if !make_dir_link(&link, real.path()) {
            eprintln!("skipped: could not create a link");
            return;
        }
        // `new` is lexical, so the linked root is built without resolving it.
        let root = TransactionRoot::new(&link).unwrap();
        assert_eq!(
            root.resolve_checked(&TxName::new("x").unwrap()),
            Err(PathError::LinkOrReparsePoint)
        );
    }

    #[test]
    fn a_link_in_the_immediate_ancestor_of_the_root_is_refused() {
        let real = tempfile::tempdir().unwrap();
        std::fs::create_dir(real.path().join("tx")).unwrap();
        let holder = tempfile::tempdir().unwrap();
        let link = holder.path().join("data");
        if !make_dir_link(&link, real.path()) {
            eprintln!("skipped: could not create a link");
            return;
        }
        let root = TransactionRoot::new(&link.join("tx")).unwrap();
        assert_eq!(
            root.resolve_checked(&TxName::new("x").unwrap()),
            Err(PathError::LinkOrReparsePoint)
        );
    }

    #[test]
    fn a_link_in_a_remote_ancestor_of_the_root_is_refused() {
        let real = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(real.path().join("b/c/tx")).unwrap();
        let holder = tempfile::tempdir().unwrap();
        let link = holder.path().join("a");
        if !make_dir_link(&link, real.path()) {
            eprintln!("skipped: could not create a link");
            return;
        }
        // link/b/c/tx: the link is three levels above the root.
        let root = TransactionRoot::new(&link.join("b").join("c").join("tx")).unwrap();
        assert_eq!(
            root.resolve_checked(&TxName::new("x").unwrap()),
            Err(PathError::LinkOrReparsePoint)
        );
    }

    #[test]
    fn from_canonical_resolves_an_alias_once_and_then_every_component_is_plain() {
        let real = tempfile::tempdir().unwrap();
        std::fs::create_dir(real.path().join("tx")).unwrap();
        let holder = tempfile::tempdir().unwrap();
        let alias = holder.path().join("alias");
        if !make_dir_link(&alias, real.path()) {
            eprintln!("skipped: could not create a link");
            return;
        }
        // The caller states the alias explicitly by canonicalizing at set-up.
        let root = TransactionRoot::from_canonical(&alias.join("tx")).unwrap();
        assert!(!root.path().starts_with(&alias));
        let name = TxName::new("backup-1").unwrap();
        assert!(root.resolve_checked(&name).is_ok());
    }

    #[test]
    fn replacing_the_root_with_a_link_after_set_up_is_detected() {
        let holder = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let place = holder.path().join("tx");
        std::fs::create_dir(&place).unwrap();
        let root = canonical_root(&place);
        let name = TxName::new("backup-1").unwrap();
        assert!(root.resolve_checked(&name).is_ok());
        // Another process swaps the folder for a link to somewhere else.
        std::fs::remove_dir(root.path()).unwrap();
        if !make_dir_link(root.path(), outside.path()) {
            eprintln!("skipped: could not create a link");
            return;
        }
        assert_eq!(
            root.resolve_checked(&name),
            Err(PathError::LinkOrReparsePoint)
        );
    }

    #[test]
    fn a_missing_or_unreadable_ancestor_fails_closed() {
        let temp = tempfile::tempdir().unwrap();
        // Canonical base: on macOS the temp folder sits below the /var alias, which
        // would be reported as a link before the missing component is reached.
        let base = canonical_root(temp.path()).path().to_path_buf();
        let name = TxName::new("x").unwrap();
        // The root itself is missing: never silently accepted.
        let missing = TransactionRoot::new(&base.join("gone")).unwrap();
        assert_eq!(missing.resolve_checked(&name), Err(PathError::Io));
        // An ancestor is missing.
        let deep = TransactionRoot::new(&base.join("gone").join("tx")).unwrap();
        assert_eq!(deep.resolve_checked(&name), Err(PathError::Io));
        // An ancestor is a file, so the path below it cannot be inspected.
        let file = base.join("file");
        std::fs::write(&file, b"x").unwrap();
        let under_file = TransactionRoot::new(&file.join("tx")).unwrap();
        assert_eq!(under_file.resolve_checked(&name), Err(PathError::Io));
        // from_canonical of a missing root fails instead of guessing.
        assert_eq!(
            TransactionRoot::from_canonical(&base.join("gone")),
            Err(PathError::Io)
        );
    }

    #[test]
    fn link_or_reparse_detection_preserves_plain_and_symlink_semantics() {
        let temp = tempfile::tempdir().unwrap();
        let plain = temp.path().join("plain");
        std::fs::write(&plain, b"data").unwrap();
        assert!(!is_link_or_reparse(
            &std::fs::symlink_metadata(&plain).unwrap()
        ));

        let target = temp.path().join("target");
        std::fs::write(&target, b"data").unwrap();
        let link = temp.path().join("link");
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_file(&target, &link).is_ok();
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&target, &link).is_ok();
        if !created {
            eprintln!("skipped: could not create a file symlink");
            return;
        }
        assert!(is_link_or_reparse(
            &std::fs::symlink_metadata(&link).unwrap()
        ));
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_junction_in_the_chain_is_a_reparse_point() {
        let real = tempfile::tempdir().unwrap();
        std::fs::create_dir(real.path().join("tx")).unwrap();
        let holder = tempfile::tempdir().unwrap();
        let junction = holder.path().join("j");
        let created = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(real.path())
            .output()
            .is_ok_and(|out| out.status.success());
        assert!(created, "mklink /J must work without privileges");
        let metadata = std::fs::symlink_metadata(&junction).unwrap();
        assert!(is_link_or_reparse(&metadata));
        let root = TransactionRoot::new(&junction.join("tx")).unwrap();
        assert_eq!(
            root.resolve_checked(&TxName::new("x").unwrap()),
            Err(PathError::LinkOrReparsePoint)
        );
    }
}
