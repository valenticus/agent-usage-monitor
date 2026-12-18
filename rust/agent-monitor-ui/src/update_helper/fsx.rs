//! Handle-relative, no-follow file operations below a **pinned directory**.
//!
//! The contract of the F9.4 adapters (architecture 17.3 and 25): no operation
//! may trust a path that was checked earlier, and no operation resolves a path
//! string below the pinned directory at all. The mechanism:
//!
//! * [`PinnedDir::open`] walks the path **one component at a time** from the
//!   volume root: every component is opened *relative to the handle of its
//!   parent* (`NtCreateFile` with `RootDirectory`), with `FILE_OPEN_REPARSE_POINT`
//!   (a link is opened as the link, never followed) and **without delete
//!   sharing**; a component that is a reparse point is refused (`Escaped`).
//!   All handles of the chain are kept, so while the directory is pinned
//!   Windows refuses to rename, delete or replace it **or any ancestor**.
//! * Every operation below the directory (read, create, copy, rename, delete,
//!   list, sub-directory) is performed **relative to the pinned handle**, with a
//!   single validated name component. Rename and delete act on the *open
//!   handle* of the file (`NtSetInformationFile`), not on a path, so there is
//!   no window between "check" and "use" in which a name can be re-pointed.
//! * Content is written to a sibling temporary file and renamed over the target
//!   only after its SHA-256 matched; replacing a file never leaves a half file.
//!
//! The weakness that remains is the documented one: a process of the **same
//! user** with full write access to the folder may still delete or edit the
//! files that are not held open (the same limit as the store, architecture 26).

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::Duration;

use agent_usage_monitor_core::update::TxName;
use sha2::{Digest, Sha256};

#[derive(Debug)]
pub enum FsxError {
    Io(std::io::Error),
    /// The name is not a single plain component.
    BadName,
    /// A link or reparse point, or a path that is not absolute and plain.
    Escaped,
    /// A directory or other non-file where a regular file is required.
    NotAFile,
    /// The content does not match the expected hash or length.
    HashMismatch,
}

/// Stable Windows identity of a file or directory on a volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileIdentity {
    pub volume_serial: u32,
    pub file_index: u64,
}

fn file_identity(file: &File) -> Result<FileIdentity, FsxError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `file` owns a live Windows handle, and `info` points to writable storage of the
    // exact structure required by GetFileInformationByHandle.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } == 0 {
        return Err(FsxError::Io(std::io::Error::last_os_error()));
    }
    Ok(FileIdentity {
        volume_serial: info.dwVolumeSerialNumber,
        file_index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    })
}

impl From<std::io::Error> for FsxError {
    fn from(error: std::io::Error) -> Self {
        FsxError::Io(error)
    }
}

impl FsxError {
    pub fn is_not_found(&self) -> bool {
        matches!(self, FsxError::Io(error) if error.kind() == std::io::ErrorKind::NotFound)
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

/// The native calls. Everything is relative to an open directory handle.
mod nt {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};

    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::{
        FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT,
        FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile, NtQueryDirectoryFile, NtSetInformationFile,
    };
    use windows_sys::Win32::Foundation::UNICODE_STRING;
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    pub const FILE_OPEN: u32 = 1;
    pub const FILE_CREATE: u32 = 2;
    pub const FILE_OPEN_IF: u32 = 3;

    pub const ACCESS_READ_DATA: u32 = 0x0012_0089; // FILE_GENERIC_READ
    pub const ACCESS_WRITE_DATA: u32 = 0x0012_0116; // FILE_GENERIC_WRITE
    pub const ACCESS_DELETE: u32 = 0x0001_0000;
    pub const ACCESS_ATTRIBUTES: u32 = 0x0010_0080; // SYNCHRONIZE | FILE_READ_ATTRIBUTES
    pub const ACCESS_LIST_DIR: u32 = 0x0010_00A1; // SYNCHRONIZE | READ_ATTR | TRAVERSE | LIST

    pub const SHARE_READ: u32 = 1;
    pub const SHARE_WRITE: u32 = 2;
    pub const SHARE_DELETE: u32 = 4;

    pub const AS_FILE: u32 =
        FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    pub const AS_ANY: u32 = FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    pub const AS_DIR: u32 =
        FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;

    const OBJ_CASE_INSENSITIVE: u32 = 0x40;
    const STATUS_NO_MORE_FILES: i32 = 0x8000_0006u32 as i32;

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlNtStatusToDosError(status: i32) -> u32;
    }

