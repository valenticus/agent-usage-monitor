//! Race-free staging of a downloaded package.
//!
//! `TransactionRoot::resolve_checked` is a point-in-time check on a path. The
//! downloader needs more: the object that is written, hashed and published must
//! be **one and the same file object**, in a folder that cannot be swapped
//! underneath it. This module provides exactly that and nothing else.
//!
//! * [`StagingDir`] is an open, verified **directory handle** (never a path):
//!   no link, junction or mount point on the way to it. Windows: the handle is
//!   opened with `OPEN_REPARSE_POINT` without delete sharing and its final path
//!   must equal the lexical root, so any reparse point on any ancestor is seen
//!   and the folder (and so its ancestors) cannot be renamed or replaced while
//!   it is held. macOS: every component is opened with
//!   `openat(O_NOFOLLOW | O_DIRECTORY)` starting from `/`.
//! * [`PartFile`] is created **exclusively** (`CREATE_NEW` / `O_EXCL |
//!   O_NOFOLLOW`) under a unique name and is held open for read and write for
//!   its whole life. On Windows other processes may only read it
//!   (`FILE_SHARE_READ`), so it cannot be written, renamed or deleted from
//!   outside; its final path is verified after creation.
//! * [`PartFile::publish`] never replaces anything: Windows renames **by
//!   handle** (`FILE_RENAME_INFO` with `ReplaceIfExists = FALSE`, relative to
//!   the directory handle); macOS links the verified name with `linkat` (which
//!   fails if the target exists) and removes the part name only if it is still
//!   the same inode.
//! * Cleanup only ever removes **our own object**: Windows deletes through the
//!   handle (`FILE_DISPOSITION_INFO`), macOS unlinks the part name only if its
//!   `(dev, ino)` is the one of our descriptor. A foreign file under any name is
//!   never deleted.
//!
//! What this does not do: it does not defend against another process of the
//! same user that is allowed to write into the staging folder on macOS (it can
//! modify a file it can open by path). The consumers (F9.4-F9.6) must hash the
//! file again through their own handle before using it, and the folder should
//! be private to the user. The package is never executed here.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use super::paths::{PathError, TransactionRoot, TxName};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FsError {
    /// A link, junction, mount point or non-directory was found on the way.
    LinkOrReparse,
    /// The target name already exists; nothing was replaced.
    AlreadyExists,
    /// The part file is no longer the object that was created.
    Replaced,
    Io(io::ErrorKind),
    Path(PathError),
}

impl std::fmt::Display for FsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "staging file operation failed: {self:?}")
    }
}

impl std::error::Error for FsError {}

impl From<io::Error> for FsError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::AlreadyExists => FsError::AlreadyExists,
            kind => FsError::Io(kind),
        }
    }
}

impl From<PathError> for FsError {
    fn from(error: PathError) -> Self {
        FsError::Path(error)
    }
}

/// An open, verified staging folder.
pub struct StagingDir {
    handle: File,
    root: PathBuf,
}

impl StagingDir {
    pub fn open(root: &TransactionRoot) -> Result<Self, FsError> {
        let handle = imp::open_dir(root.path())?;
        Ok(StagingDir {
            handle,
            root: root.path().to_path_buf(),
        })
    }

    /// True if anything (file, folder, link) exists under `name`.
    pub fn exists(&self, name: &TxName) -> Result<bool, FsError> {
        imp::exists(&self.handle, &self.root, name.as_str())
    }

    /// Creates a new, empty file under `name`; fails if the name exists.
    pub fn create_part(&self, name: &TxName) -> Result<PartFile, FsError> {
        let file = imp::create(&self.handle, &self.root, name.as_str())?;
        Ok(PartFile {
            file,
            dir: self.handle.try_clone()?,
            root: self.root.clone(),
            name: name.as_str().to_string(),
            finished: false,
        })
    }
}

/// A file we created and still hold open. Dropping it without a successful
/// [`PartFile::publish`] removes our own object (and nothing else).
pub struct PartFile {
    file: File,
    dir: File,
    root: PathBuf,
    name: String,
    finished: bool,
}

impl PartFile {
    /// The one handle everything is written to and read back from.
    pub fn file_mut(&mut self) -> &mut File {
        &mut self.file
    }

