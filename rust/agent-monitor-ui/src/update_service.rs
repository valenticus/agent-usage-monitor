//! F9.3: the application side of the updater.
//!
//! This module turns the accepted F9.2 core into what the user interface needs,
//! without touching the core's rules:
//!
//! * [`UpdateEngine`] is the seam to the verify-only core. [`CoreEngine`] is the
//!   real implementation (`CheckPermit`, `AttemptLedger`, `TrustStore`,
//!   `check_for_update`, `GuardedTransport`, `download_package`); tests inject a
//!   fake engine with mock offers, or the real engine with a fake `Transport`.
//! * [`InstallerAdapter`] is the seam to the platform installers of F9.4-F9.6.
//!   Until one is ready ([`UnavailableInstaller`]) **nothing is installed**:
//!   the single "Update" action is not offered and no download is started.
//! * [`Controller`] is the state machine behind the Settings -> About block. It
//!   allows one operation at a time (no duplicated requests), reports only real
//!   events (bytes received, hashing, adapter events) and never invents
//!   progress or completion.
//! * [`NotifiedStore`] remembers the last version the user was told about, so a
//!   version produces one notification.
//!
//! Everything here is blocking and runs on a worker thread; the UI layer maps
//! [`Event`]s back to the event loop. `APP_UPDATES_ENABLED` stays false in
//! production, so no part of this runs there.
#![allow(dead_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use agent_usage_monitor_core::update::{
    AUTOMATIC_CHECK_INTERVAL, AttemptLedger, AuthorizedOffer, CancelFlag, Channel, CheckBlocked,
    CheckError, CheckMode, CheckPermit, Clock, ConditionSource, DownloadError, GuardedTransport,
    OfferRejected, Response, Timeouts, TransactionRoot, Transport, TransportError, TrustAnchors,
    TrustStore, TxName, UpdateConsent, UpdateEnv, UpdateUrl, VerifiedPackage, check_for_update,
    download_package,
};

/// A verified offer as the interface sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferInfo {
    pub version: String,
    /// The installed version has been revoked: the update is recommended.
    pub current_revoked: bool,
}

/// Why something did not work, in the terms the interface explains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Offline,
    Timeout,
    Tls,
    Http(u16),
    /// The answer was malformed or too large.
    Invalid,
    /// Trust metadata is missing, expired, wrongly signed or revoked. This is
    /// **never** an available update: the interface falls back to a notice.
    Unverified,
    /// Another process or thread holds the update store.
    Busy,
    /// The store or the staging folder cannot be used.
    Storage,
    DiskFull,
    /// Consent, channel or storage no longer allow the operation.
    Blocked,
    /// The downloaded bytes did not match the signed size or hash.
    Integrity,
    /// The user cancelled.
    Cancelled,
    /// The automatic schedule says "not now". Never shown.
    NotDue,
    /// No installer is ready for this channel.
    NotReady,
    /// The installation failed and the previous version is confirmed intact.
    Reverted,
    /// The installation failed and the installed version could not be confirmed.
    Unconfirmed,
    /// The persisted update journal is corrupt; automatic recovery stopped.
    CorruptJournal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Check,
    Download,
    Install,
}

/// What the About block shows. One value at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Checking,
    Current,
    Available(OfferInfo),
    Downloading {
        received: u64,
        total: u64,
    },
    /// All bytes arrived; size and hash are being verified again.
    Verifying,
    Preparing,
    Installing,
    Restarting,
    Failed {
        stage: Stage,
        failure: Failure,
    },
}

impl Phase {
    /// A step that is running right now (the interface offers no new action).
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Phase::Checking
                | Phase::Downloading { .. }
                | Phase::Verifying
                | Phase::Preparing
                | Phase::Installing
                | Phase::Restarting
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckKind {
    Manual,
    Automatic,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    Available(OfferInfo),
    Current,
}

/// The seam to the update core.
pub trait UpdateEngine: Send + Sync {
    fn check(&self, kind: CheckKind) -> Result<CheckOutcome, Failure>;
    /// Scheduling hint only. The automatic check still reserves its attempt
    /// through the authoritative ledger before any network request.
    fn automatic_check_delay(&self) -> std::time::Duration {
        AUTOMATIC_CHECK_INTERVAL
    }
    /// Downloads and verifies the package of `offer`; `progress(received,
    /// total)` reports real bytes.
    fn download(
        &self,
        offer: &OfferInfo,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), Failure>;
    /// Asks the running network step to stop.
    fn cancel(&self);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallEvent {
    Preparing,
    Installing,
    Restarting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallError {
    NotReady,
    /// Failed, and the adapter confirmed that the previous version is intact.
    Reverted,
    /// Failed, and the adapter could not confirm the state of the installed version.
    Unconfirmed,
}

/// The seam to the platform installers (F9.4-F9.6).
pub trait InstallerAdapter: Send + Sync {
    /// Whether this channel can really replace the application now.
    fn is_ready(&self) -> bool;
    /// Installs the verified package of `offer`, reporting real stages.
    fn install(
        &self,
        offer: &OfferInfo,
        events: &mut dyn FnMut(InstallEvent),
    ) -> Result<(), InstallError>;
}

/// F9.3 ships no installer: nothing can be installed in production.
pub struct UnavailableInstaller;

impl InstallerAdapter for UnavailableInstaller {
    fn is_ready(&self) -> bool {
        false
    }

    fn install(
        &self,
        _offer: &OfferInfo,
        _events: &mut dyn FnMut(InstallEvent),
    ) -> Result<(), InstallError> {
        Err(InstallError::NotReady)
    }
}

// ----------------------------------------------------------------- surface

/// What the About block offers for a channel and a consent state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    /// Demo or QA process: nothing is shown or run.
    Hidden,
    /// Microsoft Store: updates come through the Store.
    NoticeStore,
    /// Identity could not be proven: checks are off (fail closed).
    Unavailable,
    /// A legacy profile never chose: the one-time invitation, no network.
    Invitation,
    /// Checking is possible. `can_install` is true only on a self-updating
    /// channel (Homebrew and unmanaged installs are told, never replaced).
    Checks {
        automatic: bool,
        self_updating: bool,
        homebrew: bool,
    },
}

pub fn surface(channel: Channel, consent: UpdateConsent) -> Surface {
    match channel {
        Channel::Msix => return Surface::NoticeStore,
        Channel::Unknown => return Surface::Unavailable,
        _ => {}
    }
    match consent {
        UpdateConsent::NotApplicable => Surface::Hidden,
        UpdateConsent::NeedsInvitation => Surface::Invitation,
        UpdateConsent::Enabled | UpdateConsent::Disabled => Surface::Checks {
            automatic: consent == UpdateConsent::Enabled,
            self_updating: channel.self_updating(),
            homebrew: channel == Channel::Homebrew,
        },
    }
}

// -------------------------------------------------------------- controller

/// What the controller reports to its caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Phase(Phase),
    /// A version the user has not been told about yet (at most once per
    /// version, persisted). Only automatic checks produce it.
    NewVersion(String),
}

struct Inner {
    phase: Phase,
    offer: Option<OfferInfo>,
}

pub struct Controller {
    engine: Arc<dyn UpdateEngine>,
    installer: Arc<dyn InstallerAdapter>,
    busy: AtomicBool,
    inner: Mutex<Inner>,
    notified: Mutex<NotifiedStore>,
}

/// Held while an operation runs; dropping it allows the next one.
pub struct BusyGuard<'a>(&'a AtomicBool);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Controller {
    pub fn new(
        engine: Arc<dyn UpdateEngine>,
        installer: Arc<dyn InstallerAdapter>,
        notified: NotifiedStore,
    ) -> Self {
        Controller {
            engine,
            installer,
            busy: AtomicBool::new(false),
            inner: Mutex::new(Inner {
                phase: Phase::Idle,
                offer: None,
            }),
            notified: Mutex::new(notified),
        }
    }