    pub fn status_error(status: i32) -> std::io::Error {
        let code = unsafe { RtlNtStatusToDosError(status) };
        std::io::Error::from_raw_os_error(code as i32)
    }

    /// Opens (or creates) `name` relative to the directory handle `root`.
    /// `name` is a single component; it is never interpreted as a path.
    pub fn open_relative(
        root: &std::fs::File,
        name: &str,
        access: u32,
        share: u32,
        disposition: u32,
        options: u32,
    ) -> std::io::Result<std::fs::File> {
        open_relative_attr(root, name, access, share, disposition, options, 0)
    }

    /// As [`open_relative`], giving the attributes of a file or folder that is created.
    pub fn open_relative_attr(
        root: &std::fs::File,
        name: &str,
        access: u32,
        share: u32,
        disposition: u32,
        options: u32,
        attributes_on_create: u32,
    ) -> std::io::Result<std::fs::File> {
        let wide: Vec<u16> = name.encode_utf16().collect();
        let bytes = (wide.len() * 2) as u16;
        let mut unicode = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: wide.as_ptr() as *mut u16,
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: root.as_raw_handle() as _,
            ObjectName: &mut unicode,
            Attributes: OBJ_CASE_INSENSITIVE,
            SecurityDescriptor: std::ptr::null(),
            SecurityQualityOfService: std::ptr::null(),
        };
        let mut handle = std::ptr::null_mut();
        let mut status_block: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        let status = unsafe {
            NtCreateFile(
                &mut handle,
                access,
                &attributes,
                &mut status_block,
                std::ptr::null(),
                attributes_on_create,
                share,
                disposition,
                options,
                std::ptr::null(),
                0,
            )
        };
        if status < 0 {
            return Err(status_error(status));
        }
        Ok(unsafe { std::fs::File::from_raw_handle(handle as _) })
    }

    /// Renames the open `file` to `new_name` inside `dir`, replacing a target
    /// (the handle needs DELETE access). Handle-relative: no path is resolved.
    pub fn rename_into(
        file: &std::fs::File,
        dir: &std::fs::File,
        new_name: &str,
    ) -> std::io::Result<()> {
        rename_into_flags(file, dir, new_name, true)
    }

    /// As [`rename_into`]; with `replace == false` an existing target is an error
    /// (nothing is ever overwritten).
    pub fn rename_into_flags(
        file: &std::fs::File,
        dir: &std::fs::File,
        new_name: &str,
        replace: bool,
    ) -> std::io::Result<()> {
        let wide: Vec<u16> = new_name.encode_utf16().collect();
        // FILE_RENAME_INFORMATION: Flags (4, padded to 8), RootDirectory (8),
        // FileNameLength (4), FileName.
        let mut buffer = vec![0u8; 20 + wide.len() * 2 + 2];
        buffer[0] = u8::from(replace); // ReplaceIfExists
        buffer[8..16].copy_from_slice(&(dir.as_raw_handle() as usize as u64).to_le_bytes());
        buffer[16..20].copy_from_slice(&((wide.len() * 2) as u32).to_le_bytes());
        for (index, unit) in wide.iter().enumerate() {
            buffer[20 + index * 2..22 + index * 2].copy_from_slice(&unit.to_le_bytes());
        }
        let mut status_block: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        let status = unsafe {
            NtSetInformationFile(
                file.as_raw_handle() as _,
                &mut status_block,
                buffer.as_ptr().cast(),
                buffer.len() as u32,
                windows_sys::Wdk::Storage::FileSystem::FileRenameInformation,
            )
        };
        if status < 0 {
            return Err(status_error(status));
        }
        Ok(())
    }

    /// Marks the open `file` (opened with DELETE access) for deletion.
    pub fn mark_delete(file: &std::fs::File) -> std::io::Result<()> {
        let flag: u32 = 1; // FILE_DISPOSITION_INFORMATION { DeleteFile }
        let mut status_block: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
        let status = unsafe {
            NtSetInformationFile(
                file.as_raw_handle() as _,
                &mut status_block,
                (&flag as *const u32).cast(),
                1,
                windows_sys::Wdk::Storage::FileSystem::FileDispositionInformation,
            )
        };
        if status < 0 {
            return Err(status_error(status));
        }
        Ok(())
    }

    /// The names of the entries of an open directory (without `.` and `..`).
    pub fn list_names(dir: &std::fs::File) -> std::io::Result<Vec<String>> {
        let mut names = Vec::new();
        let mut buffer = vec![0u8; 64 * 1024];
        let mut restart = true;
        loop {
            let mut status_block: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
            let status = unsafe {
                NtQueryDirectoryFile(
                    dir.as_raw_handle() as _,
                    std::ptr::null_mut(),
                    None,
                    std::ptr::null(),
                    &mut status_block,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    windows_sys::Wdk::Storage::FileSystem::FileNamesInformation,
                    false,
                    std::ptr::null(),
                    restart,
                )
            };
            restart = false;
            if status == STATUS_NO_MORE_FILES {
                break;
            }
            if status < 0 {
                return Err(status_error(status));
            }
            let mut offset = 0usize;
            loop {
                let next = u32::from_le_bytes(buffer[offset..offset + 4].try_into().unwrap());
                let length = u32::from_le_bytes(buffer[offset + 8..offset + 12].try_into().unwrap())
                    as usize;
                let units: Vec<u16> = buffer[offset + 12..offset + 12 + length]
                    .chunks_exact(2)
                    .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                    .collect();
                let name = String::from_utf16_lossy(&units);
                if name != "." && name != ".." {
                    names.push(name);
                }
                if next == 0 {
                    break;
                }
                offset += next as usize;
            }
        }
        Ok(names)
    }
}

