//! Network transport contract of the updater (platform-independent part).
//!
//! The platform adapters (WinHTTP on Windows, the system `curl` on macOS; UI
//! crate) implement the one-hop [`Transport`] trait and nothing else. They
//! never follow redirects. Everything that decides what is allowed lives here
//! and is the same on every platform:
//!
//! * **URLs**: HTTPS only, no user info, no explicit port, no fragment, no
//!   encoded or relative path tricks, and only allow-listed hosts
//!   ([`UpdateUrl`]). The first request goes to `github.com` release downloads
//!   (never the GitHub API); redirects may additionally reach the two release
//!   CDN hosts.
//! * **Redirects**: followed by [`Fetcher`] one hop at a time, at most
//!   [`MAX_REDIRECTS`], each target validated again.
//! * **Limits**: a hard byte cap per response, an optional exact expected
//!   length, an overall budget and a stall limit, all measured with the
//!   injected [`Clock`]; cancellation is checked between reads.
//! * **TLS**: certificate and host validation is the operating system's (the
//!   adapters must not weaken it); an adapter reports failures as
//!   [`TransportError::Tls`].
//!
//! Nothing here touches the network itself, so every rule is tested with an
//! in-memory transport.

use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::clock::Clock;
use super::manifest::RELEASE_URL_PREFIX;

/// Hosts a first request may go to.
pub const REQUEST_HOSTS: &[&str] = &["github.com"];
/// Hosts a redirect may lead to (release downloads are served from a CDN).
pub const REDIRECT_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
/// Where the signed documents of the latest release are published.
pub const LATEST_DOWNLOAD_PREFIX: &str =
    "https://github.com/valenticus/agent-usage-monitor/releases/latest/download/";
#[cfg(feature = "macos-qa")]
pub const MACOS_QA_DOWNLOAD_PREFIX: &str = "https://aum-update-qa.local:8443/";
pub const MAX_REDIRECTS: usize = 5;
const MAX_URL_BYTES: usize = 4096;
const READ_CHUNK: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    /// No connection (offline, DNS, refused, unreachable).
    Offline,
    /// A connect, read, stall or overall deadline passed.
    Timeout,
    /// Certificate, host name or protocol validation failed.
    Tls,
    /// The URL breaks the allow-list rules.
    InvalidUrl,
    /// A redirect to a forbidden target (scheme, host, port, form).
    RedirectNotAllowed,
    TooManyRedirects,
    /// A final answer other than 200.
    HttpStatus(u16),
    /// More data than allowed or declared.
    TooLarge,
    /// The declared length is not the expected one.
    LengthMismatch,
    /// The connection ended before the declared end of the body.
    Incomplete,
    Cancelled,
    /// The caller's conditions (consent, channel) no longer allow the request;
    /// it was not made.
    Refused,
    /// A local I/O error (adapter, sink).
    Io(std::io::ErrorKind),
    /// The sink ran out of disk space.
    StorageFull,
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "update transport failed: {self:?}")
    }
}

impl std::error::Error for TransportError {}

impl From<std::io::Error> for TransportError {
    fn from(error: std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::StorageFull => TransportError::StorageFull,
            kind => TransportError::Io(kind),
        }
    }
}

/// A URL the updater may request. Cannot be built from an arbitrary string
/// except through the checked constructors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateUrl {
    text: String,
    host_len: usize,
}

/// The signed documents of a release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustDocument {
    KeyStatus,
    KeyStatusSignature,
    Manifest,
    ManifestSignature,
}

impl TrustDocument {
    pub fn file_name(self) -> &'static str {
        match self {
            TrustDocument::KeyStatus => "key-status.json",
            TrustDocument::KeyStatusSignature => "key-status.json.sig",
            TrustDocument::Manifest => "release-manifest.json",
            TrustDocument::ManifestSignature => "release-manifest.json.sig",
        }
    }
}

