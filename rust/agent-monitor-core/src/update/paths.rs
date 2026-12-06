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
//! **Contract for every future file adapter (F9.4–F9.6):** resolve names only
//! through [`TransactionRoot::resolve_checked`] immediately before each use and
//! never cache the resulting path. It re-reads the file system and refuses
//! symbolic links, junctions and other reparse points, which can appear between
//! two steps of a transaction.

use std::fs::Metadata;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::channel::Channel;

pub const MAX_NAME_BYTES: usize = 64;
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

fn derived(prefix: &str, channel: Channel, version: &str) -> Result<TxName, PathError> {
    validate_version(version)?;
    // `+` (build metadata) is not a name character.
    TxName::new(&format!(
        "{prefix}-{}-{}",
        channel_slug(channel)?,
        version.replace('+', "_")
    ))
}

/// The only staging folder name a journal of `channel` and target `version` may use.
pub fn expected_staged_name(channel: Channel, to_version: &str) -> Result<TxName, PathError> {
    derived("staged", channel, to_version)
}

/// The only backup folder name a journal of `channel` and previous `version` may use.
pub fn expected_backup_name(channel: Channel, from_version: &str) -> Result<TxName, PathError> {
    derived("backup", channel, from_version)
}

/// True for symbolic links on every platform and for any reparse point
/// (junction, mount point, cloud placeholder) on Windows.
pub fn is_link_or_reparse(metadata: &Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// A folder the application controls, under which all transaction names resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransactionRoot(PathBuf);

impl TransactionRoot {
    /// The root must be absolute, free of `.`/`..`, and an ordinary path: no
    /// verbatim (`\\?\`), device (`\\.\`) or UNC prefix.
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

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Joins without touching the file system. Adapters must use
    /// [`Self::resolve_checked`] right before using the result.
    pub fn resolve(&self, name: &TxName) -> PathBuf {
        self.0.join(name.as_str())
    }

    /// Re-reads the file system: the root itself and the resolved path (when it
    /// exists) must not be a link or reparse point. A missing path is fine (it
    /// is about to be created); an unreadable one is an error.
    pub fn resolve_checked(&self, name: &TxName) -> Result<PathBuf, PathError> {
        let resolved = self.resolve(name);
        for path in [self.0.as_path(), resolved.as_path()] {
            match std::fs::symlink_metadata(path) {
                Ok(metadata) => {
                    if is_link_or_reparse(&metadata) {
                        return Err(PathError::LinkOrReparsePoint);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(PathError::Io),
            }
        }
        Ok(resolved)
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
    fn names_are_derived_from_channel_and_version() {
        assert_eq!(
            expected_staged_name(Channel::WindowsInstaller, "0.5.1")
                .unwrap()
                .as_str(),
            "staged-windows_installer-0.5.1"
        );
        assert_eq!(
            expected_backup_name(Channel::MacDmgArm64, "0.5.0+build.7")
                .unwrap()
                .as_str(),
            "backup-mac_dmg_arm64-0.5.0_build.7"
        );
        for channel in [
            Channel::Msix,
            Channel::Homebrew,
            Channel::Unmanaged,
            Channel::Unknown,
        ] {
            assert_eq!(
                expected_backup_name(channel, "0.5.0"),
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
                expected_staged_name(Channel::WindowsPortable, version),
                Err(PathError::InvalidVersion),
                "{version:?}"
            );
        }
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

    #[test]
    fn resolved_paths_stay_one_component_below_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = TransactionRoot::new(dir.path()).unwrap();
        let name = TxName::new("backup-1").unwrap();
        let resolved = root.resolve(&name);
        assert_eq!(resolved.parent(), Some(dir.path()));
        // A missing path is allowed: it is about to be created.
        assert_eq!(root.resolve_checked(&name).unwrap(), resolved);
        std::fs::create_dir(&resolved).unwrap();
        assert_eq!(root.resolve_checked(&name).unwrap(), resolved);
    }

    #[test]
    fn links_and_reparse_points_are_refused_when_re_checked() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = TransactionRoot::new(dir.path()).unwrap();
        let name = TxName::new("staged-1").unwrap();
        let link = root.resolve(&name);
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(outside.path(), &link).is_ok();
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_dir(outside.path(), &link).is_ok();
        if !created {
            // Creating links needs a privilege on some Windows machines.
            eprintln!("skipped: could not create a symbolic link");
            return;
        }
        assert_eq!(
            root.resolve_checked(&name),
            Err(PathError::LinkOrReparsePoint)
        );
    }

    #[test]
    fn a_linked_root_is_refused() {
        let real = tempfile::tempdir().unwrap();
        let holder = tempfile::tempdir().unwrap();
        let link = holder.path().join("root");
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(real.path(), &link).is_ok();
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_dir(real.path(), &link).is_ok();
        if !created {
            eprintln!("skipped: could not create a symbolic link");
            return;
        }
        let root = TransactionRoot::new(&link).unwrap();
        assert_eq!(
            root.resolve_checked(&TxName::new("x").unwrap()),
            Err(PathError::LinkOrReparsePoint)
        );
    }
}
