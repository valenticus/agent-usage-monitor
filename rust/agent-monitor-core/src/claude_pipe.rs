use std::io;

use tokio::sync::mpsc;
#[cfg(windows)]
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

#[cfg(any(windows, test))]
use crate::claude_ipc::MAX_IPC_MESSAGE_BYTES;
#[cfg(windows)]
use crate::claude_ipc::{
    CONNECT_TIME, Refusal, encode_snapshot, exchange_framed_snapshot, now_unix_seconds,
    serve_framed_snapshot,
};
use crate::claude_status_line::ClaudeStatusLineSnapshot;

pub const CLAUDE_PIPE_NAME: &str = r"\\.\pipe\AgentMonitor.ClaudeStatusLine.v1";
/// Test-only override read by the bridge client (never by the AUM listener):
/// lets an integration test use its own pipe instead of a running AUM's.
pub const CLAUDE_PIPE_OVERRIDE_ENV: &str = "AUM_CLAUDE_PIPE_NAME";
/// Every accepted override must start with this prefix, so the override can
/// never point the bridge at the production pipe or an unrelated pipe.
pub const CLAUDE_TEST_PIPE_PREFIX: &str = r"\\.\pipe\AgentMonitor.ClaudeStatusLine.test-";
#[cfg(windows)]
const BUSY_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(20);
#[cfg(test)]
pub const MAX_PIPE_MESSAGE_BYTES: usize = MAX_IPC_MESSAGE_BYTES;

/// Pipe the bridge client connects to. No override → the production pipe.
/// An override must be a test pipe name (prefix plus 1–64 of `[A-Za-z0-9-]`);
/// anything else is rejected rather than silently falling back, so a broken
/// test setup can never deliver to a running AUM.
pub fn resolve_client_pipe_name(override_name: Option<&str>) -> Result<String, &'static str> {
    let Some(name) = override_name else {
        return Ok(CLAUDE_PIPE_NAME.to_string());
    };
    let suffix = name
        .strip_prefix(CLAUDE_TEST_PIPE_PREFIX)
        .ok_or("pipe override is not a test pipe name")?;
    if suffix.is_empty()
        || suffix.len() > 64
        || !suffix
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-')
    {
        return Err("pipe override has an invalid test suffix");
    }
    Ok(name.to_string())
}
#[cfg(test)]
pub fn parse_pipe_message(
    bytes: &[u8],
    now: i64,
) -> Result<ClaudeStatusLineSnapshot, &'static str> {
    crate::claude_ipc::parse_ipc_message(bytes, now).map_err(|_| "invalid message")
}

/// The AUM listener on the production pipe.
#[cfg(windows)]
pub async fn run_claude_status_pipe(
    updates: mpsc::Sender<ClaudeStatusLineSnapshot>,
    cancellation: CancellationToken,
) -> io::Result<()> {
    run_claude_status_pipe_named(CLAUDE_PIPE_NAME, updates, cancellation).await
}

/// The listener on an explicit pipe name (production or test).
#[cfg(windows)]
pub async fn run_claude_status_pipe_named(
    pipe_name: &str,
    updates: mpsc::Sender<ClaudeStatusLineSnapshot>,
    cancellation: CancellationToken,
) -> io::Result<()> {
    let mut first_instance = true;
    loop {
        if cancellation.is_cancelled() {
            return Ok(());
        }
        let mut server = loop {
            match create_pipe_server(pipe_name, first_instance) {
                Ok(server) => break server,
                Err(error) if !first_instance && error.raw_os_error() == Some(231) => {
                    tokio::select! {
                        _ = cancellation.cancelled() => return Ok(()),
                        _ = tokio::time::sleep(std::time::Duration::from_millis(25)) => {}
                    }
                }
                Err(error) => return Err(error),
            }
        };
        first_instance = false;

        let connected = tokio::select! {
            _ = cancellation.cancelled() => return Ok(()),
            result = server.connect() => result,
        };
        if connected.is_err() {
            let _ = server.disconnect();
            continue;
        }

        serve_framed_snapshot(&mut server, &updates, Refusal::AnswerStalled).await;
        let _ = server.disconnect();
        drop(server);
    }
}

