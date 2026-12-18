//! Typed authorization chain: from verified metadata to a verified package.
//!
//! ```text
//! VerifiedKeyStatus + VerifiedManifest
//!     -> evaluate_offer          (rollback.rs: replay, rollback, revocation ...)
//!     -> AuthorizedOffer
//!     -> AuthorizedOffer::authorize_artifact
//!     -> AuthorizedArtifact
//!     -> PackageVerifier / verify_reader   (package.rs)
//!     -> VerifiedPackage
//! ```
//!
//! Every link can only be produced from the previous one:
//!
//! * the fields are private and none of the types implements `Deserialize`,
//!   `Default` or any other way to build a value from raw data;
//! * [`AuthorizedOffer`] is issued by `evaluate_offer` and by nothing else (the
//!   constructor is `pub(super)`, i.e. invisible outside `update`);
//! * [`AuthorizedArtifact`] needs an offer and a *current* check; there is no
//!   public artifact selection from a manifest;
//! * [`PackageVerifier`](super::package::PackageVerifier) and
//!   [`verify_reader`](super::package::verify_reader) accept only an
//!   [`AuthorizedArtifact`] and a [`Current`] context, so there is no
//!   production path around the authorization.
//!
//! # Authorization is a snapshot, not a permanent right
//!
//! Each value carries a binding to the manifest digest, the key-status digest
//! and id, the status expiry, the signing key, the target version and sequence
//! and the distribution channel. [`Current`] is what the caller knows *now*:
//! the persisted [`TrustState`], the clock and a fresh channel classification.
//! Every use re-checks the binding against it, so an authorization is refused
//! after a newer key-status was accepted, a key or version was revoked, the
//! statement expired, the clock went back, a newer manifest was accepted or
//! the channel changed.
//!
//! **Obligation for F9.4-F9.6:** a file adapter must call `ensure_current` on
//! the `VerifiedPackage` immediately before it replaces anything (and again
//! after any wait such as a user confirmation), with a freshly loaded
//! `TrustState`, the current time and a freshly detected channel. Persistence
//! of the `TrustState` and the adapters themselves are not part of F9.2.
//!
//! ```compile_fail
//! // Nothing outside the update module can construct an authorization.
//! use agent_usage_monitor_core::update::AuthorizedOffer;
//! let _ = AuthorizedOffer { binding: todo!() };
//! ```
//!
//! ```compile_fail
//! // There is no public artifact selection from a manifest.
//! use agent_usage_monitor_core::update::select_artifact;
//! ```
//!
//! ```compile_fail
//! // The old public offer type is gone: the only offer is `AuthorizedOffer`.
//! use agent_usage_monitor_core::update::Offer;
//! ```
//!
//! ```compile_fail
//! use agent_usage_monitor_core::update::SelectedArtifact;
//! ```
//!
//! ```compile_fail
//! // No authorization type can be created from data.
//! fn needs_de<T: serde::de::DeserializeOwned>() {}
//! needs_de::<agent_usage_monitor_core::update::AuthorizedOffer>();
//! ```
//!
//! ```compile_fail
//! fn needs_de<T: serde::de::DeserializeOwned>() {}
//! needs_de::<agent_usage_monitor_core::update::AuthorizedArtifact>();
//! ```
//!
//! ```compile_fail
//! fn needs_de<T: serde::de::DeserializeOwned>() {}
//! needs_de::<agent_usage_monitor_core::update::VerifiedPackage>();
//! ```
//!
//! ```compile_fail
//! // The package verification has no entry point without an authorization.
//! use agent_usage_monitor_core::update::{Artifact, verify_reader};
//! fn f(a: &Artifact) {
//!     let _ = verify_reader(a, std::io::empty());
//! }
//! ```
//!
//! ```compile_fail
//! // `evaluate_offer` is the only producer: there is no `new`/`issue` outside.
//! use agent_usage_monitor_core::update::AuthorizedOffer;
//! let _ = AuthorizedOffer::issue;
//! ```
//!
//! ```compile_fail
//! // A package verifier cannot be built from a raw `Artifact`.
//! use agent_usage_monitor_core::update::{Artifact, PackageVerifier};
//! fn f(a: &Artifact, c: &agent_usage_monitor_core::update::Current) {
//!     let _ = PackageVerifier::new(a, c);
//! }
//! ```

use semver::Version;

use super::channel::Channel;
use super::manifest::Artifact;
use super::rollback::TrustState;
use super::trust::CLOCK_SKEW_SECONDS;

/// What is known **right now**: the persisted trust state as loaded from the
/// store, the clock and the freshly classified channel. It is the input of
/// every freshness check.
///
/// It cannot be assembled from arbitrary parts: the fields are private and the
/// only production source is `TrustStore::current`, which reads the persisted
/// state (so a hand-built or remembered snapshot cannot stand in for it).
/// `TrustStore::is_current` tells whether the store still holds the generation
/// this value was read from.
#[derive(Debug, Clone)]
pub struct Current {
    state: TrustState,
    now_unix: i64,
    channel: Channel,
    generation: u64,
}