    /// Moves the object to `final_name` without ever replacing anything.
    pub fn publish(mut self, final_name: &TxName) -> Result<(), FsError> {
        imp::publish(
            &self.file,
            &self.dir,
            &self.root,
            &self.name,
            final_name.as_str(),
        )?;
        self.finished = true;
        Ok(())
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        if !self.finished {
            imp::discard(&self.file, &self.dir, &self.root, &self.name);
        }
    }
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------
#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_ADD_FILE, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_LIST_DIRECTORY,
        FILE_NAME_NORMALIZED, FILE_RENAME_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileDispositionInfo, FileRenameInfo, GetFinalPathNameByHandleW, SYNCHRONIZE,
        SetFileInformationByHandle,
    };

    const REPARSE_POINT: u32 = 0x400;

    fn final_path(file: &File) -> io::Result<PathBuf> {
        let handle = file.as_raw_handle();
        let mut buffer = vec![0u16; 1024];
        loop {
            let length = unsafe {
                GetFinalPathNameByHandleW(
                    handle,
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    FILE_NAME_NORMALIZED,
                )
            } as usize;
            if length == 0 {
                return Err(io::Error::last_os_error());
            }
            if length > buffer.len() {
                buffer.resize(length + 1, 0);
                continue;
            }
            let text = OsString::from_wide(&buffer[..length]);
            let text = text.to_string_lossy().into_owned();
            // `\\?\C:\x` only; UNC and device forms are refused.
            return match text.strip_prefix(r"\\?\") {
                Some(rest) if !rest.starts_with("UNC\\") => Ok(PathBuf::from(rest)),
                _ => Err(io::Error::from(io::ErrorKind::InvalidInput)),
            };
        }
    }

    fn same_path(a: &Path, b: &Path) -> bool {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }

    pub fn open_dir(root: &Path) -> Result<File, FsError> {
        let handle = std::fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY | FILE_ADD_FILE | SYNCHRONIZE)
            // Others may use the folder but not rename or delete it while held.
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(root)?;
        let metadata = handle.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & REPARSE_POINT != 0 {
            return Err(FsError::LinkOrReparse);
        }
        // Any reparse point on an ancestor makes the real path differ.
        let actual = final_path(&handle)?;
        if !same_path(&actual, root) {
            return Err(FsError::LinkOrReparse);
        }
        Ok(handle)
    }

    pub fn exists(_dir: &File, root: &Path, name: &str) -> Result<bool, FsError> {
        match std::fs::symlink_metadata(root.join(name)) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub fn create(dir: &File, root: &Path, name: &str) -> Result<File, FsError> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .access_mode(FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE)
            // Others may only read it: no write, rename or delete from outside.
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(root.join(name))?;
        // The object we hold must live exactly where the pinned folder is.
        let expected = final_path(dir)?.join(name);
        let verified = final_path(&file).map(|actual| same_path(&actual, &expected));
        if !matches!(verified, Ok(true)) {
            delete(&file);
            return Err(FsError::LinkOrReparse);
        }
        Ok(file)
    }

    fn delete(file: &File) {
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&info as *const FILE_DISPOSITION_INFO).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            );
        }
    }

    pub fn publish(
        file: &File,
        dir: &File,
        _root: &Path,
        _part: &str,
        final_name: &str,
    ) -> Result<(), FsError> {
        // The target is named through the pinned folder: its real path comes
        // from the directory handle, which no one can rename while it is held.
        // (`RootDirectory` is not used: Windows rejects it for this call.)
        let target = final_path(dir)?.join(final_name);
        let wide: Vec<u16> = target.as_os_str().encode_wide().collect();
        let name_offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
        let bytes = name_offset + wide.len() * 2 + 2;
        // 8-byte aligned, zeroed: ReplaceIfExists (and Flags) stay 0 = never
        // replace.
        let mut buffer = vec![0u64; bytes.div_ceil(8)];
        let base = buffer.as_mut_ptr().cast::<u8>();
        unsafe {
            base.add(std::mem::offset_of!(FILE_RENAME_INFO, FileNameLength))
                .cast::<u32>()
                .write_unaligned((wide.len() * 2) as u32);
            std::ptr::copy_nonoverlapping(
                wide.as_ptr().cast::<u8>(),
                base.add(name_offset),
                wide.len() * 2,
            );
            if SetFileInformationByHandle(
                file.as_raw_handle(),
                FileRenameInfo,
                base.cast(),
                bytes as u32,
            ) == 0
            {
                let error = io::Error::last_os_error();
                // ERROR_ALREADY_EXISTS / ERROR_FILE_EXISTS, and the access
                // denied Windows reports for a name that is a directory.
                return Err(match error.raw_os_error() {
                    Some(80 | 183) => FsError::AlreadyExists,
                    _ => error.into(),
                });
            }
        }
        // The object we hold now lives exactly where it was meant to.
        match final_path(file) {
            Ok(actual) if same_path(&actual, &target) => Ok(()),
            _ => Err(FsError::Replaced),
        }
    }

    pub fn discard(file: &File, _dir: &File, _root: &Path, _part: &str) {
        delete(file);
    }
}