#[cfg(windows)]
fn create_pipe_server(
    pipe_name: &str,
    first_instance: bool,
) -> io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    use tokio::net::windows::named_pipe::ServerOptions;

    let (descriptor, mut attributes) = current_user_security_attributes()?;
    let mut options = ServerOptions::new();
    options
        .first_pipe_instance(first_instance)
        .max_instances(1)
        .reject_remote_clients(true)
        .access_inbound(true)
        .access_outbound(true)
        .in_buffer_size(MAX_IPC_MESSAGE_BYTES as u32 + 4)
        .out_buffer_size(1);
    // SAFETY: the security descriptor and SECURITY_ATTRIBUTES remain alive
    // through CreateNamedPipeW; Windows copies the descriptor at creation.
    let server = unsafe {
        options.create_with_security_attributes_raw(
            pipe_name,
            (&mut attributes as *mut windows_sys::Win32::Security::SECURITY_ATTRIBUTES).cast(),
        )
    }?;
    drop(descriptor);
    Ok(server)
}

#[cfg(not(windows))]
pub async fn run_claude_status_pipe(
    _updates: mpsc::Sender<ClaudeStatusLineSnapshot>,
    _cancellation: CancellationToken,
) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Claude named pipes require Windows",
    ))
}

#[cfg(not(windows))]
pub async fn run_claude_status_pipe_named(
    _pipe_name: &str,
    _updates: mpsc::Sender<ClaudeStatusLineSnapshot>,
    _cancellation: CancellationToken,
) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Claude named pipes require Windows",
    ))
}

#[cfg(windows)]
pub async fn send_claude_status_snapshot(snapshot: &ClaudeStatusLineSnapshot) -> io::Result<()> {
    let bytes = encode_snapshot(snapshot, now_unix_seconds())?;
    let pipe_name =
        resolve_client_pipe_name(std::env::var(CLAUDE_PIPE_OVERRIDE_ENV).ok().as_deref())
            .map_err(|reason| io::Error::new(io::ErrorKind::InvalidInput, reason))?;
    send_framed_to_pipe(&pipe_name, &bytes).await
}

#[cfg(windows)]
async fn send_framed_to_pipe(pipe_name: &str, bytes: &[u8]) -> io::Result<()> {
    use tokio::net::windows::named_pipe::ClientOptions;
    use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;

    let mut pipe = timeout(CONNECT_TIME, async {
        // The listener has one instance: while it serves another bridge the
        // open fails with ERROR_PIPE_BUSY, and between two clients the name is
        // briefly absent. Both pass, so retry within the connect budget. A name
        // that was never busy stays "no monitor" without any waiting.
        let mut seen_busy = false;
        loop {
            match ClientOptions::new().open(pipe_name) {
                Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                    seen_busy = true;
                }
                Err(error) if seen_busy && error.kind() == io::ErrorKind::NotFound => {}
                result => return result,
            }
            tokio::time::sleep(BUSY_RETRY_DELAY).await;
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "monitor unavailable"))?
    .map_err(|error| {
        if matches!(error.kind(), io::ErrorKind::NotFound) {
            io::Error::new(io::ErrorKind::NotFound, "monitor unavailable")
        } else {
            error
        }
    })?;
    exchange_framed_snapshot(&mut pipe, bytes).await
}

#[cfg(not(any(windows, target_os = "macos")))]
pub async fn send_claude_status_snapshot(_snapshot: &ClaudeStatusLineSnapshot) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Claude named pipes require Windows",
    ))
}