impl UpdateUrl {
    /// The fixed location of a signed document of the latest release.
    pub fn trust_document(document: TrustDocument) -> UpdateUrl {
        let text = format!("{LATEST_DOWNLOAD_PREFIX}{}", document.file_name());
        // The constant prefix and the file names are valid by construction.
        parse(&text, REQUEST_HOSTS).expect("constant release URL is valid")
    }

    /// Feature-gated endpoint for disposable physical updater QA builds.
    #[cfg(feature = "macos-qa")]
    pub fn macos_qa_trust_document(document: TrustDocument) -> UpdateUrl {
        let text = format!("{MACOS_QA_DOWNLOAD_PREFIX}{}", document.file_name());
        parse(&text, &["aum-update-qa.local"]).expect("fixed QA URL is valid")
    }

    /// A package URL from a verified manifest: exactly the release download
    /// pattern of this repository, no query.
    pub fn release_asset(url: &str) -> Result<UpdateUrl, TransportError> {
        #[cfg(feature = "macos-qa")]
        if url.starts_with(MACOS_QA_DOWNLOAD_PREFIX) {
            let parsed = parse(url, &["aum-update-qa.local"])?;
            let tail = url
                .strip_prefix(MACOS_QA_DOWNLOAD_PREFIX)
                .ok_or(TransportError::InvalidUrl)?;
            if tail.contains('?') || tail.matches('/').count() != 1 {
                return Err(TransportError::InvalidUrl);
            }
            return Ok(parsed);
        }
        let parsed = parse(url, REQUEST_HOSTS)?;
        let tail = url
            .strip_prefix(RELEASE_URL_PREFIX)
            .ok_or(TransportError::InvalidUrl)?;
        if tail.contains('?') || tail.matches('/').count() != 1 {
            return Err(TransportError::InvalidUrl);
        }
        Ok(parsed)
    }

    /// The target of a redirect, validated against the redirect allow-list.
    fn redirect_target(location: &str) -> Result<UpdateUrl, TransportError> {
        parse(location, REDIRECT_HOSTS).map_err(|_| TransportError::RedirectNotAllowed)
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn host(&self) -> &str {
        &self.text[8..8 + self.host_len]
    }

    /// Path and query, always starting with `/`.
    pub fn path_and_query(&self) -> &str {
        &self.text[8 + self.host_len..]
    }
}

fn parse(text: &str, hosts: &[&str]) -> Result<UpdateUrl, TransportError> {
    let invalid = Err(TransportError::InvalidUrl);
    if text.is_empty() || text.len() > MAX_URL_BYTES {
        return invalid;
    }
    // Visible ASCII only: no spaces, control characters, line breaks, Unicode.
    if !text.bytes().all(|byte| (0x21..=0x7e).contains(&byte)) || text.contains('#') {
        return invalid;
    }
    let Some(rest) = text.strip_prefix("https://") else {
        return invalid;
    };
    let Some(host_len) = rest.find('/') else {
        return invalid;
    };
    let (host, path_and_query) = rest.split_at(host_len);
    // No user info or IPv6. Production URLs have no explicit port; the
    // feature-only local QA feed is pinned to 8443 and a fixed hostname.
    let hostname = if let Some((hostname, port)) = host.split_once(':') {
        if !cfg!(feature = "macos-qa") || hostname != "aum-update-qa.local" || port != "8443" {
            return invalid;
        }
        hostname
    } else {
        host
    };
    if host.contains(['@', '[', ']', '?']) || !hosts.contains(&hostname) {
        return invalid;
    }
    let path = path_and_query.split('?').next().unwrap_or("");
    let lower = path.to_ascii_lowercase();
    if path.contains('\\')
        || lower.contains("%2e")
        || lower.contains("%2f")
        || lower.contains("%5c")
        || lower.contains("%00")
        || path.contains("//")
        || path
            .split('/')
            .any(|segment| segment == "." || segment == "..")
    {
        return invalid;
    }
    Ok(UpdateUrl {
        text: text.to_string(),
        host_len,
    })
}

/// Cooperative cancellation shared with the adapters and the UI.
#[derive(Debug, Clone, Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// What the adapter must enforce for **one hop**, including while it blocks.
///
/// The core also checks these between reads, but a blocking call (for example
/// waiting for response headers) can only be interrupted by the adapter, so
/// every adapter must honour `total` and `cancel` itself and must release its
/// resources (connection, child process) when either fires.
#[derive(Debug, Clone)]
pub struct Timeouts {
    pub connect: Duration,
    /// Longest wait for one send, one header block or one read.
    pub read: Duration,
    /// What is left of the overall budget (headers and body of this hop).
    pub total: Duration,
    /// Raised by the user; must stop a blocked call promptly.
    pub cancel: CancelFlag,
}

/// One answer of one hop. A redirect is reported, never followed.
pub struct Response {
    pub status: u16,
    pub location: Option<String>,
    pub content_length: Option<u64>,
    pub body: Box<dyn Read + Send>,
}

/// One HTTPS GET without redirect handling. Implemented per platform.
pub trait Transport: Send + Sync {
    fn fetch(&self, url: &UpdateUrl, timeouts: &Timeouts) -> Result<Response, TransportError>;
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Hard cap on the body.
    pub max_bytes: u64,
    /// When set, the declared and the delivered length must equal it.
    pub expected_len: Option<u64>,
    /// Overall budget for the request, redirects and body.
    pub budget: Duration,
    /// No progress for this long is a timeout.
    pub stall: Duration,
}

pub struct Fetcher<'a> {
    transport: &'a dyn Transport,
    clock: &'a dyn Clock,
    cancel: &'a CancelFlag,
}

