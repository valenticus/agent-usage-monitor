//! Fetching the signed documents and downloading an authorized package.
//!
//! This is orchestration over the pieces that decide: [`Fetcher`] (URLs,
//! redirects, limits), the trust verification (`verify_key_status`,
//! `verify_manifest`, `evaluate_offer`), the [`TrustStore`] (persistence) and
//! the authorization chain (`AuthorizedArtifact` -> `PackageVerifier` ->
//! `VerifiedPackage`). It adds no rule of its own except the order of steps:
//!
//! 1. a [`CheckPermit`] is required to contact the release server at all. It is
//!    bound to one channel, single-use and short-lived, and the **current**
//!    consent, storage, schedule and channel are read again when it is used;
//! 2. the state is loaded from the store (fail closed), the statement is
//!    verified against it, **persisted** with compare-and-swap, then the
//!    manifest is verified and the resulting marks are persisted. A lost state
//!    is recovered only by a strictly newer signed statement;
//! 3. a package is downloaded only for an [`AuthorizedArtifact`], streamed
//!    into an **exclusively created, held-open** part file (unique name, see
//!    `secure_fs`), hashed on the fly, then **read back through the same
//!    handle** and verified again against a freshly read state, and only then
//!    published by a no-replace operation. Every failure removes our own part
//!    file and nothing else.
//!
//! Nothing here extracts, starts or installs a package.

use std::io::{Read, Seek, Write};
use std::time::Duration;

use super::attempt::{AttemptLedger, Reservation, ReserveError};
use super::authorization::{
    AuthorizationError, AuthorizedArtifact, AuthorizedOffer, SignedBundle, VerifiedPackage,
};
use super::channel::Channel;
use super::clock::Clock;
use super::consent::UpdateConsent;
use super::manifest::MAX_MANIFEST_BYTES;
use super::package::{PackageError, PackageVerifier, verify_reader};
use super::paths::{PathError, TransactionRoot, TxName};
use super::policy::{CheckBlocked, StorageHealth, automatic_check_gate};
use super::rollback::{OfferInputs, OfferRejected, evaluate_offer};
use super::secure_fs::{FsError, StagingDir};
use super::store::{StoreError, TrustStore};
use super::transport::{
    CancelFlag, Fetcher, Limits, Transport, TransportError, TrustDocument, UpdateUrl,
};
use super::trust::{
    MAX_SIGNATURE_FILE_BYTES, MAX_STATUS_BYTES, TrustAnchors, TrustError, VerifiedKeyStatus,
    verify_key_status, verify_manifest,
};

/// The signed release documents retained beside a staged package. A helper
/// re-reads these bytes and obtains a fresh `VerifiedPackage`; it never trusts
/// the application's in-memory capability across the process boundary.
#[derive(Debug, Clone, Copy)]
pub struct StagedReleaseDocuments<'a> {
    pub status: &'a [u8],
    pub status_signature: &'a [u8],
    pub manifest: &'a [u8],
    pub manifest_signature: &'a [u8],
}

/// A failure while re-authorizing a package already present in private
/// staging. The same typed trust and package verifiers used by online updates
/// remain the only path to a `VerifiedPackage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StagedPackageError {
    Check(CheckError),
    Authorization(AuthorizationError),
    Package(PackageError),
}

impl std::fmt::Display for StagedPackageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "staged package re-authorization failed: {self:?}")
    }
}

impl std::error::Error for StagedPackageError {}

/// Re-authorizes a private staged package after a process restart.
///
/// This follows the check/download chain without network access: verify the
/// retained status against the store (or strictly recover a lost store),
/// persist status and offer high-water marks, authorize the requested channel
/// and installed version, then hash the staged bytes into a fresh
/// `VerifiedPackage`. Callers must still run `VerifiedPackage::ensure_current`
/// immediately before the filesystem mutation boundary.
pub fn reauthorize_staged_package<R: Read>(
    store: &TrustStore,
    clock: &dyn Clock,
    anchors: &TrustAnchors,
    channel: Channel,
    installed: &str,
    documents: StagedReleaseDocuments<'_>,
    package: R,
) -> Result<VerifiedPackage, StagedPackageError> {
    if documents.status.len() > MAX_STATUS_BYTES
        || documents.status_signature.len() > MAX_SIGNATURE_FILE_BYTES
        || documents.manifest.len() > super::manifest::MAX_MANIFEST_BYTES
        || documents.manifest_signature.len() > MAX_SIGNATURE_FILE_BYTES
    {
        return Err(StagedPackageError::Check(CheckError::Trust(
            TrustError::Oversized,
        )));
    }

    let before = match store.current(clock, channel) {
        Ok(current) => Some(current),
        Err(StoreError::Lost { .. }) => None,
        Err(error) => return Err(StagedPackageError::Check(CheckError::Store(error))),
    };
    let now = clock.now_unix();
    let status = match before.as_ref() {
        Some(before) => {
            let status = verify_key_status(
                documents.status,
                documents.status_signature,
                anchors,
                now,
                before.state(),
            )
            .map_err(|error| StagedPackageError::Check(CheckError::Trust(error)))?;
            store
                .accept_status(before, &status)
                .map_err(|error| StagedPackageError::Check(CheckError::Store(error)))?;
            status
        }
        None => {
            let floor = store
                .recovery_floor()
                .map_err(|error| StagedPackageError::Check(CheckError::Store(error)))?;
            let status = verify_key_status(
                documents.status,
                documents.status_signature,
                anchors,
                now,
                &floor.state,
            )
            .map_err(|error| StagedPackageError::Check(CheckError::Trust(error)))?;
            store
                .recover(&status, now)
                .map_err(|error| StagedPackageError::Check(CheckError::Store(error)))?;
            status
        }
    };

    let manifest = verify_manifest(
        documents.manifest,
        documents.manifest_signature,
        &status,
        anchors,
        clock.now_unix(),
    )
    .map_err(|error| StagedPackageError::Check(CheckError::Trust(error)))?;
    let current = store
        .current(clock, channel)
        .map_err(|error| StagedPackageError::Check(CheckError::Store(error)))?;
    let offer = evaluate_offer(OfferInputs {
        current: installed,
        channel,
        manifest: Some(&manifest),
        status: Some(&status),
        state: current.state(),
        now_unix: clock.now_unix(),
    })
    .map_err(|error| StagedPackageError::Check(CheckError::Offer(error)))?;
    store
        .record_offer(&current, &offer)
        .map_err(|error| StagedPackageError::Check(CheckError::Store(error)))?;
    let current = store
        .current(clock, channel)
        .map_err(|error| StagedPackageError::Check(CheckError::Store(error)))?;
    let artifact = offer
        .authorize_artifact(&current)
        .map_err(StagedPackageError::Authorization)?;
    verify_reader(&artifact, &current, package).map_err(StagedPackageError::Package)
}