#[cfg(windows)]
fn current_user_security_attributes() -> io::Result<(
    LocalSecurityDescriptor,
    windows_sys::Win32::Security::SECURITY_ATTRIBUTES,
)> {
    use std::mem::size_of;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token = null_mut();
    // SAFETY: OpenProcessToken writes a process token handle to `token`.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut needed = 0u32;
    // SAFETY: the first query uses a null buffer to get the required size.
    unsafe {
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed);
    }
    if needed == 0 || needed > 16_384 {
        // SAFETY: token is a valid handle returned by OpenProcessToken.
        unsafe { CloseHandle(token) };
        return Err(io::Error::last_os_error());
    }
    let mut aligned = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
    // SAFETY: `aligned` has sufficient size and suitable alignment for TOKEN_USER.
    if unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            aligned.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    } == 0
    {
        unsafe { CloseHandle(token) };
        return Err(io::Error::last_os_error());
    }
    // SAFETY: GetTokenInformation populated the buffer with a TOKEN_USER record.
    let user = unsafe { &*(aligned.as_ptr().cast::<TOKEN_USER>()) };
    let mut sid_text = null_mut();
    // SAFETY: user.User.Sid came from the current process token and is valid.
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut sid_text) } == 0 {
        unsafe { CloseHandle(token) };
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the returned SID string is null terminated and LocalFree-owned.
    let sid = unsafe {
        let mut length = 0usize;
        while *sid_text.add(length) != 0 {
            length += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(sid_text, length))
    };
    unsafe { LocalFree(sid_text.cast()) };
    unsafe { CloseHandle(token) };

    let sddl: Vec<u16> = format!("O:{sid}D:P(A;;GA;;;{sid})\0")
        .encode_utf16()
        .collect();
    let mut descriptor = null_mut();
    // SAFETY: sddl is a null-terminated SDDL string and descriptor is writable.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let security_descriptor = LocalSecurityDescriptor(descriptor);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    Ok((security_descriptor, attributes))
}

#[cfg(windows)]
struct LocalSecurityDescriptor(*mut core::ffi::c_void);

