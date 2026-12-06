//! Anti-downgrade and anti-replay policy (pure; no I/O).
//!
//! The persisted [`TrustState`] is the high-water mark of everything that was
//! verified so far. [`evaluate_offer`] decides whether a verified manifest may
//! be offered, and returns the state to persist. All checks fail closed: with
//! missing trust metadata nothing is offered.
//!
//! These rules protect against replays, rollbacks and mistakes. They do **not**
//! protect against a compromised signing key: that is what the key-status
//! statement (revocation, `version_ceiling`, sequence window) is for.

use semver::Version;
use serde::{Deserialize, Serialize};

use super::manifest::parse_release_version;
use super::trust::{VerifiedKeyStatus, VerifiedManifest, hex_decode};

pub const MAX_REVOKED_VERSIONS: usize = 1024;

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
}

fn is_digest(text: &Option<String>) -> bool {
    text.as_deref()
        .is_none_or(|text| hex_decode::<32>(text).is_some())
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

    /// The state after a verified key-status statement: its marks are recorded
    /// and persisted sequence/version high-water marks above the statement's
    /// ceilings are discarded, which is how a poisoned mark is recovered.
    pub fn after_status(&self, status: &VerifiedKeyStatus, now_unix: i64) -> TrustState {
        let s = status.status();
        let mut next = self.clone();
        next.statement_id = s.statement_id;
        next.statement_issued_at = s.issued_at;
        next.statement_digest = Some(status.digest().to_string());
        next.last_seen_unix = self.last_seen_unix.max(now_unix);
        // A mark above the signed ceiling cannot come from a legitimate release:
        // it is discarded (not merely clamped), so a poisoned mark recovers.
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
        next
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferRejected {
    /// The manifest or the key-status statement is missing.
    MissingTrustMetadata,
    /// The manifest was verified against a different statement than `status`.
    StatusMismatch,
    InvalidState,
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
    pub manifest: Option<&'a VerifiedManifest>,
    pub status: Option<&'a VerifiedKeyStatus>,
    pub state: &'a TrustState,
    pub now_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub target: Version,
    pub sequence: u64,
    /// The installed version is revoked: the update is strongly recommended.
    pub current_revoked: bool,
    /// Persist this after the decision (the verified high-water marks).
    pub next_state: TrustState,
}

pub fn evaluate_offer(inputs: OfferInputs<'_>) -> Result<Offer, OfferRejected> {
    let (Some(verified), Some(status)) = (inputs.manifest, inputs.status) else {
        return Err(OfferRejected::MissingTrustMetadata);
    };
    inputs.state.validate()?;
    if verified.status_digest() != status.digest() {
        return Err(OfferRejected::StatusMismatch);
    }
    let manifest = verified.manifest();
    let s = status.status();
    let current =
        parse_release_version(inputs.current).map_err(|_| OfferRejected::InvalidVersion)?;
    let target = manifest.version.clone();

    // Marks after this statement (poisoned marks above its ceilings are dropped).
    let clamped = inputs.state.after_status(status, inputs.now_unix);

    // Sequence window and rollback protection.
    if manifest.sequence > s.sequence_ceiling {
        return Err(OfferRejected::AboveSequenceCeiling);
    }
    if manifest.sequence < s.sequence_floor {
        return Err(OfferRejected::SequenceBelowFloor);
    }
    if manifest.sequence < clamped.sequence_high {
        return Err(OfferRejected::SequenceRollback);
    }
    if manifest.sequence == clamped.sequence_high
        && clamped.manifest_digest.as_deref() != Some(verified.digest())
        && clamped.manifest_digest.is_some()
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
    if clamped.version_high().is_some_and(|high| target < high) {
        return Err(OfferRejected::VersionRollback);
    }
    let mut revoked = clamped.revoked();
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

    let mut next = clamped;
    next.sequence_high = manifest.sequence;
    next.manifest_digest = Some(verified.digest().to_string());
    next.version_high = Some(
        next.version_high()
            .map_or(target.clone(), |high| high.max(target.clone()))
            .to_string(),
    );
    revoked.sort();
    next.revoked_versions = revoked.iter().map(Version::to_string).collect();
    next.validate()?;
    Ok(Offer {
        sequence: manifest.sequence,
        current_revoked: revoked.contains(&current),
        target,
        next_state: next,
    })
}