impl<'a> Fetcher<'a> {
    pub fn new(transport: &'a dyn Transport, clock: &'a dyn Clock, cancel: &'a CancelFlag) -> Self {
        Fetcher {
            transport,
            clock,
            cancel,
        }
    }

    fn check(&self, started: Duration, limits: &Limits) -> Result<(), TransportError> {
        if self.cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        if self.clock.monotonic().saturating_sub(started) > limits.budget {
            return Err(TransportError::Timeout);
        }
        Ok(())
    }

    /// Requests `url`, following allow-listed redirects, and hands every body
    /// chunk to `sink` (which may fail, for example when the disk is full).
    /// Returns the number of bytes delivered.
    pub fn stream(
        &self,
        url: &UpdateUrl,
        limits: &Limits,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), TransportError>,
    ) -> Result<u64, TransportError> {
        let started = self.clock.monotonic();
        let mut current = url.clone();
        let mut response = None;
        for _ in 0..=MAX_REDIRECTS {
            self.check(started, limits)?;
            // Every hop gets only what is left of the budget.
            let remaining = limits
                .budget
                .saturating_sub(self.clock.monotonic().saturating_sub(started));
            let timeouts = Timeouts {
                connect: limits.stall.min(remaining),
                read: limits.stall.min(remaining),
                total: remaining,
                cancel: self.cancel.clone(),
            };
            let answer = self.transport.fetch(&current, &timeouts)?;
            match answer.status {
                200 => {
                    response = Some(answer);
                    break;
                }
                301 | 302 | 303 | 307 | 308 => {
                    let location = answer
                        .location
                        .as_deref()
                        .ok_or(TransportError::RedirectNotAllowed)?;
                    current = UpdateUrl::redirect_target(location)?;
                }
                status => return Err(TransportError::HttpStatus(status)),
            }
        }
        let Some(mut response) = response else {
            return Err(TransportError::TooManyRedirects);
        };
        if let Some(declared) = response.content_length {
            if declared > limits.max_bytes {
                return Err(TransportError::TooLarge);
            }
            if limits
                .expected_len
                .is_some_and(|expected| expected != declared)
            {
                return Err(TransportError::LengthMismatch);
            }
        }
        let mut buffer = vec![0u8; READ_CHUNK];
        let mut received: u64 = 0;
        let mut last_progress = self.clock.monotonic();
        loop {
            self.check(started, limits)?;
            let read = match response.body.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    return Err(match error.kind() {
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
                            TransportError::Timeout
                        }
                        std::io::ErrorKind::UnexpectedEof
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::BrokenPipe => TransportError::Incomplete,
                        _ => TransportError::from(error),
                    });
                }
            };
            let now = self.clock.monotonic();
            if now.saturating_sub(last_progress) > limits.stall {
                return Err(TransportError::Timeout);
            }
            last_progress = now;
            received = received.saturating_add(read as u64);
            let cap = limits
                .expected_len
                .map_or(limits.max_bytes, |expected| expected.min(limits.max_bytes));
            if received > cap {
                return Err(TransportError::TooLarge);
            }
            sink(&buffer[..read])?;
        }
        if response
            .content_length
            .is_some_and(|declared| declared != received)
            || limits
                .expected_len
                .is_some_and(|expected| expected != received)
        {
            return Err(TransportError::Incomplete);
        }
        Ok(received)
    }

    /// A small document into memory (key-status, manifest, signatures).
    pub fn get_bytes(&self, url: &UpdateUrl, limits: &Limits) -> Result<Vec<u8>, TransportError> {
        let mut bytes = Vec::new();
        self.stream(url, limits, &mut |chunk| {
            bytes.extend_from_slice(chunk);
            Ok(())
        })?;
        Ok(bytes)
    }
}

