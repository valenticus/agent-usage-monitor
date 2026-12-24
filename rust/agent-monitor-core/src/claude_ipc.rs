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

pub async fn serve_framed_snapshot<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    updates: &mpsc::Sender<ClaudeStatusLineSnapshot>,
) {
    let result = timeout(IO_TIME, async {
        let length = stream.read_u32_le().await? as usize;
        if !(1..=MAX_IPC_MESSAGE_BYTES).contains(&length) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid frame size",
            ));
        }
        let mut bytes = vec![0u8; length];
        stream.read_exact(&mut bytes).await?;
        let snapshot = parse_ipc_message(&bytes, now_unix_seconds())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid snapshot"))?;
        updates
            .send(snapshot)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "receiver closed"))?;
        stream.write_all(&[1]).await?;
        stream.flush().await?;
        Ok::<(), io::Error>(())
    })
    .await;

    if !matches!(result, Ok(Ok(()))) {
        let _ = stream.write_all(&[0]).await;
        let _ = stream.flush().await;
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
            serve_framed_snapshot(&mut server, &tx).await;
        });
        exchange_framed_snapshot(&mut client, &bytes).await.unwrap();
        serve.await.unwrap();
        assert_eq!(rx.recv().await.unwrap(), snapshot);
    }

    #[tokio::test]
    async fn framed_server_sends_nack_for_oversized_and_malformed_frames() {
        for payload in [
            vec![b'x'; MAX_IPC_MESSAGE_BYTES + 1],
            b"not-json".to_vec(),
            br#"{"five_hour_remaining_percent":73.5,"five_hour_reset_at":null,"weekly_remaining_percent":null,"weekly_reset_at":null,"snapshot_at":1700000000,"session_id":"forbidden"}"#.to_vec(),
        ] {
            let (mut client, mut server) = tokio::io::duplex(4096);
            let (tx, mut rx) = mpsc::channel(2);
            let serve = tokio::spawn(async move {
                serve_framed_snapshot(&mut server, &tx).await;
            });
            let err = exchange_framed_snapshot(&mut client, &payload)
                .await
                .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            serve.await.unwrap();
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn parse_ipc_message_rejects_empty_and_oversized() {
        assert!(parse_ipc_message(&[], 1_700_000_001).is_err());
        assert!(parse_ipc_message(&vec![b' '; MAX_IPC_MESSAGE_BYTES + 1], 1_700_000_001).is_err());
    }
}
