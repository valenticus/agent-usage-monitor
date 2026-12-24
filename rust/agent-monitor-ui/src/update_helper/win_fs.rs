//! Minimal Win32 no-reparse filesystem helpers for Windows Installer & Portable.
//! Replaces custom `ntdll` byte-packing (`fsx.rs`) and duplicate `lock.rs`.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use agent_usage_monitor_core::update::{is_link_or_reparse, sha256_hex};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ,
    FILE_READ_ATTRIBUTES, FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_WRITE_ATTRIBUTES, FileDispositionInfo, FileRenameInfo, GetFileInformationByHandle,
    MOVEFILE_WRITE_THROUGH, MoveFileExW, SetFileInformationByHandle,
};

/// Why a recovery cannot run now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocked {
    /// What recovery needs is gone or wrong: trying again cannot help.
    Broken(String),
    /// It could not be examined (in use, access refused, device error): nothing
    /// is concluded, and a later start tries again.
    Unavailable(String),
}

impl Blocked {
    /// Sorts a failed file operation. Only an answer about the object itself
    /// (absent, wrong kind, a link, invalid name) is final.
    pub fn io(step: &str, error: &io::Error) -> Self {
        use io::ErrorKind::{InvalidData, InvalidFilename, InvalidInput, NotADirectory, NotFound};
        let reason = format!("{step}: {error}");
        match error.kind() {
            NotFound | InvalidInput | InvalidData | NotADirectory | InvalidFilename => {
                Self::Broken(reason)
            }
            _ => Self::Unavailable(reason),
        }
    }

    pub fn reason(&self) -> &str {
        match self {
            Self::Broken(reason) | Self::Unavailable(reason) => reason,
        }
    }
}

/// Volume + file index identifying a specific NTFS/ReFS object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileIdentity {
    pub volume_serial: u32,
    pub file_index: u64,
}