#[cfg(windows)]
impl Drop for LocalSecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: the security descriptor was allocated by the Windows SDDL API.
        unsafe { windows_sys::Win32::Foundation::LocalFree(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CLAUDE_PIPE_NAME, CLAUDE_TEST_PIPE_PREFIX, MAX_PIPE_MESSAGE_BYTES, parse_pipe_message,
        resolve_client_pipe_name,
    };

    #[test]
    fn bridge_uses_the_production_pipe_only_without_an_override() {
        assert_eq!(resolve_client_pipe_name(None).unwrap(), CLAUDE_PIPE_NAME);
        let test_pipe = format!("{CLAUDE_TEST_PIPE_PREFIX}1234-abcDEF");
        assert_eq!(
            resolve_client_pipe_name(Some(&test_pipe)).unwrap(),
            test_pipe
        );
        assert_ne!(test_pipe, CLAUDE_PIPE_NAME);
    }

    #[test]
    fn invalid_overrides_are_rejected_instead_of_falling_back() {
        let too_long = format!("{CLAUDE_TEST_PIPE_PREFIX}{}", "a".repeat(65));
        for invalid in [
            CLAUDE_PIPE_NAME,
            r"\\.\pipe\SomethingElse",
            "",
            CLAUDE_TEST_PIPE_PREFIX,
            r"\\.\pipe\AgentMonitor.ClaudeStatusLine.test-a\b",
            r"\\.\pipe\AgentMonitor.ClaudeStatusLine.test-a b",
            too_long.as_str(),
        ] {
            assert!(
                resolve_client_pipe_name(Some(invalid)).is_err(),
                "accepted {invalid:?}"
            );
        }
    }

    #[test]
    fn accepts_only_bounded_recent_normalized_snapshots() {
        let message = br#"{"five_hour_remaining_percent":73.5,"five_hour_reset_at":1700000100,"weekly_remaining_percent":null,"weekly_reset_at":null,"snapshot_at":1700000000}"#;
        assert!(parse_pipe_message(message, 1_700_000_001).is_ok());
        assert!(parse_pipe_message(&[], 1_700_000_001).is_err());
        assert!(
            parse_pipe_message(&vec![b' '; MAX_PIPE_MESSAGE_BYTES + 1], 1_700_000_001).is_err()
        );
        assert!(parse_pipe_message(
            br#"{"five_hour_remaining_percent":73.5,"five_hour_reset_at":1700000100,"weekly_remaining_percent":null,"weekly_reset_at":null,"snapshot_at":1700000000,"session_id":"not-allowed"}"#,
            1_700_000_001,
        )
        .is_err());
    }

    #[test]
    fn rejects_out_of_range_percentages_and_future_reset_timestamps() {
        for message in [
            br#"{"five_hour_remaining_percent":101,"five_hour_reset_at":null,"weekly_remaining_percent":null,"weekly_reset_at":null,"snapshot_at":1700000000}"#.as_slice(),
            br#"{"five_hour_remaining_percent":null,"five_hour_reset_at":1703000000,"weekly_remaining_percent":null,"weekly_reset_at":null,"snapshot_at":1700000000}"#.as_slice(),
        ] {
            assert!(parse_pipe_message(message, 1_700_000_001).is_err());
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn replies_are_ack_nothing_for_a_bad_frame_and_zero_for_a_stall() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::windows::named_pipe::ClientOptions;
        use tokio_util::sync::CancellationToken;

        let pipe_name = format!("{CLAUDE_TEST_PIPE_PREFIX}{}-invalid", std::process::id());
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let cancel = CancellationToken::new();
        let server_name = pipe_name.clone();
        let server_cancel = cancel.clone();
        let server = tokio::spawn(async move {
            super::run_claude_status_pipe_named(&server_name, tx, server_cancel).await
        });

        let now = crate::claude_ipc::now_unix_seconds();
        let snapshot = crate::claude_status_line::ClaudeStatusLineSnapshot {
            five_hour_remaining_percent: Some(50.0),
            five_hour_reset_at: Some(now + 300),
            weekly_remaining_percent: None,
            weekly_reset_at: None,
            snapshot_at: now,
        };
        let payload = crate::claude_ipc::encode_snapshot(&snapshot, now).unwrap();
        let mut valid = (payload.len() as u32).to_le_bytes().to_vec();
        valid.extend_from_slice(&payload);

        // `None`: the server closes the connection without sending a byte.
        for (case, frame, reply) in [
            ("empty size", 0u32.to_le_bytes().to_vec(), None),
            (
                "oversized",
                (MAX_PIPE_MESSAGE_BYTES as u32 + 1).to_le_bytes().to_vec(),
                None,
            ),
            ("bad JSON", b"\x08\0\0\0not-json".to_vec(), None),
            ("stalled", vec![1], Some(0)),
            ("valid", valid, Some(1)),
        ] {
            let got = tokio::time::timeout(crate::claude_ipc::IO_TIME * 3, async {
                let mut client = loop {
                    match ClientOptions::new().open(&pipe_name) {
                        Ok(client) => break client,
                        Err(_) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                    }
                };
                client.write_all(&frame).await.unwrap();
                let mut byte = [2u8; 1];
                match client.read(&mut byte).await {
                    Ok(0) | Err(_) => None,
                    Ok(_) => Some(byte[0]),
                }
            })
            .await
            .expect(case);
            assert_eq!(got, reply, "{case}");
        }
        assert_eq!(rx.recv().await.unwrap(), snapshot);
        assert!(rx.try_recv().is_err());

        cancel.cancel();
        let _ = server.await;
    }

    /// A client that connects, sends part of a frame and never reads must not
    /// keep the single pipe instance: the next client is served.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_stalled_client_that_never_reads_does_not_hold_the_pipe() {
        use tokio::io::AsyncWriteExt;
        use tokio::net::windows::named_pipe::ClientOptions;
        use tokio_util::sync::CancellationToken;

        let pipe_name = format!("{CLAUDE_TEST_PIPE_PREFIX}{}-stalled", std::process::id());
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let cancel = CancellationToken::new();
        let server_name = pipe_name.clone();
        let server_cancel = cancel.clone();
        let server = tokio::spawn(async move {
            super::run_claude_status_pipe_named(&server_name, tx, server_cancel).await
        });
        let open = || async {
            loop {
                match ClientOptions::new().open(&pipe_name) {
                    Ok(client) => break client,
                    Err(_) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                }
            }
        };
        let limit = crate::claude_ipc::IO_TIME * 3;

        let mut stalled = tokio::time::timeout(limit, open()).await.unwrap();
        stalled.write_all(&[1]).await.unwrap();

        let mut next = tokio::time::timeout(limit, open())
            .await
            .expect("the stalled client still holds the pipe");
        let now = crate::claude_ipc::now_unix_seconds();
        let snapshot = crate::claude_status_line::ClaudeStatusLineSnapshot {
            five_hour_remaining_percent: Some(50.0),
            five_hour_reset_at: Some(now + 300),
            weekly_remaining_percent: None,
            weekly_reset_at: None,
            snapshot_at: now,
        };
        let bytes = crate::claude_ipc::encode_snapshot(&snapshot, now).unwrap();
        crate::claude_ipc::exchange_framed_snapshot(&mut next, &bytes)
            .await
            .unwrap();
        assert_eq!(rx.recv().await.unwrap(), snapshot);

        cancel.cancel();
        let _ = server.await;
        drop(stalled);
    }
}

