//! Platform-independent core of the application updater (F-9 Phase 2).
//!
//! Channel classification, the update state machine, the automatic-check policy,
//! the transaction journal and recovery, signed-manifest trust verification, the
//! typed authorization chain, the persistent `TrustStore`, and the transport
//! contract with the download orchestration. The core uses no Windows or AppKit
//! API and performs no network I/O itself: the platform adapters implement the
//! one-hop `Transport` in the UI crate. Updates stay off (`APP_UPDATES_ENABLED`
//! is false) and nothing here installs a package.
//! See `docs/f9-updater-architecture.md`.
pub mod artifact;
pub mod attempt;
pub mod authorization;
pub mod channel;
pub mod clock;
pub mod consent;
pub mod download;
pub mod journal;
pub mod lockfile;
pub mod macos_consent;
pub mod macos_publisher;
pub mod macos_release;
pub mod manifest;
#[cfg(feature = "offline-signer")]
pub mod offline_signer;
pub mod package;
pub mod paths;
pub mod policy;
pub mod recovery;
pub mod rollback;
pub mod secure_fs;
pub mod state;
pub mod store;
pub mod transport;
pub mod trust;

#[cfg(test)]
mod authorization_tests;
#[cfg(test)]
mod binding_tests;
#[cfg(test)]
mod hardening_tests;
#[cfg(test)]
mod testkit;
#[cfg(test)]
mod trust_tests;

pub use artifact::{SelectError, artifact_key_for};
pub use attempt::{AttemptLedger, Reservation, ReserveError};
pub use authorization::{
    AuthorizationError, AuthorizedArtifact, AuthorizedOffer, Current, VerifiedPackage,
};
pub use channel::{
    Channel, ChannelEvidence, Fact, MacArch, MacFacts, NATIVE_MACOS_SELF_UPDATE, PackageIdentity,
    Platform, WindowsFacts, classify,
};
pub use clock::{Clock, SystemClock};
pub use consent::{UpdateConsent, update_consent};
pub use download::{
    CheckError, CheckMode, CheckPermit, ConditionSource, Conditions, DOWNLOAD_BUDGET,
    DownloadError, GuardedTransport, METADATA_BUDGET, Progress, STALL_LIMIT, StagedPackageError,
    StagedReleaseDocuments, UpdateEnv, check_for_update, download_package,
    reauthorize_staged_package,
};
pub use journal::{
    BackupRecord, Journal, JournalError, JournalPhase, MAX_JOURNAL_BYTES, can_begin_transaction,
};
pub use macos_consent::{
    AUM_MACOS_BUNDLE_ID, MacIdentityError, MacInstallIdentity, MacUpdateManagementConsent,
    generate_install_id,
};
pub use macos_publisher::{
    ApprovedPublisher, PRODUCTION_PUBLISHERS, PublisherError, approve_in, approve_production,
    canonical_requirement, requirement_matches,
};
pub use macos_release::{
    MacReleaseError, MacReleasePaths, MacReleaseSummary, VerifiedDmgSummary,
    expected_macos_dmg_name, verify_production_macos_release,
};
pub use manifest::{
    Arch, Artifact, ArtifactKey, Distribution, MAX_ARTIFACT_BYTES, MAX_MANIFEST_BYTES, Manifest,
    ManifestError, Platform as ArtifactPlatform, RELEASE_URL_PREFIX, parse_release_version,
};
pub use package::{
    DmgArtifactError, PackageError, PackageVerifier, verify_macos_dmg_asset, verify_reader,
};
pub use paths::{
    PathError, PathSnapshot, TransactionRoot, TxId, TxName, expected_backup_name,
    expected_staged_name, is_link_or_reparse,
};
pub use policy::{
    AUTOMATIC_CHECK_INTERVAL, CheckBlocked, MAX_ATTEMPTS, StorageHealth, automatic_check_delay,
    automatic_check_due, automatic_check_gate, retry_blocked, run_automatic_check,
    version_retry_blocked,
};
pub use recovery::{LeftoverAction, RecoveryAction, RecoveryFacts, leftover_action, recover};
pub use rollback::{OfferInputs, OfferRejected, TrustState, evaluate_offer};
pub use secure_fs::{FsError, PartFile, StagingDir};
pub use state::{FailureKind, TransitionError, UpdateEvent, UpdateState, transition};
pub use store::{Loaded, StoreError, TrustStore};
pub use transport::{
    CancelFlag, Fetcher, Limits, MAX_REDIRECTS, REDIRECT_HOSTS, REQUEST_HOSTS, Response, Timeouts,
    Transport, TransportError, TrustDocument, UpdateUrl,
};
pub use trust::{
    KeyId, KeyStatus, SignatureFile, SignedKind, TrustAnchors, TrustChannel, TrustError,
    VerifiedKeyStatus, VerifiedManifest, signing_input, verify_key_status, verify_manifest,
};