/// The four signed documents together must arrive within this budget.
pub const METADATA_BUDGET: Duration = Duration::from_secs(20);
/// No progress for this long aborts a transfer.
pub const STALL_LIMIT: Duration = Duration::from_secs(30);
/// Overall budget of one package download.
pub const DOWNLOAD_BUDGET: Duration = Duration::from_secs(60 * 60);
/// A permit that is not used within this time is void.
pub const PERMIT_TTL: Duration = Duration::from_secs(60);
const STALE_RETRIES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckMode {
    /// Scheduled: consent, healthy storage and a **reserved** schedule slot
    /// (see `AttemptLedger`) are required.
    Automatic,
    /// Asked for by the user: no schedule or automatic-check consent.
    Manual,
}

/// The conditions a check depends on, read **at the moment of use**. The
/// schedule is not among them: it is decided once, atomically, by the
/// `AttemptLedger` when an automatic check is reserved, and a reserved check is
/// by construction no longer "due".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Conditions {
    pub consent: UpdateConsent,
    pub storage: StorageHealth,
    pub channel: Channel,
}

impl Conditions {
    fn gate(&self, mode: CheckMode) -> Result<(), CheckBlocked> {
        match mode {
            CheckMode::Automatic => {
                automatic_check_gate(self.consent, self.storage, true)?;
                if !self.channel.may_contact_network() {
                    return Err(CheckBlocked::Consent);
                }
            }
            CheckMode::Manual => {
                // Never in a demo/QA process, the Store build or an unknown
                // channel.
                if self.consent == UpdateConsent::NotApplicable
                    || !self.channel.may_contact_network()
                {
                    return Err(CheckBlocked::Consent);
                }
            }
        }
        Ok(())
    }
}

/// Where the live conditions come from (settings, process identity). Called
/// again before every attempt **and before every network request, redirect
/// hops included**.
pub trait ConditionSource: Send + Sync {
    fn conditions(&self) -> Conditions;
}

impl<F: Fn() -> Conditions + Send + Sync> ConditionSource for F {
    fn conditions(&self) -> Conditions {
        self()
    }
}

/// Proof that the gates allowed a check at the moment it was issued. It names
/// **one channel**, can be used **once** (it is consumed by value and is
/// neither `Clone` nor `Copy`) and expires after [`PERMIT_TTL`]. Using it
/// re-reads the conditions, so a withdrawn consent, an unhealthy store or a
/// changed channel stops the check before any request.
///
/// An automatic permit exists only for a **reserved** check
/// ([`CheckPermit::issue_automatic`]): the schedule was evaluated and the
/// attempt timestamp persisted atomically, across processes, before the permit
/// was created.
///
/// ```compile_fail
/// // Single use: the permit is moved by the first check.
/// use agent_usage_monitor_core::update::*;
/// fn twice(env: &UpdateEnv<'_>, permit: CheckPermit, src: &dyn ConditionSource) {
///     let _ = check_for_update(env, permit, src, "0.5.0");
///     let _ = check_for_update(env, permit, src, "0.5.0");
/// }
/// ```
///
/// ```compile_fail
/// use agent_usage_monitor_core::update::*;
/// fn copy(permit: &CheckPermit) -> CheckPermit {
///     permit.clone()
/// }
/// ```
///
/// ```compile_fail
/// // No public constructor besides the two `issue_*` functions.
/// use agent_usage_monitor_core::update::*;
/// fn forge() -> CheckPermit {
///     CheckPermit { mode: CheckMode::Manual }
/// }
/// ```
#[derive(Debug)]
pub struct CheckPermit {
    mode: CheckMode,
    channel: Channel,
    issued: Duration,
}

impl CheckPermit {
    /// A user-initiated check.
    pub fn issue_manual(conditions: &Conditions, clock: &dyn Clock) -> Result<Self, CheckBlocked> {
        conditions.gate(CheckMode::Manual)?;
        Ok(CheckPermit {
            mode: CheckMode::Manual,
            channel: conditions.channel,
            issued: clock.monotonic(),
        })
    }

    /// A scheduled check: the gates first, then the **atomic reservation** in
    /// the ledger (schedule evaluated and timestamp persisted together). Two
    /// parallel callers, in this or in another process, never both succeed for
    /// one scheduled check; if the timestamp cannot be saved there is no
    /// permit and therefore no request.
    pub fn issue_automatic(
        conditions: &Conditions,
        ledger: &AttemptLedger,
        clock: &dyn Clock,
    ) -> Result<Self, CheckBlocked> {
        conditions.gate(CheckMode::Automatic)?;
        let _reservation: Reservation =
            ledger
                .reserve_automatic(clock.now_unix())
                .map_err(|error| match error {
                    ReserveError::NotDue => CheckBlocked::NotDue,
                    ReserveError::Damaged => CheckBlocked::Storage(StorageHealth::Corrupt),
                    ReserveError::NotPersisted(_) | ReserveError::Busy => {
                        CheckBlocked::TimestampNotPersisted
                    }
                })?;
        Ok(CheckPermit {
            mode: CheckMode::Automatic,
            channel: conditions.channel,
            issued: clock.monotonic(),
        })
    }

    pub fn channel(&self) -> Channel {
        self.channel
    }

    pub fn mode(&self) -> CheckMode {
        self.mode
    }
}

/// The live conditions against the permit's mode and channel.
fn recheck_conditions(
    mode: CheckMode,
    channel: Channel,
    source: &dyn ConditionSource,
) -> Result<(), CheckError> {
    let now = source.conditions();
    if now.channel != channel {
        return Err(CheckError::ChannelChanged);
    }
    now.gate(mode).map_err(CheckError::Blocked)
}

/// A transport that re-reads the live conditions before **every** request,
/// including each redirect hop and each of the signed documents. If they no
/// longer allow the check the request is not made; the reason is kept and
/// reported by the caller instead of the generic transport error.
///
/// F9.3-F9.6 wrap the transport of the download in the same way.
pub struct GuardedTransport<'a> {
    inner: &'a dyn Transport,
    source: &'a dyn ConditionSource,
    mode: CheckMode,
    channel: Channel,
    refusal: std::sync::Mutex<Option<CheckError>>,
}