    pub fn automatic_check_delay(&self) -> std::time::Duration {
        self.engine.automatic_check_delay()
    }

    pub fn phase(&self) -> Phase {
        self.inner
            .lock()
            .map(|inner| inner.phase.clone())
            .unwrap_or(Phase::Idle)
    }

    /// The version waiting for the user (tray item, About text), if any.
    pub fn pending_version(&self) -> Option<String> {
        let inner = self.inner.lock().ok()?;
        match inner.phase {
            Phase::Current | Phase::Idle | Phase::Checking => inner
                .offer
                .as_ref()
                .filter(|_| matches!(inner.phase, Phase::Checking))
                .map(|offer| offer.version.clone()),
            _ => inner.offer.as_ref().map(|offer| offer.version.clone()),
        }
    }

    pub fn installer_ready(&self) -> bool {
        self.installer.is_ready()
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }

    fn try_begin(&self) -> Option<BusyGuard<'_>> {
        self.busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| BusyGuard(&self.busy))
    }

    fn set(&self, phase: Phase, emit: &mut dyn FnMut(Event)) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.phase = phase.clone();
        }
        emit(Event::Phase(phase));
    }

    fn remember_offer(&self, offer: Option<OfferInfo>) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.offer = offer;
        }
    }

    /// One check. Returns false when another operation is already running (no
    /// second request is made) or an automatic check was not due.
    pub fn run_check(&self, kind: CheckKind, emit: &mut dyn FnMut(Event)) -> bool {
        let Some(_guard) = self.try_begin() else {
            return false;
        };
        if kind == CheckKind::Manual {
            self.set(Phase::Checking, emit);
        }
        match self.engine.check(kind) {
            Ok(CheckOutcome::Available(offer)) => {
                self.remember_offer(Some(offer.clone()));
                let version = offer.version.clone();
                self.set(Phase::Available(offer), emit);
                if kind == CheckKind::Automatic {
                    let first_time = self
                        .notified
                        .lock()
                        .map(|mut store| store.should_notify(&version))
                        .unwrap_or(false);
                    if first_time {
                        emit(Event::NewVersion(version));
                    }
                }
                true
            }
            Ok(CheckOutcome::Current) => {
                self.remember_offer(None);
                if kind == CheckKind::Manual || self.phase() != Phase::Idle {
                    self.set(Phase::Current, emit);
                }
                true
            }
            Err(Failure::NotDue) => false,
            Err(failure) => {
                // A background failure stays quiet; the user asked only for
                // the manual one.
                if kind == CheckKind::Manual {
                    self.set(
                        Phase::Failed {
                            stage: Stage::Check,
                            failure,
                        },
                        emit,
                    );
                } else if self.phase() == Phase::Checking {
                    self.set(Phase::Idle, emit);
                }
                true
            }
        }
    }

    /// The single "Update" action: download, verify, prepare, install,
    /// restart, each reported only when it really happens. Nothing starts
    /// unless an installer is ready and there is a verified offer.
    pub fn run_update(&self, emit: &mut dyn FnMut(Event)) -> bool {
        if !self.installer.is_ready() {
            return false;
        }
        let Some(offer) = self.inner.lock().ok().and_then(|inner| inner.offer.clone()) else {
            return false;
        };
        let Some(_guard) = self.try_begin() else {
            return false;
        };
        self.set(
            Phase::Downloading {
                received: 0,
                total: 0,
            },
            emit,
        );
        let mut last_reported = u64::MAX;
        let result = self.engine.download(&offer, &mut |received, total| {
            // Report whole-percent steps (and the first and last event), not
            // every chunk.
            let step = (received * 100).checked_div(total).unwrap_or(0);
            if step == last_reported && received < total {
                return;
            }
            last_reported = step;
            if total > 0 && received >= total {
                self.set(Phase::Verifying, emit);
            } else {
                self.set(Phase::Downloading { received, total }, emit);
            }
        });
        match result {
            Ok(()) => {}
            Err(Failure::Cancelled) => {
                self.set(Phase::Available(offer), emit);
                return true;
            }
            Err(failure) => {
                self.set(
                    Phase::Failed {
                        stage: Stage::Download,
                        failure,
                    },
                    emit,
                );
                return true;
            }
        }
        let mut restarting = false;
        let installed = self.installer.install(&offer, &mut |event| match event {
            InstallEvent::Preparing => self.set(Phase::Preparing, emit),
            InstallEvent::Installing => self.set(Phase::Installing, emit),
            InstallEvent::Restarting => {
                restarting = true;
                self.set(Phase::Restarting, emit);
            }
        });
        match installed {
            Ok(()) if restarting => {}
            Ok(()) => {
                self.remember_offer(None);
                self.set(Phase::Current, emit);
            }
            Err(error) => {
                let failure = match error {
                    InstallError::NotReady => Failure::NotReady,
                    InstallError::Reverted => Failure::Reverted,
                    InstallError::Unconfirmed => Failure::Unconfirmed,
                };
                self.set(
                    Phase::Failed {
                        stage: Stage::Install,
                        failure,
                    },
                    emit,
                );
            }
        }
        true
    }

    /// The user cancels a running download.
    pub fn cancel(&self) {
        self.engine.cancel();
    }
}

// ---------------------------------------------------------- notified store

const NOTIFIED_FILE: &str = "update-notified.json";

/// The last version the user was told about. A version is announced once;
/// only a newer one is announced again.
pub struct NotifiedStore {
    path: Option<PathBuf>,
    last: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct NotifiedFile {
    version: String,
}

impl NotifiedStore {
    /// Memory only (tests, or no usable folder).
    pub fn in_memory() -> Self {
        NotifiedStore {
            path: None,
            last: None,
        }
    }

    pub fn open(dir: &Path) -> Self {
        let path = dir.join(NOTIFIED_FILE);
        let last = std::fs::metadata(&path)
            .ok()
            .filter(|metadata| metadata.is_file() && metadata.len() <= 1024)
            .and_then(|_| std::fs::read(&path).ok())
            .and_then(|bytes| serde_json::from_slice::<NotifiedFile>(&bytes).ok())
            .map(|file| file.version);
        NotifiedStore {
            path: Some(path),
            last,
        }
    }

    /// True once per version. A version that is not newer than the one already
    /// announced is not announced again.
    pub fn should_notify(&mut self, version: &str) -> bool {
        let newer = match (&self.last, semver::Version::parse(version)) {
            (None, _) => true,
            (Some(last), Ok(candidate)) => match semver::Version::parse(last) {
                Ok(last) => candidate > last,
                Err(_) => last != version,
            },
            (Some(last), Err(_)) => last != version,
        };
        if !newer {
            return false;
        }
        self.last = Some(version.to_string());
        self.persist();
        true
    }

