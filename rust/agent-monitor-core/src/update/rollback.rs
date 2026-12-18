//! Anti-downgrade and anti-replay policy (pure; no I/O).
//!
//! The persisted [`TrustState`] is the high-water mark of everything that was
//! verified so far. [`evaluate_offer`] decides whether a verified manifest may
//! be offered, and returns the state to persist. All checks fail closed: with
//! missing trust metadata nothing is offered.
//!
//! # The state only moves forward
//!
//! A [`VerifiedKeyStatus`] proves that a statement was authentic **when it was
//! verified**, not that it is the newest one or that it is still valid. Every
//! public path that could change a [`TrustState`] ([`TrustState::accept_status`]
//! and [`evaluate_offer`], which uses it) therefore re-checks the statement
//! against the **current** state and clock:
//!
//! * a lower `statement_id`, an equal id with another digest, or an older
//!   `issued_at` is a replay and is rejected (the state is returned unchanged
//!   by the caller; a failed call never lowers anything);
//! * an expired statement, one from the future, or a local clock that went
//!   backwards is rejected;
//! * a key that an accepted statement revoked can never be authorised again;
//! * the sequence/version high-water marks are never lowered, with exactly one
//!   exception: a **newer, verified** statement discards marks above its own
//!   signed ceilings (recovery from a poisoned mark, section 13 rule 4).
//!
//! These rules protect against replays, rollbacks and mistakes. They do **not**
//! protect against a compromised signing key: that is what the key-status
//! statement (revocation, `version_ceiling`, sequence window) is for.

use semver::Version;
use serde::{Deserialize, Serialize};

use super::authorization::{AuthorizedOffer, OfferFacts};
use super::channel::Channel;
use super::manifest::parse_release_version;
use super::trust::{
    CLOCK_SKEW_SECONDS, KeyId, KeyStatus, VerifiedKeyStatus, VerifiedManifest, hex_decode,
};

pub const MAX_REVOKED_VERSIONS: usize = 1024;
/// Revoked key ids remembered for good (a statement lists at most 32).
pub const MAX_REVOKED_KEY_IDS: usize = 256;

/// What the client has verified so far. Persisted by the caller (F9.3+);
/// treated as untrusted input on load (`validate`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustState {
    /// Highest verified `statement_id` (0 = none yet).
    pub statement_id: u64,
    pub statement_issued_at: i64,
    /// SHA-256 (hex) of that statement.
    pub statement_digest: Option<String>,
    /// Latest local time seen at a verification (clock-rollback guard).
    pub last_seen_unix: i64,
    pub sequence_high: u64,
    /// SHA-256 (hex) of the manifest that set `sequence_high`.
    pub manifest_digest: Option<String>,
    pub version_high: Option<String>,
    pub revoked_versions: Vec<String>,
    /// Release keys revoked by any accepted statement; never trusted again.
    #[serde(default)]
    pub revoked_key_ids: Vec<String>,
}

fn is_digest(text: &Option<String>) -> bool {
    text.as_deref()
        .is_none_or(|text| hex_decode::<32>(text).is_some())
}

/// Why a key-status statement does not fit the current state or clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StatusRejected {
    Replay,
    Expired,
    FromFuture,
    ClockRolledBack,
    /// The statement authorises a key an earlier statement revoked.
    KeyRevival,
}

impl TrustState {
    pub fn validate(&self) -> Result<(), OfferRejected> {
        let ok = is_digest(&self.statement_digest)
            && is_digest(&self.manifest_digest)
            && (self.statement_id == 0) == self.statement_digest.is_none()
            && (self.sequence_high == 0) == self.manifest_digest.is_none()
            && self.statement_issued_at >= 0
            && self.last_seen_unix >= 0
            && self.revoked_versions.len() <= MAX_REVOKED_VERSIONS
            && self.revoked_key_ids.len() <= MAX_REVOKED_KEY_IDS
            && self.revoked_key_ids.iter().all(|id| KeyId::new(id).is_ok())
            && self
                .version_high
                .as_deref()
                .is_none_or(|v| parse_release_version(v).is_ok())
            && self
                .revoked_versions
                .iter()
                .all(|v| parse_release_version(v).is_ok());
        if ok {
            Ok(())
        } else {
            Err(OfferRejected::InvalidState)
        }
    }

    fn version_high(&self) -> Option<Version> {
        self.version_high
            .as_deref()
            .and_then(|v| parse_release_version(v).ok())
    }

    fn revoked(&self) -> Vec<Version> {
        self.revoked_versions
            .iter()
            .filter_map(|v| parse_release_version(v).ok())
            .collect()
    }

