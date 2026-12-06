//! Fetching the signed documents and downloading an authorized package.
//!
//! This is orchestration over the pieces that decide: [`Fetcher`] (URLs,
//! redirects, limits), the trust verification (`verify_key_status`,
//! `verify_manifest`, `evaluate_offer`), the [`TrustStore`] (persistence) and
//! the authorization chain (`AuthorizedArtifact` -> `PackageVerifier` ->
//! `VerifiedPackage`). It adds no rule of its own except the order of steps:
//!
//! 1. a [`CheckPermit`] (consent, storage and channel gates) is required to
//!    contact the release server at all;
//! 2. the state is loaded from the store (fail closed), the statement is
//!    verified against it, **persisted** with compare-and-swap, then the
//!    manifest is verified and the resulting marks are persisted;
//! 3. a package is downloaded only for an [`AuthorizedArtifact`], streamed
//!    into a `.part` file while size and SHA-256 are checked on the fly,
//!    re-authorized against a freshly read state at the end, and only then
//!    renamed to its final name. Every failure removes the partial file.
//!
//! Nothing here extracts, starts or installs a package.

use std::io::Write;
use std::time::Duration;

use super::authorization::{
    AuthorizationError, AuthorizedArtifact, AuthorizedOffer, VerifiedPackage,
};
use super::channel::Channel;
use super::clock::Clock;
use super::consent::UpdateConsent;
use super::manifest::MAX_MANIFEST_BYTES;
use super::package::{PackageError, PackageVerifier};
use super::paths::{PathError, TransactionRoot, TxName};
use super::policy::{CheckBlocked, StorageHealth, automatic_check_gate};
use super::rollback::{OfferInputs, OfferRejected, evaluate_offer};
use super::store::{StoreError, TrustStore};
use super::transport::{
    CancelFlag, Fetcher, Limits, Transport, TransportError, TrustDocument, UpdateUrl,
};
use super::trust::{
    MAX_SIGNATURE_FILE_BYTES, MAX_STATUS_BYTES, TrustAnchors, TrustError, verify_key_status,
    verify_manifest,
};

/// The four signed documents together must arrive within this budget.
pub const METADATA_BUDGET: Duration = Duration::from_secs(20);
/// No progress for this long aborts a transfer.
pub const STALL_LIMIT: Duration = Duration::from_secs(30);
/// Overall budget of one package download.
pub const DOWNLOAD_BUDGET: Duration = Duration::from_secs(60 * 60);
const STALE_RETRIES: usize = 3;

/// Proof that the consent, storage and channel gates allowed contacting the
/// release server. There is no other way to start a check.
#[derive(Debug)]
pub struct CheckPermit(());

impl CheckPermit {
    /// An automatic (scheduled) check: consent, healthy storage, due schedule.
    pub fn automatic(
        consent: UpdateConsent,
        storage: StorageHealth,
        due: bool,
        channel: Channel,
    ) -> Result<Self, CheckBlocked> {
        automatic_check_gate(consent, storage, due)?;
        if !channel.may_contact_network() {
            return Err(CheckBlocked::Consent);
        }
        Ok(CheckPermit(()))
    }

    /// A check the user asked for. It does not need the automatic-check
    /// consent, but never runs where the channel or the process forbids the
    /// network (Store, unknown identity, demo/QA).
    pub fn manual(consent: UpdateConsent, channel: Channel) -> Result<Self, CheckBlocked> {
        if consent == UpdateConsent::NotApplicable || !channel.may_contact_network() {
            return Err(CheckBlocked::Consent);
        }
        Ok(CheckPermit(()))
    }
}

/// Everything the network steps need. All of it is injectable.
pub struct UpdateEnv<'a> {
    pub store: &'a TrustStore,
    pub clock: &'a dyn Clock,
    pub transport: &'a dyn Transport,
    pub cancel: &'a CancelFlag,
    pub anchors: &'a TrustAnchors,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    Transport(TransportError),
    Trust(TrustError),
    Offer(OfferRejected),
    Store(StoreError),
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "update check failed: {self:?}")
    }
}

impl std::error::Error for CheckError {}

impl From<TransportError> for CheckError {
    fn from(error: TransportError) -> Self {
        CheckError::Transport(error)
    }
}

impl From<TrustError> for CheckError {
    fn from(error: TrustError) -> Self {
        CheckError::Trust(error)
    }
}