    fn persist(&self) {
        let Some(path) = &self.path else {
            return;
        };
        let Ok(bytes) = serde_json::to_vec(&NotifiedFile {
            version: self.last.clone().unwrap_or_default(),
        }) else {
            return;
        };
        let temp = path.with_extension("json.tmp");
        let written = (|| -> std::io::Result<()> {
            // The folder may not exist yet (it is normally created by the
            // trust store first); without it the version would be announced
            // again at every launch.
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut file = std::fs::File::create(&temp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            std::fs::rename(&temp, path)
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
    }
}

// ------------------------------------------------- signed documents (F9.4c)

/// The four signed documents the offer was verified from, byte for byte. They
/// travel with the staged package so the helper can verify the very same
/// chain again in its own process (it never trusts the application's word).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedBundle {
    pub manifest: Vec<u8>,
    pub manifest_sig: Vec<u8>,
    pub status: Vec<u8>,
    pub status_sig: Vec<u8>,
}

/// Where a verified package is staged and how the transaction is recorded. The
/// Windows installer channel implements it (`update_helper::staging`); other
/// channels use none and keep the plain download.
pub trait StagingPolicy: Send + Sync {
    /// A package for `offer` is about to be downloaded: records the transaction
    /// and returns the only file name the package may be staged under.
    fn begin(&self, offer: &OfferInfo, installed: &str) -> Result<TxName, Failure>;
    /// The package was downloaded and verified: stores the signed documents
    /// next to it and records it as verified.
    fn verified(&self, bundle: &SignedBundle) -> Result<(), Failure>;
    /// Receives the capability produced by the shared package verifier. Most
    /// existing platform staging policies need no additional package metadata.
    fn package_verified(&self, _package: &VerifiedPackage) -> Result<(), Failure> {
        Ok(())
    }
    /// The download did not complete: ends the transaction and removes what it staged.
    fn failed(&self, failure: Failure);
}

/// Largest signed document that is kept (the core limits are far below it).
const MAX_RECORDED_DOCUMENT: usize = 256 * 1024;
/// Pending redirect targets kept at once (four documents, a few hops each).
const MAX_RECORDED_HOPS: usize = 16;

#[derive(Default)]
struct Capture {
    generation: u64,
    slots: [Option<(Vec<u8>, bool)>; 4],
    /// Redirect targets of a signed document, by exact `Location` text: GitHub
    /// answers `latest/download/<file>` with two redirects before the final 200.
    next_hops: Vec<(String, usize)>,
}

/// Wraps the real transport and keeps the bodies of the four signed documents
/// the core fetches during a check. It only copies bytes: every decision about
/// them is still the core's.
pub struct RecordingTransport {
    inner: Arc<dyn Transport>,
    urls: [String; 4],
    capture: Arc<Mutex<Capture>>,
}

const DOCUMENTS: [agent_usage_monitor_core::update::TrustDocument; 4] = [
    agent_usage_monitor_core::update::TrustDocument::KeyStatus,
    agent_usage_monitor_core::update::TrustDocument::KeyStatusSignature,
    agent_usage_monitor_core::update::TrustDocument::Manifest,
    agent_usage_monitor_core::update::TrustDocument::ManifestSignature,
];

fn recorded_trust_url(document: agent_usage_monitor_core::update::TrustDocument) -> UpdateUrl {
    #[cfg(feature = "macos-qa")]
    {
        UpdateUrl::macos_qa_trust_document(document)
    }
    #[cfg(not(feature = "macos-qa"))]
    {
        UpdateUrl::trust_document(document)
    }
}

impl RecordingTransport {
    pub fn new(inner: Arc<dyn Transport>) -> Self {
        RecordingTransport {
            inner,
            urls: DOCUMENTS.map(|document| recorded_trust_url(document).as_str().to_string()),
            capture: Arc::new(Mutex::new(Capture::default())),
        }
    }

    /// A new check starts: whatever an earlier one recorded is forgotten.
    pub fn begin(&self) {
        if let Ok(mut capture) = self.capture.lock() {
            capture.generation += 1;
            capture.slots = Default::default();
            capture.next_hops.clear();
        }
    }

    /// The four documents of the current check, only when each arrived completely.
    pub fn take(&self) -> Option<SignedBundle> {
        let capture = self.capture.lock().ok()?;
        let mut parts = Vec::with_capacity(4);
        for slot in &capture.slots {
            match slot {
                Some((bytes, true)) => parts.push(bytes.clone()),
                _ => return None,
            }
        }
        let mut parts = parts.into_iter();
        Some(SignedBundle {
            status: parts.next()?,
            status_sig: parts.next()?,
            manifest: parts.next()?,
            manifest_sig: parts.next()?,
        })
    }
}

struct TeeReader {
    inner: Box<dyn std::io::Read + Send>,
    capture: Arc<Mutex<Capture>>,
    generation: u64,
    slot: usize,
}

impl std::io::Read for TeeReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buffer)?;
        if let Ok(mut capture) = self.capture.lock()
            && capture.generation == self.generation
        {
            let slot = &mut capture.slots[self.slot];
            if read == 0 {
                if let Some((_, complete)) = slot {
                    *complete = true;
                }
            } else if let Some((bytes, _)) = slot {
                if bytes.len() + read > MAX_RECORDED_DOCUMENT {
                    *slot = None;
                } else {
                    bytes.extend_from_slice(&buffer[..read]);
                }
            }
        }
        Ok(read)
    }
}

impl Transport for RecordingTransport {
    fn fetch(&self, url: &UpdateUrl, timeouts: &Timeouts) -> Result<Response, TransportError> {
        // A signed document is requested at its fixed URL; the core then follows
        // the redirects hop by hop, so the 200 arrives at a later URL that was
        // announced by an earlier answer for the same document.
        let document = self
            .urls
            .iter()
            .position(|known| known == url.as_str())
            .or_else(|| {
                let mut capture = self.capture.lock().ok()?;
                let at = capture
                    .next_hops
                    .iter()
                    .position(|(next, _)| next == url.as_str())?;
                Some(capture.next_hops.swap_remove(at).1)
            });
        let mut response = self.inner.fetch(url, timeouts)?;
        if let (Some(slot), true, Some(next)) = (
            document,
            matches!(response.status, 301 | 302 | 303 | 307 | 308),
            response.location.as_ref(),
        ) && let Ok(mut capture) = self.capture.lock()
            && capture.next_hops.len() < MAX_RECORDED_HOPS
        {
            capture.next_hops.push((next.clone(), slot));
        }
        if response.status == 200
            && let Some(slot) = document
        {
            let generation = {
                let mut capture = self
                    .capture
                    .lock()
                    .map_err(|_| TransportError::Io(std::io::ErrorKind::Other))?;
                capture.slots[slot] = Some((Vec::new(), false));
                capture.generation
            };
            response.body = Box::new(TeeReader {
                inner: response.body,
                capture: self.capture.clone(),
                generation,
                slot,
            });
        }
        Ok(response)
    }
}

// ----------------------------------------------------------- the real engine

/// The production engine: the accepted core, wired to its collaborators.
pub struct CoreEngine {
    store: TrustStore,
    ledger: AttemptLedger,
    clock: Arc<dyn Clock>,
    transport: Arc<dyn Transport>,
    recorder: Arc<RecordingTransport>,
    staging: Option<Arc<dyn StagingPolicy>>,
    bundle: Mutex<Option<SignedBundle>>,
    anchors: TrustAnchors,
    source: Arc<dyn ConditionSource>,
    channel: Channel,
    installed: String,
    root: TransactionRoot,
    cancel: Mutex<CancelFlag>,
    offer: Mutex<Option<AuthorizedOffer>>,
    package: Mutex<Option<VerifiedPackage>>,
}

