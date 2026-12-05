//! Darwin transport for the shared Claude status-line snapshot protocol.

use std::ffi::c_void;
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use crate::ClaudeStatusLineSnapshot;
use crate::claude_pipe::{MAX_PIPE_MESSAGE_BYTES, now_unix_seconds, parse_pipe_message};

const TEMP_ROOT: &str = "/private/tmp";
const CONNECT_TIME: Duration = Duration::from_millis(750);
const IO_TIME: Duration = Duration::from_secs(2);
const SOCKET_NAME: &std::ffi::CStr = c"claude.sock";

unsafe extern "C" {
    fn acl_get_fd_np(fd: libc::c_int, kind: libc::c_int) -> *mut c_void;
    fn acl_free(acl: *mut c_void) -> libc::c_int;
}

fn require_no_extended_acl(file: &File) -> io::Result<()> {
    const ACL_TYPE_EXTENDED: libc::c_int = 0x100;
    // SAFETY: file owns the descriptor. Darwin returns an allocated ACL
    // or NULL with ENOENT when there is no extended ACL.
    let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::NotFound {
            Ok(())
        } else {
            Err(error)
        };
    }
    // SAFETY: the ACL was allocated by acl_get_fd_np.
    unsafe { acl_free(acl) };
    Err(denied())
}

fn open_directory(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "unsafe Claude bridge endpoint or peer",
    )
}

fn uid() -> u32 {
    // SAFETY: geteuid has no arguments.
    unsafe { libc::geteuid() }
}

fn endpoint(owner: u32) -> PathBuf {
    Path::new(TEMP_ROOT).join(format!("aum-{owner}/claude.sock"))
}