fn is_reparse(file: &File) -> std::io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    Ok(file.metadata()?.file_attributes() & 0x400 != 0)
}

/// A stream callback: writes the whole content, calling the hook between steps.
pub type StreamFill<'a> = dyn FnMut(&mut dyn Write, &mut dyn FnMut(Step) -> std::io::Result<()>) -> Result<(), FsxError>
    + 'a;

/// A directory held open so that it (and its ancestors) cannot be replaced.
/// Every operation is relative to its handle.
#[derive(Debug)]
pub struct PinnedDir {
    /// Handles from the volume root down to this directory (the last one).
    chain: Vec<File>,
    /// For messages only; never used to open anything.
    display: PathBuf,
}

impl PinnedDir {
    /// Opens `path` (absolute, drive-letter) component by component, refusing
    /// any reparse point on the way, and pins every component.
    pub fn open(path: &Path) -> Result<PinnedDir, FsxError> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        let mut letter = None;
        let mut has_root = false;
        let mut names: Vec<String> = Vec::new();
        for component in path.components() {
            match component {
                Component::Prefix(prefix) => match prefix.kind() {
                    Prefix::Disk(letter_byte) | Prefix::VerbatimDisk(letter_byte) => {
                        letter = Some(letter_byte as char);
                    }
                    _ => return Err(FsxError::Escaped),
                },
                Component::RootDir => has_root = true,
                Component::CurDir => {}
                Component::ParentDir => return Err(FsxError::Escaped),
                Component::Normal(name) => {
                    let name = name.to_str().ok_or(FsxError::BadName)?;
                    if name.is_empty() || name.contains(':') {
                        return Err(FsxError::BadName);
                    }
                    names.push(name.to_string());
                }
            }
        }
        let (Some(letter), true) = (letter, has_root) else {
            return Err(FsxError::Escaped);
        };
        let root = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(format!(r"\\?\{letter}:\"))?;
        let mut chain = vec![root];
        for name in &names {
            let parent = chain.last().expect("the chain starts with the volume root");
            let next = nt::open_relative(
                parent,
                name,
                nt::ACCESS_LIST_DIR,
                nt::SHARE_READ | nt::SHARE_WRITE,
                nt::FILE_OPEN,
                nt::AS_DIR,
            )?;
            if is_reparse(&next)? || !next.metadata()?.is_dir() {
                return Err(FsxError::Escaped);
            }
            chain.push(next);
        }
        Ok(PinnedDir {
            chain,
            display: path.to_path_buf(),
        })
    }

    fn dir(&self) -> &File {
        self.chain.last().expect("the chain is never empty")
    }

    /// A second pin of the same directory (all handles duplicated).
    pub fn try_clone(&self) -> Result<PinnedDir, FsxError> {
        let mut chain = Vec::with_capacity(self.chain.len());
        for handle in &self.chain {
            chain.push(handle.try_clone()?);
        }
        Ok(PinnedDir {
            chain,
            display: self.display.clone(),
        })
    }

    /// The path this directory was opened as (for messages only).
    pub fn path(&self) -> &Path {
        &self.display
    }

    /// Stable identity of this held directory handle.
    pub fn identity(&self) -> Result<FileIdentity, FsxError> {
        file_identity(self.dir())
    }

    /// Stable identity of a regular file opened relative to this directory.
    pub fn file_identity(&self, name: &str) -> Result<FileIdentity, FsxError> {
        file_identity(&self.open_read(name)?)
    }

    fn open_file_with(
        &self,
        name: &str,
        access: u32,
        share: u32,
        disposition: u32,
    ) -> Result<File, FsxError> {
        plain_name(name)?;
        let file = nt::open_relative(self.dir(), name, access, share, disposition, nt::AS_FILE)?;
        self.check_regular(&file)?;
        Ok(file)
    }

    fn check_regular(&self, file: &File) -> Result<(), FsxError> {
        if is_reparse(file)? {
            return Err(FsxError::Escaped);
        }
        if !file.metadata()?.is_file() {
            return Err(FsxError::NotAFile);
        }
        Ok(())
    }

    /// Opens an existing regular file below the directory for reading.
    pub fn open_read(&self, name: &str) -> Result<File, FsxError> {
        self.open_file_with(name, nt::ACCESS_READ_DATA, nt::SHARE_READ, nt::FILE_OPEN)
    }

    /// Opens (creating it empty if needed) a permanent file for locking.
    pub fn open_lock_file(&self, name: &str) -> Result<File, FsxError> {
        self.open_file_with(
            name,
            nt::ACCESS_READ_DATA | nt::ACCESS_WRITE_DATA,
            nt::SHARE_READ | nt::SHARE_WRITE,
            nt::FILE_OPEN_IF,
        )
    }

    /// Length and SHA-256 of a file, through one open handle.
    pub fn hash(&self, name: &str) -> Result<(u64, String), FsxError> {
        let mut file = self.open_read(name)?;
        hash_reader(&mut file)
    }

    /// Hashes a child on a worker and stops waiting at the deadline. On timeout the
    /// read-only worker may finish in the background, but its result is discarded and
    /// callers must abort before any following rename or replacement.
    pub fn hash_bounded(&self, name: &str, budget: Duration) -> Result<(u64, String), FsxError> {
        if budget.is_zero() {
            return Err(FsxError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "hash budget expired",
            )));
        }
        let worker_dir = self.try_clone()?;
        let name = name.to_owned();
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("aum-bounded-hash".to_string())
            .spawn(move || {
                let _ = sender.send(worker_dir.hash(&name));
            })?;
        match receiver.recv_timeout(budget) {
            Ok(result) => result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(FsxError::Io(
                std::io::Error::new(std::io::ErrorKind::TimedOut, "hash budget expired"),
            )),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Err(FsxError::Io(std::io::Error::other("hash worker stopped")))
            }
        }
    }

    /// Reads a small child on a worker and stops waiting at the deadline.
    pub fn read_bounded(
        &self,
        name: &str,
        max_bytes: usize,
        budget: Duration,
    ) -> Result<Vec<u8>, FsxError> {
        if budget.is_zero() {
            return Err(FsxError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "read budget expired",
            )));
        }
        let worker_dir = self.try_clone()?;
        let name = name.to_owned();
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("aum-bounded-read".to_string())
            .spawn(move || {
                let result = (|| {
                    let mut file = worker_dir.open_read(&name)?;
                    let mut bytes = Vec::new();
                    Read::by_ref(&mut file)
                        .take(max_bytes as u64 + 1)
                        .read_to_end(&mut bytes)?;
                    if bytes.len() > max_bytes {
                        return Err(FsxError::Io(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "file exceeds bounded read size",
                        )));
                    }
                    Ok(bytes)
                })();
                let _ = sender.send(result);
            })?;
        match receiver.recv_timeout(budget) {
            Ok(result) => result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(FsxError::Io(
                std::io::Error::new(std::io::ErrorKind::TimedOut, "read budget expired"),
            )),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                Err(FsxError::Io(std::io::Error::other("read worker stopped")))
            }
        }
    }

    pub fn exists(&self, name: &str) -> Result<bool, FsxError> {
        plain_name(name)?;
        match nt::open_relative(
            self.dir(),
            name,
            nt::ACCESS_ATTRIBUTES,
            nt::SHARE_READ | nt::SHARE_WRITE | nt::SHARE_DELETE,
            nt::FILE_OPEN,
            nt::AS_ANY,
        ) {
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
        for name in nt::list_names(self.dir())? {
            plain_name(&name)?;
            let entry = nt::open_relative(
                self.dir(),
                &name,
                nt::ACCESS_ATTRIBUTES,
                nt::SHARE_READ | nt::SHARE_WRITE | nt::SHARE_DELETE,
                nt::FILE_OPEN,
                nt::AS_ANY,
            )?;
            if is_reparse(&entry)? || !entry.metadata()?.is_file() {
                return Err(FsxError::NotAFile);
            }
            names.push(name);
        }
        names.sort();
        Ok(names)
    }

    /// Opens a sub-directory (never through a link) and pins it as well.
    pub fn open_subdir(&self, name: &str) -> Result<PinnedDir, FsxError> {
        plain_name(name)?;
        let child = nt::open_relative(
            self.dir(),
            name,
            nt::ACCESS_LIST_DIR,
            nt::SHARE_READ | nt::SHARE_WRITE,
            nt::FILE_OPEN,
            nt::AS_DIR,
        )?;
        self.adopt(child, name)
    }

    /// Creates a new **hidden** sub-directory (the portable update folder,
    /// DP-7); fails with `AlreadyExists` when the name is taken.
    pub fn create_hidden_subdir(&self, name: &str) -> Result<PinnedDir, FsxError> {
        plain_name(name)?;
        let child = nt::open_relative_attr(
            self.dir(),
            name,
            nt::ACCESS_LIST_DIR,
            nt::SHARE_READ | nt::SHARE_WRITE,
            nt::FILE_CREATE,
            nt::AS_DIR,
            0x2, // FILE_ATTRIBUTE_HIDDEN
        )?;
        self.adopt(child, name)
    }

    /// Creates a new sub-directory; fails with `AlreadyExists` when the name is taken.
    pub fn create_subdir(&self, name: &str) -> Result<PinnedDir, FsxError> {
        plain_name(name)?;
        let child = nt::open_relative(
            self.dir(),
            name,
            nt::ACCESS_LIST_DIR,
            nt::SHARE_READ | nt::SHARE_WRITE,
            nt::FILE_CREATE,
            nt::AS_DIR,
        )?;
        self.adopt(child, name)
    }

    fn adopt(&self, child: File, name: &str) -> Result<PinnedDir, FsxError> {
        if is_reparse(&child)? || !child.metadata()?.is_dir() {
            return Err(FsxError::Escaped);
        }
        let mut chain = Vec::with_capacity(self.chain.len() + 1);
        for handle in &self.chain {
            chain.push(handle.try_clone()?);
        }
        chain.push(child);
        Ok(PinnedDir {
            chain,
            display: self.display.join(name),
        })
    }

    /// Removes a flat sub-directory with its files. Never follows a link: a
    /// link in its place is removed as a link and its target is not touched.
    pub fn remove_subdir(&self, name: &str) -> Result<(), FsxError> {
        plain_name(name)?;
        match self.open_subdir(name) {
            Ok(child) => {
                for file in child.list_files()? {
                    child.remove(&file)?;
                }
            }
            Err(error) if error.is_not_found() => return Ok(()),
            // A link or file in place of the folder: only that entry is removed below.
            Err(_) => {}
        }
        match nt::open_relative(
            self.dir(),
            name,
            nt::ACCESS_DELETE | nt::ACCESS_ATTRIBUTES,
            nt::SHARE_READ | nt::SHARE_WRITE | nt::SHARE_DELETE,
            nt::FILE_OPEN,
            nt::AS_ANY,
        ) {
            Ok(entry) => nt::mark_delete(&entry)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    /// Renames the regular file `from` of this directory to `to` inside `to_dir`
    /// (same volume), **never replacing** an existing target. Handle-relative on
    /// both sides; a link or folder in place of `from` is refused. A running
    /// image may be renamed this way (it cannot be deleted or overwritten).
    pub fn rename_file_to(&self, from: &str, to_dir: &PinnedDir, to: &str) -> Result<(), FsxError> {
        plain_name(from)?;
        plain_name(to)?;
        let file = self.open_file_with(
            from,
            nt::ACCESS_DELETE | nt::ACCESS_ATTRIBUTES,
            nt::SHARE_READ | nt::SHARE_WRITE | nt::SHARE_DELETE,
            nt::FILE_OPEN,
        )?;
        nt::rename_into_flags(&file, to_dir.dir(), to, false)?;
        Ok(())
    }

    /// What `name` is, without following a link.
    fn entry_kind(&self, name: &str) -> Result<EntryKind, FsxError> {
        plain_name(name)?;
        let entry = nt::open_relative(
            self.dir(),
            name,
            nt::ACCESS_ATTRIBUTES,
            nt::SHARE_READ | nt::SHARE_WRITE | nt::SHARE_DELETE,
            nt::FILE_OPEN,
            nt::AS_ANY,
        )?;
        if is_reparse(&entry)? {
            return Ok(EntryKind::Link);
        }
        Ok(if entry.metadata()?.is_dir() {
            EntryKind::Dir
        } else {
            EntryKind::File
        })
    }

    /// Names of every entry (files, folders, links) directly below the directory.
    pub fn list_entries(&self) -> Result<Vec<String>, FsxError> {
        let mut names = nt::list_names(self.dir())?;
        names.sort();
        Ok(names)
    }

    /// Removes `name` and everything below it, at most `max_depth` folder levels
    /// deep. A link is removed as a link and never followed; a folder deeper than
    /// the bound is an error (nothing below it is touched).
    pub fn remove_tree(&self, name: &str, max_depth: u32) -> Result<(), FsxError> {
        plain_name(name)?;
        match self.entry_kind(name) {
            Err(error) if error.is_not_found() => return Ok(()),
            Err(error) => return Err(error),
            Ok(EntryKind::File | EntryKind::Link) => return self.remove(name),
            Ok(EntryKind::Dir) => {}
        }
        if max_depth == 0 {
            return Err(FsxError::Escaped);
        }
        let child = self.open_subdir(name)?;
        for entry in child.list_entries()? {
            child.remove_tree(&entry, max_depth - 1)?;
        }
        drop(child);
        match nt::open_relative(
            self.dir(),
            name,
            nt::ACCESS_DELETE | nt::ACCESS_ATTRIBUTES,
            nt::SHARE_READ | nt::SHARE_WRITE | nt::SHARE_DELETE,
            nt::FILE_OPEN,
            nt::AS_ANY,
        ) {
            Ok(entry) => nt::mark_delete(&entry)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    /// Writes a new file `name` from a stream callback: a sibling temporary file,
    /// flushed, then renamed to the (not yet existing or replaced) target. The
    /// callback must write everything or fail; nothing partial ever carries `name`.
    pub fn write_stream(
        &self,
        name: &str,
        hooks: &mut dyn FnMut(Step) -> std::io::Result<()>,
        fill: &mut StreamFill<'_>,
    ) -> Result<(), FsxError> {
        let temp_name = format!("{}.aum-tmp", plain_name(name)?);
        self.write_via_temp(&temp_name, name, hooks, |file, hooks| fill(file, hooks))
    }

    /// Writes `bytes` as `name`: a sibling temporary file, flushed, then renamed over the target.
    pub fn write_atomic(&self, name: &str, bytes: &[u8]) -> Result<(), FsxError> {
        let temp_name = format!("{}.aum-tmp", plain_name(name)?);
        self.write_via_temp(&temp_name, name, &mut |_| Ok(()), |file, _| {
            Ok(file.write_all(bytes)?)
        })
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
        self.write_via_temp(&temp_name, name, hooks, |file, hooks| {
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
        hooks: &mut dyn FnMut(Step) -> std::io::Result<()>,
        fill: impl FnOnce(
            &mut File,
            &mut dyn FnMut(Step) -> std::io::Result<()>,
        ) -> Result<(), FsxError>,
    ) -> Result<(), FsxError> {
        plain_name(name)?;
        plain_name(temp_name)?;
        let create = |this: &Self| {
            this.open_file_with(
                temp_name,
                nt::ACCESS_WRITE_DATA | nt::ACCESS_DELETE | nt::ACCESS_ATTRIBUTES,
                nt::SHARE_READ,
                nt::FILE_CREATE,
            )
        };
        let mut file = match create(self) {
            Ok(file) => file,
            Err(FsxError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                // A leftover of an interrupted run (power loss): replace it.
                self.remove(temp_name)?;
                create(self)?
            }
            Err(error) => return Err(error),
        };
        let result = (|| -> Result<(), FsxError> {
            fill(&mut file, hooks)?;
            file.flush()?;
            file.sync_all()?;
            hooks(Step::BeforeRename)?;
            nt::rename_into(&file, self.dir(), name)?;
            Ok(())
        })();
        if result.is_err() {
            // Never leave a half file behind; an unremovable one is harmless
            // (it has the `.aum-tmp` suffix and is ignored and cleaned later).
            let _ = nt::mark_delete(&file);
        }
        drop(file);
        result
    }

    /// Deletes the file `name` (a missing file is fine). A link is deleted as
    /// a link; its target is never touched.
    pub fn remove(&self, name: &str) -> Result<(), FsxError> {
        plain_name(name)?;
        match nt::open_relative(
            self.dir(),
            name,
            nt::ACCESS_DELETE | nt::ACCESS_ATTRIBUTES,
            nt::SHARE_READ | nt::SHARE_WRITE | nt::SHARE_DELETE,
            nt::FILE_OPEN,
            nt::AS_ANY,
        ) {
            Ok(entry) => Ok(nt::mark_delete(&entry)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    File,
    Dir,
    Link,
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
pub(crate) fn make_junction(link: &Path, target: &Path) -> bool {
    std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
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
    fn a_zero_hash_budget_fails_closed_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let pinned = PinnedDir::open(dir.path()).unwrap();
        pinned.write_atomic("a.txt", b"data").unwrap();
        let error = pinned.hash_bounded("a.txt", Duration::ZERO).unwrap_err();
        assert!(matches!(
            error,
            FsxError::Io(ref error) if error.kind() == std::io::ErrorKind::TimedOut
        ));
        assert_eq!(std::fs::read(dir.path().join("a.txt")).unwrap(), b"data");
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
        if !make_junction(&link, &target) {
            eprintln!("skipped: junctions cannot be created here");
            return;
        }
        assert!(matches!(PinnedDir::open(&link), Err(FsxError::Escaped)));
    }

    #[test]
    fn a_junction_in_an_ancestor_component_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(real.join("inner")).unwrap();
        std::fs::write(real.join("inner").join("secret.txt"), "x").unwrap();
        let link = dir.path().join("link");
        if !make_junction(&link, &real) {
            eprintln!("skipped: junctions cannot be created here");
            return;
        }
        // `link` is in the MIDDLE of the path: the old code followed it.
        assert!(matches!(
            PinnedDir::open(&link.join("inner")),
            Err(FsxError::Escaped)
        ));
        assert!(matches!(PinnedDir::open(&link), Err(FsxError::Escaped)));
    }

    #[test]
    fn relative_paths_dot_dot_and_stream_names_are_refused() {
        assert!(PinnedDir::open(Path::new("relative\\dir")).is_err());
        let dir = tempfile::tempdir().unwrap();
        assert!(PinnedDir::open(&dir.path().join("..")).is_err());
        assert!(PinnedDir::open(&dir.path().join("a:stream")).is_err());
    }

    #[test]
    fn a_link_in_place_of_a_file_is_never_followed_or_deleted_through() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("victim.txt"), "keep").unwrap();
        let link = dir.path().join("a.txt");
        if !make_junction(&link, outside.path()) {
            eprintln!("skipped: junctions cannot be created here");
            return;
        }
        let pinned = PinnedDir::open(dir.path()).unwrap();
        // The junction stands where a file is expected.
        assert!(pinned.open_read("a.txt").is_err());
        assert!(matches!(pinned.list_files(), Err(FsxError::NotAFile)));
        // Removing it removes the link only.
        pinned.remove("a.txt").unwrap();
        assert!(!link.exists());
        assert_eq!(
            std::fs::read(outside.path().join("victim.txt")).unwrap(),
            b"keep"
        );
    }

    #[test]
    fn sub_directories_are_created_listed_and_removed_through_the_handle() {
        let dir = tempfile::tempdir().unwrap();
        let pinned = PinnedDir::open(dir.path()).unwrap();
        let child = pinned.create_subdir("backup-1").unwrap();
        child.write_atomic("f.txt", b"data").unwrap();
        assert!(matches!(
            pinned.create_subdir("backup-1"),
            Err(FsxError::Io(error)) if error.kind() == std::io::ErrorKind::AlreadyExists
        ));
        assert_eq!(
            pinned
                .open_subdir("backup-1")
                .unwrap()
                .list_files()
                .unwrap(),
            vec!["f.txt".to_string()]
        );
        drop(child);
        pinned.remove_subdir("backup-1").unwrap();
        assert!(!dir.path().join("backup-1").exists());
        // Removing it again is fine.
        pinned.remove_subdir("backup-1").unwrap();
    }

    #[test]
    fn a_subdir_junction_is_removed_as_a_link_and_its_target_is_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("victim.txt"), "keep").unwrap();
        if !make_junction(&dir.path().join("sub"), outside.path()) {
            eprintln!("skipped: junctions cannot be created here");
            return;
        }
        let pinned = PinnedDir::open(dir.path()).unwrap();
        assert!(matches!(pinned.open_subdir("sub"), Err(FsxError::Escaped)));
        pinned.remove_subdir("sub").unwrap();
        assert!(!dir.path().join("sub").exists());
        assert!(outside.path().join("victim.txt").exists());
    }

    #[test]
    fn a_stale_temporary_file_does_not_block_a_write() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt.aum-tmp"), "stale").unwrap();
        let pinned = PinnedDir::open(dir.path()).unwrap();
        pinned.write_atomic("a.txt", b"fresh").unwrap();
        assert_eq!(std::fs::read(dir.path().join("a.txt")).unwrap(), b"fresh");
        assert!(!dir.path().join("a.txt.aum-tmp").exists());
    }
}