impl From<OfferRejected> for CheckError {
    fn from(error: OfferRejected) -> Self {
        CheckError::Offer(error)
    }
}

impl From<StoreError> for CheckError {
    fn from(error: StoreError) -> Self {
        CheckError::Store(error)
    }
}

/// Fetches and verifies the latest key-status and manifest and evaluates the
/// offer for `installed`. The accepted statement and the resulting high-water
/// marks are persisted before this returns.
pub fn check_for_update(
    env: &UpdateEnv<'_>,
    _permit: &CheckPermit,
    channel: Channel,
    installed: &str,
) -> Result<AuthorizedOffer, CheckError> {
    let mut last = CheckError::Store(StoreError::Stale);
    for _ in 0..STALE_RETRIES {
        match check_once(env, channel, installed) {
            // Another writer moved the store between read and write: start over
            // from the state it left (nothing was committed by this attempt
            // beyond what is monotonic anyway).
            Err(CheckError::Store(StoreError::Stale)) => {
                last = CheckError::Store(StoreError::Stale)
            }
            other => return other,
        }
    }
    Err(last)
}

fn check_once(
    env: &UpdateEnv<'_>,
    channel: Channel,
    installed: &str,
) -> Result<AuthorizedOffer, CheckError> {
    // The store first: a damaged or unavailable store means no request at all.
    let before = env.store.current(env.clock, channel)?;
    let fetcher = Fetcher::new(env.transport, env.clock, env.cancel);
    let started = env.clock.monotonic();
    let small = |max: usize| {
        let remaining =
            METADATA_BUDGET.saturating_sub(env.clock.monotonic().saturating_sub(started));
        Limits {
            max_bytes: max as u64,
            expected_len: None,
            budget: remaining,
            stall: STALL_LIMIT.min(remaining.max(Duration::from_millis(1))),
        }
    };
    let get = |document: TrustDocument, max: usize| {
        fetcher.get_bytes(&UpdateUrl::trust_document(document), &small(max))
    };

    let status_doc = get(TrustDocument::KeyStatus, MAX_STATUS_BYTES)?;
    let status_sig = get(TrustDocument::KeyStatusSignature, MAX_SIGNATURE_FILE_BYTES)?;
    let now = env.clock.now_unix();
    let status = verify_key_status(&status_doc, &status_sig, env.anchors, now, before.state())?;
    // Persist the accepted statement whatever the offer decision will be.
    let after_status = before.state().accept_status(&status, now)?;
    env.store.commit(before.generation(), &after_status)?;

    let manifest_doc = get(TrustDocument::Manifest, MAX_MANIFEST_BYTES)?;
    let manifest_sig = get(TrustDocument::ManifestSignature, MAX_SIGNATURE_FILE_BYTES)?;
    let now = env.clock.now_unix();
    let manifest = verify_manifest(&manifest_doc, &manifest_sig, &status, env.anchors, now)?;

    let base = env.store.current(env.clock, channel)?;
    let offer = evaluate_offer(OfferInputs {
        current: installed,
        channel,
        manifest: Some(&manifest),
        status: Some(&status),
        state: base.state(),
        now_unix: now,
    })?;
    env.store.commit(base.generation(), offer.next_state())?;
    Ok(offer)
}

/// Bytes received so far and the declared total.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub received: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadError {
    /// The authorization was not current (start or end of the download).
    Authorization(AuthorizationError),
    Transport(TransportError),
    /// Size or SHA-256 did not match.
    Package(PackageError),
    Store(StoreError),
    Path(PathError),
    /// The final file already exists; nothing is overwritten.
    AlreadyExists,
    Io(std::io::ErrorKind),
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "package download failed: {self:?}")
    }
}

impl std::error::Error for DownloadError {}

impl From<TransportError> for DownloadError {
    fn from(error: TransportError) -> Self {
        DownloadError::Transport(error)
    }
}

impl From<StoreError> for DownloadError {
    fn from(error: StoreError) -> Self {
        DownloadError::Store(error)
    }
}

impl From<PackageError> for DownloadError {
    fn from(error: PackageError) -> Self {
        match error {
            PackageError::Authorization(error) => DownloadError::Authorization(error),
            other => DownloadError::Package(other),
        }
    }
}

