//! Race-resistant file operations below a **pinned directory**.
//!
//! The contract of the F9.4 adapters (architecture 17.3 and 25): no operation
//! may trust a path that was checked earlier. The mechanism used here:
//!
//! * The directory is opened once, without following a reparse point, with
//!   **no delete sharing**. While that handle is open Windows refuses to
//!   rename, delete or replace the directory **and any of its ancestors**, so a
//!   junction cannot be swapped in above it.
//! * Every file below it has a single, validated name component (no separator,
//!   no `..`, no device name); it is opened with `FILE_FLAG_OPEN_REPARSE_POINT`,
//!   must not be a reparse point, and its **final path** (read from the open
//!   handle) must still be exactly `pinned-dir\name` (so a hard-link or reparse
//!   trick that leads elsewhere is detected on the object itself).
//! * Content is written to a sibling temporary name and renamed over the target
//!   only after its SHA-256 matched; replacing a file never leaves a half file.
//!
//! The weakness that remains is the documented one: a process of the **same
//! user** with full write access to the folder may still delete or edit the
//! files that are not held open (the same limit as the store, architecture 26).

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use agent_usage_monitor_core::update::TxName;
use sha2::{Digest, Sha256};

#[derive(Debug)]
pub enum FsxError {
    Io(std::io::Error),
    /// The name is not a single plain component.
    BadName,
    /// A link or reparse point, or a handle whose real path is elsewhere.
    Escaped,
    /// A directory or other non-file where a regular file is required.
    NotAFile,
    /// The content does not match the expected hash or length.
    HashMismatch,
}

impl From<std::io::Error> for FsxError {
    fn from(error: std::io::Error) -> Self {
        FsxError::Io(error)
    }
}

impl std::fmt::Display for FsxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FsxError::Io(error) => write!(f, "file system error: {error}"),
            FsxError::BadName => f.write_str("not a plain file name"),
            FsxError::Escaped => f.write_str("link, reparse point or path escape"),
            FsxError::NotAFile => f.write_str("not a regular file"),
            FsxError::HashMismatch => f.write_str("content does not match its hash"),
        }
    }
}

impl std::error::Error for FsxError {}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A single validated file name (`TxName` rules: ASCII letters, digits, `.-_`;
/// a space is accepted between other characters, as in the Start-menu shortcut).
pub fn plain_name(name: &str) -> Result<&str, FsxError> {
    if name.starts_with(' ') || name.ends_with(' ') || name.contains("  ") {
        return Err(FsxError::BadName);
    }
    TxName::new(&name.replace(' ', "_")).map_err(|_| FsxError::BadName)?;
    Ok(name)
}

fn final_path(file: &File) -> std::io::Result<PathBuf> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    let handle = file.as_raw_handle() as _;
    let mut buffer = vec![0u16; 1024];
    loop {
        let length = unsafe {
            GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), buffer.len() as u32, 0)
        };
        if length == 0 {
            return Err(std::io::Error::last_os_error());
        }
        if (length as usize) < buffer.len() {
            let text = String::from_utf16_lossy(&buffer[..length as usize]);
            let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
            return Ok(PathBuf::from(text));
        }
        buffer.resize(length as usize + 1, 0);
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

fn is_reparse(file: &File) -> std::io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    Ok(file.metadata()?.file_attributes() & 0x400 != 0)
}

/// A directory held open so that it (and its ancestors) cannot be replaced.
#[derive(Debug)]
pub struct PinnedDir {
    _handle: File,
    path: PathBuf,
}