/// The listener has a single pipe instance, so a second bridge finds it busy.
#[cfg(all(test, windows))]
mod busy_pipe_tests {
    use std::time::{Duration, Instant};

    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    use super::{
        CLAUDE_TEST_PIPE_PREFIX, create_pipe_server, run_claude_status_pipe_named,
        send_framed_to_pipe,
    };
    use crate::claude_ipc::{CONNECT_TIME, encode_snapshot, now_unix_seconds};
    use crate::claude_status_line::ClaudeStatusLineSnapshot;

    fn test_pipe(label: &str) -> String {
        format!("{CLAUDE_TEST_PIPE_PREFIX}{label}-{}", std::process::id())
    }

    fn snapshot() -> ClaudeStatusLineSnapshot {
        ClaudeStatusLineSnapshot {
            five_hour_remaining_percent: Some(73.5),
            five_hour_reset_at: Some(now_unix_seconds() + 300),
            weekly_remaining_percent: None,
            weekly_reset_at: None,
            snapshot_at: now_unix_seconds(),
        }
    }

    async fn occupy(name: &str) -> NamedPipeClient {
        for _ in 0..200 {
            if let Ok(client) = ClientOptions::new().open(name) {
                return client;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("the test listener never appeared");
    }

    #[tokio::test]
    async fn a_busy_listener_is_waited_for_and_then_gets_the_snapshot() {
        let name = test_pipe("busy-then-free");
        let (updates, mut received) = mpsc::channel(2);
        let cancellation = CancellationToken::new();
        let listener = tokio::spawn({
            let (name, cancellation) = (name.clone(), cancellation.clone());
            async move { run_claude_status_pipe_named(&name, updates, cancellation).await }
        });
        let blocker = occupy(&name).await;

        let expected = snapshot();
        let bytes = encode_snapshot(&expected, now_unix_seconds()).unwrap();
        let mut send = std::pin::pin!(send_framed_to_pipe(&name, &bytes));
        // Polled while the pipe is held: still pending means it met the busy
        // pipe and is waiting. Only then is the pipe released.
        tokio::select! {
            biased;
            result = &mut send => panic!("finished while the pipe was busy: {result:?}"),
            () = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
        drop(blocker);
        send.await.unwrap();
        assert_eq!(received.recv().await.unwrap(), expected);

        cancellation.cancel();
        listener.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_missing_listener_is_reported_without_waiting() {
        let name = test_pipe("no-listener");
        let started = Instant::now();
        let error = send_framed_to_pipe(&name, b"{}").await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(started.elapsed() < CONNECT_TIME / 3);
    }

    #[tokio::test]
    async fn a_listener_that_stays_busy_ends_within_the_connect_budget() {
        let name = test_pipe("stays-busy");
        let _server = create_pipe_server(&name, true).unwrap();
        let _blocker = occupy(&name).await;

        let started = Instant::now();
        let error = send_framed_to_pipe(&name, b"{}").await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() >= CONNECT_TIME - Duration::from_millis(50));
        assert!(started.elapsed() < CONNECT_TIME * 3);
    }
}
