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
//! * connect timeout, a minimum speed (stall) limit **and `--max-time` from the
//!   remaining budget** of the core;
//! * an **external hard deadline and cancellation**: a watchdog thread kills
//!   the child at `total` (plus a short grace) or as soon as the cancel flag is
//!   set, even while `read_head` is blocked on the header, and the child is
//!   always killed and reaped when the response is dropped or fails;
//! * no credentials, cookies or headers beyond `Accept` and a fixed
//!   `User-Agent`; nothing about the user, the machine or the installed
//!   version is sent.
//!
//! The module is plain `std` so its parsing and process handling are tested on
//! every platform; only macOS uses it in production. Used by the update
//! service on macOS Direct Download installs.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use agent_usage_monitor_core::update::{Response, Timeouts, Transport, TransportError, UpdateUrl};

const MACOS_CURL: &str = "/usr/bin/curl";
const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_HEAD_LINES: usize = 128;
/// curl's own `--max-time` fires first; the watchdog is the hard backstop.
const WATCHDOG_GRACE: Duration = Duration::from_millis(1500);
const WATCHDOG_POLL: Duration = Duration::from_millis(20);

/// Updater QA diagnostics (the `macos-qa` feature only; never in a distribution
/// build). curl's stderr is captured in a private temporary file and, for a
/// failed request, logged once to the app's stderr together with the document
/// name, the stage and curl's exit code. Behaviour, retries and error mapping
/// are unchanged.
#[cfg(feature = "macos-qa")]
mod qa_diag {
    use std::process::Stdio;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    pub(super) struct Capture {
        path: std::path::PathBuf,
        document: String,
    }

    impl Capture {
        /// The capture and the `Stdio` to give curl; `None` falls back to null.
        pub(super) fn new(url: &str) -> (Option<Capture>, Stdio) {
            let path = std::env::temp_dir().join(format!(
                "aum-qa-curl-{}-{}.stderr",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            let file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path);
            match file {
                Ok(file) => {
                    // Only the last path segment: no query, no host data.
                    let document = url
                        .split(['?', '#'])
                        .next()
                        .and_then(|u| u.rsplit('/').next())
                        .unwrap_or("?")
                        .chars()
                        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
                        .take(80)
                        .collect();
                    (Some(Capture { path, document }), Stdio::from(file))
                }
                Err(_) => (None, Stdio::null()),
            }
        }

        pub(super) fn report(&self, stage: &str, cause: &str, exit_code: Option<i32>) {
            let raw = std::fs::read(&self.path).unwrap_or_default();
            let text = String::from_utf8_lossy(&raw[..raw.len().min(1024)]);
            let home = std::env::var("HOME").unwrap_or_default();
            let mut clean: String = text
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            if !home.is_empty() {
                clean = clean.replace(&home, "~");
            }
            let clean: String = clean.split_whitespace().collect::<Vec<_>>().join(" ");
            eprintln!(
                "MACOS_UPDATE_QA_CURL: document={} stage={stage} cause={cause} curl_exit={} stderr=\"{}\"",
                self.document,
                exit_code.map_or("none".to_string(), |code| code.to_string()),
                clean.chars().take(400).collect::<String>()
            );
        }
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

type Launcher = Box<dyn Fn(&[String]) -> Command + Send + Sync>;

pub struct CurlTransport {
    launcher: Launcher,
}

impl CurlTransport {
    /// The system curl of macOS.
    pub fn system() -> Self {
        Self::with_program(PathBuf::from(MACOS_CURL))
    }

    fn with_program(path: PathBuf) -> Self {
        CurlTransport {
            launcher: Box::new(move |args| {
                let mut command = Command::new(&path);
                command.args(args);
                command
            }),
        }
    }

    /// A stand-in process for the watchdog tests (receives the real arguments).
    #[cfg(test)]
    fn with_command(launcher: impl Fn(&[String]) -> Command + Send + Sync + 'static) -> Self {
        CurlTransport {
            launcher: Box::new(launcher),
        }
    }
}

/// Whole seconds, rounded up, at least one: curl cannot take less.
fn ceil_seconds(duration: Duration) -> u64 {
    (duration.as_secs() + u64::from(duration.subsec_nanos() > 0)).clamp(1, 24 * 3600)
}

pub(crate) fn arguments(url: &UpdateUrl, timeouts: &Timeouts) -> Vec<String> {
    let seconds = |d: Duration| d.as_secs().clamp(1, 3600).to_string();
    #[allow(
        unused_mut,
        reason = "the macos-qa build appends its local TLS options"
    )]
    let mut args = vec![
        "-q".into(), // must stay first: ignore any curlrc
        "--silent".into(),
        "--include".into(),
        "--proto".into(),
        "=https".into(),
        "--tlsv1.2".into(),
        "--http1.1".into(),
        "--connect-timeout".into(),
        seconds(timeouts.connect),
        // The whole transfer, from what is left of the core's budget.
        "--max-time".into(),
        ceil_seconds(timeouts.total).to_string(),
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
    ];
    // QA diagnostics only: let curl explain a failure on the captured stderr.
    #[cfg(feature = "macos-qa")]
    args.insert(2, "--show-error".into());
    #[cfg(feature = "macos-qa")]
    if url
        .as_str()
        .starts_with("https://aum-update-qa.local:8443/")
    {
        // QA builds trust only the explicitly compiled private test CA and
        // route only this exact host to loopback. Curl still verifies both
        // the certificate chain and the DNS name; no TLS verification is
        // disabled and production URLs never receive these options.
        let ca_file = option_env!("AUM_MACOS_QA_CA_FILE")
            .expect("macos-qa builds require AUM_MACOS_QA_CA_FILE at compile time");
        args.extend([
            "--cacert".into(),
            ca_file.into(),
            "--resolve".into(),
            "aum-update-qa.local:8443:127.0.0.1".into(),
        ]);
    }
    args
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

const CAUSE_NONE: u8 = 0;
const CAUSE_TIMEOUT: u8 = 1;
const CAUSE_CANCELLED: u8 = 2;

struct Shared {
    child: Mutex<Child>,
    done: AtomicBool,
    cause: AtomicU8,
}

impl Shared {
    fn kill(&self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
        }
    }