/// Downloads `artifact` into `root/<final_name>`.
///
/// Only an [`AuthorizedArtifact`] starts it; the authorization is checked
/// against a fresh state before the first byte and again after the last one.
/// The data is written to `<final_name>.part`, hashed on the fly and renamed
/// only after every check passed. On any error (including cancellation) the
/// partial file is removed. The package is neither opened nor executed.
pub fn download_package(
    env: &UpdateEnv<'_>,
    channel: Channel,
    artifact: &AuthorizedArtifact,
    root: &TransactionRoot,
    final_name: &TxName,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<VerifiedPackage, DownloadError> {
    let part_name =
        TxName::new(&format!("{}.part", final_name.as_str())).map_err(DownloadError::Path)?;
    let final_path = root
        .resolve_checked(final_name)
        .map_err(DownloadError::Path)?;
    let part_path = root
        .resolve_checked(&part_name)
        .map_err(DownloadError::Path)?;
    if std::fs::symlink_metadata(final_path.as_path()).is_ok() {
        return Err(DownloadError::AlreadyExists);
    }
    // A leftover from an interrupted attempt is not adopted: it is removed.
    match std::fs::remove_file(part_path.as_path()) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(DownloadError::Io(error.kind())),
    }
    // Check the authorization before creating anything.
    let start = env.store.current(env.clock, channel)?;
    let verifier = PackageVerifier::new(artifact, &start).map_err(DownloadError::Authorization)?;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(part_path.as_path())
        .map_err(|error| DownloadError::Io(error.kind()))?;

    let result =
        download_into(env, channel, artifact, verifier, file, on_progress).and_then(|verified| {
            // The rename never replaces an existing file.
            if std::fs::symlink_metadata(final_path.as_path()).is_ok() {
                return Err(DownloadError::AlreadyExists);
            }
            std::fs::rename(part_path.as_path(), final_path.as_path())
                .map_err(|error| DownloadError::Io(error.kind()))?;
            Ok(verified)
        });
    if result.is_err() {
        let _ = std::fs::remove_file(part_path.as_path());
    }
    result
}