pub fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// `path` in its `\\?\` form, NUL-terminated: without it raw Win32 calls stop at
/// 260 characters (`std::fs` adds the prefix itself). Check the path with
/// [`reject_reparse_chain`] first; the normalization is the one Win32 applies.
fn wide_long(path: &Path) -> io::Result<Vec<u16>> {
    let full: Vec<u16> = std::path::absolute(path)?
        .as_os_str()
        .encode_wide()
        .collect();
    let utf16 = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
    let (prefix, rest) = if full.starts_with(&utf16(r"\\?\")) || full.starts_with(&utf16(r"\\.\")) {
        (Vec::new(), &full[..])
    } else if full.starts_with(&utf16(r"\\")) {
        (utf16(r"\\?\UNC\"), &full[2..])
    } else {
        (utf16(r"\\?\"), &full[..])
    };
    Ok(prefix
        .into_iter()
        .chain(rest.iter().copied())
        .chain(Some(0))
        .collect())
}

/// Checks `path` and every ancestor down to the drive root for symlinks/junctions.
pub fn reject_reparse_chain(path: &Path, allow_missing_leaf: bool) -> io::Result<()> {
    if !path.is_absolute() {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let mut chain: Vec<_> = path.ancestors().collect();
    chain.reverse();
    for p in chain {
        if p.parent().is_none() && p.file_name().is_none() && !p.has_root() {
            continue;
        }
        match std::fs::symlink_metadata(p) {
            Ok(meta) => {
                if is_link_or_reparse(&meta) {
                    return Err(io::Error::from(io::ErrorKind::InvalidInput));
                }
            }
            Err(e) if allow_missing_leaf && p == path && e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Opens a regular file read-only with `FILE_SHARE_READ` only (no write/rename/delete).
pub fn open_held_readonly(path: &Path) -> io::Result<File> {
    reject_reparse_chain(path, false)?;
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    Ok(file)
}

pub fn file_identity_of(file: &File) -> io::Result<FileIdentity> {
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(FileIdentity {
        volume_serial: info.dwVolumeSerialNumber,
        file_index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    })
}

/// Holds a directory open without delete sharing, then checks the chain: neither
/// it nor an ancestor can be renamed away or swapped for a junction while the
/// handle lives.
pub fn pin_dir(path: &Path) -> io::Result<File> {
    let dir = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = dir.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    reject_reparse_chain(path, false)?;
    Ok(dir)
}

pub fn dir_identity(path: &Path) -> io::Result<FileIdentity> {
    file_identity_of(&pin_dir(path)?)
}

/// Opens a file so that nothing else can write, rename or delete it. Verify it
/// through this handle, then move that same object with [`rename_held`].
pub fn open_for_move(path: &Path) -> io::Result<File> {
    reject_reparse_chain(path, false)?;
    let file = OpenOptions::new()
        .access_mode(FILE_GENERIC_READ | DELETE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    Ok(file)
}

/// Renames the object behind `file` to `dst`, never replacing an existing name.
pub fn rename_held(file: &File, dst: &Path) -> io::Result<()> {
    reject_reparse_chain(dst, true)?;
    let mut name = wide_long(dst)?;
    name.pop(); // FILE_RENAME_INFO counts the name without its terminator
    let name_offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let bytes = name_offset + name.len() * 2 + 2;
    // 8-byte aligned and zeroed, so ReplaceIfExists stays false.
    let mut buffer = vec![0u64; bytes.div_ceil(8)];
    let base = buffer.as_mut_ptr().cast::<u8>();
    let ok = unsafe {
        base.add(std::mem::offset_of!(FILE_RENAME_INFO, FileNameLength))
            .cast::<u32>()
            .write_unaligned((name.len() * 2) as u32);
        std::ptr::copy_nonoverlapping(
            name.as_ptr().cast::<u8>(),
            base.add(name_offset),
            name.len() * 2,
        );
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfo,
            base.cast(),
            bytes as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn hash_reader(reader: &mut impl Read) -> io::Result<(u64, String)> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                total += n as u64;
                hasher.update(&buf[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok((total, hex_of(&hasher.finalize())))
}

pub fn hash_file(path: &Path) -> io::Result<(u64, String)> {
    let mut f = open_held_readonly(path)?;
    let out = hash_reader(&mut f)?;
    let _ = f.seek(SeekFrom::Start(0));
    Ok(out)
}

pub fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Renames `src` to `dst` without replacing an existing file.
/// Unlike `ReplaceFileW`, this succeeds even when `src` is a running executable.
pub fn rename_no_replace(src: &Path, dst: &Path) -> io::Result<()> {
    reject_reparse_chain(src, false)?;
    reject_reparse_chain(dst, true)?;
    if std::fs::symlink_metadata(dst).is_ok() {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    let src_w = wide_long(src)?;
    let dst_w = wide_long(dst)?;
    // Flags = MOVEFILE_WRITE_THROUGH (NO MOVEFILE_REPLACE_EXISTING!).
    if unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Deletes a directory tree without following symlinks/junctions, depth-capped.
pub fn remove_tree_nofollow(path: &Path, max_depth: usize) -> io::Result<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if is_link_or_reparse(&meta) {
        // Remove the link itself, never traverse into its target.
        return std::fs::remove_dir(path).or_else(|_| std::fs::remove_file(path));
    }
    if meta.is_file() {
        return std::fs::remove_file(path);
    }
    if max_depth == 0 {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    {
        // The listed directory cannot be swapped for a junction while deleting.
        let _pin = pin_dir(path)?;
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            remove_tree_nofollow(&entry.path(), max_depth - 1)?;
        }
    }
    remove_own_empty_dir(path)
}

/// Removes an empty folder that belongs to the updater. A cloud-sync client
/// (OneDrive) marks the folders it syncs ReadOnly, which Windows refuses to
/// remove. The attribute is cleared only after that refusal, and only on a real,
/// empty folder whose whole path has no reparse point.
pub fn remove_own_empty_dir(path: &Path) -> io::Result<()> {
    match std::fs::remove_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            delete_held_dir(open_for_removal(path)?, path)
        }
        other => other,
    }
}

/// Opens the folder for deletion and proves that the handle is the object the
/// link-free `path` names. While it is held, neither the folder nor an ancestor
/// can be renamed away or swapped for a junction.
fn open_for_removal(path: &Path) -> io::Result<File> {
    let dir = OpenOptions::new()
        .access_mode(FILE_GENERIC_READ | DELETE | FILE_WRITE_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = dir.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    reject_reparse_chain(path, false)?;
    // A junction above it could have been removed between the open and the check.
    let named = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if file_identity_of(&named)? != file_identity_of(&dir)? {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    Ok(dir)
}

/// Clears ReadOnly and deletes the verified object itself, never a path.
fn delete_held_dir(dir: File, path: &Path) -> io::Result<()> {
    if std::fs::read_dir(path)?.next().is_some() {
        return Err(io::Error::from(io::ErrorKind::DirectoryNotEmpty));
    }
    let before = dir.metadata()?.permissions();
    let mut writable = before.clone();
    // Windows only: this is the ReadOnly file attribute, not Unix write bits.
    #[allow(clippy::permissions_set_readonly_false)]
    writable.set_readonly(false);
    dir.set_permissions(writable)?;
    let delete = FILE_DISPOSITION_INFO { DeleteFile: true };
    let ok = unsafe {
        SetFileInformationByHandle(
            dir.as_raw_handle(),
            FileDispositionInfo,
            (&raw const delete).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        let _ = dir.set_permissions(before);
        return Err(error);
    }
    Ok(())
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_reparse_chain_blocks_junctions_and_plain_name_blocks_traversal() {
        use agent_usage_monitor_core::update::TxName;
        assert!(TxName::new("file.exe").is_ok());
        assert!(TxName::new("../evil").is_err());
        assert!(TxName::new("a:stream").is_err());
        assert!(TxName::new("CON.txt").is_err());

        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("keep.txt"), b"ok").unwrap();
        let junction = temp.path().join("j");
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .output()
            .is_ok_and(|o| o.status.success());
        assert!(ok);
        assert!(reject_reparse_chain(&junction, false).is_err());
        assert!(reject_reparse_chain(&junction.join("keep.txt"), false).is_err());
        // remove_tree_nofollow deletes only the link, leaving target intact.
        remove_tree_nofollow(&junction, 4).unwrap();
        assert_eq!(std::fs::read(target.join("keep.txt")).unwrap(), b"ok");
    }

    #[test]
    fn a_pinned_directory_and_its_ancestors_cannot_be_swapped() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("parent");
        let leaf = parent.join("leaf");
        std::fs::create_dir_all(&leaf).unwrap();
        let pin = pin_dir(&leaf).unwrap();
        assert!(std::fs::rename(&leaf, parent.join("moved")).is_err());
        assert!(std::fs::rename(&parent, temp.path().join("moved")).is_err());
        drop(pin);
        std::fs::rename(&parent, temp.path().join("moved")).unwrap();
    }

    #[test]
    fn nothing_can_be_swapped_between_the_checks_and_the_removal() {
        let temp = tempfile::tempdir().unwrap();
        let parent = temp.path().join("parent");
        let leaf = parent.join("leaf");
        std::fs::create_dir_all(&leaf).unwrap();
        let mut permissions = std::fs::metadata(&leaf).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&leaf, permissions).unwrap();

        let held = open_for_removal(&leaf).unwrap();
        // Neither the verified folder nor its parent can be replaced now.
        assert!(std::fs::rename(&leaf, parent.join("moved")).is_err());
        assert!(std::fs::rename(&parent, temp.path().join("moved")).is_err());
        delete_held_dir(held, &leaf).unwrap();
        assert!(!leaf.exists() && parent.exists());

        // A junction is refused and its target keeps its attribute.
        let target = temp.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let mut permissions = std::fs::metadata(&target).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&target, permissions).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&leaf)
            .arg(&target)
            .output()
            .unwrap();
        assert!(made.status.success());
        assert!(open_for_removal(&leaf).is_err());
        assert!(std::fs::metadata(&target).unwrap().permissions().readonly());
        std::fs::remove_dir(&leaf).unwrap();
    }

    #[test]
    fn only_answers_about_the_object_itself_are_final() {
        use io::ErrorKind::{InvalidData, NotFound, PermissionDenied};
        for kind in [NotFound, InvalidData] {
            let blocked = Blocked::io("read", &io::Error::from(kind));
            assert!(matches!(blocked, Blocked::Broken(_)), "{blocked:?}");
        }
        // ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION.
        for error in [
            io::Error::from(PermissionDenied),
            io::Error::from_raw_os_error(32),
            io::Error::from_raw_os_error(33),
        ] {
            let blocked = Blocked::io("read", &error);
            assert!(matches!(blocked, Blocked::Unavailable(_)), "{blocked:?}");
        }
    }

    #[test]
    fn a_held_file_cannot_be_replaced_and_moves_without_overwriting() {
        let temp = tempfile::tempdir().unwrap();
        let (src, dst) = (temp.path().join("src"), temp.path().join("dst"));
        std::fs::write(&src, b"verified").unwrap();
        std::fs::write(&dst, b"existing").unwrap();
        let held = open_for_move(&src).unwrap();
        assert!(std::fs::write(&src, b"tampered").is_err());
        assert!(std::fs::remove_file(&src).is_err());
        assert!(rename_held(&held, &dst).is_err());
        std::fs::remove_file(&dst).unwrap();
        rename_held(&held, &dst).unwrap();
        drop(held);
        assert_eq!(std::fs::read(&dst).unwrap(), b"verified");
        assert!(!src.exists());
    }

    #[test]
    fn renames_work_beyond_max_path_and_keep_their_checks() {
        let tmp = tempfile::tempdir().unwrap();
        let deeper = |mut path: std::path::PathBuf| {
            while path.as_os_str().len() < 280 {
                path.push("segment-of-a-long-path");
            }
            path
        };
        let deep = deeper(tmp.path().to_path_buf());
        std::fs::create_dir_all(&deep).unwrap();
        let (short, long) = (tmp.path().join("a"), deep.join("a"));

        std::fs::write(&short, b"one").unwrap();
        rename_no_replace(&short, &long).unwrap();
        rename_no_replace(&long, &short).unwrap();
        let held = open_for_move(&short).unwrap();
        rename_held(&held, &long).unwrap();
        drop(held);

        // Still never replaces an existing file.
        std::fs::write(&short, b"two").unwrap();
        assert_eq!(
            rename_no_replace(&short, &long).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(rename_held(&open_for_move(&short).unwrap(), &long).is_err());
        assert_eq!(std::fs::read(&long).unwrap(), b"one");

        // A junction anywhere on a long path is still refused.
        let target = tmp.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let junction = tmp.path().join("junction");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .output()
            .unwrap();
        assert!(made.status.success());
        let through = deeper(junction);
        std::fs::create_dir_all(&through).unwrap();
        assert!(rename_no_replace(&short, &through.join("b")).is_err());
        assert!(rename_held(&open_for_move(&short).unwrap(), &through.join("b")).is_err());
        assert_eq!(std::fs::read(&short).unwrap(), b"two");
    }

    #[test]
    fn rename_no_replace_refuses_existing_destination() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a.bin");
        let b = temp.path().join("b.bin");
        std::fs::write(&a, b"one").unwrap();
        std::fs::write(&b, b"two").unwrap();
        assert_eq!(
            rename_no_replace(&a, &b).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&a).unwrap(), b"one");
        assert_eq!(std::fs::read(&b).unwrap(), b"two");
    }
}