    /// Never blocks while holding the lock, so the watchdog can always kill.
    fn try_status(&self) -> Option<std::process::ExitStatus> {
        self.child
            .lock()
            .ok()
            .and_then(|mut c| c.try_wait().ok().flatten())
    }
}

/// Owns the child and the watchdog thread. Dropping it kills (if still
/// running) and reaps the child and joins the watchdog.
struct Guard {
    shared: Arc<Shared>,
    watchdog: Option<JoinHandle<()>>,
}

impl Guard {
    fn start(child: Child, timeouts: &Timeouts) -> Guard {
        let shared = Arc::new(Shared {
            child: Mutex::new(child),
            done: AtomicBool::new(false),
            cause: AtomicU8::new(CAUSE_NONE),
        });
        let deadline = Instant::now() + timeouts.total + WATCHDOG_GRACE;
        let cancel = timeouts.cancel.clone();
        let watched = Arc::clone(&shared);
        let watchdog = std::thread::spawn(move || {
            loop {
                if watched.done.load(Ordering::SeqCst) {
                    return;
                }
                if cancel.is_cancelled() {
                    watched.cause.store(CAUSE_CANCELLED, Ordering::SeqCst);
                    watched.kill();
                    return;
                }
                if Instant::now() >= deadline {
                    watched.cause.store(CAUSE_TIMEOUT, Ordering::SeqCst);
                    watched.kill();
                    return;
                }
                std::thread::sleep(WATCHDOG_POLL);
            }
        });
        Guard {
            shared,
            watchdog: Some(watchdog),
        }
    }

    fn cause(&self) -> u8 {
        self.shared.cause.load(Ordering::SeqCst)
    }