impl CoreEngine {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        dir: &Path,
        clock: Arc<dyn Clock>,
        transport: Arc<dyn Transport>,
        anchors: TrustAnchors,
        source: Arc<dyn ConditionSource>,
        channel: Channel,
        installed: &str,
    ) -> Result<Self, Failure> {
        std::fs::create_dir_all(dir).map_err(|_| Failure::Storage)?;
        let staging = dir.join("staging");
        std::fs::create_dir_all(&staging).map_err(|_| Failure::Storage)?;
        let recorder = Arc::new(RecordingTransport::new(transport));
        Ok(CoreEngine {
            store: TrustStore::open(&dir.join("trust")).map_err(|_| Failure::Storage)?,
            ledger: AttemptLedger::open(&dir.join("trust")).map_err(|_| Failure::Storage)?,
            clock,
            transport: recorder.clone(),
            recorder,
            staging: None,
            bundle: Mutex::new(None),
            anchors,
            source,
            channel,
            installed: installed.to_string(),
            root: TransactionRoot::from_canonical(&staging).map_err(|_| Failure::Storage)?,
            cancel: Mutex::new(CancelFlag::new()),
            offer: Mutex::new(None),
            package: Mutex::new(None),
        })
    }

    /// Stages the package through `policy` (the Windows installer channel):
    /// the file gets the name the transaction journal allows and the signed
    /// documents are stored next to it.
    pub fn with_staging(mut self, policy: Arc<dyn StagingPolicy>) -> Self {
        self.staging = Some(policy);
        self
    }

    fn fresh_cancel(&self) -> CancelFlag {
        let flag = CancelFlag::new();
        if let Ok(mut slot) = self.cancel.lock() {
            *slot = flag.clone();
        }
        flag
    }
}

fn map_blocked(blocked: CheckBlocked) -> Failure {
    match blocked {
        CheckBlocked::NotDue => Failure::NotDue,
        CheckBlocked::Consent => Failure::Blocked,
        CheckBlocked::Storage(_) | CheckBlocked::TimestampNotPersisted => Failure::Storage,
    }
}

fn map_transport(error: &TransportError) -> Failure {
    match error {
        TransportError::Offline => Failure::Offline,
        TransportError::Timeout => Failure::Timeout,
        TransportError::Tls => Failure::Tls,
        TransportError::HttpStatus(code) => Failure::Http(*code),
        TransportError::Cancelled => Failure::Cancelled,
        TransportError::Refused => Failure::Blocked,
        TransportError::StorageFull => Failure::DiskFull,
        TransportError::Io(_) => Failure::Storage,
        TransportError::InvalidUrl
        | TransportError::RedirectNotAllowed
        | TransportError::TooManyRedirects
        | TransportError::TooLarge
        | TransportError::LengthMismatch
        | TransportError::Incomplete => Failure::Invalid,
    }
}

fn map_store(error: &agent_usage_monitor_core::update::StoreError) -> Failure {
    use agent_usage_monitor_core::update::StoreError;
    match error {
        StoreError::Busy => Failure::Busy,
        StoreError::Rejected(_) | StoreError::Authorization(_) => Failure::Unverified,
        _ => Failure::Storage,
    }
}

/// `Ok(None)` means "this is not an update" (current, older or a prerelease).
fn map_check_error(error: &CheckError) -> Result<(), Failure> {
    #[cfg(feature = "macos-qa")]
    eprintln!("MACOS_UPDATE_QA_CHECK: {error:?}");
    match error {
        CheckError::Offer(
            OfferRejected::AlreadyCurrent
            | OfferRejected::Downgrade
            | OfferRejected::PrereleaseNotOffered,
        ) => Ok(()),
        CheckError::Offer(_) | CheckError::Trust(_) => Err(Failure::Unverified),
        CheckError::Transport(error) => Err(map_transport(error)),
        CheckError::Store(error) => Err(map_store(error)),
        CheckError::Blocked(blocked) => Err(map_blocked(*blocked)),
        CheckError::PermitExpired | CheckError::ChannelChanged => Err(Failure::Blocked),
    }
}

fn map_download_error(error: &DownloadError) -> Failure {
    #[cfg(feature = "macos-qa")]
    eprintln!("MACOS_UPDATE_QA_DOWNLOAD: {error:?}");
    match error {
        DownloadError::Authorization(_) => Failure::Unverified,
        DownloadError::Transport(error) => map_transport(error),
        DownloadError::Package(_) => Failure::Integrity,
        DownloadError::Store(error) => map_store(error),
        DownloadError::Path(_)
        | DownloadError::AlreadyExists
        | DownloadError::Fs(_)
        | DownloadError::Io(_) => Failure::Storage,
    }
}

impl UpdateEngine for CoreEngine {
    fn automatic_check_delay(&self) -> std::time::Duration {
        self.ledger
            .next_check_delay(self.clock.now_unix())
            .unwrap_or(AUTOMATIC_CHECK_INTERVAL)
    }

    fn check(&self, kind: CheckKind) -> Result<CheckOutcome, Failure> {
        let conditions = self.source.conditions();
        let permit = match kind {
            CheckKind::Manual => CheckPermit::issue_manual(&conditions, &*self.clock),
            CheckKind::Automatic => {
                CheckPermit::issue_automatic(&conditions, &self.ledger, &*self.clock)
            }
        }
        .map_err(map_blocked)?;
        let cancel = self.fresh_cancel();
        let env = UpdateEnv {
            store: &self.store,
            clock: &*self.clock,
            transport: &*self.transport,
            cancel: &cancel,
            anchors: &self.anchors,
        };
        self.recorder.begin();
        match check_for_update(&env, permit, &*self.source, &self.installed) {
            Ok(offer) => {
                let info = OfferInfo {
                    version: offer.target().to_string(),
                    current_revoked: offer.current_revoked(),
                };
                // The documents this very offer was verified from.
                if let Ok(mut slot) = self.bundle.lock() {
                    *slot = self.recorder.take();
                }
                if let Ok(mut slot) = self.offer.lock() {
                    *slot = Some(offer);
                }
                Ok(CheckOutcome::Available(info))
            }
            Err(error) => map_check_error(&error).map(|()| CheckOutcome::Current),
        }
    }

    fn download(
        &self,
        offer: &OfferInfo,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), Failure> {
        let authorized = self
            .offer
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .filter(|authorized| authorized.target().to_string() == offer.version)
            .ok_or(Failure::Unverified)?;
        let current = self
            .store
            .current(&*self.clock, self.channel)
            .map_err(|error| map_store(&error))?;
        let artifact = authorized
            .authorize_artifact(&current)
            .map_err(|_| Failure::Unverified)?;
        let cancel = self.fresh_cancel();
        // Consent, storage and channel are read again before every request of
        // the download, redirect hops included.
        let guarded = GuardedTransport::new(
            &*self.transport,
            &*self.source,
            CheckMode::Manual,
            self.channel,
        );
        let env = UpdateEnv {
            store: &self.store,
            clock: &*self.clock,
            transport: &guarded,
            cancel: &cancel,
            anchors: &self.anchors,
        };
        let name = match &self.staging {
            Some(policy) => policy.begin(offer, &self.installed)?,
            None => artifact.artifact().name.clone(),
        };
        let downloaded =
            download_package(&env, self.channel, &artifact, &self.root, &name, &mut |p| {
                progress(p.received, p.total)
            })
            .map_err(|error| match (&error, guarded.take_refusal()) {
                (DownloadError::Transport(TransportError::Refused), Some(_)) => Failure::Blocked,
                _ => map_download_error(&error),
            });
        let verified = match downloaded {
            Ok(verified) => verified,
            Err(failure) => {
                if let Some(policy) = &self.staging {
                    policy.failed(failure);
                }
                return Err(failure);
            }
        };
        if let Some(policy) = &self.staging {
            if let Err(failure) = policy.package_verified(&verified) {
                policy.failed(failure);
                return Err(failure);
            }
            let stored = match self.bundle.lock().ok().and_then(|slot| slot.clone()) {
                Some(bundle) => policy.verified(&bundle),
                // Without the signed documents the helper could never verify it.
                None => Err(Failure::Unverified),
            };
            if let Err(failure) = stored {
                policy.failed(failure);
                return Err(failure);
            }
        }
        if let Ok(mut slot) = self.package.lock() {
            *slot = Some(verified);
        }
        Ok(())
    }