impl<'a> GuardedTransport<'a> {
    pub fn new(
        inner: &'a dyn Transport,
        source: &'a dyn ConditionSource,
        mode: CheckMode,
        channel: Channel,
    ) -> Self {
        GuardedTransport {
            inner,
            source,
            mode,
            channel,
            refusal: std::sync::Mutex::new(None),
        }
    }

    /// Why a request was refused, if one was.
    pub fn take_refusal(&self) -> Option<CheckError> {
        self.refusal.lock().ok().and_then(|mut r| r.take())
    }
}

impl Transport for GuardedTransport<'_> {
    fn fetch(
        &self,
        url: &UpdateUrl,
        timeouts: &super::transport::Timeouts,
    ) -> Result<super::transport::Response, TransportError> {
        if let Err(reason) = recheck_conditions(self.mode, self.channel, self.source) {
            if let Ok(mut slot) = self.refusal.lock() {
                slot.get_or_insert(reason);
            }
            return Err(TransportError::Refused);
        }
        self.inner.fetch(url, timeouts)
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
    /// The conditions no longer allow the check (re-read at use).
    Blocked(CheckBlocked),
    /// The permit was not used in time.
    PermitExpired,
    /// The channel is not the one the permit was issued for.
    ChannelChanged,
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
        match error {
            StoreError::Rejected(rejected) => CheckError::Offer(rejected),
            other => CheckError::Store(other),
        }
    }
}