/// The streaming core, independent of the file system (tests use writers that
/// fail). Flushes the writer before the final authorization check.
pub(super) fn download_into<W: Write>(
    env: &UpdateEnv<'_>,
    channel: Channel,
    artifact: &AuthorizedArtifact,
    mut verifier: PackageVerifier,
    mut writer: W,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<VerifiedPackage, DownloadError> {
    let size = artifact.artifact().size;
    let url = UpdateUrl::release_asset(&artifact.artifact().url)?;
    let limits = Limits {
        max_bytes: size,
        expected_len: Some(size),
        budget: DOWNLOAD_BUDGET,
        stall: STALL_LIMIT,
    };
    let fetcher = Fetcher::new(env.transport, env.clock, env.cancel);
    let mut received: u64 = 0;
    let mut package_error: Option<PackageError> = None;
    let streamed = fetcher.stream(&url, &limits, &mut |chunk| {
        if let Err(error) = verifier.update(chunk) {
            package_error = Some(error);
            return Err(TransportError::TooLarge);
        }
        writer.write_all(chunk)?;
        received += chunk.len() as u64;
        on_progress(Progress {
            received,
            total: size,
        });
        Ok(())
    });
    if let Some(error) = package_error {
        return Err(error.into());
    }
    streamed?;
    writer
        .flush()
        .map_err(|error| DownloadError::Io(error.kind()))?;
    drop(writer);
    // The state may have changed during a long download: read it again.
    let end = env.store.current(env.clock, channel)?;
    Ok(verifier.finish(&end)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::clock::ManualClock;
    use crate::update::manifest::RELEASE_URL_PREFIX;
    use crate::update::testkit::*;
    use crate::update::transport::mock::{MockTransport, Route};
    use serde_json::json;
    use std::sync::Arc;

    const WIN: Channel = Channel::WindowsInstaller;

    fn url(document: TrustDocument) -> String {
        UpdateUrl::trust_document(document).as_str().to_string()
    }

    fn package_url() -> String {
        format!("{RELEASE_URL_PREFIX}v0.5.1/AUM-Setup-0.5.1.exe")
    }

    /// Routes for one release: statement `id`, manifest `id`, the package.
    fn release_routes(transport: MockTransport, id: u64) -> MockTransport {
        let mut status = status_value();
        status["statement_id"] = json!(id);
        let (sdoc, ssig) = signed_status(&status);
        let mut manifest = manifest_value();
        manifest["key_status_id"] = json!(id);
        let (mdoc, msig) = signed_manifest(&manifest);
        transport
            .route(&url(TrustDocument::KeyStatus), Route::ok(&sdoc))
            .route(&url(TrustDocument::KeyStatusSignature), Route::ok(&ssig))
            .route(&url(TrustDocument::Manifest), Route::ok(&mdoc))
            .route(&url(TrustDocument::ManifestSignature), Route::ok(&msig))
            .route(&package_url(), Route::ok(PACKAGE))
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        store: Arc<TrustStore>,
        clock: Arc<ManualClock>,
        cancel: CancelFlag,
        anchors: TrustAnchors,
        root: TransactionRoot,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(TrustStore::open(&dir.path().join("state")).unwrap());
        let staging = dir.path().join("staging");
        std::fs::create_dir(&staging).unwrap();
        let root = TransactionRoot::from_canonical(&staging).unwrap();
        Fixture {
            _dir: dir,
            store,
            clock: Arc::new(ManualClock::new(NOW)),
            cancel: CancelFlag::new(),
            anchors: anchors(),
            root,
        }
    }

    impl Fixture {
        fn env<'a>(&'a self, transport: &'a MockTransport) -> UpdateEnv<'a> {
            UpdateEnv {
                store: &self.store,
                clock: self.clock.as_ref(),
                transport,
                cancel: &self.cancel,
                anchors: &self.anchors,
            }
        }

        fn leftovers(&self) -> Vec<String> {
            std::fs::read_dir(self.root.path())
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        }
    }

    fn permit() -> CheckPermit {
        CheckPermit::manual(UpdateConsent::Enabled, WIN).unwrap()
    }

    fn name() -> TxName {
        TxName::new("AUM-Setup-0.5.1.exe").unwrap()
    }

    fn offer_for_release(f: &Fixture, id: u64) -> AuthorizedOffer {
        let transport = release_routes(MockTransport::new(), id);
        check_for_update(&f.env(&transport), &permit(), WIN, "0.5.0").unwrap()
    }

    // ----------------------------------------------------------------- gates

    #[test]
    fn the_permit_needs_consent_storage_schedule_and_a_network_channel() {
        let ok = |c, s, d, ch| CheckPermit::automatic(c, s, d, ch).is_ok();
        assert!(ok(
            UpdateConsent::Enabled,
            StorageHealth::Writable,
            true,
            WIN
        ));
        for consent in [
            UpdateConsent::Disabled,
            UpdateConsent::NeedsInvitation,
            UpdateConsent::NotApplicable,
        ] {
            assert!(
                !ok(consent, StorageHealth::Writable, true, WIN),
                "{consent:?}"
            );
        }
        for storage in [
            StorageHealth::Unavailable,
            StorageHealth::Corrupt,
            StorageHealth::NotWritable,
        ] {
            assert!(
                !ok(UpdateConsent::Enabled, storage, true, WIN),
                "{storage:?}"
            );
        }
        assert!(!ok(
            UpdateConsent::Enabled,
            StorageHealth::Writable,
            false,
            WIN
        ));
        for channel in [Channel::Msix, Channel::Unknown] {
            assert!(!ok(
                UpdateConsent::Enabled,
                StorageHealth::Writable,
                true,
                channel
            ));
            assert!(CheckPermit::manual(UpdateConsent::Enabled, channel).is_err());
        }
        // A user-initiated check works without the automatic consent but not
        // in a demo/QA process.
        assert!(CheckPermit::manual(UpdateConsent::Disabled, WIN).is_ok());
        assert!(CheckPermit::manual(UpdateConsent::NotApplicable, WIN).is_err());
    }

    // ----------------------------------------------------------------- check

    #[test]
    fn a_check_verifies_persists_and_returns_the_offer() {
        let f = fixture();
        let transport = release_routes(MockTransport::new(), 5);
        let offer = check_for_update(&f.env(&transport), &permit(), WIN, "0.5.0").unwrap();
        assert_eq!(offer.target().to_string(), "0.5.1");
        // Statement first, marks second: two committed generations.
        let loaded = f.store.load().unwrap();
        assert_eq!(loaded.generation, 2);
        assert_eq!(&loaded.state, offer.next_state());
        assert_eq!(loaded.state.sequence_high, 10);
        // Only the four signed documents were requested, from the fixed URLs.
        assert_eq!(
            transport.requested(),
            vec![
                url(TrustDocument::KeyStatus),
                url(TrustDocument::KeyStatusSignature),
                url(TrustDocument::Manifest),
                url(TrustDocument::ManifestSignature),
            ]
        );
        assert!(
            transport
                .requested()
                .iter()
                .all(|u| !u.contains("api.github.com"))
        );
    }

    #[test]
    fn replay_is_rejected_after_an_application_restart() {
        let f = fixture();
        offer_for_release(&f, 6);
        // Restart: new store object, new clock.
        let reopened = TrustStore::open(&f._dir.path().join("state")).unwrap();
        // The server (or a man in the middle) now serves release 5 again.
        let transport = release_routes(MockTransport::new(), 5);
        let env = UpdateEnv {
            store: &reopened,
            clock: f.clock.as_ref(),
            transport: &transport,
            cancel: &f.cancel,
            anchors: &f.anchors,
        };
        let result = check_for_update(&env, &permit(), WIN, "0.5.0");
        assert!(matches!(result, Err(CheckError::Trust(_))), "{result:?}");
        // Nothing moved backwards.
        assert_eq!(reopened.load().unwrap().state.statement_id, 6);
    }

    #[test]
    fn an_expired_or_tampered_document_is_refused() {
        let f = fixture();
        let transport = release_routes(MockTransport::new(), 5);
        // Past the statement's validity.
        f.clock.advance(Duration::from_secs(101 * 86_400));
        let result = check_for_update(&f.env(&transport), &permit(), WIN, "0.5.0");
        assert_eq!(
            result.err(),
            Some(CheckError::Trust(TrustError::StatusExpired))
        );
        // A changed byte in the manifest.
        let f = fixture();
        let (mdoc, msig) = signed_manifest(&manifest_value());
        let mut tampered = mdoc.clone();
        tampered[10] ^= 1;
        let transport = release_routes(MockTransport::new(), 5)
            .route(&url(TrustDocument::Manifest), Route::ok(&tampered))
            .route(&url(TrustDocument::ManifestSignature), Route::ok(&msig));
        let result = check_for_update(&f.env(&transport), &permit(), WIN, "0.5.0");
        assert!(matches!(result, Err(CheckError::Trust(_))), "{result:?}");
        // The statement was accepted, but no marks of the bad manifest exist.
        assert_eq!(f.store.load().unwrap().state.sequence_high, 0);
    }

    #[test]
    fn network_failures_are_reported_and_change_nothing() {
        for error in [
            TransportError::Offline,
            TransportError::Timeout,
            TransportError::Tls,
            TransportError::HttpStatus(503),
        ] {
            let f = fixture();
            let transport = release_routes(MockTransport::new(), 5)
                .route(&url(TrustDocument::Manifest), Route::Fail(error.clone()));
            let result = check_for_update(&f.env(&transport), &permit(), WIN, "0.5.0");
            assert_eq!(result.err(), Some(CheckError::Transport(error)));
        }
        // Everything offline: nothing is stored.
        let f = fixture();
        let transport = MockTransport::new();
        let result = check_for_update(&f.env(&transport), &permit(), WIN, "0.5.0");
        assert_eq!(
            result.err(),
            Some(CheckError::Transport(TransportError::Offline))
        );
        assert_eq!(f.store.load().unwrap().generation, 0);
    }

    #[test]
    fn oversized_documents_and_hostile_redirects_are_refused() {
        let f = fixture();
        let huge = vec![b'{'; MAX_STATUS_BYTES + 1];
        let transport = release_routes(MockTransport::new(), 5)
            .route(&url(TrustDocument::KeyStatus), Route::ok(&huge));
        assert_eq!(
            check_for_update(&f.env(&transport), &permit(), WIN, "0.5.0").err(),
            Some(CheckError::Transport(TransportError::TooLarge))
        );
        let transport = release_routes(MockTransport::new(), 5).route(
            &url(TrustDocument::KeyStatus),
            Route::redirect("https://evil.example/key-status.json"),
        );
        assert_eq!(
            check_for_update(&f.env(&transport), &permit(), WIN, "0.5.0").err(),
            Some(CheckError::Transport(TransportError::RedirectNotAllowed))
        );
        assert!(!transport.requested().iter().any(|u| u.contains("evil")));
    }

    #[test]
    fn a_damaged_store_means_no_request_at_all() {
        let f = fixture();
        std::fs::write(
            f._dir.path().join("state").join("trust-state.json"),
            b"garbage",
        )
        .unwrap();
        let transport = release_routes(MockTransport::new(), 5);
        let result = check_for_update(&f.env(&transport), &permit(), WIN, "0.5.0");
        assert_eq!(result.err(), Some(CheckError::Store(StoreError::Corrupt)));
        assert!(transport.requested().is_empty());
    }

    #[test]
    fn a_writer_that_gets_in_between_makes_the_check_start_over() {
        let f = fixture();
        let store = Arc::clone(&f.store);
        let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut transport = release_routes(MockTransport::new(), 5);
        transport.on_read = Some(Arc::new(move |_| {
            // Once: another process bumps the clock mark of the state.
            if !fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
                store
                    .update(|s| {
                        let mut next = s.clone();
                        next.last_seen_unix += 1;
                        Ok(next)
                    })
                    .unwrap();
            }
        }));
        let offer = check_for_update(&f.env(&transport), &permit(), WIN, "0.5.0").unwrap();
        assert_eq!(offer.target().to_string(), "0.5.1");
    }

    // -------------------------------------------------------------- download

    fn authorized(f: &Fixture) -> AuthorizedArtifact {
        let offer = offer_for_release(f, 5);
        let current = f.store.current(f.clock.as_ref(), WIN).unwrap();
        offer.authorize_artifact(&current).unwrap()
    }

    fn download(
        f: &Fixture,
        transport: &MockTransport,
        artifact: &AuthorizedArtifact,
        progress: &mut Vec<Progress>,
    ) -> Result<VerifiedPackage, DownloadError> {
        download_package(
            &f.env(transport),
            WIN,
            artifact,
            &f.root,
            &name(),
            &mut |p| progress.push(p),
        )
    }

    fn package_transport(route: Route) -> MockTransport {
        let mut transport = MockTransport::new().route(&package_url(), route);
        transport.chunk = 4;
        transport
    }

    #[test]
    fn an_authorized_package_is_streamed_verified_and_renamed() {
        let f = fixture();
        let artifact = authorized(&f);
        let transport = package_transport(Route::ok(PACKAGE));
        let mut progress = Vec::new();
        let package = download(&f, &transport, &artifact, &mut progress).unwrap();
        assert_eq!(package.artifact().name.as_str(), "AUM-Setup-0.5.1.exe");
        assert_eq!(f.leftovers(), vec!["AUM-Setup-0.5.1.exe".to_string()]);
        assert_eq!(
            std::fs::read(f.root.path().join("AUM-Setup-0.5.1.exe")).unwrap(),
            PACKAGE
        );
        // Real, monotonic progress that ends at the declared size.
        assert!(progress.len() > 1, "{progress:?}");
        assert!(progress.windows(2).all(|w| w[0].received < w[1].received));
        let last = progress.last().unwrap();
        assert_eq!(
            (last.received, last.total),
            (PACKAGE.len() as u64, PACKAGE.len() as u64)
        );
        // Still current for the installer step.
        let current = f.store.current(f.clock.as_ref(), WIN).unwrap();
        package.ensure_current(&current).unwrap();
    }

    #[test]
    fn corrupt_short_long_and_mismatching_packages_leave_no_file() {
        let f = fixture();
        let artifact = authorized(&f);
        let mut corrupt = PACKAGE.to_vec();
        corrupt[0] ^= 1;
        let cases: Vec<(Route, DownloadError)> = vec![
            (
                Route::ok(&corrupt),
                DownloadError::Package(PackageError::HashMismatch),
            ),
            (
                Route::Body {
                    status: 200,
                    bytes: PACKAGE[..10].to_vec(),
                    declared: None,
                    fail_after: None,
                },
                DownloadError::Transport(TransportError::Incomplete),
            ),
            (
                Route::Body {
                    status: 200,
                    bytes: [PACKAGE, b"extra"].concat(),
                    declared: None,
                    fail_after: None,
                },
                DownloadError::Transport(TransportError::TooLarge),
            ),
            (
                Route::Body {
                    status: 200,
                    bytes: PACKAGE.to_vec(),
                    declared: Some(PACKAGE.len() as u64 + 1),
                    fail_after: None,
                },
                DownloadError::Transport(TransportError::TooLarge),
            ),
            (
                Route::Body {
                    status: 200,
                    bytes: PACKAGE.to_vec(),
                    declared: Some(PACKAGE.len() as u64 - 1),
                    fail_after: None,
                },
                DownloadError::Transport(TransportError::LengthMismatch),
            ),
            (
                Route::Body {
                    status: 200,
                    bytes: PACKAGE.to_vec(),
                    declared: Some(PACKAGE.len() as u64),
                    fail_after: Some((7, std::io::ErrorKind::ConnectionReset)),
                },
                DownloadError::Transport(TransportError::Incomplete),
            ),
            (
                Route::Fail(TransportError::Tls),
                DownloadError::Transport(TransportError::Tls),
            ),
            (
                Route::Fail(TransportError::Offline),
                DownloadError::Transport(TransportError::Offline),
            ),
            (
                Route::redirect("https://evil.example/AUM-Setup-0.5.1.exe"),
                DownloadError::Transport(TransportError::RedirectNotAllowed),
            ),
            (
                Route::Body {
                    status: 404,
                    bytes: b"nope".to_vec(),
                    declared: Some(4),
                    fail_after: None,
                },
                DownloadError::Transport(TransportError::HttpStatus(404)),
            ),
        ];
        for (route, expected) in cases {
            let transport = package_transport(route);
            let result = download(&f, &transport, &artifact, &mut Vec::new());
            assert_eq!(result.err(), Some(expected));
            assert!(f.leftovers().is_empty(), "{:?}", f.leftovers());
        }
    }

    #[test]
    fn a_cdn_redirect_is_followed_for_the_package() {
        let f = fixture();
        let artifact = authorized(&f);
        let cdn = "https://release-assets.githubusercontent.com/x/1?sp=r";
        let mut transport = MockTransport::new()
            .route(&package_url(), Route::redirect(cdn))
            .route(cdn, Route::ok(PACKAGE));
        transport.chunk = 4;
        download(&f, &transport, &artifact, &mut Vec::new()).unwrap();
        assert_eq!(f.leftovers(), vec!["AUM-Setup-0.5.1.exe".to_string()]);
    }

    #[test]
    fn cancelling_mid_download_removes_the_partial_file() {
        let f = fixture();
        let artifact = authorized(&f);
        let mut transport = package_transport(Route::ok(PACKAGE));
        let cancel = f.cancel.clone();
        transport.on_read = Some(Arc::new(move |delivered| {
            if delivered >= 8 {
                cancel.cancel();
            }
        }));
        let result = download(&f, &transport, &artifact, &mut Vec::new());
        assert_eq!(
            result.err(),
            Some(DownloadError::Transport(TransportError::Cancelled))
        );
        assert!(f.leftovers().is_empty());
    }

    #[test]
    fn a_full_disk_is_reported_distinctly() {
        struct FullDisk(usize);
        impl Write for FullDisk {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if self.0 < buf.len() {
                    return Err(std::io::Error::from(std::io::ErrorKind::StorageFull));
                }
                self.0 -= buf.len();
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let f = fixture();
        let artifact = authorized(&f);
        let transport = package_transport(Route::ok(PACKAGE));
        let start = f.store.current(f.clock.as_ref(), WIN).unwrap();
        let verifier = PackageVerifier::new(&artifact, &start).unwrap();
        let result = download_into(
            &f.env(&transport),
            WIN,
            &artifact,
            verifier,
            FullDisk(9),
            &mut |_| {},
        );
        assert_eq!(
            result.err(),
            Some(DownloadError::Transport(TransportError::StorageFull))
        );
    }

    #[test]
    fn a_statement_accepted_during_the_download_invalidates_it() {
        let f = fixture();
        let artifact = authorized(&f);
        let mut transport = package_transport(Route::ok(PACKAGE));
        let store = Arc::clone(&f.store);
        let clock = Arc::clone(&f.clock);
        let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        transport.on_read = Some(Arc::new(move |delivered| {
            if delivered >= 8 && !fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
                // The next release's statement arrives (another check).
                let mut value = status_value();
                value["statement_id"] = json!(6);
                let (doc, sig) = signed_status(&value);
                let loaded = store.load().unwrap();
                let status =
                    verify_key_status(&doc, &sig, &anchors(), clock.now_unix(), &loaded.state)
                        .unwrap();
                store
                    .update(|s| s.accept_status(&status, clock.now_unix()))
                    .unwrap();
            }
        }));
        let result = download(&f, &transport, &artifact, &mut Vec::new());
        assert_eq!(
            result.err(),
            Some(DownloadError::Authorization(
                AuthorizationError::StatementSuperseded
            ))
        );
        assert!(f.leftovers().is_empty());
    }

    #[test]
    fn a_statement_that_expires_during_the_download_invalidates_it() {
        let f = fixture();
        let artifact = authorized(&f);
        let mut transport = package_transport(Route::ok(PACKAGE));
        let clock = Arc::clone(&f.clock);
        transport.on_read = Some(Arc::new(move |delivered| {
            if delivered >= 8 {
                clock.jump_wall_clock(101 * 86_400);
            }
        }));
        let result = download(&f, &transport, &artifact, &mut Vec::new());
        assert_eq!(
            result.err(),
            Some(DownloadError::Authorization(
                AuthorizationError::StatementExpired
            ))
        );
        assert!(f.leftovers().is_empty());
    }

    #[test]
    fn a_stale_authorization_never_reaches_the_network() {
        let f = fixture();
        let artifact = authorized(&f);
        // The next statement is accepted before the download starts.
        let mut value = status_value();
        value["statement_id"] = json!(6);
        let (doc, sig) = signed_status(&value);
        let loaded = f.store.load().unwrap();
        let status = verify_key_status(&doc, &sig, &anchors(), NOW, &loaded.state).unwrap();
        f.store.update(|s| s.accept_status(&status, NOW)).unwrap();
        let transport = package_transport(Route::ok(PACKAGE));
        let result = download(&f, &transport, &artifact, &mut Vec::new());
        assert_eq!(
            result.err(),
            Some(DownloadError::Authorization(
                AuthorizationError::StatementSuperseded
            ))
        );
        assert!(transport.requested().is_empty());
        assert!(f.leftovers().is_empty());
        // A wrong channel is refused the same way.
        let result = download_package(
            &f.env(&transport),
            Channel::WindowsPortable,
            &artifact,
            &f.root,
            &name(),
            &mut |_| {},
        );
        assert!(result.is_err());
        assert!(transport.requested().is_empty());
    }

    #[test]
    fn a_damaged_store_during_the_download_fails_closed_and_cleans_up() {
        let f = fixture();
        let artifact = authorized(&f);
        let mut transport = package_transport(Route::ok(PACKAGE));
        let path = f._dir.path().join("state").join("trust-state.json");
        transport.on_read = Some(Arc::new(move |delivered| {
            if delivered >= 8 {
                std::fs::write(&path, b"damaged").unwrap();
            }
        }));
        let result = download(&f, &transport, &artifact, &mut Vec::new());
        assert_eq!(
            result.err(),
            Some(DownloadError::Store(StoreError::Corrupt))
        );
        assert!(f.leftovers().is_empty());
    }

    #[test]
    fn nothing_is_overwritten_and_leftovers_are_not_adopted() {
        let f = fixture();
        let artifact = authorized(&f);
        // An existing final file is refused and left alone.
        std::fs::write(f.root.path().join("AUM-Setup-0.5.1.exe"), b"existing").unwrap();
        let transport = package_transport(Route::ok(PACKAGE));
        let result = download(&f, &transport, &artifact, &mut Vec::new());
        assert_eq!(result.err(), Some(DownloadError::AlreadyExists));
        assert_eq!(
            std::fs::read(f.root.path().join("AUM-Setup-0.5.1.exe")).unwrap(),
            b"existing"
        );
        assert!(transport.requested().is_empty());
        std::fs::remove_file(f.root.path().join("AUM-Setup-0.5.1.exe")).unwrap();
        // A `.part` from an interrupted attempt is replaced, not continued.
        std::fs::write(
            f.root.path().join("AUM-Setup-0.5.1.exe.part"),
            b"old partial",
        )
        .unwrap();
        download(&f, &transport, &artifact, &mut Vec::new()).unwrap();
        assert_eq!(f.leftovers(), vec!["AUM-Setup-0.5.1.exe".to_string()]);
        assert_eq!(
            std::fs::read(f.root.path().join("AUM-Setup-0.5.1.exe")).unwrap(),
            PACKAGE
        );
    }
}