    /// Kills the child if it still runs and returns its exit status.
    fn kill_and_wait(&self) -> Option<std::process::ExitStatus> {
        self.shared.kill();
        self.shared
            .child
            .lock()
            .ok()
            .and_then(|mut c| c.wait().ok())
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.shared.done.store(true, Ordering::SeqCst);
        if self.shared.try_status().is_none() {
            self.kill_and_wait();
        }
        if let Some(watchdog) = self.watchdog.take() {
            let _ = watchdog.join();
        }
    }
}

struct Body {
    reader: BufReader<ChildStdout>,
    guard: Guard,
    finished: bool,
    #[cfg(feature = "macos-qa")]
    diag: Option<qa_diag::Capture>,
}

impl Body {
    /// What a failure of the child means, given why (if at all) we killed it.
    fn killed_error(&self) -> Option<std::io::Error> {
        match self.guard.cause() {
            // The core sees the flag on its next check and reports Cancelled.
            CAUSE_CANCELLED => Some(std::io::Error::from(std::io::ErrorKind::Interrupted)),
            CAUSE_TIMEOUT => Some(std::io::Error::from(std::io::ErrorKind::TimedOut)),
            _ => None,
        }
    }

    fn exit_status(&self) -> std::process::ExitStatus {
        // The watchdog kills at the deadline, so this ends.
        loop {
            if let Some(status) = self.guard.shared.try_status() {
                return status;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = match self.reader.read(buf) {
            Ok(n) => n,
            Err(error) => return Err(self.killed_error().unwrap_or(error)),
        };
        if n == 0 && !self.finished {
            self.finished = true;
            let status = self.exit_status();
            if let Some(error) = self.killed_error() {
                return Err(error);
            }
            if !status.success() {
                #[cfg(feature = "macos-qa")]
                if let Some(diag) = &self.diag {
                    diag.report("body", "curl exited unsuccessfully", status.code());
                }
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

impl Transport for CurlTransport {
    fn fetch(&self, url: &UpdateUrl, timeouts: &Timeouts) -> Result<Response, TransportError> {
        if timeouts.cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        #[cfg(feature = "macos-qa")]
        let (diag, stderr) = qa_diag::Capture::new(url.as_str());
        #[cfg(not(feature = "macos-qa"))]
        let stderr = Stdio::null();
        let mut child = (self.launcher)(&arguments(url, timeouts))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .map_err(|_error| {
                #[cfg(feature = "macos-qa")]
                if let Some(diag) = &diag {
                    diag.report("spawn", &_error.to_string(), None);
                }
                TransportError::Offline
            })?;
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(TransportError::Offline);
        };
        let guard = Guard::start(child, timeouts);
        let mut reader = BufReader::new(stdout);
        // The head read blocks; the watchdog ends it by killing the child.
        match read_head(&mut reader) {
            Ok(head) => Ok(Response {
                status: head.status,
                location: head.location,
                content_length: head.content_length,
                body: Box::new(Body {
                    reader,
                    guard,
                    finished: false,
                    #[cfg(feature = "macos-qa")]
                    diag,
                }),
            }),
            Err(error) => {
                match guard.cause() {
                    CAUSE_CANCELLED => return Err(TransportError::Cancelled),
                    CAUSE_TIMEOUT => return Err(TransportError::Timeout),
                    _ => {}
                }
                // No usable answer: report curl's own verdict when it has one.
                let status = guard.kill_and_wait();
                match guard.cause() {
                    CAUSE_CANCELLED => return Err(TransportError::Cancelled),
                    CAUSE_TIMEOUT => return Err(TransportError::Timeout),
                    _ => {}
                }
                #[cfg(feature = "macos-qa")]
                if let Some(diag) = &diag {
                    diag.report("head", &format!("{error:?}"), status.and_then(|s| s.code()));
                }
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
    use agent_usage_monitor_core::update::{CancelFlag, TrustDocument};
    use std::io::Cursor;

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
                total: Duration::from_millis(7200),
                cancel: CancelFlag::new(),
            },
        );
        assert_eq!(args[0], "-q", "no curlrc");
        let joined = args.join(" ");
        for required in [
            // Rounded up from the remaining budget.
            "--max-time 8",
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
    fn the_max_time_is_the_remaining_budget_rounded_up() {
        let url = UpdateUrl::trust_document(TrustDocument::Manifest);
        let max_time = |total: Duration| {
            let args = arguments(
                &url,
                &Timeouts {
                    connect: Duration::from_secs(5),
                    read: Duration::from_secs(5),
                    total,
                    cancel: CancelFlag::new(),
                },
            );
            let at = args.iter().position(|a| a == "--max-time").unwrap();
            args[at + 1].clone()
        };
        assert_eq!(max_time(Duration::from_secs(20)), "20");
        assert_eq!(max_time(Duration::from_millis(12_001)), "13");
        assert_eq!(max_time(Duration::from_millis(1)), "1");
        assert_eq!(max_time(Duration::ZERO), "1");
        assert_eq!(max_time(Duration::from_secs(10 * 3600)), "36000");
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

    /// Deadline, cancellation and cleanup, with a stand-in process that behaves
    /// like a stalled curl. Runs on every platform (PowerShell on Windows, `sh`
    /// elsewhere), so the Windows CI job covers the same logic as the macOS one.
    mod watchdog {
        use super::*;
        use agent_usage_monitor_core::update::{Fetcher, Limits, SystemClock};
        use std::time::Instant;

        /// Waits `delay` seconds, prints `output` (with real `\r\n`), then
        /// stays alive for a minute, like a transfer that stalled.
        fn sleeper(output: &str, delay: u32) -> Command {
            #[cfg(windows)]
            {
                let text = output.replace("\r\n", "`r`n");
                let script = format!(
                    "Start-Sleep {delay}; [Console]::Out.Write(\"{text}\"); [Console]::Out.Flush(); Start-Sleep 60"
                );
                let mut command = Command::new("powershell");
                command.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
                command
            }
            #[cfg(not(windows))]
            {
                let text = output.replace('\r', "\\r").replace('\n', "\\n");
                let script = format!("sleep {delay}; printf '{text}'; exec sleep 60");
                let mut command = Command::new("sh");
                command.args(["-c", &script]);
                command
            }
        }

        fn limits(budget: Duration) -> Limits {
            Limits {
                max_bytes: 1024,
                expected_len: None,
                budget,
                stall: Duration::from_secs(60),
            }
        }

        const HEAD_AND_START: &str = "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc";

        fn fetch(
            transport: &CurlTransport,
            cancel: &CancelFlag,
            budget: Duration,
        ) -> (Result<Vec<u8>, TransportError>, Duration) {
            let clock = SystemClock::new();
            let started = Instant::now();
            let result = Fetcher::new(transport, &clock, cancel).get_bytes(
                &UpdateUrl::trust_document(TrustDocument::KeyStatus),
                &limits(budget),
            );
            (result, started.elapsed())
        }

        #[test]
        fn slow_headers_end_at_the_deadline() {
            let transport = CurlTransport::with_command(|_| sleeper("", 0));
            let (result, elapsed) = fetch(&transport, &CancelFlag::new(), Duration::from_secs(1));
            assert_eq!(result.err(), Some(TransportError::Timeout));
            assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
        }

        #[test]
        fn a_transfer_that_hangs_in_the_body_ends_at_the_deadline() {
            let transport = CurlTransport::with_command(|_| sleeper(HEAD_AND_START, 0));
            let (result, elapsed) = fetch(&transport, &CancelFlag::new(), Duration::from_secs(2));
            assert_eq!(result.err(), Some(TransportError::Timeout));
            assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
        }

        #[test]
        fn cancelling_while_the_header_is_being_read_stops_at_once() {
            let transport = CurlTransport::with_command(|_| sleeper("", 0));
            let cancel = CancelFlag::new();
            let trigger = cancel.clone();
            let canceller = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                trigger.cancel();
            });
            let (result, elapsed) = fetch(&transport, &cancel, Duration::from_secs(60));
            canceller.join().unwrap();
            assert_eq!(result.err(), Some(TransportError::Cancelled));
            assert!(elapsed < Duration::from_secs(15), "{elapsed:?}");
        }

        #[test]
        fn cancelling_in_the_middle_of_the_body_stops_at_once() {
            let transport = CurlTransport::with_command(|_| sleeper(HEAD_AND_START, 0));
            let cancel = CancelFlag::new();
            let trigger = cancel.clone();
            let canceller = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(2));
                trigger.cancel();
            });
            let (result, elapsed) = fetch(&transport, &cancel, Duration::from_secs(60));
            canceller.join().unwrap();
            assert_eq!(result.err(), Some(TransportError::Cancelled));
            assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
        }

        #[test]
        fn a_cancelled_flag_starts_no_process_at_all() {
            let started = Arc::new(AtomicBool::new(false));
            let seen = Arc::clone(&started);
            let transport = CurlTransport::with_command(move |_| {
                seen.store(true, Ordering::SeqCst);
                sleeper("", 0)
            });
            let cancel = CancelFlag::new();
            cancel.cancel();
            let (result, _) = fetch(&transport, &cancel, Duration::from_secs(30));
            assert_eq!(result.err(), Some(TransportError::Cancelled));
            assert!(!started.load(Ordering::SeqCst));
        }

        #[test]
        fn every_redirect_hop_gets_only_what_is_left_of_the_budget() {
            let max_times = Arc::new(Mutex::new(Vec::<u64>::new()));
            let log = Arc::clone(&max_times);
            let transport = CurlTransport::with_command(move |args| {
                let at = args.iter().position(|a| a == "--max-time").unwrap();
                log.lock().unwrap().push(args[at + 1].parse().unwrap());
                if args
                    .last()
                    .unwrap()
                    .contains("objects.githubusercontent.com")
                {
                    // The second hop stalls.
                    sleeper("", 0)
                } else {
                    // The first answers after a second with a redirect.
                    sleeper(
                        "HTTP/1.1 302 Found\r\nLocation: https://objects.githubusercontent.com/a\r\n\r\n",
                        1,
                    )
                }
            });
            let (result, elapsed) = fetch(&transport, &CancelFlag::new(), Duration::from_secs(5));
            assert_eq!(result.err(), Some(TransportError::Timeout));
            let times = max_times.lock().unwrap().clone();
            assert_eq!(times.len(), 2, "{times:?}");
            assert_eq!(times[0], 5);
            assert!(times[1] < times[0], "the second hop got less: {times:?}");
            // Total never exceeds the budget by more than the grace and slack.
            assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
        }

        #[test]
        fn dropping_the_guard_kills_and_reaps_the_child() {
            let child = sleeper("", 0)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let timeouts = Timeouts {
                connect: Duration::from_secs(5),
                read: Duration::from_secs(5),
                total: Duration::from_secs(60),
                cancel: CancelFlag::new(),
            };
            let guard = Guard::start(child, &timeouts);
            let shared = Arc::clone(&guard.shared);
            assert!(shared.try_status().is_none(), "still running");
            drop(guard);
            assert!(shared.try_status().is_some(), "killed and reaped");
        }

        #[test]
        fn the_watchdog_kills_the_child_when_the_flag_is_set() {
            let child = sleeper("", 0)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let cancel = CancelFlag::new();
            let timeouts = Timeouts {
                connect: Duration::from_secs(5),
                read: Duration::from_secs(5),
                total: Duration::from_secs(60),
                cancel: cancel.clone(),
            };
            let guard = Guard::start(child, &timeouts);
            cancel.cancel();
            let started = Instant::now();
            while guard.shared.try_status().is_none() {
                assert!(started.elapsed() < Duration::from_secs(10), "not killed");
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(guard.cause(), CAUSE_CANCELLED);
        }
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