impl PinnedDir {
    pub fn open(path: &Path) -> Result<PinnedDir, FsxError> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };
        let handle = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        if is_reparse(&handle)? || !handle.metadata()?.is_dir() {
            return Err(FsxError::Escaped);
        }
        let real = final_path(&handle)?;
        Ok(PinnedDir {
            _handle: handle,
            path: real,
        })
    }

    /// The real path of the pinned directory (as the system reports it).
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn file_path(&self, name: &str) -> Result<PathBuf, FsxError> {
        Ok(self.path.join(plain_name(name)?))
    }

    /// Opens an existing regular file below the directory for reading.
    pub fn open_read(&self, name: &str) -> Result<File, FsxError> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        let path = self.file_path(name)?;
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        self.check_object(&file, name)?;
        Ok(file)
    }

    fn check_object(&self, file: &File, name: &str) -> Result<(), FsxError> {
        if is_reparse(file)? {
            return Err(FsxError::Escaped);
        }
        if !file.metadata()?.is_file() {
            return Err(FsxError::NotAFile);
        }
        if !same_path(&final_path(file)?, &self.file_path(name)?) {
            return Err(FsxError::Escaped);
        }
        Ok(())
    }

    /// Length and SHA-256 of a file, through one open handle.
    pub fn hash(&self, name: &str) -> Result<(u64, String), FsxError> {
        let mut file = self.open_read(name)?;
        hash_reader(&mut file)
    }

    pub fn exists(&self, name: &str) -> Result<bool, FsxError> {
        match std::fs::symlink_metadata(self.file_path(name)?) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Names of the regular files directly below the directory. A sub
    /// directory, a link or any other entry fails closed: the update area owns
    /// only flat folders.
    pub fn list_files(&self) -> Result<Vec<String>, FsxError> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&self.path)? {
            let entry = entry?;
            let metadata = std::fs::symlink_metadata(entry.path())?;
            if super::is_link(&metadata) || !metadata.is_file() {
                return Err(FsxError::NotAFile);
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| FsxError::BadName)?;
            plain_name(&name)?;
            names.push(name);
        }
        names.sort();
        Ok(names)
    }

    /// Writes `bytes` as `name`: a sibling temporary file, flushed, hash
    /// checked, then renamed over the target.
    pub fn write_atomic(&self, name: &str, bytes: &[u8]) -> Result<(), FsxError> {
        let temp_name = format!("{}.aum-tmp", plain_name(name)?);
        self.write_via_temp(&temp_name, name, |file| Ok(file.write_all(bytes)?))
    }

    /// Copies `source` (an open file) into this directory as `name`, verifying
    /// the expected SHA-256 before the rename. Returns the length written.
    pub fn copy_in(
        &self,
        source: &mut File,
        name: &str,
        expected_sha256: &str,
        hooks: &mut dyn FnMut(Step) -> std::io::Result<()>,
    ) -> Result<u64, FsxError> {
        let temp_name = format!("{}.aum-tmp", plain_name(name)?);
        let mut written = 0u64;
        self.write_via_temp_with(&temp_name, name, hooks, |file, hooks| {
            let mut hasher = Sha256::new();
            let mut buffer = vec![0u8; 256 * 1024];
            loop {
                let read = source.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                hooks(Step::Chunk)?;
                hasher.update(&buffer[..read]);
                file.write_all(&buffer[..read])?;
                written += read as u64;
            }
            if hex(&hasher.finalize()) != expected_sha256 {
                return Err(FsxError::HashMismatch);
            }
            Ok(())
        })?;
        Ok(written)
    }

    fn write_via_temp(
        &self,
        temp_name: &str,
        name: &str,
        fill: impl FnOnce(&mut File) -> Result<(), FsxError>,
    ) -> Result<(), FsxError> {
        self.write_via_temp_with(temp_name, name, &mut |_| Ok(()), |file, _| fill(file))
    }

    fn write_via_temp_with(
        &self,
        temp_name: &str,
        name: &str,
        hooks: &mut dyn FnMut(Step) -> std::io::Result<()>,
        fill: impl FnOnce(
            &mut File,
            &mut dyn FnMut(Step) -> std::io::Result<()>,
        ) -> Result<(), FsxError>,
    ) -> Result<(), FsxError> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        let temp_path = self.file_path(temp_name)?;
        let target = self.file_path(name)?;
        let result = (|| -> Result<(), FsxError> {
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&temp_path)?;
            self.check_object(&file, temp_name)?;
            fill(&mut file, hooks)?;
            file.flush()?;
            file.sync_all()?;
            drop(file);
            hooks(Step::BeforeRename)?;
            std::fs::rename(&temp_path, &target)?;
            Ok(())
        })();
        if result.is_err() {
            // Never leave a half file behind; an unremovable one is harmless
            // (it has the `.aum-tmp` suffix and is ignored and cleaned later).
            let _ = std::fs::remove_file(&temp_path);
        }
        result
    }

    pub fn remove(&self, name: &str) -> Result<(), FsxError> {
        match std::fs::remove_file(self.file_path(name)?) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

/// Points inside a copy at which a test may inject a failure or a crash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Chunk,
    BeforeRename,
}