#[cfg(test)]
pub(super) mod mock {
    //! In-memory transport for tests: scripted routes, a request log, and
    //! hooks that advance a manual clock or change the world mid-body.

    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    pub enum Route {
        Body {
            status: u16,
            bytes: Vec<u8>,
            declared: Option<u64>,
            /// The connection fails after this many bytes.
            fail_after: Option<(usize, std::io::ErrorKind)>,
        },
        Redirect {
            status: u16,
            location: Option<String>,
        },
        Fail(TransportError),
    }

    impl Route {
        pub fn ok(bytes: &[u8]) -> Route {
            Route::Body {
                status: 200,
                bytes: bytes.to_vec(),
                declared: Some(bytes.len() as u64),
                fail_after: None,
            }
        }

        pub fn redirect(location: &str) -> Route {
            Route::Redirect {
                status: 302,
                location: Some(location.to_string()),
            }
        }
    }

    type ReadHook = Arc<dyn Fn(usize) + Send + Sync>;

    #[derive(Default)]
    pub struct MockTransport {
        routes: Mutex<HashMap<String, Route>>,
        pub requests: Mutex<Vec<String>>,
        /// The total budget passed with each request (seconds).
        pub budgets: Mutex<Vec<Duration>>,
        /// Bytes delivered per `read` call.
        pub chunk: usize,
        /// Called before each body read with the bytes delivered so far.
        pub on_read: Option<ReadHook>,
        /// Every request (hop) takes this long on the given clock.
        pub hop_cost: Option<(Arc<crate::update::clock::ManualClock>, Duration)>,
    }

    impl MockTransport {
        pub fn new() -> Self {
            MockTransport {
                chunk: 16,
                ..Default::default()
            }
        }

        pub fn route(self, url: &str, route: Route) -> Self {
            self.routes.lock().unwrap().insert(url.to_string(), route);
            self
        }

        pub fn requested(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    struct Body {
        bytes: Vec<u8>,
        pos: usize,
        chunk: usize,
        fail_after: Option<(usize, std::io::ErrorKind)>,
        on_read: Option<ReadHook>,
    }

    impl Read for Body {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if let Some(hook) = &self.on_read {
                hook(self.pos);
            }
            if let Some((limit, kind)) = self.fail_after {
                if self.pos >= limit {
                    return Err(std::io::Error::from(kind));
                }
            }
            let end = (self.pos + self.chunk.max(1))
                .min(self.bytes.len())
                .min(self.pos + buf.len());
            let end = match self.fail_after {
                Some((limit, _)) => end.min(limit),
                None => end,
            };
            let n = end - self.pos;
            buf[..n].copy_from_slice(&self.bytes[self.pos..end]);
            self.pos = end;
            Ok(n)
        }
    }