fn validate_path_length(path: &Path) -> io::Result<()> {
    // Darwin sockaddr_un::sun_path has room for 104 bytes including NUL.
    let bytes = path.as_os_str().as_bytes();
    if bytes.len() >= 104 || bytes.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid Claude socket path",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Identity(u64, u64);

impl Identity {
    fn of(metadata: &Metadata) -> Self {
        Self(metadata.dev(), metadata.ino())
    }
}

struct RuntimeDirectory {
    path: PathBuf,
    owner: u32,
    file: File,
}

impl RuntimeDirectory {
    fn open(socket: &Path, owner: u32, create: bool) -> io::Result<Self> {
        validate_path_length(socket)?;
        let path = socket.parent().ok_or_else(denied)?;
        let root = path.parent().ok_or_else(denied)?;
        if root != Path::new(TEMP_ROOT)
            || socket.file_name() != Some(std::ffi::OsStr::from_bytes(SOCKET_NAME.to_bytes()))
        {
            return Err(denied());
        }
        let private = open_directory(Path::new("/private"))?;
        let private_metadata = private.metadata()?;
        if private_metadata.uid() != 0 || private_metadata.mode() & 0o022 != 0 {
            return Err(denied());
        }
        require_no_extended_acl(&private)?;
        let root_file = open_directory(root)?;
        let root_metadata = root_file.metadata()?;
        if root_metadata.uid() != 0 || root_metadata.mode() & 0o1000 == 0 {
            return Err(denied());
        }
        require_no_extended_acl(&root_file)?;
        if create {
            match DirBuilder::new().mode(0o700).create(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        let file = open_directory(path)?;
        let directory = Self {
            path: path.into(),
            owner,
            file,
        };
        directory.verify()?;
        Ok(directory)
    }

    fn verify(&self) -> io::Result<()> {
        let metadata = fs::symlink_metadata(&self.path)?;
        if !metadata.is_dir()
            || !private_mode(&metadata, self.owner, 0o700)
            || Identity::of(&metadata) != Identity::of(&self.file.metadata()?)
            || fs::canonicalize(&self.path)? != self.path
        {
            return Err(denied());
        }
        require_no_extended_acl(&self.file)
    }

    fn socket_metadata(&self, path: &Path) -> io::Result<Metadata> {
        self.verify()?;
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.file_type().is_socket() || metadata.uid() != self.owner {
            return Err(denied());
        }
        Ok(metadata)
    }

    fn remove_socket(&self, path: &Path, identity: Identity) -> io::Result<()> {
        if Identity::of(&self.socket_metadata(path)?) != identity {
            return Err(denied());
        }
        // SAFETY: unlink the fixed entry relative to the verified directory fd.
        if unsafe { libc::unlinkat(self.file.as_raw_fd(), SOCKET_NAME.as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

fn private_mode(metadata: &Metadata, owner: u32, mode: u32) -> bool {
    metadata.uid() == owner && metadata.mode() & 0o7777 == mode
}

fn verify_peer(stream: &UnixStream, owner: u32) -> io::Result<()> {
    let mut peer = 0;
    let mut group = 0;
    // SAFETY: stream owns the descriptor and both outputs are valid.
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut peer, &mut group) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if peer != owner {
        return Err(denied());
    }
    Ok(())
}

struct SocketPath {
    directory: RuntimeDirectory,
    path: PathBuf,
    identity: Identity,
}

impl Drop for SocketPath {
    fn drop(&mut self) {
        let _ = self.directory.remove_socket(&self.path, self.identity);
    }
}

async fn connect(path: &Path) -> io::Result<UnixStream> {
    timeout(CONNECT_TIME, UnixStream::connect(path)).await?
}

async fn bind(path: PathBuf, owner: u32) -> io::Result<(UnixListener, SocketPath)> {
    let directory = RuntimeDirectory::open(&path, owner, true)?;
    // SAFETY: the directory owns the descriptor. Hold the lock through unlink
    // even if two app instances were launched with different TMPDIR values.
    if unsafe { libc::flock(directory.file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(io::Error::last_os_error());
    }
    match directory.socket_metadata(&path) {
        Ok(metadata) => match connect(&path).await {
            Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                directory.remove_socket(&path, Identity::of(&metadata))?;
            }
            Err(error) => return Err(error),
            Ok(_) => return Err(io::ErrorKind::AddrInUse.into()),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    directory.verify()?;
    // bind refuses an existing pathname. The directory restricts access
    // throughout the interval before the socket mode is tightened.
    let listener = UnixListener::bind(&path)?;
    let identity = Identity::of(&directory.socket_metadata(&path)?);
    let guard = SocketPath {
        directory,
        path,
        identity,
    };
    // SAFETY: use the open directory and never follow a replaced symlink.
    if unsafe {
        libc::fchmodat(
            guard.directory.file.as_raw_fd(),
            SOCKET_NAME.as_ptr(),
            0o600,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    let metadata = guard.directory.socket_metadata(&guard.path)?;
    if Identity::of(&metadata) != identity || !private_mode(&metadata, owner, 0o600) {
        return Err(denied());
    }
    Ok((listener, guard))
}

/// The application holds its per-user instance guard throughout this future.
pub async fn run_claude_status_socket(
    updates: mpsc::Sender<ClaudeStatusLineSnapshot>,
    cancellation: CancellationToken,
) -> io::Result<()> {
    let owner = uid();
    run(endpoint(owner), owner, updates, cancellation).await
}

async fn run(
    path: PathBuf,
    owner: u32,
    updates: mpsc::Sender<ClaudeStatusLineSnapshot>,
    cancellation: CancellationToken,
) -> io::Result<()> {
    let (listener, _socket) = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Ok(()),
        result = bind(path, owner) => result?,
    };
    loop {
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Ok(()),
            result = async {
                let (mut stream, _) = listener.accept().await?;
                if verify_peer(&stream, owner).is_ok() {
                    let _ = timeout(IO_TIME, serve(&mut stream, &updates)).await;
                }
                Ok::<(), io::Error>(())
            } => result?,
        }
    }
}

async fn serve(
    stream: &mut UnixStream,
    updates: &mpsc::Sender<ClaudeStatusLineSnapshot>,
) -> io::Result<()> {
    let accepted = receive_snapshot(stream, updates).await.is_ok();
    stream.write_all(&[u8::from(accepted)]).await
}

async fn receive_snapshot(
    stream: &mut UnixStream,
    updates: &mpsc::Sender<ClaudeStatusLineSnapshot>,
) -> io::Result<()> {
    let length = stream.read_u32_le().await? as usize;
    if !(1..=MAX_PIPE_MESSAGE_BYTES).contains(&length) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    let snapshot =
        parse_pipe_message(&bytes, now_unix_seconds()).map_err(|_| io::ErrorKind::InvalidData)?;
    updates
        .send(snapshot)
        .await
        .map_err(|_| io::ErrorKind::BrokenPipe.into())
}

pub async fn send_claude_status_snapshot(snapshot: &ClaudeStatusLineSnapshot) -> io::Result<()> {
    let owner = uid();
    send(&endpoint(owner), owner, snapshot).await
}

async fn send(path: &Path, owner: u32, snapshot: &ClaudeStatusLineSnapshot) -> io::Result<()> {
    snapshot
        .validate(now_unix_seconds())
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    let bytes = serde_json::to_vec(snapshot).map_err(|_| io::ErrorKind::InvalidData)?;
    if !(1..=MAX_PIPE_MESSAGE_BYTES).contains(&bytes.len()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let directory = RuntimeDirectory::open(path, owner, false)?;
    let metadata = directory.socket_metadata(path)?;
    if !private_mode(&metadata, owner, 0o600) {
        return Err(denied());
    }
    let mut stream = connect(path).await?;
    verify_peer(&stream, owner)?;
    let connected_metadata = directory.socket_metadata(path)?;
    if Identity::of(&connected_metadata) != Identity::of(&metadata)
        || !private_mode(&connected_metadata, owner, 0o600)
    {
        return Err(denied());
    }
    exchange(&mut stream, &bytes).await
}

async fn exchange(stream: &mut UnixStream, bytes: &[u8]) -> io::Result<()> {
    timeout(IO_TIME, async {
        stream.write_u32_le(bytes.len() as u32).await?;
        stream.write_all(bytes).await?;
        if stream.read_u8().await? != 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir_in(TEMP_ROOT).unwrap();
        fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let path = temp.path().join("claude.sock");
        (temp, path)
    }

    fn snapshot() -> ClaudeStatusLineSnapshot {
        ClaudeStatusLineSnapshot {
            five_hour_remaining_percent: Some(76.5),
            five_hour_reset_at: None,
            weekly_remaining_percent: None,
            weekly_reset_at: None,
            snapshot_at: now_unix_seconds(),
        }
    }

    async fn start(
        path: &Path,
        cancel: &CancellationToken,
    ) -> (
        tokio::task::JoinHandle<io::Result<()>>,
        mpsc::Receiver<ClaudeStatusLineSnapshot>,
    ) {
        let (sender, receiver) = mpsc::channel(4);
        let task = tokio::spawn(run(path.into(), uid(), sender, cancel.clone()));
        timeout(IO_TIME, async {
            while !path.exists() {
                assert!(!task.is_finished(), "listener exited before binding");
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        (task, receiver)
    }

    #[test]
    fn production_path_and_darwin_encoded_length_limit() {
        let path = endpoint(u32::MAX);
        assert_eq!(path, Path::new("/private/tmp/aum-4294967295/claude.sock"));
        assert!(validate_path_length(&path).is_ok());
        assert!(validate_path_length(Path::new(&format!("/{}", "é".repeat(51)))).is_ok());
        assert!(validate_path_length(Path::new(&format!("/a{}", "é".repeat(51)))).is_err());
    }

    #[tokio::test]
    async fn exact_modes_ownership_and_peer_credentials() {
        let (_temp, path) = fixture();
        let (_listener, guard) = bind(path.clone(), uid()).await.unwrap();
        let directory = fs::symlink_metadata(path.parent().unwrap()).unwrap();
        let socket = fs::symlink_metadata(&path).unwrap();
        assert!(private_mode(&directory, uid(), 0o700));
        assert!(private_mode(&socket, uid(), 0o600));
        let other_uid = uid() ^ 1;
        assert!(RuntimeDirectory::open(&path, other_uid, false).is_err());
        assert!(!private_mode(&socket, other_uid, 0o600));
        let client = connect(&path).await.unwrap();
        verify_peer(&client, uid()).unwrap();
        assert_eq!(
            verify_peer(&client, other_uid).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        drop(client);
        drop(guard);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn unsafe_paths_are_rejected_and_preserved() {
        let (_temp, path) = fixture();
        let other = tempfile::tempdir_in(TEMP_ROOT).unwrap();
        let runtime = path.parent().unwrap();
        fs::remove_dir(runtime).unwrap();
        symlink(other.path(), runtime).unwrap();
        assert!(bind(path.clone(), uid()).await.is_err());
        assert!(fs::symlink_metadata(runtime).unwrap().is_symlink());
        fs::remove_file(runtime).unwrap();

        fs::create_dir(runtime).unwrap();
        fs::set_permissions(runtime, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(bind(path.clone(), uid()).await.is_err());
        fs::set_permissions(runtime, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(other.path(), &path).unwrap();
        assert!(bind(path.clone(), uid()).await.is_err());
        assert!(send(&path, uid(), &snapshot()).await.is_err());
        assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
        fs::remove_file(&path).unwrap();

        fs::write(&path, b"preserve").unwrap();
        assert!(bind(path.clone(), uid()).await.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"preserve");
    }

    #[tokio::test]
    async fn active_socket_survives_and_stale_socket_is_recovered() {
        let (_temp, path) = fixture();
        let directory = RuntimeDirectory::open(&path, uid(), true).unwrap();
        let unrelated = UnixListener::bind(&path).unwrap();
        let original = Identity::of(&directory.socket_metadata(&path).unwrap());
        assert_eq!(
            bind(path.clone(), uid()).await.err().unwrap().kind(),
            io::ErrorKind::AddrInUse
        );
        assert!(Identity::of(&directory.socket_metadata(&path).unwrap()) == original);
        drop(unrelated);

        let (_listener, guard) = bind(path.clone(), uid()).await.unwrap();
        assert!(path.exists());
        drop(guard);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn cleanup_preserves_a_replacement_socket() {
        let (_temp, path) = fixture();
        let (_listener, guard) = bind(path.clone(), uid()).await.unwrap();
        let renamed = path.with_file_name("previous.sock");
        fs::rename(&path, &renamed).unwrap();
        let _replacement = UnixListener::bind(&path).unwrap();
        drop(guard);
        assert!(fs::symlink_metadata(&path).unwrap().file_type().is_socket());
    }

    #[tokio::test]
    async fn valid_frames_reach_the_provider_model_and_restart_works() {
        let (_temp, path) = fixture();
        for _ in 0..2 {
            let cancellation = CancellationToken::new();
            let (task, mut receiver) = start(&path, &cancellation).await;
            for _ in 0..3 {
                send(&path, uid(), &snapshot()).await.unwrap();
                let delivered = receiver.recv().await.unwrap();
                assert_eq!(
                    delivered.to_provider_snapshot().limits[0]
                        .primary
                        .as_ref()
                        .unwrap()
                        .remaining_percent(),
                    76.5
                );
            }
            cancellation.cancel();
            task.await.unwrap().unwrap();
            assert!(!path.exists());
        }
    }

    #[tokio::test]
    async fn rejects_invalid_frames_without_publishing() {
        let (_temp, path) = fixture();
        let cancellation = CancellationToken::new();
        let (task, mut receiver) = start(&path, &cancellation).await;
        for (length, data) in [(0, ""), (2049, ""), (2, "{}"), (10, "{}"), (1, "{")] {
            let mut stream = connect(&path).await.unwrap();
            stream.write_u32_le(length).await.unwrap();
            stream.write_all(data.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
            assert_eq!(stream.read_u8().await.unwrap(), 0);
        }
        assert!(receiver.try_recv().is_err());
        cancellation.cancel();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn deadlines_close_stalled_connections_and_bound_a_blocked_write() {
        let (_temp, path) = fixture();
        let cancellation = CancellationToken::new();
        let (task, _receiver) = start(&path, &cancellation).await;
        let mut stalled = connect(&path).await.unwrap();
        stalled.write_all(&[1]).await.unwrap();
        assert_eq!(
            timeout(IO_TIME * 2, stalled.read(&mut [0]))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        cancellation.cancel();
        task.await.unwrap().unwrap();

        let (mut client, _silent_peer) = UnixStream::pair().unwrap();
        assert_eq!(
            exchange(&mut client, b"{}").await.unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        let (mut client, _nonreading_peer) = UnixStream::pair().unwrap();
        let bytes = [0; 4096];
        client.writable().await.unwrap();
        loop {
            // The readiness loop is bounded by the socket's finite send buffer.
            match client.try_write(&bytes) {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => panic!("{error}"),
            }
        }
        assert_eq!(
            exchange(&mut client, b"{}").await.unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }

    #[tokio::test]
    async fn cancellation_drops_an_incomplete_connection_and_removes_socket() {
        let (_temp, path) = fixture();
        let cancellation = CancellationToken::new();
        let (task, mut receiver) = start(&path, &cancellation).await;
        let mut stream = connect(&path).await.unwrap();
        stream.write_u32_le(20).await.unwrap();
        tokio::task::yield_now().await;
        cancellation.cancel();
        timeout(CONNECT_TIME, task).await.unwrap().unwrap().unwrap();
        assert!(!path.exists());
        assert!(receiver.try_recv().is_err());

        let (sender, _receiver) = mpsc::channel(1);
        run(path.clone(), uid(), sender, cancellation)
            .await
            .unwrap();
        assert!(!path.exists());
    }
}
