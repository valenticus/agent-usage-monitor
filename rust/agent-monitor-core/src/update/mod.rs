//! Platform-independent core of the application updater (F-9 Phase 2).
//!
//! F9.2 foundation only: channel classification, the update state machine, the
//! automatic-check policy, the transaction journal and pure recovery logic. It
//! performs **no network access, no cryptography and no UI work**, and uses no
//! Windows or AppKit API; native probes and adapters live in the UI crate.
//! See `docs/f9-updater-architecture.md`.

pub mod artifact;
pub mod authorization;
pub mod channel;
pub mod consent;
pub mod journal;
pub mod manifest;
pub mod package;
pub mod paths;
pub mod policy;
pub mod recovery;
pub mod rollback;
pub mod state;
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
pub use authorization::{
    AuthorizationError, AuthorizedArtifact, AuthorizedOffer, Current, VerifiedPackage,
};
pub use channel::{
    Channel, ChannelEvidence, Fact, MacArch, MacFacts, NATIVE_MACOS_SELF_UPDATE, PackageIdentity,
    Platform, WindowsFacts, classify,
};
pub use consent::{UpdateConsent, update_consent};
pub use journal::{
    BackupRecord, Journal, JournalError, JournalPhase, MAX_JOURNAL_BYTES, can_begin_transaction,
};
pub use manifest::{
    Arch, Artifact, ArtifactKey, Distribution, MAX_ARTIFACT_BYTES, MAX_MANIFEST_BYTES, Manifest,
    ManifestError, Platform as ArtifactPlatform, RELEASE_URL_PREFIX, parse_release_version,
};
pub use package::{PackageError, PackageVerifier, verify_reader};
pub use paths::{
    PathError, PathSnapshot, TransactionRoot, TxId, TxName, expected_backup_name,
    expected_staged_name, is_link_or_reparse,
};
pub use policy::{
    AUTOMATIC_CHECK_INTERVAL, CheckBlocked, MAX_ATTEMPTS, StorageHealth, automatic_check_due,
    automatic_check_gate, retry_blocked, run_automatic_check, version_retry_blocked,
};
pub use recovery::{LeftoverAction, RecoveryAction, RecoveryFacts, leftover_action, recover};
pub use rollback::{OfferInputs, OfferRejected, TrustState, evaluate_offer};
pub use state::{FailureKind, TransitionError, UpdateEvent, UpdateState, transition};
pub use trust::{
    KeyId, KeyStatus, SignatureFile, SignedKind, TrustAnchors, TrustChannel, TrustError,
    VerifiedKeyStatus, VerifiedManifest, signing_input, verify_key_status, verify_manifest,
};