    fn cancel(&self) {
        if let Ok(slot) = self.cancel.lock() {
            slot.cancel();
        }
    }
}

// -------------------------------------------------------------------- tests

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use agent_usage_monitor_core::update::{
        Conditions, Response, StorageHealth, Timeouts, UpdateUrl,
    };
    use std::sync::atomic::AtomicUsize;

    /// A scripted engine: mock offers, no network.
    pub struct FakeEngine {
        pub checks: Mutex<Vec<Result<CheckOutcome, Failure>>>,
        pub download_result: Mutex<Result<(), Failure>>,
        pub steps: Mutex<Vec<(u64, u64)>>,
        pub check_calls: AtomicUsize,
        pub download_calls: AtomicUsize,
        pub cancelled: AtomicBool,
        pub gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl FakeEngine {
        pub fn new() -> Arc<Self> {
            Arc::new(FakeEngine {
                checks: Mutex::new(Vec::new()),
                download_result: Mutex::new(Ok(())),
                steps: Mutex::new(vec![(0, 1000), (500, 1000), (1000, 1000)]),
                check_calls: AtomicUsize::new(0),
                download_calls: AtomicUsize::new(0),
                cancelled: AtomicBool::new(false),
                gate: Mutex::new(None),
            })
        }

        pub fn push_check(&self, result: Result<CheckOutcome, Failure>) {
            self.checks.lock().unwrap().push(result);
        }
    }

    impl UpdateEngine for FakeEngine {
        fn check(&self, _kind: CheckKind) -> Result<CheckOutcome, Failure> {
            self.check_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(gate) = self.gate.lock().unwrap().take() {
                let _ = gate.recv();
            }
            let mut checks = self.checks.lock().unwrap();
            if checks.is_empty() {
                Ok(CheckOutcome::Current)
            } else {
                checks.remove(0)
            }
        }

        fn download(
            &self,
            _offer: &OfferInfo,
            progress: &mut dyn FnMut(u64, u64),
        ) -> Result<(), Failure> {
            self.download_calls.fetch_add(1, Ordering::SeqCst);
            for (received, total) in self.steps.lock().unwrap().clone() {
                if self.cancelled.load(Ordering::SeqCst) {
                    return Err(Failure::Cancelled);
                }
                progress(received, total);
            }
            *self.download_result.lock().unwrap()
        }

        fn cancel(&self) {
            self.cancelled.store(true, Ordering::SeqCst);
        }
    }

    pub struct ReadyInstaller {
        pub events: Vec<InstallEvent>,
        pub result: Result<(), InstallError>,
        pub calls: AtomicUsize,
    }

    impl InstallerAdapter for ReadyInstaller {
        fn is_ready(&self) -> bool {
            true
        }

        fn install(
            &self,
            _offer: &OfferInfo,
            events: &mut dyn FnMut(InstallEvent),
        ) -> Result<(), InstallError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            for event in &self.events {
                events(*event);
            }
            self.result
        }
    }

    pub fn offer(version: &str) -> OfferInfo {
        OfferInfo {
            version: version.to_string(),
            current_revoked: false,
        }
    }

    fn controller(engine: &Arc<FakeEngine>, installer: Arc<dyn InstallerAdapter>) -> Controller {
        Controller::new(engine.clone(), installer, NotifiedStore::in_memory())
    }

    fn ready(events: Vec<InstallEvent>, result: Result<(), InstallError>) -> Arc<ReadyInstaller> {
        Arc::new(ReadyInstaller {
            events,
            result,
            calls: AtomicUsize::new(0),
        })
    }

    fn phases(
        controller: &Controller,
        run: impl FnOnce(&Controller, &mut dyn FnMut(Event)),
    ) -> Vec<Event> {
        let mut seen = Vec::new();
        run(controller, &mut |event| seen.push(event));
        seen
    }

    #[test]
    fn a_manual_check_reports_checking_then_the_result() {
        let engine = FakeEngine::new();
        engine.push_check(Ok(CheckOutcome::Available(offer("0.5.1"))));
        let controller = controller(&engine, Arc::new(UnavailableInstaller));
        let seen = phases(&controller, |c, emit| {
            assert!(c.run_check(CheckKind::Manual, emit));
        });
        assert_eq!(
            seen,
            vec![
                Event::Phase(Phase::Checking),
                Event::Phase(Phase::Available(offer("0.5.1")))
            ]
        );
        assert_eq!(controller.pending_version().as_deref(), Some("0.5.1"));
        // A manual check never produces a notification: the user is looking.
        assert!(!seen.iter().any(|e| matches!(e, Event::NewVersion(_))));
    }

    #[test]
    fn no_update_and_errors_are_reported_and_clear_the_pending_item() {
        let engine = FakeEngine::new();
        engine.push_check(Ok(CheckOutcome::Available(offer("0.5.1"))));
        engine.push_check(Ok(CheckOutcome::Current));
        engine.push_check(Err(Failure::Offline));
        let controller = controller(&engine, Arc::new(UnavailableInstaller));
        let mut sink = |_: Event| {};
        controller.run_check(CheckKind::Manual, &mut sink);
        assert!(controller.pending_version().is_some());
        controller.run_check(CheckKind::Manual, &mut sink);
        assert_eq!(controller.phase(), Phase::Current);
        assert_eq!(controller.pending_version(), None);
        controller.run_check(CheckKind::Manual, &mut sink);
        assert_eq!(
            controller.phase(),
            Phase::Failed {
                stage: Stage::Check,
                failure: Failure::Offline
            }
        );
    }

    #[test]
    fn automatic_checks_are_quiet_and_notify_once_per_version() {
        let engine = FakeEngine::new();
        for _ in 0..3 {
            engine.push_check(Ok(CheckOutcome::Available(offer("0.5.1"))));
        }
        engine.push_check(Ok(CheckOutcome::Available(offer("0.5.2"))));
        let controller = controller(&engine, Arc::new(UnavailableInstaller));
        let mut notified = Vec::new();
        let mut shown = Vec::new();
        for _ in 0..4 {
            controller.run_check(CheckKind::Automatic, &mut |event| match event {
                Event::NewVersion(version) => notified.push(version),
                Event::Phase(phase) => shown.push(phase),
            });
        }
        // No "checking" flash for a background check.
        assert!(!shown.contains(&Phase::Checking));
        assert_eq!(notified, vec!["0.5.1".to_string(), "0.5.2".to_string()]);
    }

    #[test]
    fn a_failed_background_check_stays_silent_and_a_not_due_one_does_nothing() {
        let engine = FakeEngine::new();
        engine.push_check(Err(Failure::Offline));
        engine.push_check(Err(Failure::NotDue));
        let controller = controller(&engine, Arc::new(UnavailableInstaller));
        let mut seen = Vec::new();
        let first = controller.run_check(CheckKind::Automatic, &mut |e| seen.push(e));
        let second = controller.run_check(CheckKind::Automatic, &mut |e| seen.push(e));
        assert!(first);
        assert!(!second);
        assert!(seen.is_empty(), "{seen:?}");
        assert_eq!(controller.phase(), Phase::Idle);
    }

    #[test]
    fn a_second_operation_while_one_runs_makes_no_second_request() {
        let engine = FakeEngine::new();
        let (release, gate) = std::sync::mpsc::channel();
        *engine.gate.lock().unwrap() = Some(gate);
        let controller = Arc::new(controller(&engine, Arc::new(UnavailableInstaller)));
        let worker = {
            let controller = controller.clone();
            std::thread::spawn(move || controller.run_check(CheckKind::Manual, &mut |_| {}))
        };
        while engine.check_calls.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(controller.is_busy());
        assert!(!controller.run_check(CheckKind::Manual, &mut |_| {}));
        assert!(!controller.run_check(CheckKind::Automatic, &mut |_| {}));
        release.send(()).unwrap();
        assert!(worker.join().unwrap());
        assert_eq!(engine.check_calls.load(Ordering::SeqCst), 1);
        assert!(!controller.is_busy());
    }

    #[test]
    fn nothing_is_downloaded_or_installed_without_a_ready_installer() {
        let engine = FakeEngine::new();
        engine.push_check(Ok(CheckOutcome::Available(offer("0.5.1"))));
        let controller = controller(&engine, Arc::new(UnavailableInstaller));
        controller.run_check(CheckKind::Manual, &mut |_| {});
        assert!(!controller.installer_ready());
        assert!(!controller.run_update(&mut |_| {}));
        assert_eq!(engine.download_calls.load(Ordering::SeqCst), 0);
        assert_eq!(controller.phase(), Phase::Available(offer("0.5.1")));
    }

    #[test]
    fn the_update_cycle_reports_only_real_events_in_order() {
        let engine = FakeEngine::new();
        engine.push_check(Ok(CheckOutcome::Available(offer("0.5.1"))));
        let installer = ready(
            vec![
                InstallEvent::Preparing,
                InstallEvent::Installing,
                InstallEvent::Restarting,
            ],
            Ok(()),
        );
        let controller = controller(&engine, installer.clone());
        controller.run_check(CheckKind::Manual, &mut |_| {});
        let seen: Vec<Phase> = phases(&controller, |c, emit| {
            assert!(c.run_update(emit));
        })
        .into_iter()
        .filter_map(|e| match e {
            Event::Phase(p) => Some(p),
            Event::NewVersion(_) => None,
        })
        .collect();
        assert_eq!(
            seen,
            vec![
                Phase::Downloading {
                    received: 0,
                    total: 0
                },
                Phase::Downloading {
                    received: 0,
                    total: 1000
                },
                Phase::Downloading {
                    received: 500,
                    total: 1000
                },
                Phase::Verifying,
                Phase::Preparing,
                Phase::Installing,
                Phase::Restarting,
            ]
        );
        assert_eq!(installer.calls.load(Ordering::SeqCst), 1);
        // No invented completion: after "restarting" the phase stays there.
        assert_eq!(controller.phase(), Phase::Restarting);
    }

    #[test]
    fn download_progress_is_throttled_to_whole_percent_steps() {
        let engine = FakeEngine::new();
        *engine.steps.lock().unwrap() = (0..=10_000u64).step_by(7).map(|n| (n, 10_000)).collect();
        engine.push_check(Ok(CheckOutcome::Available(offer("0.5.1"))));
        let controller = controller(&engine, ready(vec![], Ok(())));
        controller.run_check(CheckKind::Manual, &mut |_| {});
        let mut count = 0;
        controller.run_update(&mut |_| count += 1);
        assert!(count < 200, "{count} events");
    }

    #[test]
    fn cancel_returns_to_the_offer_and_a_failure_can_be_retried() {
        let engine = FakeEngine::new();
        engine.push_check(Ok(CheckOutcome::Available(offer("0.5.1"))));
        let controller = controller(&engine, ready(vec![], Ok(())));
        controller.run_check(CheckKind::Manual, &mut |_| {});
        controller.cancel();
        controller.run_update(&mut |_| {});
        assert_eq!(controller.phase(), Phase::Available(offer("0.5.1")));
        assert_eq!(controller.pending_version().as_deref(), Some("0.5.1"));

        engine.cancelled.store(false, Ordering::SeqCst);
        *engine.download_result.lock().unwrap() = Err(Failure::Integrity);
        controller.run_update(&mut |_| {});
        assert_eq!(
            controller.phase(),
            Phase::Failed {
                stage: Stage::Download,
                failure: Failure::Integrity
            }
        );
        // The offer is kept, so "retry" is the same action again.
        assert_eq!(controller.pending_version().as_deref(), Some("0.5.1"));
        *engine.download_result.lock().unwrap() = Ok(());
        controller.run_update(&mut |_| {});
        assert_eq!(engine.download_calls.load(Ordering::SeqCst), 3);
        assert_eq!(controller.phase(), Phase::Current);
        assert_eq!(controller.pending_version(), None);
    }

    #[test]
    fn p2_restarting_is_left_for_the_confirmed_state_when_the_application_keeps_running() {
        for (error, failure) in [
            (InstallError::Reverted, Failure::Reverted),
            (InstallError::Unconfirmed, Failure::Unconfirmed),
        ] {
            let engine = FakeEngine::new();
            engine.push_check(Ok(CheckOutcome::Available(offer("0.5.1"))));
            // The adapter asked the application to exit, then learned the real verdict.
            let controller = controller(
                &engine,
                ready(
                    vec![
                        InstallEvent::Preparing,
                        InstallEvent::Installing,
                        InstallEvent::Restarting,
                    ],
                    Err(error),
                ),
            );
            controller.run_check(CheckKind::Manual, &mut |_| {});
            let mut seen = Vec::new();
            controller.run_update(&mut |event| seen.push(event));
            assert!(seen.contains(&Event::Phase(Phase::Restarting)));
            assert_eq!(
                controller.phase(),
                Phase::Failed {
                    stage: Stage::Install,
                    failure
                },
                "never left in Restarting"
            );
            assert!(!controller.phase().is_busy());
            assert!(!controller.is_busy(), "a new operation may start");
        }
    }

    #[test]
    fn an_installer_failure_is_reported_with_its_stage() {
        let engine = FakeEngine::new();
        engine.push_check(Ok(CheckOutcome::Available(offer("0.5.1"))));
        let controller = controller(
            &engine,
            ready(
                vec![InstallEvent::Preparing, InstallEvent::Installing],
                Err(InstallError::Reverted),
            ),
        );
        controller.run_check(CheckKind::Manual, &mut |_| {});
        controller.run_update(&mut |_| {});
        assert_eq!(
            controller.phase(),
            Phase::Failed {
                stage: Stage::Install,
                failure: Failure::Reverted
            }
        );
    }

    #[test]
    fn the_notified_version_survives_a_restart_and_only_newer_ones_announce() {
        let dir = tempfile::tempdir().unwrap();
        let mut first = NotifiedStore::open(dir.path());
        assert!(first.should_notify("0.5.1"));
        assert!(!first.should_notify("0.5.1"));
        let mut restarted = NotifiedStore::open(dir.path());
        assert!(!restarted.should_notify("0.5.1"));
        assert!(!restarted.should_notify("0.5.0"));
        assert!(restarted.should_notify("0.5.2"));
        assert!(!NotifiedStore::open(dir.path()).should_notify("0.5.2"));
        // A damaged file is just "nothing announced yet".
        std::fs::write(dir.path().join(NOTIFIED_FILE), b"garbage").unwrap();
        assert!(NotifiedStore::open(dir.path()).should_notify("0.5.2"));
    }

    #[test]
    fn the_notified_version_persists_even_when_its_folder_does_not_exist_yet() {
        let base = tempfile::tempdir().unwrap();
        let folder = base.path().join("update");
        assert!(NotifiedStore::open(&folder).should_notify("0.5.0"));
        assert!(folder.join(NOTIFIED_FILE).is_file());
        assert!(!NotifiedStore::open(&folder).should_notify("0.5.0"));
    }

    #[test]
    fn surfaces_follow_channel_and_consent_and_never_bypass_the_macos_gate() {
        use UpdateConsent::*;
        assert_eq!(surface(Channel::Msix, Disabled), Surface::NoticeStore);
        assert_eq!(surface(Channel::Msix, Enabled), Surface::NoticeStore);
        assert_eq!(surface(Channel::Unknown, Enabled), Surface::Unavailable);
        assert_eq!(
            surface(Channel::WindowsInstaller, NotApplicable),
            Surface::Hidden
        );
        assert_eq!(
            surface(Channel::WindowsInstaller, NeedsInvitation),
            Surface::Invitation
        );
        assert_eq!(
            surface(Channel::WindowsPortable, Enabled),
            Surface::Checks {
                automatic: true,
                self_updating: true,
                homebrew: false
            }
        );
        assert_eq!(
            surface(Channel::Homebrew, Disabled),
            Surface::Checks {
                automatic: false,
                self_updating: false,
                homebrew: true
            }
        );
        // Production classification yields a macOS DMG channel only with full
        // direct-install evidence (NATIVE_MACOS_SELF_UPDATE is true); an
        // unclassified macOS install stays notice-only.
        const { assert!(agent_usage_monitor_core::update::NATIVE_MACOS_SELF_UPDATE) };
        assert_eq!(
            surface(Channel::MacDmgIntel, Enabled),
            Surface::Checks {
                automatic: true,
                self_updating: true,
                homebrew: false
            }
        );
        assert_eq!(
            surface(Channel::Unmanaged, Enabled),
            Surface::Checks {
                automatic: true,
                self_updating: false,
                homebrew: false
            }
        );
    }

    // -- the real engine with a scripted transport and the production anchors

    struct FixedClock(i64);

    impl Clock for FixedClock {
        fn now_unix(&self) -> i64 {
            self.0
        }

        fn monotonic(&self) -> std::time::Duration {
            std::time::Duration::ZERO
        }
    }

    struct Scripted(Mutex<Vec<Result<Response, TransportError>>>, AtomicUsize);

    impl Transport for Scripted {
        fn fetch(
            &self,
            _url: &UpdateUrl,
            _timeouts: &Timeouts,
        ) -> Result<Response, TransportError> {
            self.1.fetch_add(1, Ordering::SeqCst);
            let mut script = self.0.lock().unwrap();
            if script.is_empty() {
                Err(TransportError::Offline)
            } else {
                script.remove(0)
            }
        }
    }

    fn real_engine(dir: &Path, transport: Arc<Scripted>, conditions: Conditions) -> CoreEngine {
        CoreEngine::new(
            dir,
            Arc::new(FixedClock(1_790_000_000)),
            transport,
            TrustAnchors::production(),
            Arc::new(move || conditions),
            conditions.channel,
            "0.4.1",
        )
        .unwrap()
    }

    fn windows_conditions(consent: UpdateConsent) -> Conditions {
        Conditions {
            consent,
            storage: StorageHealth::Writable,
            channel: Channel::WindowsInstaller,
        }
    }

    #[test]
    fn unsigned_server_answers_are_never_an_update_under_the_production_anchors() {
        // Whatever the server says, nothing unsigned by production root B can
        // be verified: the real engine never reports an update for it.
        let dir = tempfile::tempdir().unwrap();
        let ok = |body: &[u8]| {
            Ok(Response {
                status: 200,
                location: None,
                content_length: Some(body.len() as u64),
                body: Box::new(std::io::Cursor::new(body.to_vec())),
            })
        };
        let transport = Arc::new(Scripted(
            Mutex::new(vec![ok(b"{}"), ok(b"{}"), ok(b"{}"), ok(b"{}")]),
            AtomicUsize::new(0),
        ));
        let engine = real_engine(
            dir.path(),
            transport,
            windows_conditions(UpdateConsent::Enabled),
        );
        let result = engine.check(CheckKind::Manual);
        assert_eq!(result, Err(Failure::Unverified), "{result:?}");
    }

    #[test]
    fn the_real_engine_maps_network_failures_and_makes_no_request_when_blocked() {
        let dir = tempfile::tempdir().unwrap();
        let transport = Arc::new(Scripted(
            Mutex::new(vec![Err(TransportError::Offline)]),
            AtomicUsize::new(0),
        ));
        let engine = real_engine(
            dir.path(),
            transport.clone(),
            windows_conditions(UpdateConsent::Enabled),
        );
        assert_eq!(engine.check(CheckKind::Manual), Err(Failure::Offline));
        assert_eq!(transport.1.load(Ordering::SeqCst), 1);

        // Demo/QA (consent not applicable): no permit, no request.
        let before = transport.1.load(Ordering::SeqCst);
        let blocked = real_engine(
            dir.path(),
            transport.clone(),
            windows_conditions(UpdateConsent::NotApplicable),
        );
        assert_eq!(blocked.check(CheckKind::Manual), Err(Failure::Blocked));
        // Automatic checking without consent is blocked as well.
        let off = real_engine(
            dir.path(),
            transport.clone(),
            windows_conditions(UpdateConsent::Disabled),
        );
        assert_eq!(off.check(CheckKind::Automatic), Err(Failure::Blocked));
        // The Store channel never reaches the network, manual or automatic.
        let store = real_engine(
            dir.path(),
            transport.clone(),
            Conditions {
                channel: Channel::Msix,
                ..windows_conditions(UpdateConsent::Enabled)
            },
        );
        assert_eq!(store.check(CheckKind::Manual), Err(Failure::Blocked));
        assert_eq!(store.check(CheckKind::Automatic), Err(Failure::Blocked));
        assert_eq!(transport.1.load(Ordering::SeqCst), before);
    }

    #[test]
    fn the_automatic_schedule_is_24_hours_and_shared_through_the_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let transport = Arc::new(Scripted(Mutex::new(Vec::new()), AtomicUsize::new(0)));
        let first = real_engine(
            dir.path(),
            transport.clone(),
            windows_conditions(UpdateConsent::Enabled),
        );
        let second = real_engine(
            dir.path(),
            transport.clone(),
            windows_conditions(UpdateConsent::Enabled),
        );
        // The first automatic check is reserved (and fails offline); the second
        // engine, standing for a restart or another process, finds it taken.
        assert_eq!(first.check(CheckKind::Automatic), Err(Failure::Offline));
        assert_eq!(second.check(CheckKind::Automatic), Err(Failure::NotDue));
        assert_eq!(transport.1.load(Ordering::SeqCst), 1);
        // A manual check does not depend on the schedule.
        assert_eq!(second.check(CheckKind::Manual), Err(Failure::Offline));
    }

    // -- F9.4c: the signed documents are recorded exactly as received

    struct Routes(Mutex<Vec<(String, u16, Vec<u8>)>>);

    impl Transport for Routes {
        fn fetch(&self, url: &UpdateUrl, _timeouts: &Timeouts) -> Result<Response, TransportError> {
            let routes = self.0.lock().unwrap();
            let (_, status, body) = routes
                .iter()
                .find(|(known, _, _)| known == url.as_str())
                .cloned()
                .ok_or(TransportError::Offline)?;
            Ok(Response {
                status,
                location: None,
                content_length: Some(body.len() as u64),
                body: Box::new(std::io::Cursor::new(body)),
            })
        }
    }

    fn document_url(document: agent_usage_monitor_core::update::TrustDocument) -> UpdateUrl {
        recorded_trust_url(document)
    }

    fn timeouts() -> Timeouts {
        Timeouts {
            connect: std::time::Duration::from_secs(1),
            read: std::time::Duration::from_secs(1),
            total: std::time::Duration::from_secs(1),
            cancel: CancelFlag::new(),
        }
    }

    fn read_all(response: Response) -> Vec<u8> {
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut { response.body }, &mut bytes).unwrap();
        bytes
    }

    fn routes(sizes: &[(usize, u16)]) -> Arc<Routes> {
        let mut list = Vec::new();
        for (index, document) in DOCUMENTS.iter().enumerate() {
            let (size, status) = sizes[index];
            list.push((
                document_url(*document).as_str().to_string(),
                status,
                vec![index as u8 + 1; size],
            ));
        }
        Arc::new(Routes(Mutex::new(list)))
    }

    fn fetch_all(recorder: &RecordingTransport) {
        for document in DOCUMENTS {
            let response = recorder
                .fetch(&document_url(document), &timeouts())
                .unwrap();
            read_all(response);
        }
    }

    #[test]
    fn the_four_signed_documents_are_recorded_byte_for_byte() {
        let recorder =
            RecordingTransport::new(routes(&[(10, 200), (20, 200), (30, 200), (40, 200)]));
        recorder.begin();
        fetch_all(&recorder);
        let bundle = recorder.take().expect("all four arrived");
        assert_eq!(bundle.status, vec![1; 10]);
        assert_eq!(bundle.status_sig, vec![2; 20]);
        assert_eq!(bundle.manifest, vec![3; 30]);
        assert_eq!(bundle.manifest_sig, vec![4; 40]);
    }

    #[test]
    fn a_partly_read_or_missing_document_is_never_a_bundle() {
        let recorder =
            RecordingTransport::new(routes(&[(10, 200), (20, 200), (30, 200), (40, 200)]));
        recorder.begin();
        // Three documents complete, the fourth never fetched.
        for document in &DOCUMENTS[..3] {
            read_all(
                recorder
                    .fetch(&document_url(*document), &timeouts())
                    .unwrap(),
            );
        }
        assert!(recorder.take().is_none());
        // The fourth is fetched but not read to its end.
        let response = recorder
            .fetch(&document_url(DOCUMENTS[3]), &timeouts())
            .unwrap();
        let mut one = [0u8; 1];
        std::io::Read::read_exact(&mut { response.body }, &mut one).unwrap();
        assert!(recorder.take().is_none());
    }

    #[test]
    fn a_new_check_forgets_the_old_documents_and_a_stale_reader_cannot_write() {
        let recorder =
            RecordingTransport::new(routes(&[(10, 200), (20, 200), (30, 200), (40, 200)]));
        recorder.begin();
        let stale = recorder
            .fetch(&document_url(DOCUMENTS[0]), &timeouts())
            .unwrap();
        recorder.begin();
        // The old reader finishes after the new check began: it records nothing.
        read_all(stale);
        assert!(recorder.take().is_none());
        fetch_all(&recorder);
        assert!(recorder.take().is_some());
        recorder.begin();
        assert!(recorder.take().is_none(), "forgotten at the next check");
    }

    #[test]
    fn redirects_and_oversized_bodies_are_not_documents() {
        let recorder =
            RecordingTransport::new(routes(&[(10, 302), (20, 200), (30, 200), (40, 200)]));
        recorder.begin();
        fetch_all(&recorder);
        assert!(
            recorder.take().is_none(),
            "a redirect answer is not a document"
        );
        // An oversized body is dropped, never truncated.
        let big = RecordingTransport::new(routes(&[
            (MAX_RECORDED_DOCUMENT + 1, 200),
            (20, 200),
            (30, 200),
            (40, 200),
        ]));
        big.begin();
        fetch_all(&big);
        assert!(big.take().is_none());
    }
}

