//! Per-user macOS single-instance guard.
//!
//! The file is intentionally left in place after exit. The kernel releases
//! `flock` ownership when the process closes the descriptor or crashes, so no
//! PID file or stale-lock recovery heuristic is needed.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

pub struct InstanceGuard {
    _file: File,
}

impl InstanceGuard {
    pub fn acquire(qa_isolated: bool) -> io::Result<Option<Self>> {
        let uid = unsafe { libc::geteuid() };
        let suffix = if qa_isolated { "-qa" } else { "" };
        let path = std::env::temp_dir().join(format!("agent-usage-monitor-{uid}{suffix}.lock"));
        Self::acquire_at(&path)
    }

    fn acquire_at(path: &Path) -> io::Result<Option<Self>> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
            .open(path)?;
        let metadata = file.metadata()?;
        if !metadata.file_type().is_file()
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.nlink() != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "single-instance lock is not a private per-user regular file",
            ));
        }
        if metadata.permissions().mode() & 0o077 != 0 {
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        // SAFETY: flock only borrows the valid descriptor and does not retain
        // the pointer. The File remains owned by InstanceGuard for its entire
        // lifetime, so the lock cannot be released while the app is running.
        let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if result == 0 {
            Ok(Some(Self { _file: file }))
        } else {
            let error = io::Error::last_os_error();
            if error
                .raw_os_error()
                .is_some_and(|code| code == libc::EWOULDBLOCK || code == libc::EAGAIN)
            {
                Ok(None)
            } else {
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_is_exclusive_until_the_owner_drops_it_and_file_may_remain() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("aum.lock");
        let first = InstanceGuard::acquire_at(&path).unwrap().unwrap();
        assert!(InstanceGuard::acquire_at(&path).unwrap().is_none());
        drop(first);
        assert!(InstanceGuard::acquire_at(&path).unwrap().is_some());
        assert!(path.exists(), "kernel locking makes unlink unnecessary");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_lock_path_is_rejected() {
        use std::os::unix::fs::symlink;

        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("target");
        let path = directory.path().join("aum.lock");
        File::create(&target).unwrap();
        symlink(&target, &path).unwrap();
        assert!(InstanceGuard::acquire_at(&path).is_err());
        assert_eq!(std::fs::metadata(target).unwrap().len(), 0);
    }
}