/// Fetches and verifies the latest key-status and manifest and evaluates the
/// offer for `installed`. The accepted statement and the resulting high-water
/// marks are persisted before this returns.
///
/// The `permit` is consumed; the check runs for the permit's own channel.
/// `source` is read before every attempt and before **every request** (each
/// document and each redirect hop). A lost trust state ([`StoreError::Lost`])
/// is recovered here only by a strictly newer signed statement, verified
/// against the lost state's floor; the check then proceeds from the recovered
/// state.
pub fn check_for_update(
    env: &UpdateEnv<'_>,
    permit: CheckPermit,
    source: &dyn ConditionSource,
    installed: &str,
) -> Result<AuthorizedOffer, CheckError> {
    let CheckPermit {
        mode,
        channel,
        issued,
    } = permit;
    let guarded = GuardedTransport::new(env.transport, source, mode, channel);
    let guarded_env = UpdateEnv {
        store: env.store,
        clock: env.clock,
        transport: &guarded,
        cancel: env.cancel,
        anchors: env.anchors,
    };
    let mut last = CheckError::Store(StoreError::Stale);
    for _ in 0..STALE_RETRIES {
        // Before every attempt (and so before any request): the permit's age
        // and the live consent, storage and channel.
        if env.clock.monotonic().saturating_sub(issued) > PERMIT_TTL {
            return Err(CheckError::PermitExpired);
        }
        recheck_conditions(mode, channel, source)?;
        match check_once(&guarded_env, channel, installed) {
            // Another writer moved the store between read and write: start over
            // from the state it left (nothing was committed by this attempt
            // beyond what is monotonic anyway).
            Err(CheckError::Store(StoreError::Stale)) => {
                last = CheckError::Store(StoreError::Stale)
            }
            Err(CheckError::Transport(TransportError::Refused)) => {
                return Err(guarded
                    .take_refusal()
                    .unwrap_or(CheckError::Blocked(CheckBlocked::Consent)));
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
    // A lost one is the only case that proceeds, and only to recover.
    let before = match env.store.current(env.clock, channel) {
        Ok(current) => Some(current),
        Err(StoreError::Lost { .. }) => None,
        Err(other) => return Err(other.into()),
    };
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
        #[cfg(feature = "macos-qa")]
        let url = if channel.trust_channel() == super::trust::TrustChannel::Test {
            UpdateUrl::macos_qa_trust_document(document)
        } else {
            UpdateUrl::trust_document(document)
        };
        #[cfg(not(feature = "macos-qa"))]
        let url = UpdateUrl::trust_document(document);
        fetcher.get_bytes(&url, &small(max))
    };

    let status_doc = get(TrustDocument::KeyStatus, MAX_STATUS_BYTES)?;
    let status_sig = get(TrustDocument::KeyStatusSignature, MAX_SIGNATURE_FILE_BYTES)?;
    let now = env.clock.now_unix();
    let status: VerifiedKeyStatus = match &before {
        Some(before) => {
            let status =
                verify_key_status(&status_doc, &status_sig, env.anchors, now, before.state())?;
            // Persist the accepted statement whatever the offer decision is.
            env.store.accept_status(before, &status)?;
            status
        }
        None => {
            // Lost state: the statement must verify like a first one and be
            // strictly newer than the lost state's; the store enforces that.
            let floor = env.store.recovery_floor()?;
            let status =
                verify_key_status(&status_doc, &status_sig, env.anchors, now, &floor.state)?;
            env.store.recover(&status, now)?;
            status
        }
    };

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
    })?
    .with_documents(SignedBundle {
        status: status_doc,
        status_sig,
        manifest: manifest_doc,
        manifest_sig,
    });
    env.store.record_offer(&base, &offer)?;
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
    /// The final name already exists; nothing is overwritten.
    AlreadyExists,
    /// The staging file system refused (link, replaced part, ...).
    Fs(FsError),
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

impl From<FsError> for DownloadError {
    fn from(error: FsError) -> Self {
        match error {
            FsError::AlreadyExists => DownloadError::AlreadyExists,
            other => DownloadError::Fs(other),
        }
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

/// `<final>.<128 random bits>.part`: never a name another process or an earlier
/// attempt could be using, so a part file is never adopted or removed by name.
fn unique_part_name(final_name: &TxName) -> Result<TxName, DownloadError> {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut parts = [0u64; 2];
    for (index, part) in parts.iter_mut().enumerate() {
        // Each `RandomState` has its own random keys.
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(count);
        hasher.write_u128(nanos);
        hasher.write_u32(std::process::id());
        hasher.write_usize(index);
        *part = hasher.finish();
    }
    TxName::new(&format!(
        "{}.{:016x}{:016x}.part",
        final_name.as_str(),
        parts[0],
        parts[1]
    ))
    .map_err(DownloadError::Path)
}

/// Downloads `artifact` into `root/<final_name>`.
///
/// Only an [`AuthorizedArtifact`] starts it; the authorization is checked
/// against a fresh state before the first byte and again after the last one.
///
/// The data goes into a part file that this call **created exclusively** under
/// a unique name and keeps **open** until it is published or discarded: the
/// object that is written is the object that is hashed again (read back through
/// the same handle) and the object that is published, so replacing the part
/// name by path cannot substitute different bytes. The folder is held as a
/// verified directory handle (no link or junction on the way). Publication
/// never replaces an existing file. On any error (including cancellation) only
/// our own part object is removed; a foreign file is never touched. The package
/// is neither opened nor executed.
pub fn download_package(
    env: &UpdateEnv<'_>,
    channel: Channel,
    artifact: &AuthorizedArtifact,
    root: &TransactionRoot,
    final_name: &TxName,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<VerifiedPackage, DownloadError> {
    let staging = StagingDir::open(root)?;
    if staging.exists(final_name)? {
        return Err(DownloadError::AlreadyExists);
    }
    // Check the authorization before creating anything.
    let start = env.store.current(env.clock, channel)?;
    let verifier = PackageVerifier::new(artifact, &start).map_err(DownloadError::Authorization)?;
    let mut part = staging.create_part(&unique_part_name(final_name)?)?;

    // Streaming verification (size and hash on the fly).
    download_into(
        env,
        channel,
        artifact,
        verifier,
        part.file_mut(),
        on_progress,
    )?;

    // The same file object, read back: what is on disk is what is authorized.
    let file = part.file_mut();
    file.sync_all()
        .map_err(|error| DownloadError::Io(error.kind()))?;
    file.rewind()
        .map_err(|error| DownloadError::Io(error.kind()))?;
    let end = env.store.current(env.clock, channel)?;
    let verified = verify_reader(artifact, &end, &mut *file)?;

    part.publish(final_name)?;
    Ok(verified)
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
    use crate::update::attempt::{AttemptLedger, ReserveError};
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
        // A later release carries a later sequence.
        manifest["sequence"] = json!(10 + id - 5);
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

    fn conditions(channel: Channel) -> Conditions {
        Conditions {
            consent: UpdateConsent::Enabled,
            storage: StorageHealth::Writable,
            channel,
        }
    }

    fn src() -> impl Fn() -> Conditions {
        || conditions(WIN)
    }

    /// An automatic permit (consent and storage are part of its gate).
    fn auto_permit(f: &Fixture) -> CheckPermit {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let ledger = AttemptLedger::open(&f._dir.path().join(format!("ledger{n}"))).unwrap();
        CheckPermit::issue_automatic(&conditions(WIN), &ledger, f.clock.as_ref()).unwrap()
    }

    fn manual_permit(f: &Fixture) -> CheckPermit {
        CheckPermit::issue_manual(&conditions(WIN), f.clock.as_ref()).unwrap()
    }

    fn check_with(
        env: &UpdateEnv<'_>,
        f: &Fixture,
        source: &dyn ConditionSource,
    ) -> Result<AuthorizedOffer, CheckError> {
        check_for_update(env, manual_permit(f), source, "0.5.0")
    }

    fn check(f: &Fixture, transport: &MockTransport) -> Result<AuthorizedOffer, CheckError> {
        check_with(&f.env(transport), f, &src())
    }

    /// Accepts the key-status statement `id` through the typed API.
    fn accept(f: &Fixture, id: u64) {
        let mut value = status_value();
        value["statement_id"] = json!(id);
        let (doc, sig) = signed_status(&value);
        let base = f.store.current(f.clock.as_ref(), WIN).unwrap();
        let status =
            verify_key_status(&doc, &sig, &anchors(), f.clock.now_unix(), base.state()).unwrap();
        f.store.accept_status(&base, &status).unwrap();
    }

    fn name() -> TxName {
        TxName::new("AUM-Setup-0.5.1.exe").unwrap()
    }

    fn offer_for_release(f: &Fixture, id: u64) -> AuthorizedOffer {
        let transport = release_routes(MockTransport::new(), id);
        check(f, &transport).unwrap()
    }

    // ----------------------------------------------------------------- gates

    fn ledger_dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn a_permit_needs_consent_storage_and_a_network_channel() {
        let clock = ManualClock::new(NOW);
        let base = conditions(WIN);
        // Every variation is refused for both kinds of permit; the automatic
        // one is tried against a fresh ledger each time.
        let auto = |c: Conditions| {
            let d = ledger_dir();
            let ledger = AttemptLedger::open(d.path()).unwrap();
            CheckPermit::issue_automatic(&c, &ledger, &clock).is_ok()
        };
        assert!(auto(base));
        for consent in [
            UpdateConsent::Disabled,
            UpdateConsent::NeedsInvitation,
            UpdateConsent::NotApplicable,
        ] {
            assert!(!auto(Conditions { consent, ..base }), "{consent:?}");
        }
        for storage in [
            StorageHealth::Unavailable,
            StorageHealth::Corrupt,
            StorageHealth::NotWritable,
        ] {
            assert!(!auto(Conditions { storage, ..base }), "{storage:?}");
        }
        for channel in [Channel::Msix, Channel::Unknown] {
            let c = Conditions { channel, ..base };
            assert!(!auto(c), "{channel:?}");
            assert!(CheckPermit::issue_manual(&c, &clock).is_err());
        }
        // A user-initiated check works without the automatic consent but not
        // in a demo/QA process.
        let manual =
            |consent| CheckPermit::issue_manual(&Conditions { consent, ..base }, &clock).is_ok();
        assert!(manual(UpdateConsent::Disabled));
        assert!(!manual(UpdateConsent::NotApplicable));
    }

    #[test]
    fn a_refused_gate_does_not_consume_the_schedule() {
        let clock = ManualClock::new(NOW);
        let d = ledger_dir();
        let ledger = AttemptLedger::open(d.path()).unwrap();
        let off = Conditions {
            consent: UpdateConsent::Disabled,
            ..conditions(WIN)
        };
        assert!(CheckPermit::issue_automatic(&off, &ledger, &clock).is_err());
        assert!(CheckPermit::issue_automatic(&conditions(WIN), &ledger, &clock).is_ok());
    }

    #[test]
    fn automatic_permits_are_reserved_atomically_across_threads_and_restarts() {
        let d = ledger_dir();
        let clock = ManualClock::new(NOW);
        let barrier = std::sync::Barrier::new(12);
        let results: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..12)
                .map(|_| {
                    scope.spawn(|| {
                        // Own ledger object per caller, like another process.
                        let ledger = AttemptLedger::open(d.path()).unwrap();
                        barrier.wait();
                        CheckPermit::issue_automatic(&conditions(WIN), &ledger, &clock).map(|_| ())
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(
            results.iter().filter(|r| r.is_ok()).count(),
            1,
            "{results:?}"
        );
        assert!(
            results
                .iter()
                .all(|r| r.is_ok() || *r == Err(CheckBlocked::NotDue)),
            "{results:?}"
        );
        // After an application restart the same scheduled check is not
        // available again, a day later it is.
        let restarted = AttemptLedger::open(d.path()).unwrap();
        assert_eq!(
            CheckPermit::issue_automatic(&conditions(WIN), &restarted, &clock).err(),
            Some(CheckBlocked::NotDue)
        );
        clock.advance(Duration::from_secs(25 * 3600));
        assert!(CheckPermit::issue_automatic(&conditions(WIN), &restarted, &clock).is_ok());
    }

    #[test]
    fn an_unsaved_attempt_means_no_permit_and_no_request() {
        let f = fixture();
        let d = ledger_dir();
        let broken = AttemptLedger::open(d.path()).unwrap().with_failing_writes();
        let result = CheckPermit::issue_automatic(&conditions(WIN), &broken, f.clock.as_ref());
        assert_eq!(result.err(), Some(CheckBlocked::TimestampNotPersisted));
        // Without a permit there is nothing to start a check with: the
        // transport is untouched. (Nothing was recorded either.)
        let transport = release_routes(MockTransport::new(), 5);
        assert!(transport.requested().is_empty());
        let ledger = AttemptLedger::open(d.path()).unwrap();
        assert!(CheckPermit::issue_automatic(&conditions(WIN), &ledger, f.clock.as_ref()).is_ok());
    }

    #[test]
    fn a_reserved_check_is_not_stopped_by_the_schedule_it_just_consumed() {
        let f = fixture();
        let d = ledger_dir();
        let ledger = AttemptLedger::open(d.path()).unwrap();
        let permit =
            CheckPermit::issue_automatic(&conditions(WIN), &ledger, f.clock.as_ref()).unwrap();
        // The ledger now says "not due"; the reserved check must still run.
        assert_eq!(
            ledger.reserve_automatic(f.clock.now_unix()).err(),
            Some(ReserveError::NotDue)
        );
        let transport = release_routes(MockTransport::new(), 5);
        let offer = check_for_update(&f.env(&transport), permit, &src(), "0.5.0");
        assert!(offer.is_ok(), "{offer:?}");
        assert_eq!(transport.requested().len(), 4);
    }

    #[test]
    fn an_expired_permit_causes_no_request() {
        let f = fixture();
        let transport = release_routes(MockTransport::new(), 5);
        let permit = manual_permit(&f);
        f.clock.advance(PERMIT_TTL + Duration::from_secs(1));
        let result = check_for_update(&f.env(&transport), permit, &src(), "0.5.0");
        assert_eq!(result.err(), Some(CheckError::PermitExpired));
        assert!(transport.requested().is_empty());
        assert_eq!(f.store.load().unwrap().generation, 0);
        // A permit used in time works.
        let permit = manual_permit(&f);
        f.clock.advance(PERMIT_TTL);
        assert!(check_for_update(&f.env(&transport), permit, &src(), "0.5.0").is_ok());
    }

    #[test]
    fn a_condition_withdrawn_before_the_check_stops_it_before_any_request() {
        let f = fixture();
        let transport = release_routes(MockTransport::new(), 5);
        let cases: Vec<(Conditions, CheckError)> = vec![
            (
                Conditions {
                    consent: UpdateConsent::Disabled,
                    ..conditions(WIN)
                },
                CheckError::Blocked(CheckBlocked::Consent),
            ),
            (
                Conditions {
                    storage: StorageHealth::Corrupt,
                    ..conditions(WIN)
                },
                CheckError::Blocked(CheckBlocked::Storage(StorageHealth::Corrupt)),
            ),
            (conditions(Channel::Msix), CheckError::ChannelChanged),
            (
                conditions(Channel::WindowsPortable),
                CheckError::ChannelChanged,
            ),
        ];
        for (now, expected) in cases {
            let source = move || now;
            let result = check_for_update(&f.env(&transport), auto_permit(&f), &source, "0.5.0");
            assert_eq!(result.err(), Some(expected));
        }
        assert!(transport.requested().is_empty());
        assert_eq!(f.store.load().unwrap().generation, 0);
    }

    /// Conditions that are fine for the first `allowed` reads and then change.
    fn changing_after(allowed: usize, then: Conditions) -> impl Fn() -> Conditions {
        let reads = std::sync::atomic::AtomicUsize::new(0);
        move || {
            if reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < allowed {
                conditions(WIN)
            } else {
                then
            }
        }
    }

    #[test]
    fn conditions_are_read_again_before_every_request_including_redirect_hops() {
        let cdn = "https://objects.githubusercontent.com/x/status.json";
        let first = url(TrustDocument::KeyStatus);
        let changes: Vec<(Conditions, CheckError)> = vec![
            (
                Conditions {
                    consent: UpdateConsent::Disabled,
                    ..conditions(WIN)
                },
                CheckError::Blocked(CheckBlocked::Consent),
            ),
            (
                Conditions {
                    storage: StorageHealth::NotWritable,
                    ..conditions(WIN)
                },
                CheckError::Blocked(CheckBlocked::Storage(StorageHealth::NotWritable)),
            ),
            (conditions(Channel::Unknown), CheckError::ChannelChanged),
        ];
        for (then, expected) in changes {
            let f = fixture();
            // The first document redirects to the CDN. Reads: 1 = start of the
            // attempt, 2 = the first hop; the third (the redirect hop) is
            // refused and no request is made.
            let transport =
                release_routes(MockTransport::new(), 5).route(&first, Route::redirect(cdn));
            let source = changing_after(2, then);
            let result = check_for_update(&f.env(&transport), auto_permit(&f), &source, "0.5.0");
            assert_eq!(result.err(), Some(expected));
            assert_eq!(transport.requested(), vec![first.clone()]);
            assert_eq!(f.store.load().unwrap().generation, 0);
        }
    }

    #[test]
    fn the_offer_carries_the_exact_documents_it_was_verified_from() {
        let f = fixture();
        let transport = release_routes(MockTransport::new(), 5);
        let source = || conditions(WIN);
        let offer =
            check_for_update(&f.env(&transport), auto_permit(&f), &source, "0.5.0").unwrap();
        let mut status = status_value();
        status["statement_id"] = json!(5);
        let (status_doc, status_sig) = signed_status(&status);
        let mut manifest = manifest_value();
        manifest["key_status_id"] = json!(5);
        manifest["sequence"] = json!(10);
        let (manifest_doc, manifest_sig) = signed_manifest(&manifest);
        assert_eq!(
            offer.documents(),
            Some(&SignedBundle {
                status: status_doc,
                status_sig,
                manifest: manifest_doc,
                manifest_sig,
            })
        );
    }

    #[test]
    fn conditions_changing_between_the_signed_documents_stop_the_next_request() {
        let f = fixture();
        let transport = release_routes(MockTransport::new(), 5);
        // Reads: 1 = attempt, 2 and 3 = status and its signature; the manifest
        // request (the 4th read) is refused.
        let source = changing_after(
            3,
            Conditions {
                consent: UpdateConsent::Disabled,
                ..conditions(WIN)
            },
        );
        let result = check_for_update(&f.env(&transport), auto_permit(&f), &source, "0.5.0");
        assert_eq!(
            result.err(),
            Some(CheckError::Blocked(CheckBlocked::Consent))
        );
        assert_eq!(
            transport.requested(),
            vec![
                url(TrustDocument::KeyStatus),
                url(TrustDocument::KeyStatusSignature)
            ]
        );
    }

    #[test]
    fn a_restart_between_permit_and_use_needs_a_new_permit() {
        // The permit lives in memory only: a restarted application has none and
        // cannot reuse the reservation; the persisted attempt keeps the next
        // automatic check away for the interval.
        let d = ledger_dir();
        let clock = ManualClock::new(NOW);
        let ledger = AttemptLedger::open(d.path()).unwrap();
        let _lost_in_the_crash =
            CheckPermit::issue_automatic(&conditions(WIN), &ledger, &clock).unwrap();
        drop(ledger);
        let restarted = AttemptLedger::open(d.path()).unwrap();
        assert_eq!(
            CheckPermit::issue_automatic(&conditions(WIN), &restarted, &clock).err(),
            Some(CheckBlocked::NotDue)
        );
        // A manual check is still possible.
        assert!(CheckPermit::issue_manual(&conditions(WIN), &clock).is_ok());
    }

    #[test]
    fn the_check_runs_for_the_channel_of_the_permit_not_a_hard_coded_one() {
        let f = fixture();
        let transport = release_routes(MockTransport::new(), 5);
        let portable = Channel::WindowsPortable;
        let permit = CheckPermit::issue_manual(&conditions(portable), f.clock.as_ref()).unwrap();
        assert_eq!(permit.channel(), portable);
        let source = || conditions(portable);
        let offer = check_for_update(&f.env(&transport), permit, &source, "0.5.0").unwrap();
        // The offer is bound to the permit's channel: it authorizes nothing for
        // the installer channel.
        let for_portable = f.store.current(f.clock.as_ref(), portable).unwrap();
        let for_installer = f.store.current(f.clock.as_ref(), WIN).unwrap();
        assert!(offer.authorize_artifact(&for_portable).is_ok());
        assert!(offer.authorize_artifact(&for_installer).is_err());
    }

    // ----------------------------------------------------------------- check

    #[test]
    fn a_check_verifies_persists_and_returns_the_offer() {
        let f = fixture();
        let transport = release_routes(MockTransport::new(), 5);
        let offer = check(&f, &transport).unwrap();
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
        let result = check_with(&env, &f, &src());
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
        let result = check(&f, &transport);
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
        let result = check(&f, &transport);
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
            let result = check(&f, &transport);
            assert_eq!(result.err(), Some(CheckError::Transport(error)));
        }
        // Everything offline: nothing is stored.
        let f = fixture();
        let transport = MockTransport::new();
        let result = check(&f, &transport);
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
            check(&f, &transport).err(),
            Some(CheckError::Transport(TransportError::TooLarge))
        );
        let transport = release_routes(MockTransport::new(), 5).route(
            &url(TrustDocument::KeyStatus),
            Route::redirect("https://evil.example/key-status.json"),
        );
        assert_eq!(
            check(&f, &transport).err(),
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
        let result = check(&f, &transport);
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
                    .update_raw(|s| {
                        let mut next = s.clone();
                        next.last_seen_unix += 1;
                        Ok(next)
                    })
                    .unwrap();
            }
        }));
        let offer = check(&f, &transport).unwrap();
        assert_eq!(offer.target().to_string(), "0.5.1");
    }

    // -------------------------------------------------------------- download

    fn authorized(f: &Fixture) -> AuthorizedArtifact {
        let offer = offer_for_release(f, 5);
        let current = f.store.current(f.clock.as_ref(), WIN).unwrap();
        offer.authorize_artifact(&current).unwrap()
    }

    fn signed_macos_documents() -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
        let (status, status_signature) = signed_status(&status_value());
        let (manifest, manifest_signature) = signed_manifest(&manifest_value());
        (status, status_signature, manifest, manifest_signature)
    }

    #[test]
    fn staged_reauthorization_issues_a_fresh_typed_package_for_its_channel() {
        let f = fixture();
        let (status, status_signature, manifest, manifest_signature) = signed_macos_documents();
        let package = reauthorize_staged_package(
            &f.store,
            f.clock.as_ref(),
            &f.anchors,
            WIN,
            "0.5.0",
            StagedReleaseDocuments {
                status: &status,
                status_signature: &status_signature,
                manifest: &manifest,
                manifest_signature: &manifest_signature,
            },
            PACKAGE,
        )
        .unwrap();
        assert_eq!(package.channel(), WIN);
        assert_eq!(package.target().to_string(), "0.5.1");
        assert_eq!(package.artifact().name.as_str(), "AUM-Setup-0.5.1.exe");
    }

    #[test]
    fn staged_reauthorization_rejects_replaced_package_bytes() {
        let f = fixture();
        let (status, status_signature, manifest, manifest_signature) = signed_macos_documents();
        let error = reauthorize_staged_package(
            &f.store,
            f.clock.as_ref(),
            &f.anchors,
            WIN,
            "0.5.0",
            StagedReleaseDocuments {
                status: &status,
                status_signature: &status_signature,
                manifest: &manifest,
                manifest_signature: &manifest_signature,
            },
            b"replaced bytes".as_slice(),
        )
        .unwrap_err();
        assert!(matches!(error, StagedPackageError::Package(_)));
    }

    #[test]
    fn staged_macos_reauthorization_is_no_longer_blocked_by_the_release_flag() {
        let f = fixture();
        let (status, status_signature, manifest, manifest_signature) = signed_macos_documents();
        let error = reauthorize_staged_package(
            &f.store,
            f.clock.as_ref(),
            &f.anchors,
            Channel::MacDmgIntel,
            "0.5.0",
            StagedReleaseDocuments {
                status: &status,
                status_signature: &status_signature,
                manifest: &manifest,
                manifest_signature: &manifest_signature,
            },
            PACKAGE,
        )
        .err();
        assert!(!matches!(
            error,
            Some(StagedPackageError::Authorization(
                AuthorizationError::Select(
                    super::super::artifact::SelectError::NativeMacosDisabled
                )
            ))
        ));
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
                let base = store.current(clock.as_ref(), WIN).unwrap();
                let status =
                    verify_key_status(&doc, &sig, &anchors(), clock.now_unix(), base.state())
                        .unwrap();
                store.accept_status(&base, &status).unwrap();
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
        accept(&f, 6);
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
        let dir = f._dir.path().join("state");
        transport.on_read = Some(Arc::new(move |delivered| {
            if delivered >= 8 {
                for name in ["trust-state.json", "trust-state.floor"] {
                    std::fs::write(dir.join(name), b"damaged").unwrap();
                }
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
        // A `.part` of someone else (an older attempt, another program) is not
        // adopted, continued, replaced or deleted: our part has its own name.
        std::fs::write(
            f.root.path().join("AUM-Setup-0.5.1.exe.part"),
            b"old partial",
        )
        .unwrap();
        download(&f, &transport, &artifact, &mut Vec::new()).unwrap();
        let mut left = f.leftovers();
        left.sort();
        assert_eq!(
            left,
            vec![
                "AUM-Setup-0.5.1.exe".to_string(),
                "AUM-Setup-0.5.1.exe.part".to_string()
            ]
        );
        assert_eq!(
            std::fs::read(f.root.path().join("AUM-Setup-0.5.1.exe.part")).unwrap(),
            b"old partial"
        );
        assert_eq!(
            std::fs::read(f.root.path().join("AUM-Setup-0.5.1.exe")).unwrap(),
            PACKAGE
        );
    }

    // ------------------------------------------------------ races on the part

    /// Our part file (the one with a random name) in the staging folder.
    fn own_part(root: &std::path::Path) -> Option<std::path::PathBuf> {
        std::fs::read_dir(root)
            .ok()?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .find(|p| {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                name.starts_with("AUM-Setup-0.5.1.exe.")
                    && name.ends_with(".part")
                    && name.len() > 30
            })
    }

    #[test]
    fn replacing_the_part_by_name_during_the_download_cannot_change_what_is_published() {
        let f = fixture();
        let artifact = authorized(&f);
        let mut transport = package_transport(Route::ok(PACKAGE));
        let root = f.root.path().to_path_buf();
        let swapped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&swapped);
        transport.on_read = Some(Arc::new(move |delivered| {
            if delivered >= 8 && !flag.load(std::sync::atomic::Ordering::SeqCst) {
                if let Some(part) = own_part(&root) {
                    // The attack: delete our part and plant another file there.
                    if std::fs::remove_file(&part).is_ok()
                        && std::fs::write(&part, b"planted by someone else").is_ok()
                    {
                        flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            }
        }));
        let result = download(&f, &transport, &artifact, &mut Vec::new());
        let final_path = f.root.path().join("AUM-Setup-0.5.1.exe");
        if swapped.load(std::sync::atomic::Ordering::SeqCst) {
            // Possible where open files can be unlinked (macOS): detected, the
            // planted file is neither published nor deleted.
            assert_eq!(result.err(), Some(DownloadError::Fs(FsError::Replaced)));
            assert!(!final_path.exists());
            let planted = own_part(f.root.path()).expect("the foreign file is untouched");
            assert_eq!(std::fs::read(planted).unwrap(), b"planted by someone else");
        } else {
            // Windows: the held part cannot be deleted or renamed at all.
            result.unwrap();
            assert_eq!(std::fs::read(&final_path).unwrap(), PACKAGE);
            assert_eq!(f.leftovers(), vec!["AUM-Setup-0.5.1.exe".to_string()]);
        }
    }

    #[test]
    fn rewriting_the_part_in_place_during_the_download_is_caught_by_the_second_hash() {
        let f = fixture();
        let artifact = authorized(&f);
        let mut transport = package_transport(Route::ok(PACKAGE));
        let root = f.root.path().to_path_buf();
        let tampered = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&tampered);
        transport.on_read = Some(Arc::new(move |delivered| {
            if delivered >= 12 && !flag.load(std::sync::atomic::Ordering::SeqCst) {
                if let Some(part) = own_part(&root) {
                    let opened = std::fs::OpenOptions::new().write(true).open(&part);
                    if let Ok(mut file) = opened {
                        if file.write_all(b"EVIL").is_ok() {
                            flag.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                }
            }
        }));
        let result = download(&f, &transport, &artifact, &mut Vec::new());
        let final_path = f.root.path().join("AUM-Setup-0.5.1.exe");
        if tampered.load(std::sync::atomic::Ordering::SeqCst) {
            // Where the part can be opened for writing by name (macOS, same
            // user) the bytes that were hashed on the way in are not the bytes
            // in the file: the read-back through our handle refuses it.
            assert_eq!(
                result.err(),
                Some(DownloadError::Package(PackageError::HashMismatch))
            );
            assert!(!final_path.exists());
            assert!(f.leftovers().is_empty(), "{:?}", f.leftovers());
        } else {
            // Windows: no write access to the held file from outside.
            result.unwrap();
            assert_eq!(std::fs::read(&final_path).unwrap(), PACKAGE);
        }
    }

    #[test]
    fn a_link_or_junction_in_the_staging_path_is_refused_before_anything_is_written() {
        let f = fixture();
        let artifact = authorized(&f);
        let outside = f._dir.path().join("outside");
        std::fs::create_dir_all(outside.join("child")).unwrap();
        let link = f._dir.path().join("link");
        if !crate::update::secure_fs::dir_link(&outside, &link) {
            eprintln!("skipped: cannot create a directory link here");
            return;
        }
        let transport = package_transport(Route::ok(PACKAGE));
        for root in [link.clone(), link.join("child")] {
            let root = TransactionRoot::new(&root).unwrap();
            let result = download_package(
                &f.env(&transport),
                WIN,
                &artifact,
                &root,
                &name(),
                &mut |_| {},
            );
            assert_eq!(
                result.err(),
                Some(DownloadError::Fs(FsError::LinkOrReparse))
            );
        }
        assert!(transport.requested().is_empty());
        assert_eq!(std::fs::read_dir(outside.join("child")).unwrap().count(), 0);
    }

    #[test]
    fn a_link_in_place_of_the_final_name_is_never_followed_or_replaced() {
        let f = fixture();
        let artifact = authorized(&f);
        let outside = f._dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let at = f.root.path().join("AUM-Setup-0.5.1.exe");
        if !crate::update::secure_fs::dir_link(&outside, &at) {
            eprintln!("skipped: cannot create a directory link here");
            return;
        }
        let transport = package_transport(Route::ok(PACKAGE));
        let result = download(&f, &transport, &artifact, &mut Vec::new());
        assert_eq!(result.err(), Some(DownloadError::AlreadyExists));
        assert!(transport.requested().is_empty());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[test]
    fn a_name_planted_during_the_download_is_not_replaced() {
        let f = fixture();
        let artifact = authorized(&f);
        let mut transport = package_transport(Route::ok(PACKAGE));
        let planted = f.root.path().join("AUM-Setup-0.5.1.exe");
        transport.on_read = Some(Arc::new({
            let planted = planted.clone();
            move |delivered| {
                if delivered >= 8 {
                    let _ = std::fs::write(&planted, b"planted");
                }
            }
        }));
        let result = download(&f, &transport, &artifact, &mut Vec::new());
        assert_eq!(result.err(), Some(DownloadError::AlreadyExists));
        assert_eq!(std::fs::read(&planted).unwrap(), b"planted");
        assert_eq!(f.leftovers(), vec!["AUM-Setup-0.5.1.exe".to_string()]);
    }

    #[test]
    fn concurrent_downloads_of_the_same_name_publish_exactly_one_file() {
        let f = fixture();
        let artifact = authorized(&f);
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let make = || {
            let mut transport = package_transport(Route::ok(PACKAGE));
            let barrier = Arc::clone(&barrier);
            let once = std::sync::atomic::AtomicBool::new(false);
            transport.on_read = Some(Arc::new(move |delivered| {
                // Both downloads are in flight (each holds its own part) before
                // either one may finish.
                if delivered >= 8 && !once.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    barrier.wait();
                }
            }));
            transport
        };
        let (t1, t2) = (make(), make());
        let (r1, r2) = std::thread::scope(|scope| {
            let a = scope.spawn(|| download(&f, &t1, &artifact, &mut Vec::new()));
            let b = scope.spawn(|| download(&f, &t2, &artifact, &mut Vec::new()));
            (a.join().unwrap(), b.join().unwrap())
        });
        let outcomes = [r1.map(|_| ()), r2.map(|_| ())];
        assert_eq!(
            outcomes.iter().filter(|r| r.is_ok()).count(),
            1,
            "{outcomes:?}"
        );
        assert!(
            outcomes.contains(&Err(DownloadError::AlreadyExists)),
            "{outcomes:?}"
        );
        assert_eq!(f.leftovers(), vec!["AUM-Setup-0.5.1.exe".to_string()]);
        assert_eq!(
            std::fs::read(f.root.path().join("AUM-Setup-0.5.1.exe")).unwrap(),
            PACKAGE
        );
    }

    #[test]
    fn a_failed_attempt_removes_only_its_own_part() {
        let f = fixture();
        let artifact = authorized(&f);
        // Someone else's files, including ones that look like a part.
        for foreign in [
            "AUM-Setup-0.5.1.exe.part",
            "AUM-Setup-0.5.1.exe.old.part",
            "other.bin",
        ] {
            std::fs::write(f.root.path().join(foreign), b"foreign").unwrap();
        }
        let mut corrupt = PACKAGE.to_vec();
        corrupt[0] ^= 1;
        let transport = package_transport(Route::ok(&corrupt));
        let result = download(&f, &transport, &artifact, &mut Vec::new());
        assert_eq!(
            result.err(),
            Some(DownloadError::Package(PackageError::HashMismatch))
        );
        let mut left = f.leftovers();
        left.sort();
        assert_eq!(
            left,
            vec![
                "AUM-Setup-0.5.1.exe.old.part".to_string(),
                "AUM-Setup-0.5.1.exe.part".to_string(),
                "other.bin".to_string()
            ]
        );
        for name in &left {
            assert_eq!(std::fs::read(f.root.path().join(name)).unwrap(), b"foreign");
        }
    }

    // ------------------------------------------------------- lost trust state

    #[test]
    fn a_lost_trust_state_blocks_updating_until_a_newer_signed_statement() {
        let f = fixture();
        offer_for_release(&f, 5);
        let state_dir = f._dir.path().join("state");
        std::fs::remove_file(state_dir.join("trust-state.json")).unwrap();
        let before = std::fs::read_dir(&state_dir).unwrap().count();
        // The same (replayed) statement does not recover and writes nothing.
        let transport = release_routes(MockTransport::new(), 5);
        let result = check(&f, &transport);
        assert_eq!(
            result.err(),
            Some(CheckError::Store(StoreError::RecoveryRefused))
        );
        assert!(!state_dir.join("trust-state.json").exists());
        assert_eq!(std::fs::read_dir(&state_dir).unwrap().count(), before);
        // The next release's statement recovers, and the check proceeds.
        let transport = release_routes(MockTransport::new(), 6);
        let offer = check(&f, &transport).unwrap();
        assert_eq!(offer.target().to_string(), "0.5.1");
        assert_eq!(f.store.load().unwrap().state.statement_id, 6);
        // And replaying the old release is refused again.
        let transport = release_routes(MockTransport::new(), 5);
        assert!(matches!(
            check(&f, &transport).err(),
            Some(CheckError::Trust(_))
        ));
    }
}