impl Current {
    /// Only the store (and, in tests, the test kit) builds one.
    pub(super) fn from_store(
        state: TrustState,
        generation: u64,
        now_unix: i64,
        channel: Channel,
    ) -> Self {
        Current {
            state,
            now_unix,
            channel,
            generation,
        }
    }

    /// Test-only constructor (`cfg(test)`: absent from every non-test build).
    #[cfg(test)]
    pub(super) fn for_test(state: &TrustState, now_unix: i64, channel: Channel) -> Self {
        Current::from_store(state.clone(), 0, now_unix, channel)
    }

    pub fn state(&self) -> &TrustState {
        &self.state
    }

    pub fn now_unix(&self) -> i64 {
        self.now_unix
    }

    pub fn channel(&self) -> Channel {
        self.channel
    }

    /// The store generation this value was read from.
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorizationError {
    /// The channel does not install packages, or the manifest lacks its artifact.
    Select(super::artifact::SelectError),
    /// The trust state is malformed.
    InvalidState,
    /// The distribution channel is not the one the offer was made for.
    ChannelChanged,
    /// The key-status statement the offer was based on expired.
    StatementExpired,
    /// The clock is earlier than a time already seen.
    ClockRolledBack,
    /// A different (newer) key-status statement was accepted since.
    StatementSuperseded,
    /// The key that signed the manifest was revoked.
    KeyRevoked,
    /// The target version was revoked.
    VersionRevoked,
    /// A newer manifest or version was accepted since.
    OfferSuperseded,
}

impl std::fmt::Display for AuthorizationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "update authorization refused: {self:?}")
    }
}

impl std::error::Error for AuthorizationError {}

/// Everything an authorization is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Binding {
    manifest_digest: String,
    status_digest: String,
    statement_id: u64,
    valid_until: i64,
    key_id: String,
    target: Version,
    sequence: u64,
    channel: Channel,
}

impl Binding {
    fn ensure_current(&self, current: &Current) -> Result<(), AuthorizationError> {
        let state = &current.state;
        state
            .validate()
            .map_err(|_| AuthorizationError::InvalidState)?;
        if current.channel != self.channel {
            return Err(AuthorizationError::ChannelChanged);
        }
        if current.now_unix < state.last_seen_unix.saturating_sub(CLOCK_SKEW_SECONDS) {
            return Err(AuthorizationError::ClockRolledBack);
        }
        if current.now_unix >= self.valid_until {
            return Err(AuthorizationError::StatementExpired);
        }
        if state.statement_id != self.statement_id
            || state.statement_digest.as_deref() != Some(self.status_digest.as_str())
        {
            return Err(AuthorizationError::StatementSuperseded);
        }
        if state.revoked_key_ids.contains(&self.key_id) {
            return Err(AuthorizationError::KeyRevoked);
        }
        let target = self.target.to_string();
        if state.revoked_versions.contains(&target) {
            return Err(AuthorizationError::VersionRevoked);
        }
        // The state may be the one *before* this offer was persisted (marks
        // lower) or the one after (marks equal), never one that moved past it.
        if state.sequence_high > self.sequence
            || (state.sequence_high == self.sequence
                && state
                    .manifest_digest
                    .as_deref()
                    .is_some_and(|d| d != self.manifest_digest))
        {
            return Err(AuthorizationError::OfferSuperseded);
        }
        if state
            .version_high
            .as_deref()
            .and_then(|v| super::manifest::parse_release_version(v).ok())
            .is_some_and(|high| high > self.target)
        {
            return Err(AuthorizationError::OfferSuperseded);
        }
        Ok(())
    }
}

/// The four signed documents an offer was verified from, byte for byte. They
/// travel with the staged package so the helper can verify the very same
/// chain again in its own process (it never trusts the application's word).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedBundle {
    pub manifest: Vec<u8>,
    pub manifest_sig: Vec<u8>,
    pub status: Vec<u8>,
    pub status_sig: Vec<u8>,
}

/// The result of a successful `evaluate_offer`: an update may be offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedOffer {
    binding: Binding,
    artifacts: Vec<Artifact>,
    current_revoked: bool,
    next_state: TrustState,
    documents: Option<SignedBundle>,
}

/// The facts `evaluate_offer` hands to the issuing constructor.
pub(super) struct OfferFacts {
    pub manifest_digest: String,
    pub status_digest: String,
    pub statement_id: u64,
    pub valid_until: i64,
    pub key_id: String,
    pub target: Version,
    pub sequence: u64,
    pub channel: Channel,
    pub artifacts: Vec<Artifact>,
    pub current_revoked: bool,
    pub next_state: TrustState,
}