#[cfg(test)]
mod redirect_chain_tests {
    use super::*;
    use agent_usage_monitor_core::update::{CancelFlag, Fetcher, Limits, SystemClock};
    use std::time::Duration;

    /// The production chain observed with curl: latest/download -> 302 ->
    /// releases/download/<tag> -> 302 -> release-assets CDN -> 200.
    struct GithubChain;

    impl Transport for GithubChain {
        fn fetch(&self, url: &UpdateUrl, _t: &Timeouts) -> Result<Response, TransportError> {
            let text = url.as_str();
            let name = text
                .rsplit('/')
                .next()
                .unwrap()
                .split('?')
                .next()
                .unwrap()
                .to_string();
            if text.contains("/releases/latest/download/") {
                return Ok(redirect(format!(
                    "https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.1/{name}"
                )));
            }
            if text.contains("/releases/download/") {
                return Ok(redirect(format!(
                    "https://release-assets.githubusercontent.com/github-production-release-asset/1/{name}?sp=r"
                )));
            }
            let body = vec![7u8; 100];
            Ok(Response {
                status: 200,
                location: None,
                content_length: Some(body.len() as u64),
                body: Box::new(std::io::Cursor::new(body)),
            })
        }
    }

    fn redirect(location: String) -> Response {
        Response {
            status: 302,
            location: Some(location),
            content_length: Some(0),
            body: Box::new(std::io::empty()),
        }
    }

