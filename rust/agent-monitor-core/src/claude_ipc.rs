//! Shared framed IPC protocol for the Claude Code status-line bridge.
//!
//! Frame layout: `[u32 LE byte length (1..=2048)][JSON snapshot][1-byte ACK]`.
//! Transport security (Windows named-pipe SDDL vs Darwin Unix socket directory,
//! ACL, flock, and `getpeereid`) stays in `claude_pipe.rs` / `claude_socket.rs`.

use std::io;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::claude_status_line::ClaudeStatusLineSnapshot;
use crate::models::ProviderError;

pub const MAX_IPC_MESSAGE_BYTES: usize = 2_048;
pub const CONNECT_TIME: Duration = Duration::from_millis(750);
pub const IO_TIME: Duration = Duration::from_secs(2);

pub fn now_unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

pub fn parse_ipc_message(
    bytes: &[u8],
    now: i64,
) -> Result<ClaudeStatusLineSnapshot, ProviderError> {
    if bytes.is_empty() || bytes.len() > MAX_IPC_MESSAGE_BYTES {
        return Err(ProviderError {
            code: "invalid_claude_pipe_message".into(),
            message: "Claude status-line IPC message size was invalid".into(),
        });
    }
    let snapshot: ClaudeStatusLineSnapshot =
        serde_json::from_slice(bytes).map_err(|_| ProviderError {
            code: "invalid_claude_pipe_message".into(),
            message: "Claude status-line IPC message was malformed".into(),
        })?;
    snapshot.validate(now)?;
    Ok(snapshot)
}

pub fn encode_snapshot(snapshot: &ClaudeStatusLineSnapshot, now: i64) -> io::Result<Vec<u8>> {
    snapshot
        .validate(now)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid status-line data"))?;
    let bytes = serde_json::to_vec(snapshot)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "status-line encoding failed"))?;
    if bytes.is_empty() || bytes.len() > MAX_IPC_MESSAGE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "message too large",
        ));
    }
    Ok(bytes)
}

/// Which refusal gets a 0 byte. The two transports have always differed, and
/// an installed bridge may talk to either behaviour.
#[cfg_attr(not(test), allow(dead_code))] // each platform uses one variant
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Darwin socket: a rejected frame gets 0 within the deadline; a stalled
    /// client is dropped without a reply.
    AnswerRejected,
    /// Windows pipe: a rejected frame is dropped without a reply; a stalled
    /// client gets 0.
    AnswerStalled,
}

async fn receive_snapshot<S: AsyncRead + Unpin>(
    stream: &mut S,
    updates: &mpsc::Sender<ClaudeStatusLineSnapshot>,
) -> io::Result<()> {
    let length = stream.read_u32_le().await? as usize;
    if !(1..=MAX_IPC_MESSAGE_BYTES).contains(&length) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0u8; length];
    stream.read_exact(&mut bytes).await?;
    let snapshot = parse_ipc_message(&bytes, now_unix_seconds())
        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
    updates
        .send(snapshot)
        .await
        .map_err(|_| io::ErrorKind::BrokenPipe.into())
}

/// Serves one client. Returns within [`IO_TIME`] whatever the client does.
pub async fn serve_framed_snapshot<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    updates: &mpsc::Sender<ClaudeStatusLineSnapshot>,
    refusal: Refusal,
) {
    let served = timeout(IO_TIME, async {
        let accepted = receive_snapshot(stream, updates).await.is_ok();
        if accepted || refusal == Refusal::AnswerRejected {
            stream.write_all(&[u8::from(accepted)]).await?;
            stream.flush().await?;
        }
        Ok::<(), io::Error>(())
    })
    .await;

    if served.is_err() && refusal == Refusal::AnswerStalled {
        // The deadline has passed, so this is a single non-blocking attempt:
        // `timeout` polls the write once before it looks at the zero budget.
        let _ = timeout(Duration::ZERO, stream.write_all(&[0])).await;
    }
}