    /// Checks a (parsed, authenticated) statement against this state and the
    /// clock. Shared by `verify_key_status` and [`TrustState::accept_status`]
    /// so both apply the identical rules.
    pub(super) fn check_status(
        &self,
        status: &KeyStatus,
        digest: &str,
        now_unix: i64,
    ) -> Result<(), StatusRejected> {
        if now_unix < self.last_seen_unix.saturating_sub(CLOCK_SKEW_SECONDS) {
            return Err(StatusRejected::ClockRolledBack);
        }
        if now_unix < status.issued_at.saturating_sub(CLOCK_SKEW_SECONDS) {
            return Err(StatusRejected::FromFuture);
        }
        if now_unix >= status.valid_until {
            return Err(StatusRejected::Expired);
        }
        if status.statement_id < self.statement_id
            || status.issued_at < self.statement_issued_at
            || (status.statement_id == self.statement_id
                && self.statement_digest.as_deref() != Some(digest))
        {
            return Err(StatusRejected::Replay);
        }
        if status.release_keys.iter().any(|key| {
            self.revoked_key_ids
                .iter()
                .any(|id| id == key.key_id.as_str())
        }) {
            return Err(StatusRejected::KeyRevival);
        }
        Ok(())
    }

    /// The state after a verified key-status statement, **re-checked against
    /// this state and `now_unix`** (the statement may be stale by now).
    ///
    /// Monotonic: an older or conflicting statement is an error and nothing
    /// changes. Persist the returned state after every successfully verified
    /// statement, whatever the outcome of the offer evaluation. A newer
    /// statement discards sequence/version marks above its own signed
    /// ceilings (recovery from a poisoned mark) and records its revoked keys.
    pub fn accept_status(
        &self,
        status: &VerifiedKeyStatus,
        now_unix: i64,
    ) -> Result<TrustState, OfferRejected> {
        self.validate()?;
        let s = status.status();
        self.check_status(s, status.digest(), now_unix)
            .map_err(OfferRejected::from)?;
        let mut next = self.clone();
        next.statement_id = s.statement_id;
        next.statement_issued_at = s.issued_at;
        next.statement_digest = Some(status.digest().to_string());
        next.last_seen_unix = self.last_seen_unix.max(now_unix);
        // Recovery: only a **strictly newer** statement (signed by the root key
        // `B`, verified before it got here) may discard marks above its own
        // signed ceilings. Accepting the same statement again is idempotent and
        // never resets marks. Revoked keys and revoked versions are never
        // forgotten, and discarding a mark never allows a downgrade (the
        // offered version must still exceed the installed one).
        if s.statement_id > self.statement_id {
            if next.sequence_high > s.sequence_ceiling {
                next.sequence_high = 0;
                next.manifest_digest = None;
            }
            if self
                .version_high()
                .is_some_and(|high| high > s.version_ceiling)
            {
                next.version_high = None;
            }
        }
        for revoked in &s.revoked_key_ids {
            if !next.revoked_key_ids.iter().any(|id| id == revoked.as_str()) {
                next.revoked_key_ids.push(revoked.as_str().to_string());
            }
        }
        next.validate()?;
        Ok(next)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferRejected {
    /// The manifest or the key-status statement is missing.
    MissingTrustMetadata,
    /// The manifest was verified against a different statement than `status`
    /// (digest differs).
    StatusMismatch,
    /// The manifest's `key_status_id` is not the id of `status`: a manifest is
    /// valid only together with the one statement issued with its release.
    ManifestStatusMismatch,
    InvalidState,
    /// The statement is older than, or conflicts with, what was already
    /// verified (a replay of an earlier `VerifiedKeyStatus`).
    StatusReplay,
    /// The statement expired (checked again at evaluation time).
    StatusExpired,
    StatusFromFuture,
    ClockRolledBack,
    /// The statement authorises a key that was revoked before.
    KeyRevivalRejected,
    /// The manifest was signed by a revoked key.
    KeyRevoked,
    /// The offered version equals the installed one.
    AlreadyCurrent,
    /// The offered version is lower than the installed one.
    Downgrade,
    /// Lower than the highest version already verified.
    VersionRollback,
    AboveVersionCeiling,
    /// A prerelease is never offered to a stable installation.
    PrereleaseNotOffered,
    Revoked,
    SequenceRollback,
    SequenceBelowFloor,
    AboveSequenceCeiling,
    /// Same sequence as a previously verified manifest but different content.
    SequenceReplayConflict,
    InvalidVersion,
    TooManyRevocations,
}

impl From<StatusRejected> for OfferRejected {
    fn from(value: StatusRejected) -> Self {
        match value {
            StatusRejected::Replay => OfferRejected::StatusReplay,
            StatusRejected::Expired => OfferRejected::StatusExpired,
            StatusRejected::FromFuture => OfferRejected::StatusFromFuture,
            StatusRejected::ClockRolledBack => OfferRejected::ClockRolledBack,
            StatusRejected::KeyRevival => OfferRejected::KeyRevivalRejected,
        }
    }
}

impl std::fmt::Display for OfferRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "update offer rejected: {self:?}")
    }
}