    #[test]
    fn signed_documents_fetched_through_the_real_github_redirect_chain_are_recorded() {
        let recorder = RecordingTransport::new(Arc::new(GithubChain));
        recorder.begin();
        let cancel = CancelFlag::new();
        let clock = SystemClock::new();
        for document in DOCUMENTS {
            let fetcher = Fetcher::new(&recorder, &clock, &cancel);
            let limits = Limits {
                max_bytes: 1024,
                expected_len: None,
                budget: Duration::from_secs(10),
                stall: Duration::from_secs(5),
            };
            let mut got = 0u64;
            fetcher
                .stream(&recorded_trust_url(document), &limits, &mut |c| {
                    got += c.len() as u64;
                    Ok(())
                })
                .unwrap();
            assert_eq!(got, 100);
        }
        assert!(
            recorder.take().is_some(),
            "all four documents arrived after two redirects and must be recorded; otherwise the download ends in Failure::Unverified"
        );
    }
}

#[cfg(test)]
mod redirect_chain_negative_tests {
    use super::*;
    use agent_usage_monitor_core::update::{CancelFlag, Fetcher, Limits, SystemClock};
    use std::time::Duration;

    struct Plain(&'static str);

    impl Transport for Plain {
        fn fetch(&self, _url: &UpdateUrl, _t: &Timeouts) -> Result<Response, TransportError> {
            let body = self.0.as_bytes().to_vec();
            Ok(Response {
                status: 200,
                location: None,
                content_length: Some(body.len() as u64),
                body: Box::new(std::io::Cursor::new(body)),
            })
        }
    }

    #[test]
    fn a_package_or_unannounced_url_is_never_recorded_as_a_document() {
        let recorder = RecordingTransport::new(Arc::new(Plain("package bytes")));
        recorder.begin();
        let cancel = CancelFlag::new();
        let clock = SystemClock::new();
        let url = UpdateUrl::release_asset(
            "https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.1/AgentUsageMonitor-0.5.1-win-x64-setup.exe",
        )
        .unwrap();
        let limits = Limits {
            max_bytes: 1024,
            expected_len: None,
            budget: Duration::from_secs(10),
            stall: Duration::from_secs(5),
        };
        Fetcher::new(&recorder, &clock, &cancel)
            .stream(&url, &limits, &mut |_| Ok(()))
            .unwrap();
        assert!(recorder.take().is_none());
    }
}