    impl Transport for MockTransport {
        fn fetch(&self, url: &UpdateUrl, timeouts: &Timeouts) -> Result<Response, TransportError> {
            self.requests.lock().unwrap().push(url.as_str().to_string());
            self.budgets.lock().unwrap().push(timeouts.total);
            if let Some((clock, cost)) = &self.hop_cost {
                clock.advance(*cost);
            }
            let routes = self.routes.lock().unwrap();
            match routes.get(url.as_str()) {
                None => Err(TransportError::Offline),
                Some(Route::Fail(error)) => Err(error.clone()),
                Some(Route::Redirect { status, location }) => Ok(Response {
                    status: *status,
                    location: location.clone(),
                    content_length: Some(0),
                    body: Box::new(std::io::empty()),
                }),
                Some(Route::Body {
                    status,
                    bytes,
                    declared,
                    fail_after,
                }) => Ok(Response {
                    status: *status,
                    location: None,
                    content_length: *declared,
                    body: Box::new(Body {
                        bytes: bytes.clone(),
                        pos: 0,
                        chunk: self.chunk,
                        fail_after: *fail_after,
                        on_read: self.on_read.clone(),
                    }),
                }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::mock::*;
    use super::*;
    use crate::update::clock::ManualClock;

    const DOC: &str = "https://github.com/valenticus/agent-usage-monitor/releases/latest/download/key-status.json";
    const CDN: &str = "https://release-assets.githubusercontent.com/github-production-release-asset/1/2?sp=r&sv=2018";

    fn limits() -> Limits {
        Limits {
            max_bytes: 1024,
            expected_len: None,
            budget: Duration::from_secs(20),
            stall: Duration::from_secs(5),
        }
    }

    fn doc_url() -> UpdateUrl {
        UpdateUrl::trust_document(TrustDocument::KeyStatus)
    }

    fn get(
        transport: &MockTransport,
        clock: &ManualClock,
        limits: &Limits,
    ) -> Result<Vec<u8>, TransportError> {
        let cancel = CancelFlag::new();
        Fetcher::new(transport, clock, &cancel).get_bytes(&doc_url(), limits)
    }

    #[test]
    fn urls_are_https_allow_listed_and_plain() {
        assert_eq!(doc_url().as_str(), DOC);
        assert_eq!(doc_url().host(), "github.com");
        assert!(doc_url().path_and_query().starts_with("/valenticus/"));
        let bad = [
            "http://github.com/a",
            "HTTPS://github.com/a",
            "https://github.com",
            "https://github.com:443/a",
            "https://user@github.com/a",
            "https://github.com@evil.example/a",
            "https://github.com.evil.example/a",
            "https://evil.example/a",
            "https://api.github.com/repos/x/y/releases/latest",
            "https://github.com/a#frag",
            "https://github.com/a b",
            "https://github.com/a\r\nHost: x",
            "https://github.com/a/../b",
            "https://github.com/a/./b",
            "https://github.com/a%2e%2e/b",
            "https://github.com/a%2fb",
            "https://github.com/a\\b",
            "https://github.com//a",
            "https://[::1]/a",
            "https://github.com/\u{e9}",
            "",
        ];
        for url in bad {
            assert_eq!(
                parse(url, REQUEST_HOSTS),
                Err(TransportError::InvalidUrl),
                "{url}"
            );
        }
        // A CDN host is allowed only as a redirect target.
        assert!(parse(CDN, REQUEST_HOSTS).is_err());
        assert!(UpdateUrl::redirect_target(CDN).is_ok());
    }

    #[test]
    fn package_urls_must_be_this_repositorys_release_downloads() {
        let good = format!("{RELEASE_URL_PREFIX}v0.5.1/AUM-Setup-0.5.1.exe");
        assert!(UpdateUrl::release_asset(&good).is_ok());
        for bad in [
            format!("{RELEASE_URL_PREFIX}v0.5.1/AUM-Setup-0.5.1.exe?x=1"),
            format!("{RELEASE_URL_PREFIX}v0.5.1/sub/AUM.exe"),
            "https://github.com/other/repo/releases/download/v0.5.1/AUM.exe".to_string(),
            "https://objects.githubusercontent.com/AUM.exe".to_string(),
        ] {
            assert!(UpdateUrl::release_asset(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_plain_response_is_read_completely() {
        let clock = ManualClock::new(0);
        let transport = MockTransport::new().route(DOC, Route::ok(b"{\"a\":1}"));
        assert_eq!(get(&transport, &clock, &limits()).unwrap(), b"{\"a\":1}");
    }

    #[test]
    fn allow_listed_redirects_are_followed_and_logged_in_order() {
        let clock = ManualClock::new(0);
        let transport = MockTransport::new()
            .route(DOC, Route::redirect(CDN))
            .route(CDN, Route::ok(b"body"));
        assert_eq!(get(&transport, &clock, &limits()).unwrap(), b"body");
        assert_eq!(
            transport.requested(),
            vec![DOC.to_string(), CDN.to_string()]
        );
    }

    #[test]
    fn dangerous_redirects_are_refused_and_never_requested() {
        let clock = ManualClock::new(0);
        for target in [
            "http://github.com/a",
            "https://evil.example/a",
            "https://github.com.evil.example/a",
            "https://user@github.com/a",
            "https://github.com:8443/a",
            "https://api.github.com/x",
            "ftp://github.com/a",
            "/relative/path",
            "//evil.example/a",
            "file:///etc/passwd",
        ] {
            let transport = MockTransport::new()
                .route(DOC, Route::redirect(target))
                .route(target, Route::ok(b"pwned"));
            assert_eq!(
                get(&transport, &clock, &limits()),
                Err(TransportError::RedirectNotAllowed),
                "{target}"
            );
            assert_eq!(transport.requested(), vec![DOC.to_string()], "{target}");
        }
        // A redirect without a Location header.
        let transport = MockTransport::new().route(
            DOC,
            Route::Redirect {
                status: 302,
                location: None,
            },
        );
        assert_eq!(
            get(&transport, &clock, &limits()),
            Err(TransportError::RedirectNotAllowed)
        );
    }

    #[test]
    fn redirect_loops_and_chains_are_bounded() {
        let clock = ManualClock::new(0);
        let transport = MockTransport::new().route(DOC, Route::redirect(DOC));
        assert_eq!(
            get(&transport, &clock, &limits()),
            Err(TransportError::TooManyRedirects)
        );
        assert_eq!(transport.requested().len(), MAX_REDIRECTS + 1);
    }

    #[test]
    fn error_statuses_and_adapter_errors_are_reported() {
        let clock = ManualClock::new(0);
        for status in [204u16, 206, 304, 400, 403, 404, 429, 500, 503] {
            let transport = MockTransport::new().route(
                DOC,
                Route::Body {
                    status,
                    bytes: b"x".to_vec(),
                    declared: Some(1),
                    fail_after: None,
                },
            );
            assert_eq!(
                get(&transport, &clock, &limits()),
                Err(TransportError::HttpStatus(status))
            );
        }
        for error in [
            TransportError::Offline,
            TransportError::Timeout,
            TransportError::Tls,
        ] {
            let transport = MockTransport::new().route(DOC, Route::Fail(error.clone()));
            assert_eq!(get(&transport, &clock, &limits()), Err(error));
        }
    }

    #[test]
    fn size_limits_apply_to_the_declared_and_the_delivered_body() {
        let clock = ManualClock::new(0);
        let big = vec![7u8; 2048];
        // Declared too large: refused before reading.
        let transport = MockTransport::new().route(DOC, Route::ok(&big));
        assert_eq!(
            get(&transport, &clock, &limits()),
            Err(TransportError::TooLarge)
        );
        // No (or a lying) Content-Length: stopped when the cap is crossed.
        let transport = MockTransport::new().route(
            DOC,
            Route::Body {
                status: 200,
                bytes: big.clone(),
                declared: None,
                fail_after: None,
            },
        );
        assert_eq!(
            get(&transport, &clock, &limits()),
            Err(TransportError::TooLarge)
        );
        let transport = MockTransport::new().route(
            DOC,
            Route::Body {
                status: 200,
                bytes: big,
                declared: Some(10),
                fail_after: None,
            },
        );
        assert_eq!(
            get(&transport, &clock, &limits()),
            Err(TransportError::TooLarge)
        );
    }

    #[test]
    fn an_exact_expected_length_is_enforced() {
        let clock = ManualClock::new(0);
        let with_len = |n| Limits {
            expected_len: Some(n),
            ..limits()
        };
        let transport = MockTransport::new().route(DOC, Route::ok(b"12345"));
        assert_eq!(get(&transport, &clock, &with_len(5)).unwrap(), b"12345");
        assert_eq!(
            get(&transport, &clock, &with_len(6)),
            Err(TransportError::LengthMismatch)
        );
        // No declared length, but fewer bytes than expected.
        let transport = MockTransport::new().route(
            DOC,
            Route::Body {
                status: 200,
                bytes: b"123".to_vec(),
                declared: None,
                fail_after: None,
            },
        );
        assert_eq!(
            get(&transport, &clock, &with_len(5)),
            Err(TransportError::Incomplete)
        );
        // More bytes than expected without a declared length.
        let transport = MockTransport::new().route(
            DOC,
            Route::Body {
                status: 200,
                bytes: b"1234567".to_vec(),
                declared: None,
                fail_after: None,
            },
        );
        assert_eq!(
            get(&transport, &clock, &with_len(5)),
            Err(TransportError::TooLarge)
        );
    }

    #[test]
    fn an_interrupted_body_is_reported_as_incomplete_or_timeout() {
        let clock = ManualClock::new(0);
        for (kind, expected) in [
            (
                std::io::ErrorKind::ConnectionReset,
                TransportError::Incomplete,
            ),
            (
                std::io::ErrorKind::UnexpectedEof,
                TransportError::Incomplete,
            ),
            (std::io::ErrorKind::TimedOut, TransportError::Timeout),
        ] {
            let transport = MockTransport::new().route(
                DOC,
                Route::Body {
                    status: 200,
                    bytes: vec![1u8; 100],
                    declared: Some(100),
                    fail_after: Some((40, kind)),
                },
            );
            assert_eq!(
                get(&transport, &clock, &limits()),
                Err(expected),
                "{kind:?}"
            );
        }
        // A clean end before the declared length.
        let transport = MockTransport::new().route(
            DOC,
            Route::Body {
                status: 200,
                bytes: vec![1u8; 40],
                declared: Some(100),
                fail_after: None,
            },
        );
        assert_eq!(
            get(&transport, &clock, &limits()),
            Err(TransportError::Incomplete)
        );
    }

    #[test]
    fn budget_and_stall_use_the_injected_clock() {
        let clock = Arc::new(ManualClock::new(0));
        // A slow server: every read takes 3 s; the budget is 20 s.
        let mut transport = MockTransport::new().route(DOC, Route::ok(&[1u8; 400]));
        let c = Arc::clone(&clock);
        transport.on_read = Some(Arc::new(move |_| c.advance(Duration::from_secs(3))));
        let cancel = CancelFlag::new();
        let fetcher = Fetcher::new(&transport, clock.as_ref(), &cancel);
        let result = fetcher.get_bytes(&doc_url(), &limits());
        assert_eq!(result, Err(TransportError::Timeout), "overall budget");

        // A stall: one read takes longer than the stall limit.
        let clock = Arc::new(ManualClock::new(0));
        let mut transport = MockTransport::new().route(DOC, Route::ok(&[1u8; 400]));
        let c = Arc::clone(&clock);
        transport.on_read = Some(Arc::new(move |_| c.advance(Duration::from_secs(6))));
        let fetcher = Fetcher::new(&transport, clock.as_ref(), &cancel);
        let wide = Limits {
            budget: Duration::from_secs(3600),
            ..limits()
        };
        assert_eq!(
            fetcher.get_bytes(&doc_url(), &wide),
            Err(TransportError::Timeout)
        );
    }

    #[test]
    fn every_hop_gets_only_what_is_left_of_the_budget() {
        let clock = Arc::new(ManualClock::new(0));
        let mut transport = MockTransport::new()
            .route(DOC, Route::redirect(CDN))
            .route(CDN, Route::ok(b"x"));
        transport.hop_cost = Some((Arc::clone(&clock), Duration::from_secs(8)));
        let cancel = CancelFlag::new();
        let fetcher = Fetcher::new(&transport, clock.as_ref(), &cancel);
        fetcher.get_bytes(&doc_url(), &limits()).unwrap();
        let budgets = transport.budgets.lock().unwrap().clone();
        assert_eq!(
            budgets,
            vec![Duration::from_secs(20), Duration::from_secs(12)]
        );

        // Slow hops exhaust the budget: the next hop is never requested.
        let clock = Arc::new(ManualClock::new(0));
        let mut transport = MockTransport::new()
            .route(DOC, Route::redirect(CDN))
            .route(CDN, Route::ok(b"x"));
        transport.hop_cost = Some((Arc::clone(&clock), Duration::from_secs(25)));
        let fetcher = Fetcher::new(&transport, clock.as_ref(), &cancel);
        assert_eq!(
            fetcher.get_bytes(&doc_url(), &limits()),
            Err(TransportError::Timeout)
        );
        assert_eq!(transport.requested(), vec![DOC.to_string()]);
    }

    #[test]
    fn cancellation_stops_between_reads() {
        let clock = ManualClock::new(0);
        let cancel = CancelFlag::new();
        let mut transport = MockTransport::new().route(DOC, Route::ok(&[1u8; 400]));
        let flag = cancel.clone();
        transport.on_read = Some(Arc::new(move |delivered| {
            if delivered >= 32 {
                flag.cancel();
            }
        }));
        let fetcher = Fetcher::new(&transport, &clock, &cancel);
        let mut seen = 0usize;
        let result = fetcher.stream(&doc_url(), &limits(), &mut |chunk| {
            seen += chunk.len();
            Ok(())
        });
        assert_eq!(result, Err(TransportError::Cancelled));
        assert!(seen < 400, "stopped early: {seen}");
        // Cancelled before the first request: nothing is requested.
        let transport = MockTransport::new().route(DOC, Route::ok(b"x"));
        let cancel = CancelFlag::new();
        cancel.cancel();
        let fetcher = Fetcher::new(&transport, &clock, &cancel);
        assert_eq!(
            fetcher.get_bytes(&doc_url(), &limits()),
            Err(TransportError::Cancelled)
        );
        assert!(transport.requested().is_empty());
    }

    #[test]
    fn a_failing_sink_stops_the_transfer_and_storage_full_is_distinguished() {
        let clock = ManualClock::new(0);
        let cancel = CancelFlag::new();
        let transport = MockTransport::new().route(DOC, Route::ok(&[1u8; 400]));
        let fetcher = Fetcher::new(&transport, &clock, &cancel);
        let result = fetcher.stream(&doc_url(), &limits(), &mut |_| {
            Err(TransportError::from(std::io::Error::from(
                std::io::ErrorKind::StorageFull,
            )))
        });
        assert_eq!(result, Err(TransportError::StorageFull));
    }
}