impl AuthorizedOffer {
    /// Only `evaluate_offer` may call this (it is invisible outside `update`).
    pub(super) fn issue(facts: OfferFacts) -> Self {
        AuthorizedOffer {
            binding: Binding {
                manifest_digest: facts.manifest_digest,
                status_digest: facts.status_digest,
                statement_id: facts.statement_id,
                valid_until: facts.valid_until,
                key_id: facts.key_id,
                target: facts.target,
                sequence: facts.sequence,
                channel: facts.channel,
            },
            artifacts: facts.artifacts,
            current_revoked: facts.current_revoked,
            next_state: facts.next_state,
            documents: None,
        }
    }

    /// The documents of the check this offer came from (set by the check only).
    pub(super) fn with_documents(mut self, documents: SignedBundle) -> Self {
        self.documents = Some(documents);
        self
    }

    /// The signed documents this offer was verified from, when a check made it.
    pub fn documents(&self) -> Option<&SignedBundle> {
        self.documents.as_ref()
    }

    pub fn target(&self) -> &Version {
        &self.binding.target
    }

    pub fn sequence(&self) -> u64 {
        self.binding.sequence
    }

    pub fn channel(&self) -> Channel {
        self.binding.channel
    }

    /// The installed version is revoked: the update is strongly recommended.
    pub fn current_revoked(&self) -> bool {
        self.current_revoked
    }

    /// Persist this after the decision (the verified high-water marks).
    pub fn next_state(&self) -> &TrustState {
        &self.next_state
    }

    /// Digest of the manifest this offer was made from.
    pub fn manifest_digest(&self) -> &str {
        &self.binding.manifest_digest
    }

    /// Digest of the key-status statement this offer was made under.
    pub fn status_digest(&self) -> &str {
        &self.binding.status_digest
    }

    pub fn statement_id(&self) -> u64 {
        self.binding.statement_id
    }

    /// Re-checks the offer against the current trust state, clock and channel.
    pub fn ensure_current(&self, current: &Current) -> Result<(), AuthorizationError> {
        self.binding.ensure_current(current)
    }

    /// The artifact of the offer's channel, after a fresh check.
    pub fn authorize_artifact(
        &self,
        current: &Current,
    ) -> Result<AuthorizedArtifact, AuthorizationError> {
        self.ensure_current(current)?;
        let artifact = super::artifact::select_in(&self.artifacts, self.binding.channel)
            .map_err(AuthorizationError::Select)?;
        Ok(AuthorizedArtifact {
            binding: self.binding.clone(),
            artifact: artifact.clone(),
        })
    }
}

/// The one artifact an [`AuthorizedOffer`] allows for its channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedArtifact {
    binding: Binding,
    artifact: Artifact,
}

impl AuthorizedArtifact {
    pub fn artifact(&self) -> &Artifact {
        &self.artifact
    }

    pub fn target(&self) -> &Version {
        &self.binding.target
    }

    pub fn channel(&self) -> Channel {
        self.binding.channel
    }

    pub fn ensure_current(&self, current: &Current) -> Result<(), AuthorizationError> {
        self.binding.ensure_current(current)
    }

    /// For `PackageVerifier`: the binding travels with the verifier.
    pub(super) fn binding_snapshot(&self) -> PackageBinding {
        PackageBinding {
            binding: self.binding.clone(),
            artifact: self.artifact.clone(),
        }
    }
}

/// Internal carrier from [`AuthorizedArtifact`] to `PackageVerifier`.
pub(super) struct PackageBinding {
    binding: Binding,
    artifact: Artifact,
}

impl PackageBinding {
    pub(super) fn artifact(&self) -> &Artifact {
        &self.artifact
    }

    pub(super) fn ensure_current(&self, current: &Current) -> Result<(), AuthorizationError> {
        self.binding.ensure_current(current)
    }

    /// Only a verifier that checked size and hash may call this.
    pub(super) fn into_verified(self) -> VerifiedPackage {
        VerifiedPackage {
            binding: self.binding,
            artifact: self.artifact,
        }
    }
}

/// A package whose bytes matched the authorized artifact exactly (size and
/// SHA-256). Obtainable only from `PackageVerifier::finish` / `verify_reader`.
///
/// It is still not permission to install: call [`VerifiedPackage::ensure_current`]
/// immediately before touching any file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedPackage {
    binding: Binding,
    artifact: Artifact,
}

impl VerifiedPackage {
    pub fn artifact(&self) -> &Artifact {
        &self.artifact
    }

    pub fn target(&self) -> &Version {
        &self.binding.target
    }

    pub fn channel(&self) -> Channel {
        self.binding.channel
    }

    pub fn ensure_current(&self, current: &Current) -> Result<(), AuthorizationError> {
        self.binding.ensure_current(current)
    }
}