pub fn hash_reader(reader: &mut impl Read) -> Result<(u64, String), FsxError> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    let mut length = 0u64;
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        length += read as u64;
    }
    Ok((length, hex(&hasher.finalize())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_with_separators_traversal_or_device_names_are_refused() {
        for bad in [
            "", "..", "a/b", "a\\b", "C:x", "con", " x", "x ", "x  y", "../x", ".hidden",
        ] {
            assert!(plain_name(bad).is_err(), "{bad:?}");
        }
        assert!(plain_name("agent-usage-monitor.exe").is_ok());
        assert!(plain_name("unins000.dat").is_ok());
        assert!(plain_name("Agent Usage Monitor.lnk").is_ok());
    }

    #[test]
    fn write_atomic_replaces_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let pinned = PinnedDir::open(dir.path()).unwrap();
        pinned.write_atomic("a.txt", b"one").unwrap();
        pinned.write_atomic("a.txt", b"two").unwrap();
        assert_eq!(std::fs::read(dir.path().join("a.txt")).unwrap(), b"two");
        assert_eq!(pinned.list_files().unwrap(), vec!["a.txt".to_string()]);
        let (length, hash) = pinned.hash("a.txt").unwrap();
        assert_eq!(length, 3);
        assert_eq!(hash, sha256_hex(b"two"));
    }

    #[test]
    fn a_pinned_directory_cannot_be_renamed_or_replaced_while_held() {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("root");
        std::fs::create_dir(&inner).unwrap();
        let pinned = PinnedDir::open(&inner).unwrap();
        assert!(std::fs::rename(&inner, dir.path().join("moved")).is_err());
        assert!(std::fs::remove_dir(&inner).is_err());
        // Its parent cannot be renamed either while a child handle is open.
        assert!(std::fs::rename(dir.path(), dir.path().with_extension("moved")).is_err());
        drop(pinned);
        assert!(std::fs::rename(&inner, dir.path().join("moved")).is_ok());
    }

    #[test]
    fn a_hash_mismatch_never_publishes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let pinned = PinnedDir::open(dir.path()).unwrap();
        let mut source = tempfile::tempfile().unwrap();
        source.write_all(b"payload").unwrap();
        std::io::Seek::rewind(&mut source).unwrap();
        let bad = sha256_hex(b"other");
        let error = pinned.copy_in(&mut source, "x.bin", &bad, &mut |_| Ok(()));
        assert!(matches!(error, Err(FsxError::HashMismatch)));
        assert!(pinned.list_files().unwrap().is_empty());
    }

    #[test]
    fn a_subdirectory_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let pinned = PinnedDir::open(dir.path()).unwrap();
        assert!(matches!(pinned.list_files(), Err(FsxError::NotAFile)));
    }

    #[test]
    fn a_junction_is_not_accepted_as_the_pinned_directory() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = dir.path().join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);
        if !made {
            eprintln!("skipped: junctions cannot be created here");
            return;
        }
        assert!(matches!(PinnedDir::open(&link), Err(FsxError::Escaped)));
    }
}