// ---------------------------------------------------------------------------
// macOS
// ---------------------------------------------------------------------------
#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;

    fn cstring(name: &str) -> Result<CString, FsError> {
        CString::new(name.as_bytes()).map_err(|_| FsError::Io(io::ErrorKind::InvalidInput))
    }

    fn open_at(dir: libc::c_int, name: &CString, flags: libc::c_int) -> io::Result<OwnedFd> {
        let fd = unsafe {
            libc::openat(
                dir,
                name.as_ptr(),
                flags | libc::O_CLOEXEC,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    pub fn open_dir(root: &Path) -> Result<File, FsError> {
        let slash = cstring("/")?;
        let mut current = open_at(libc::AT_FDCWD, &slash, libc::O_RDONLY | libc::O_DIRECTORY)?;
        for component in root.components() {
            match component {
                std::path::Component::RootDir => {}
                std::path::Component::Normal(name) => {
                    let name = CString::new(name.as_bytes())
                        .map_err(|_| FsError::Io(io::ErrorKind::InvalidInput))?;
                    current = open_at(
                        current.as_raw_fd(),
                        &name,
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
                    )
                    .map_err(|error| match error.raw_os_error() {
                        // A symbolic link (or not a folder) where a plain
                        // folder must be.
                        Some(libc::ELOOP | libc::ENOTDIR) => FsError::LinkOrReparse,
                        _ => error.into(),
                    })?;
                }
                _ => return Err(FsError::Path(PathError::InvalidRoot)),
            }
        }
        Ok(File::from(current))
    }

    fn stat_name(dir: &File, name: &CString) -> io::Result<libc::stat> {
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::fstatat(
                dir.as_raw_fd(),
                name.as_ptr(),
                &mut stat,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(stat)
    }

    fn stat_fd(file: &File) -> io::Result<libc::stat> {
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(file.as_raw_fd(), &mut stat) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(stat)
    }

    fn same_object(a: &libc::stat, b: &libc::stat) -> bool {
        a.st_dev == b.st_dev && a.st_ino == b.st_ino
    }

    pub fn exists(dir: &File, _root: &Path, name: &str) -> Result<bool, FsError> {
        match stat_name(dir, &cstring(name)?) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub fn create(dir: &File, _root: &Path, name: &str) -> Result<File, FsError> {
        let fd = open_at(
            dir.as_raw_fd(),
            &cstring(name)?,
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW,
        )?;
        Ok(File::from(fd))
    }

    pub fn publish(
        file: &File,
        dir: &File,
        _root: &Path,
        part: &str,
        final_name: &str,
    ) -> Result<(), FsError> {
        let part = cstring(part)?;
        let target = cstring(final_name)?;
        let ours = stat_fd(file)?;
        // The name must still be our object before it is linked.
        match stat_name(dir, &part) {
            Ok(named) if same_object(&named, &ours) => {}
            _ => return Err(FsError::Replaced),
        }
        // `linkat` never replaces an existing name.
        let linked = unsafe {
            libc::linkat(
                dir.as_raw_fd(),
                part.as_ptr(),
                dir.as_raw_fd(),
                target.as_ptr(),
                0,
            )
        };
        if linked != 0 {
            let error = io::Error::last_os_error();
            return Err(if error.raw_os_error() == Some(libc::EEXIST) {
                FsError::AlreadyExists
            } else {
                error.into()
            });
        }
        // A swap between the check and the link would have linked someone
        // else's file: undo our own new name and report it.
        match stat_name(dir, &target) {
            Ok(linked) if same_object(&linked, &ours) => {}
            _ => {
                unsafe { libc::unlinkat(dir.as_raw_fd(), target.as_ptr(), 0) };
                return Err(FsError::Replaced);
            }
        }
        if let Ok(named) = stat_name(dir, &part) {
            if same_object(&named, &ours) {
                unsafe { libc::unlinkat(dir.as_raw_fd(), part.as_ptr(), 0) };
            }
        }
        Ok(())
    }

    pub fn discard(file: &File, dir: &File, _root: &Path, part: &str) {
        let (Ok(part), Ok(ours)) = (cstring(part), stat_fd(file)) else {
            return;
        };
        if let Ok(named) = stat_name(dir, &part) {
            if same_object(&named, &ours) {
                unsafe { libc::unlinkat(dir.as_raw_fd(), part.as_ptr(), 0) };
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Other platforms: not shipped; a portable best effort so the crate builds.
// ---------------------------------------------------------------------------
#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use super::*;

    pub fn open_dir(root: &Path) -> Result<File, FsError> {
        let metadata = std::fs::symlink_metadata(root)?;
        if super::super::paths::is_link_or_reparse(&metadata) || !metadata.is_dir() {
            return Err(FsError::LinkOrReparse);
        }
        Ok(File::open(root)?)
    }

    pub fn exists(_dir: &File, root: &Path, name: &str) -> Result<bool, FsError> {
        match std::fs::symlink_metadata(root.join(name)) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub fn create(_dir: &File, root: &Path, name: &str) -> Result<File, FsError> {
        Ok(std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(root.join(name))?)
    }

    pub fn publish(
        _file: &File,
        _dir: &File,
        root: &Path,
        part: &str,
        final_name: &str,
    ) -> Result<(), FsError> {
        std::fs::hard_link(root.join(part), root.join(final_name))?;
        let _ = std::fs::remove_file(root.join(part));
        Ok(())
    }

    pub fn discard(_file: &File, _dir: &File, root: &Path, part: &str) {
        let _ = std::fs::remove_file(root.join(part));
    }
}

/// A directory link to `target` at `link` (a junction on Windows, which
/// needs no privilege).
#[cfg(test)]
pub(super) fn dir_link(target: &Path, link: &Path) -> bool {
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (target, link);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::dir_link;
    use super::*;
    use std::io::{Read, Seek, Write};

    fn root() -> (tempfile::TempDir, TransactionRoot) {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        std::fs::create_dir(&staging).unwrap();
        let root = TransactionRoot::from_canonical(&staging).unwrap();
        (dir, root)
    }

    fn n(name: &str) -> TxName {
        TxName::new(name).unwrap()
    }

    fn names(root: &TransactionRoot) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(root.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_part_is_written_read_back_through_the_same_handle_and_published() {
        let (_dir, root) = root();
        let staging = StagingDir::open(&root).unwrap();
        let mut part = staging.create_part(&n("a.0123.part")).unwrap();
        part.file_mut().write_all(b"hello package").unwrap();
        part.file_mut().sync_all().unwrap();
        part.file_mut().rewind().unwrap();
        let mut read = String::new();
        part.file_mut().read_to_string(&mut read).unwrap();
        assert_eq!(read, "hello package");
        part.publish(&n("a.exe")).unwrap();
        assert_eq!(names(&root), vec!["a.exe".to_string()]);
        assert_eq!(
            std::fs::read(root.path().join("a.exe")).unwrap(),
            b"hello package"
        );
    }

    #[test]
    fn publish_never_replaces_an_existing_name() {
        let (_dir, root) = root();
        let staging = StagingDir::open(&root).unwrap();
        std::fs::write(root.path().join("a.exe"), b"existing").unwrap();
        assert!(staging.exists(&n("a.exe")).unwrap());
        let mut part = staging.create_part(&n("a.1.part")).unwrap();
        part.file_mut().write_all(b"new").unwrap();
        assert_eq!(part.publish(&n("a.exe")), Err(FsError::AlreadyExists));
        // The existing file is untouched and our part is gone.
        assert_eq!(
            std::fs::read(root.path().join("a.exe")).unwrap(),
            b"existing"
        );
        assert_eq!(names(&root), vec!["a.exe".to_string()]);
        // Also when the name is a directory.
        std::fs::create_dir(root.path().join("d")).unwrap();
        let part = staging.create_part(&n("d.1.part")).unwrap();
        assert!(part.publish(&n("d")).is_err());
        assert!(root.path().join("d").is_dir());
        assert!(!root.path().join("d.1.part").exists());
    }

    #[test]
    fn an_existing_part_name_is_never_adopted_or_removed() {
        let (_dir, root) = root();
        let staging = StagingDir::open(&root).unwrap();
        std::fs::write(root.path().join("a.1.part"), b"foreign").unwrap();
        assert_eq!(
            staging.create_part(&n("a.1.part")).err(),
            Some(FsError::AlreadyExists)
        );
        assert_eq!(
            std::fs::read(root.path().join("a.1.part")).unwrap(),
            b"foreign"
        );
    }

    #[test]
    fn dropping_a_part_removes_only_our_own_object() {
        let (_dir, root) = root();
        let staging = StagingDir::open(&root).unwrap();
        std::fs::write(root.path().join("other.part"), b"foreign").unwrap();
        {
            let mut part = staging.create_part(&n("a.2.part")).unwrap();
            part.file_mut().write_all(b"x").unwrap();
        }
        assert_eq!(names(&root), vec!["other.part".to_string()]);
        assert_eq!(
            std::fs::read(root.path().join("other.part")).unwrap(),
            b"foreign"
        );
    }

    #[test]
    fn a_link_in_place_of_the_folder_or_an_ancestor_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir_all(real.join("child")).unwrap();
        let link = dir.path().join("link");
        if !dir_link(&real, &link) {
            eprintln!("skipped: cannot create a directory link here");
            return;
        }
        // The folder itself is the link.
        let as_root = TransactionRoot::new(&link).unwrap();
        assert!(StagingDir::open(&as_root).is_err());
        // An ancestor is the link.
        let below = TransactionRoot::new(&link.join("child")).unwrap();
        assert!(StagingDir::open(&below).is_err());
        // Nothing was created behind the link.
        assert_eq!(std::fs::read_dir(real.join("child")).unwrap().count(), 0);
        // A missing folder fails closed.
        let missing = TransactionRoot::new(&dir.path().join("missing")).unwrap();
        assert!(StagingDir::open(&missing).is_err());
    }

    #[test]
    fn a_link_in_place_of_the_final_name_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let (_d, root) = root();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let staging = StagingDir::open(&root).unwrap();
        if !dir_link(&outside, &root.path().join("a.exe")) {
            eprintln!("skipped: cannot create a directory link here");
            return;
        }
        assert!(staging.exists(&n("a.exe")).unwrap());
        let part = staging.create_part(&n("a.3.part")).unwrap();
        assert!(part.publish(&n("a.exe")).is_err());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        assert!(!root.path().join("a.3.part").exists());
    }

    #[cfg(windows)]
    #[test]
    fn on_windows_the_part_cannot_be_swapped_or_deleted_while_held() {
        let (_dir, root) = root();
        let staging = StagingDir::open(&root).unwrap();
        let mut part = staging.create_part(&n("a.4.part")).unwrap();
        part.file_mut().write_all(b"mine").unwrap();
        let path = root.path().join("a.4.part");
        assert!(std::fs::remove_file(&path).is_err());
        assert!(std::fs::rename(&path, root.path().join("moved")).is_err());
        assert!(std::fs::write(&path, b"foreign").is_err());
        // The folder cannot be renamed or removed from under the handle either.
        assert!(std::fs::rename(root.path(), root.path().with_extension("moved")).is_err());
        part.publish(&n("a.exe")).unwrap();
        assert_eq!(std::fs::read(root.path().join("a.exe")).unwrap(), b"mine");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn on_macos_a_swapped_part_is_detected_and_the_foreign_file_survives() {
        let (_dir, root) = root();
        let staging = StagingDir::open(&root).unwrap();
        let mut part = staging.create_part(&n("a.5.part")).unwrap();
        part.file_mut().write_all(b"mine").unwrap();
        let path = root.path().join("a.5.part");
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"foreign").unwrap();
        assert_eq!(part.publish(&n("a.exe")), Err(FsError::Replaced));
        assert_eq!(std::fs::read(&path).unwrap(), b"foreign");
        assert!(!root.path().join("a.exe").exists());
    }
}
