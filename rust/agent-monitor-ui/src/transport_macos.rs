//! macOS update transport: one HTTPS GET through the system `curl`.
//!
//! Chosen because it needs **no new crate and no new Objective-C bindings**:
//! `/usr/bin/curl` ships with macOS, validates certificates against the system
//! trust store, honours the system proxy configuration and streams the body.
//! It implements the one-hop `Transport` of the update core and nothing else:
//!
//! * a fixed absolute path (`/usr/bin/curl`), never looked up through `PATH`;
//! * `-q` first: no `.curlrc` can change the behaviour;
//! * `--proto =https`, TLS 1.2 or newer, HTTP/1.1, no `-L`: redirects are
//!   reported, never followed (the core checks every target);
//! * the URL is passed with `--url` as a single argument (no shell, so no
//!   injection), it was validated by the core before;
//! * connect timeout and a minimum speed (stall) limit from the core;
//! * no credentials, cookies or headers beyond `Accept` and a fixed
//!   `User-Agent`; nothing about the user, the machine or the installed
//!   version is sent.
//!
//! The module is plain `std` so its parsing and process handling are tested on
//! every platform; only macOS uses it in production. Not wired into the
//! application yet (updates stay off in 0.4.1).
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};

use agent_usage_monitor_core::update::{Response, Timeouts, Transport, TransportError, UpdateUrl};

const MACOS_CURL: &str = "/usr/bin/curl";
const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_HEAD_LINES: usize = 128;

pub struct CurlTransport {
    curl: PathBuf,
}

impl CurlTransport {
    /// The system curl of macOS.
    pub fn system() -> Self {
        CurlTransport {
            curl: PathBuf::from(MACOS_CURL),
        }
    }

    #[cfg(test)]
    fn with_program(path: PathBuf) -> Self {
        CurlTransport { curl: path }
    }
}

pub(crate) fn arguments(url: &UpdateUrl, timeouts: &Timeouts) -> Vec<String> {
    let seconds = |d: std::time::Duration| d.as_secs().clamp(1, 3600).to_string();
    vec![
        "-q".into(), // must stay first: ignore any curlrc
        "--silent".into(),
        "--include".into(),
        "--proto".into(),
        "=https".into(),
        "--tlsv1.2".into(),
        "--http1.1".into(),
        "--connect-timeout".into(),
        seconds(timeouts.connect),
        "--speed-limit".into(),
        "1".into(),
        "--speed-time".into(),
        seconds(timeouts.read),
        "--user-agent".into(),
        "AgentUsageMonitor-Updater".into(),
        "--header".into(),
        "Accept: */*".into(),
        "--url".into(),
        url.as_str().to_string(),
    ]
}

/// What curl's exit code says about a failed transfer.
pub(crate) fn map_exit_code(code: Option<i32>) -> TransportError {
    match code {
        Some(28) => TransportError::Timeout,
        // SSL connect error, bad certificate, CA problems, peer verification,
        // TLS engine, certificate status.
        Some(35 | 51 | 53 | 54 | 58 | 59 | 60 | 64 | 66 | 77 | 80 | 82 | 83 | 90 | 91) => {
            TransportError::Tls
        }
        _ => TransportError::Offline,
    }
}

/// The parsed head of one response.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Head {
    pub status: u16,
    pub location: Option<String>,
    pub content_length: Option<u64>,
}

/// Reads response heads from `reader` until a final one. Interim answers
/// (`1xx`) and the proxy's `200 Connection established` are skipped.
pub(crate) fn read_head(reader: &mut impl BufRead) -> Result<Head, TransportError> {
    let mut total = 0usize;
    'heads: loop {
        let mut head = Head {
            status: 0,
            location: None,
            content_length: None,
        };
        let mut established = false;
        let mut first = true;
        for _ in 0..MAX_HEAD_LINES {
            let mut line = Vec::new();
            let n = reader
                .read_until(b'\n', &mut line)
                .map_err(|_| TransportError::Offline)?;
            if n == 0 {
                return Err(TransportError::Incomplete);
            }
            total += n;
            if total > MAX_HEAD_BYTES {
                return Err(TransportError::TooLarge);
            }
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end_matches(['\r', '\n']);
            if first {
                first = false;
                let mut parts = text.splitn(3, ' ');
                let version = parts.next().unwrap_or("");
                if !version.starts_with("HTTP/") {
                    return Err(TransportError::Offline);
                }
                head.status = parts
                    .next()
                    .and_then(|code| code.parse().ok())
                    .ok_or(TransportError::Offline)?;
                established = parts.next().is_some_and(|reason| {
                    reason
                        .to_ascii_lowercase()
                        .contains("connection established")
                });
                continue;
            }
            if text.is_empty() {
                if (100..200).contains(&head.status) || (head.status == 200 && established) {
                    continue 'heads;
                }
                return Ok(head);
            }
            if let Some((name, value)) = text.split_once(':') {
                let value = value.trim();
                match name.to_ascii_lowercase().as_str() {
                    "location" => head.location = Some(value.to_string()),
                    "content-length" => head.content_length = value.parse().ok(),
                    _ => {}
                }
            }
        }
        return Err(TransportError::TooLarge);
    }
}