pub async fn exchange_framed_snapshot<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    bytes: &[u8],
) -> io::Result<()> {
    timeout(IO_TIME, async {
        stream.write_u32_le(bytes.len() as u32).await?;
        stream.write_all(bytes).await?;
        stream.flush().await?;
        let ack = stream.read_u8().await?;
        if ack != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pipe rejected snapshot",
            ));
        }
        Ok(())
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "pipe response timed out"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_snapshot() -> ClaudeStatusLineSnapshot {
        ClaudeStatusLineSnapshot {
            five_hour_remaining_percent: Some(73.5),
            five_hour_reset_at: Some(now_unix_seconds() + 300),
            weekly_remaining_percent: None,
            weekly_reset_at: None,
            snapshot_at: now_unix_seconds(),
        }
    }

    #[tokio::test]
    async fn framed_round_trip_accepts_valid_snapshot() {
        let (mut client, mut server) = tokio::io::duplex(4096);
        let (tx, mut rx) = mpsc::channel(2);
        let snapshot = valid_snapshot();
        let bytes = encode_snapshot(&snapshot, now_unix_seconds()).unwrap();

        let serve = tokio::spawn(async move {
            serve_framed_snapshot(&mut server, &tx, Refusal::AnswerStalled).await;
        });
        exchange_framed_snapshot(&mut client, &bytes).await.unwrap();
        serve.await.unwrap();
        assert_eq!(rx.recv().await.unwrap(), snapshot);
    }

    #[tokio::test]
    async fn rejected_frames_are_answered_on_the_socket_only() {
        let framed = |payload: &[u8]| {
            let mut frame = (payload.len() as u32).to_le_bytes().to_vec();
            frame.extend_from_slice(payload);
            frame
        };
        for frame in [
            0u32.to_le_bytes().to_vec(),
            (MAX_IPC_MESSAGE_BYTES as u32 + 1).to_le_bytes().to_vec(),
            framed(b"not-json"),
            framed(br#"{"five_hour_remaining_percent":73.5,"five_hour_reset_at":null,"weekly_remaining_percent":null,"weekly_reset_at":null,"snapshot_at":1700000000,"session_id":"forbidden"}"#),
        ] {
            for (refusal, reply) in [
                (Refusal::AnswerRejected, &[0u8][..]),
                (Refusal::AnswerStalled, &[][..]),
            ] {
                let (mut client, mut server) = tokio::io::duplex(4096);
                let (tx, mut rx) = mpsc::channel(2);
                client.write_all(&frame).await.unwrap();
                serve_framed_snapshot(&mut server, &tx, refusal).await;
                drop(server);
                let mut got = Vec::new();
                client.read_to_end(&mut got).await.unwrap();
                assert_eq!(got, reply, "{refusal:?} {frame:?}");
                assert!(rx.try_recv().is_err());
            }
        }
    }

    #[tokio::test]
    async fn a_stalled_client_is_answered_on_the_pipe_only() {
        for (refusal, reply) in [
            (Refusal::AnswerRejected, &[][..]),
            (Refusal::AnswerStalled, &[0u8][..]),
        ] {
            let (mut client, mut server) = tokio::io::duplex(64);
            let (tx, _rx) = mpsc::channel(2);
            client.write_all(&[1]).await.unwrap();
            serve_framed_snapshot(&mut server, &tx, refusal).await;
            drop(server);
            let mut got = Vec::new();
            client.read_to_end(&mut got).await.unwrap();
            assert_eq!(got, reply, "{refusal:?}");
        }
    }

    #[tokio::test]
    async fn a_reply_that_cannot_be_written_never_holds_the_server_past_the_deadline() {
        // A one-byte buffer that the client never drains: every reply would block.
        // A stalled client (nothing sent), a bad size and bad JSON.
        for frame in [&[][..], &[0, 0, 0, 0], b"\x08\0\0\0not-json"] {
            for refusal in [Refusal::AnswerRejected, Refusal::AnswerStalled] {
                let (mut client, server) = tokio::io::duplex(64);
                let (mut full_read, mut full_write) = tokio::io::duplex(1);
                full_write.write_all(&[9]).await.unwrap();
                let (reader, _unused) = tokio::io::split(server);
                let mut stream = tokio::io::join(reader, full_write);
                let (tx, _rx) = mpsc::channel(2);
                client.write_all(frame).await.unwrap();
                timeout(
                    IO_TIME + Duration::from_millis(500),
                    serve_framed_snapshot(&mut stream, &tx, refusal),
                )
                .await
                .unwrap_or_else(|_| panic!("{refusal:?} blocked on {frame:?}"));
                drop(stream);
                let mut got = Vec::new();
                full_read.read_to_end(&mut got).await.unwrap();
                assert_eq!(got, [9]);
            }
        }
    }

    #[test]
    fn parse_ipc_message_accepts_only_bounded_sizes_and_values() {
        let valid = br#"{"five_hour_remaining_percent":73.5,"five_hour_reset_at":1700000100,"weekly_remaining_percent":null,"weekly_reset_at":null,"snapshot_at":1700000000}"#;
        assert!(parse_ipc_message(valid, 1_700_000_001).is_ok());
        assert!(parse_ipc_message(&[], 1_700_000_001).is_err());
        let oversized = vec![b' '; crate::claude_pipe::MAX_PIPE_MESSAGE_BYTES + 1];
        assert!(parse_ipc_message(&oversized, 1_700_000_001).is_err());
        // An out-of-range percentage and a reset time too far in the future.
        for message in [
            br#"{"five_hour_remaining_percent":101,"five_hour_reset_at":null,"weekly_remaining_percent":null,"weekly_reset_at":null,"snapshot_at":1700000000}"#.as_slice(),
            br#"{"five_hour_remaining_percent":null,"five_hour_reset_at":1703000000,"weekly_remaining_percent":null,"weekly_reset_at":null,"snapshot_at":1700000000}"#.as_slice(),
        ] {
            assert!(parse_ipc_message(message, 1_700_000_001).is_err());
        }
    }
}