impl std::error::Error for OfferRejected {}

#[derive(Debug, Clone, Copy)]
pub struct OfferInputs<'a> {
    /// The installed version.
    pub current: &'a str,
    /// The distribution channel, classified right now. The resulting
    /// authorization is bound to it.
    pub channel: Channel,
    pub manifest: Option<&'a VerifiedManifest>,
    pub status: Option<&'a VerifiedKeyStatus>,
    pub state: &'a TrustState,
    pub now_unix: i64,
}

/// The only producer of an [`AuthorizedOffer`]. Everything that follows
/// (artifact choice, package verification) hangs off the returned value.
pub fn evaluate_offer(inputs: OfferInputs<'_>) -> Result<AuthorizedOffer, OfferRejected> {
    let (Some(verified), Some(status)) = (inputs.manifest, inputs.status) else {
        return Err(OfferRejected::MissingTrustMetadata);
    };
    if verified.status_digest() != status.digest() {
        return Err(OfferRejected::StatusMismatch);
    }
    if verified.manifest().key_status_id != status.status().statement_id {
        return Err(OfferRejected::ManifestStatusMismatch);
    }
    // The statement is re-checked against the current state and clock: a
    // `VerifiedKeyStatus` obtained earlier may be stale, replayed or expired.
    let after_status = inputs.state.accept_status(status, inputs.now_unix)?;
    let manifest = verified.manifest();
    let s = status.status();
    if after_status
        .revoked_key_ids
        .iter()
        .any(|id| id == manifest.key_id.as_str())
    {
        return Err(OfferRejected::KeyRevoked);
    }
    let current =
        parse_release_version(inputs.current).map_err(|_| OfferRejected::InvalidVersion)?;
    let target = manifest.version.clone();

    // Sequence window and rollback protection.
    if manifest.sequence > s.sequence_ceiling {
        return Err(OfferRejected::AboveSequenceCeiling);
    }
    if manifest.sequence < s.sequence_floor {
        return Err(OfferRejected::SequenceBelowFloor);
    }
    if manifest.sequence < after_status.sequence_high {
        return Err(OfferRejected::SequenceRollback);
    }
    if manifest.sequence == after_status.sequence_high
        && after_status.manifest_digest.is_some()
        && after_status.manifest_digest.as_deref() != Some(verified.digest())
    {
        return Err(OfferRejected::SequenceReplayConflict);
    }

    // Version rules.
    if target > s.version_ceiling {
        return Err(OfferRejected::AboveVersionCeiling);
    }
    match target.cmp(&current) {
        std::cmp::Ordering::Equal => return Err(OfferRejected::AlreadyCurrent),
        std::cmp::Ordering::Less => return Err(OfferRejected::Downgrade),
        std::cmp::Ordering::Greater => {}
    }
    if !target.pre.is_empty() && current.pre.is_empty() {
        return Err(OfferRejected::PrereleaseNotOffered);
    }
    if after_status
        .version_high()
        .is_some_and(|high| target < high)
    {
        return Err(OfferRejected::VersionRollback);
    }
    let mut revoked = after_status.revoked();
    for version in &manifest.revoked_versions {
        if !revoked.contains(version) {
            revoked.push(version.clone());
        }
    }
    if revoked.len() > MAX_REVOKED_VERSIONS {
        return Err(OfferRejected::TooManyRevocations);
    }
    if revoked.contains(&target) {
        return Err(OfferRejected::Revoked);
    }

    let mut next = after_status;
    next.sequence_high = next.sequence_high.max(manifest.sequence);
    next.manifest_digest = Some(verified.digest().to_string());
    next.version_high = Some(
        next.version_high()
            .map_or(target.clone(), |high| high.max(target.clone()))
            .to_string(),
    );
    revoked.sort();
    next.revoked_versions = revoked.iter().map(Version::to_string).collect();
    next.validate()?;
    Ok(AuthorizedOffer::issue(OfferFacts {
        manifest_digest: verified.digest().to_string(),
        status_digest: status.digest().to_string(),
        statement_id: s.statement_id,
        valid_until: s.valid_until,
        key_id: manifest.key_id.as_str().to_string(),
        sequence: manifest.sequence,
        channel: inputs.channel,
        artifacts: manifest.artifacts.clone(),
        current_revoked: revoked.contains(&current),
        target,
        next_state: next,
    }))
}