struct Body {
    reader: BufReader<ChildStdout>,
    child: Child,
    finished: bool,
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.reader.read(buf)?;
        if n == 0 && !self.finished {
            self.finished = true;
            let status = self.child.wait()?;
            if !status.success() {
                let kind = match map_exit_code(status.code()) {
                    TransportError::Timeout => std::io::ErrorKind::TimedOut,
                    _ => std::io::ErrorKind::UnexpectedEof,
                };
                return Err(std::io::Error::from(kind));
            }
        }
        Ok(n)
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Transport for CurlTransport {
    fn fetch(&self, url: &UpdateUrl, timeouts: &Timeouts) -> Result<Response, TransportError> {
        let mut child = Command::new(&self.curl)
            .args(arguments(url, timeouts))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| TransportError::Offline)?;
        let stdout = child.stdout.take().ok_or(TransportError::Offline)?;
        let mut reader = BufReader::new(stdout);
        match read_head(&mut reader) {
            Ok(head) => Ok(Response {
                status: head.status,
                location: head.location,
                content_length: head.content_length,
                body: Box::new(Body {
                    reader,
                    child,
                    finished: false,
                }),
            }),
            Err(error) => {
                // No usable answer: report curl's own verdict when it has one.
                let _ = child.kill();
                let status = child.wait().ok();
                let from_exit = status
                    .and_then(|s| s.code())
                    .map(|code| map_exit_code(Some(code)));
                Err(match (error, from_exit) {
                    (TransportError::Incomplete, Some(TransportError::Offline) | None) => {
                        TransportError::Offline
                    }
                    (TransportError::Incomplete, Some(other)) => other,
                    (error, _) => error,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_usage_monitor_core::update::TrustDocument;
    use std::io::Cursor;
    use std::time::Duration;

    fn head(text: &str) -> Result<Head, TransportError> {
        read_head(&mut Cursor::new(text.as_bytes()))
    }

    #[test]
    fn the_command_line_is_locked_down() {
        let url = UpdateUrl::trust_document(TrustDocument::Manifest);
        let args = arguments(
            &url,
            &Timeouts {
                connect: Duration::from_secs(20),
                read: Duration::from_secs(30),
            },
        );
        assert_eq!(args[0], "-q", "no curlrc");
        let joined = args.join(" ");
        for required in [
            "--proto =https",
            "--tlsv1.2",
            "--http1.1",
            "--connect-timeout 20",
            "--speed-time 30",
            "--include",
            "--url https://github.com/",
        ] {
            assert!(joined.contains(required), "{required}: {joined}");
        }
        // Redirects are never followed by curl; no insecure or credential flags.
        for forbidden in [
            "-L",
            "--location",
            "-k",
            "--insecure",
            "--user ",
            "-u ",
            "--cookie",
            "--netrc",
        ] {
            assert!(!args.iter().any(|a| a == forbidden), "{forbidden}");
        }
        assert_eq!(args.last().unwrap(), url.as_str());
    }

    #[test]
    fn heads_are_parsed_and_interim_answers_skipped() {
        let ok =
            head("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Type: x\r\n\r\nhello").unwrap();
        assert_eq!(
            ok,
            Head {
                status: 200,
                location: None,
                content_length: Some(5)
            }
        );
        let redirect = head("HTTP/1.1 302 Found\r\nLocation: https://x/y\r\n\r\n").unwrap();
        assert_eq!(
            (redirect.status, redirect.location.as_deref()),
            (302, Some("https://x/y"))
        );
        // Header names are case-insensitive; a bad length is ignored.
        let odd = head("HTTP/1.1 200 OK\r\nCONTENT-LENGTH: abc\r\nlocation:  /z \r\n\r\n").unwrap();
        assert_eq!(
            (odd.content_length, odd.location.as_deref()),
            (None, Some("/z"))
        );
        // Interim and proxy answers come first.
        let proxied = head(
            "HTTP/1.1 200 Connection established\r\n\r\nHTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\nx",
        )
        .unwrap();
        assert_eq!((proxied.status, proxied.content_length), (200, Some(1)));
    }

    #[test]
    fn malformed_or_endless_heads_fail() {
        assert_eq!(head("").err(), Some(TransportError::Incomplete));
        assert_eq!(
            head("HTTP/1.1 200 OK\r\nContent-Le").err(),
            Some(TransportError::Incomplete)
        );
        assert_eq!(head("garbage\r\n\r\n").err(), Some(TransportError::Offline));
        assert_eq!(
            head("HTTP/1.1 abc\r\n\r\n").err(),
            Some(TransportError::Offline)
        );
        let huge = format!(
            "HTTP/1.1 200 OK\r\nX: {}\r\n\r\n",
            "a".repeat(MAX_HEAD_BYTES)
        );
        assert_eq!(head(&huge).err(), Some(TransportError::TooLarge));
        let many = format!(
            "HTTP/1.1 200 OK\r\n{}\r\n",
            "A: b\r\n".repeat(MAX_HEAD_LINES)
        );
        assert_eq!(head(&many).err(), Some(TransportError::TooLarge));
    }

    #[test]
    fn curl_exit_codes_map_to_the_transport_vocabulary() {
        assert_eq!(map_exit_code(Some(28)), TransportError::Timeout);
        for code in [35, 51, 58, 60, 77, 83] {
            assert_eq!(map_exit_code(Some(code)), TransportError::Tls, "{code}");
        }
        for code in [Some(6), Some(7), Some(56), Some(1), None] {
            assert_eq!(map_exit_code(code), TransportError::Offline, "{code:?}");
        }
    }

    /// Manual smoke test of the real curl against the public release server
    /// (no tokens, no accounts). Never runs in CI:
    /// `cargo test -- --ignored curl_live`.
    #[test]
    #[ignore = "contacts github.com; run manually"]
    fn curl_live_download_follows_the_allow_listed_redirect() {
        use agent_usage_monitor_core::update::{
            CancelFlag, Fetcher, Limits, RELEASE_URL_PREFIX, SystemClock,
        };
        let url = UpdateUrl::release_asset(&format!("{RELEASE_URL_PREFIX}v0.4.1/SHA256SUMS.txt"))
            .unwrap();
        let transport = CurlTransport::with_program(PathBuf::from("curl"));
        let clock = SystemClock::new();
        let cancel = CancelFlag::new();
        let body = Fetcher::new(&transport, &clock, &cancel)
            .get_bytes(
                &url,
                &Limits {
                    max_bytes: 64 * 1024,
                    expected_len: None,
                    budget: Duration::from_secs(30),
                    stall: Duration::from_secs(15),
                },
            )
            .expect("download through curl");
        assert!(String::from_utf8(body).unwrap().contains(".exe"));
    }

    /// The process handling is exercised with a fake `curl` script (POSIX only;
    /// it runs on the macOS CI jobs).
    #[cfg(unix)]
    mod process {
        use super::*;
        use agent_usage_monitor_core::update::{CancelFlag, Fetcher, Limits, SystemClock};
        use std::os::unix::fs::PermissionsExt;

        fn fake_curl(script: &str) -> (tempfile::TempDir, CurlTransport) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("curl");
            std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            (dir, CurlTransport::with_program(path))
        }

        fn limits() -> Limits {
            Limits {
                max_bytes: 1024,
                expected_len: None,
                budget: Duration::from_secs(30),
                stall: Duration::from_secs(10),
            }
        }

        fn get(transport: &CurlTransport) -> Result<Vec<u8>, TransportError> {
            let clock = SystemClock::new();
            let cancel = CancelFlag::new();
            Fetcher::new(transport, &clock, &cancel).get_bytes(
                &UpdateUrl::trust_document(TrustDocument::KeyStatus),
                &limits(),
            )
        }

        #[test]
        fn a_streamed_body_arrives_complete() {
            let (_d, t) =
                fake_curl("printf 'HTTP/1.1 200 OK\\r\\nContent-Length: 5\\r\\n\\r\\nhello'");
            assert_eq!(get(&t).unwrap(), b"hello");
        }

        #[test]
        fn a_redirect_to_the_cdn_is_followed_by_the_core_not_by_curl() {
            let (_d, t) = fake_curl(
                "case \"$*\" in *objects.githubusercontent.com*) printf 'HTTP/1.1 200 OK\\r\\nContent-Length: 2\\r\\n\\r\\nok';; *) printf 'HTTP/1.1 302 Found\\r\\nLocation: https://objects.githubusercontent.com/a\\r\\n\\r\\n';; esac",
            );
            assert_eq!(get(&t).unwrap(), b"ok");
        }

        #[test]
        fn a_failing_curl_is_reported_with_its_reason() {
            let (_d, t) = fake_curl("exit 6");
            assert_eq!(get(&t).err(), Some(TransportError::Offline));
            let (_d, t) = fake_curl("exit 28");
            assert_eq!(get(&t).err(), Some(TransportError::Timeout));
            let (_d, t) = fake_curl("exit 60");
            assert_eq!(get(&t).err(), Some(TransportError::Tls));
            // Dies in the middle of the body.
            let (_d, t) = fake_curl(
                "printf 'HTTP/1.1 200 OK\\r\\nContent-Length: 10\\r\\n\\r\\nabc'; exit 56",
            );
            assert_eq!(get(&t).err(), Some(TransportError::Incomplete));
            // Not runnable at all.
            let t = CurlTransport::with_program(PathBuf::from("/nonexistent/curl"));
            assert_eq!(get(&t).err(), Some(TransportError::Offline));
        }

        #[test]
        fn a_body_larger_than_the_cap_is_stopped() {
            let (_d, t) = fake_curl(
                "printf 'HTTP/1.1 200 OK\\r\\n\\r\\n'; i=0; while [ $i -lt 400 ]; do printf 'xxxxxxxxxx'; i=$((i+1)); done",
            );
            assert_eq!(get(&t).err(), Some(TransportError::TooLarge));
        }
    }
}
