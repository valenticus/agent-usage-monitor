//! Ed25519 trust verification (verify-only; no signing or key generation here).
//!
//! # Model (owner decisions D5/D8, `docs/update-key-management.md`)
//!
//! * `B`, the **root key**, is embedded in the application ([`TrustAnchors`]).
//!   It signs `key-status.json`, which lists the release keys `P` that may sign
//!   manifests (with `not_before`), the revoked key ids, the highest version
//!   (`version_ceiling`) and the sequence window (`sequence_floor`,
//!   `sequence_ceiling`) any manifest may use, and a validity period.
//! * `P` signs `release-manifest.json`. A manifest verifies only against a
//!   key listed (and not revoked) in a **valid, fresh** key-status statement.
//! * Production anchors hold only the public root `B` from the owner's key
//!   ceremony. An empty set (never shipped) would fail closed with
//!   [`TrustError::NoTrustedRoot`]. Test keys exist only inside `#[cfg(test)]` code and can never become anchors
//!   of a release build.
//!
//! # Signed bytes (one unambiguous format)
//!
//! The Ed25519 message is `CONTEXT ":" channel "\n" document`, where `CONTEXT`
//! is `AUM-UPDATE-MANIFEST-v1` or `AUM-UPDATE-KEYSTATUS-v1`, `channel` is
//! `production` or `test`, and `document` is the **exact byte sequence of the
//! JSON file** (no canonicalization: the verifier hashes and parses the very
//! bytes it verified). The detached signature file is one line,
//! `<key_id 16 hex>:<signature 128 hex>` with an optional final `\n`.
//! Verification uses `verify_strict` (rejects non-canonical signatures and
//! small-order keys).
//!
//! A document is parsed **only after** its signature verified.

use ed25519_dalek::{Signature, VerifyingKey};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::manifest::{self, MAX_MANIFEST_BYTES, Manifest, ManifestError, parse_release_version};
use super::rollback::{StatusRejected, TrustState};

pub const KEY_STATUS_SCHEMA: u32 = 1;
pub const MAX_STATUS_BYTES: usize = 16 * 1024;
pub const MAX_SIGNATURE_FILE_BYTES: usize = 256;
pub const MAX_RELEASE_KEYS: usize = 8;
pub const MAX_REVOKED_KEYS: usize = 32;
/// Maximum validity of a key-status statement: exactly 365 days. Every release
/// is accompanied by a new statement (new monotonic `statement_id`) signed for
/// 365 days from the moment of signing; an expired statement blocks updates
/// (never the application) until a newer valid one is verified.
pub const MAX_STATUS_VALIDITY_SECONDS: i64 = 365 * 24 * 3600;
/// Tolerated difference between the local clock and a signed time.
pub const CLOCK_SKEW_SECONDS: i64 = 3600;

/// Public key of the production root authority `B` (key ID `750c0e542ff0ff4a`),
/// created in the owner's offline ceremony (`docs/release-key-ceremony.md`).
/// Only the public half is here. Never add a test key.
const PRODUCTION_ROOT_KEYS: &[[u8; 32]] = &[[
    0xf1, 0x46, 0x44, 0x78, 0x6d, 0xa8, 0x2b, 0xcd, 0x96, 0x69, 0x86, 0xb6, 0x69, 0x23, 0x00, 0xdc,
    0x51, 0x49, 0x58, 0x73, 0x7a, 0xe1, 0x83, 0x7c, 0x7d, 0x48, 0xa9, 0x7e, 0xfd, 0x49, 0x32, 0xc4,
]];

/// Disposable updater QA root. This fixed key is compiled only with the
/// explicit `macos-qa` feature and is domain-separated as `test`.
#[cfg(feature = "macos-qa")]
const MACOS_QA_ROOT_KEYS: &[[u8; 32]] = &[[
    0x85, 0xab, 0x34, 0x30, 0x6a, 0x4a, 0x19, 0xae, 0xeb, 0xd2, 0xcd, 0xd5, 0xff, 0x27, 0x47, 0x0c,
    0x91, 0x9c, 0xd2, 0xab, 0xac, 0xec, 0x3e, 0xcd, 0x24, 0xf0, 0xf8, 0x6d, 0x3f, 0x46, 0xa8, 0x5f,
]];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrustChannel {
    Production,
    Test,
}

impl TrustChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            TrustChannel::Production => "production",
            TrustChannel::Test => "test",
        }
    }
}

/// Which document a signature covers (selects the domain-separation context).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignedKind {
    Manifest,
    KeyStatus,
}

impl SignedKind {
    fn context(self) -> &'static str {
        match self {
            SignedKind::Manifest => "AUM-UPDATE-MANIFEST-v1",
            SignedKind::KeyStatus => "AUM-UPDATE-KEYSTATUS-v1",
        }
    }
}

/// The exact message that is signed and verified. Public so the future offline
/// signing tool uses the identical construction.
pub fn signing_input(kind: SignedKind, channel: TrustChannel, document: &[u8]) -> Vec<u8> {
    let context = kind.context();
    let mut message = Vec::with_capacity(context.len() + 16 + document.len());
    message.extend_from_slice(context.as_bytes());
    message.push(b':');
    message.extend_from_slice(channel.as_str().as_bytes());
    message.push(b'\n');
    message.extend_from_slice(document);
    message
}

/// Lowercase hex only; any other character or length is `None`.
pub(super) fn hex_decode<const N: usize>(text: &str) -> Option<[u8; N]> {
    let bytes = text.as_bytes();
    if bytes.len() != N * 2 {
        return None;
    }
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    };
    let mut out = [0u8; N];
    for (slot, pair) in out.iter_mut().zip(bytes.chunks_exact(2)) {
        *slot = (nibble(pair[0])? << 4) | nibble(pair[1])?;
    }
    Some(out)
}

pub(super) fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(&Sha256::digest(bytes))
}

/// First 8 bytes of SHA-256 of the 32-byte public key, as 16 lowercase hex.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeyId(String);

impl KeyId {
    pub fn new(text: &str) -> Result<Self, TrustError> {
        hex_decode::<8>(text)
            .map(|_| KeyId(text.to_string()))
            .ok_or(TrustError::MalformedKeyId)
    }

    pub fn of_public_key(public_key: &[u8; 32]) -> Self {
        KeyId(hex_encode(&Sha256::digest(public_key)[..8]))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustError {
    Oversized,
    MalformedSignature,
    MalformedKeyId,
    MalformedDocument,
    UnsupportedSchema(u32),
    WrongChannel,
    InvalidField(&'static str),
    /// No root key is embedded (production before the key ceremony).
    NoTrustedRoot,
    /// One or more configured roots are malformed, weak, duplicated, or missing.
    InvalidTrustAnchors,
    /// The supplied offline signing key does not match the operator's expected key.
    SigningKeyMismatch,
    /// A later statement omitted a key revoked by its signed predecessor.
    RevocationHistoryDropped,
    UnknownSigner,
    BadSignature,
    StatusFromFuture,
    StatusExpired,
    StatusReplay,
    ClockRolledBack,
    /// The statement authorises a release key that was revoked before.
    RevokedKeyAuthorised,
    /// The persisted trust state is damaged.
    InvalidState,
    KeyNotAuthorised,
    KeyRevoked,
    KeyNotYetValid,
    ManifestFromFuture,
    /// The manifest claims a statement newer than the one it is checked with.
    StatusIdMismatch,
    Manifest(ManifestError),
}

impl std::fmt::Display for TrustError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "trust verification failed: {self:?}")
    }
}

impl std::error::Error for TrustError {}

impl From<ManifestError> for TrustError {
    fn from(error: ManifestError) -> Self {
        TrustError::Manifest(error)
    }
}

#[cfg(any(feature = "macos-qa", test))]
fn decode_hex_key(hex: &str) -> Option<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut key = [0u8; 32];
    for (index, pair) in bytes.chunks_exact(2).enumerate() {
        let digit = |byte: u8| (byte as char).to_digit(16);
        key[index] = u8::try_from(digit(pair[0])? * 16 + digit(pair[1])?).ok()?;
    }
    Some(key)
}

/// Root keys the application trusts, bound to one channel.
#[derive(Debug, Clone)]
pub struct TrustAnchors {
    channel: TrustChannel,
    root_keys: Vec<(KeyId, VerifyingKey)>,
    configured_key_count: usize,
    invalid: bool,
}

impl TrustAnchors {
    /// The anchors of a release build: channel `production`, one root key `B`.
    pub fn production() -> Self {
        Self::from_keys(TrustChannel::Production, PRODUCTION_ROOT_KEYS)
    }

    /// Selects the isolated QA anchors only in a feature-specific QA binary.
    pub fn for_channel(channel: TrustChannel) -> Self {
        match channel {
            TrustChannel::Production => Self::production(),
            TrustChannel::Test => {
                #[cfg(feature = "macos-qa")]
                {
                    Self::macos_qa()
                }
                #[cfg(not(feature = "macos-qa"))]
                {
                    Self::from_keys(TrustChannel::Test, &[])
                }
            }
        }
    }

    /// Test-only updater root, available only to a feature-specific QA build.
    /// A QA session may replace the fixed key at **build time** with a
    /// disposable public key (`AUM_MACOS_QA_ROOT_PUBLIC_HEX`, 64 hex digits).
    /// There is no run-time override, and the variable is not read at all
    /// without the `macos-qa` feature.
    #[cfg(feature = "macos-qa")]
    pub fn macos_qa() -> Self {
        match option_env!("AUM_MACOS_QA_ROOT_PUBLIC_HEX") {
            None => Self::from_keys(TrustChannel::Test, MACOS_QA_ROOT_KEYS),
            Some(hex) => Self::from_qa_override(hex),
        }
    }

    /// One disposable QA root from its hex form. Anything that is not exactly
    /// one valid, non-weak key, or that equals a production root, yields an
    /// anchor set that fails closed (never an empty or shrunk one).
    #[cfg(any(feature = "macos-qa", test))]
    pub(crate) fn from_qa_override(hex: &str) -> Self {
        match decode_hex_key(hex) {
            Some(key) if !PRODUCTION_ROOT_KEYS.contains(&key) => {
                Self::from_keys(TrustChannel::Test, &[key])
            }
            _ => TrustAnchors {
                channel: TrustChannel::Test,
                root_keys: Vec::new(),
                configured_key_count: 1,
                invalid: true,
            },
        }
    }

    fn from_keys(channel: TrustChannel, keys: &[[u8; 32]]) -> Self {
        let mut root_keys = Vec::with_capacity(keys.len());
        let mut invalid = false;
        for bytes in keys {
            let Ok(key) = VerifyingKey::from_bytes(bytes) else {
                invalid = true;
                continue;
            };
            // A weak (small-order) key is never an anchor, and its presence
            // invalidates the whole configured set instead of shrinking it.
            if key.is_weak() {
                invalid = true;
                continue;
            }
            let id = KeyId::of_public_key(bytes);
            if root_keys.iter().any(|(existing, _)| existing == &id) {
                invalid = true;
                continue;
            }
            root_keys.push((id, key));
        }
        TrustAnchors {
            channel,
            root_keys,
            configured_key_count: keys.len(),
            invalid,
        }
    }

    /// Ephemeral roots for signer-side validation only. Not present in normal
    /// builds; the chosen public root must still be authenticated out of band.
    #[cfg(feature = "offline-signer")]
    pub(super) fn offline_signing(channel: TrustChannel, keys: &[[u8; 32]]) -> Self {
        Self::from_keys(channel, keys)
    }

    /// Test anchors exist only in test builds: a release binary cannot create
    /// a `test`-channel trust root.
    #[cfg(test)]
    pub(crate) fn for_tests(keys: &[[u8; 32]]) -> Self {
        Self::from_keys(TrustChannel::Test, keys)
    }

    #[cfg(test)]
    pub(crate) fn production_root_hex() -> String {
        PRODUCTION_ROOT_KEYS[0]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    pub fn channel(&self) -> TrustChannel {
        self.channel
    }

    pub fn is_empty(&self) -> bool {
        self.configured_key_count == 0
    }

    #[cfg(test)]
    pub(crate) fn root_key_ids(&self) -> Vec<String> {
        self.root_keys
            .iter()
            .map(|(id, _)| id.as_str().to_owned())
            .collect()
    }

    fn validate(&self) -> Result<(), TrustError> {
        if self.invalid || self.root_keys.len() != self.configured_key_count {
            return Err(TrustError::InvalidTrustAnchors);
        }
        Ok(())
    }

    fn root_key(&self, id: &KeyId) -> Option<&VerifyingKey> {
        self.root_keys
            .iter()
            .find(|(candidate, _)| candidate == id)
            .map(|(_, key)| key)
    }
}

/// A parsed detached signature file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureFile {
    pub key_id: KeyId,
    signature: Signature,
}

impl SignatureFile {
    pub fn parse(bytes: &[u8]) -> Result<Self, TrustError> {
        if bytes.len() > MAX_SIGNATURE_FILE_BYTES {
            return Err(TrustError::Oversized);
        }
        let text = std::str::from_utf8(bytes).map_err(|_| TrustError::MalformedSignature)?;
        let text = text.strip_suffix('\n').unwrap_or(text);
        let (id, signature) = text.split_once(':').ok_or(TrustError::MalformedSignature)?;
        let key_id = KeyId::new(id).map_err(|_| TrustError::MalformedSignature)?;
        let signature = hex_decode::<64>(signature).ok_or(TrustError::MalformedSignature)?;
        Ok(SignatureFile {
            key_id,
            signature: Signature::from_bytes(&signature),
        })
    }

    /// The textual form written next to a signed document.
    pub fn to_text(key_id: &KeyId, signature: &[u8; 64]) -> String {
        format!("{}:{}\n", key_id.as_str(), hex_encode(signature))
    }
}

fn verify_detached(
    kind: SignedKind,
    channel: TrustChannel,
    document: &[u8],
    signature: &SignatureFile,
    key: &VerifyingKey,
) -> Result<(), TrustError> {
    key.verify_strict(
        &signing_input(kind, channel, document),
        &signature.signature,
    )
    .map_err(|_| TrustError::BadSignature)
}

// ---------------------------------------------------------------- key status

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseKey {
    pub key_id: KeyId,
    pub key: VerifyingKey,
    pub not_before: i64,
}

/// A validated `key-status.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyStatus {
    pub statement_id: u64,
    pub issued_at: i64,
    pub valid_until: i64,
    pub release_keys: Vec<ReleaseKey>,
    pub revoked_key_ids: Vec<KeyId>,
    pub version_ceiling: Version,
    pub sequence_floor: u64,
    pub sequence_ceiling: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawKeyStatus {
    schema: u32,
    channel: TrustChannel,
    statement_id: u64,
    issued_at: i64,
    valid_until: i64,
    release_keys: Vec<RawReleaseKey>,
    revoked_key_ids: Vec<String>,
    version_ceiling: String,
    sequence_floor: u64,
    sequence_ceiling: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawReleaseKey {
    key_id: String,
    public_key: String,
    not_before: i64,
}

fn parse_key_status(bytes: &[u8], channel: TrustChannel) -> Result<KeyStatus, TrustError> {
    let raw: RawKeyStatus =
        serde_json::from_slice(bytes).map_err(|_| TrustError::MalformedDocument)?;
    if raw.schema != KEY_STATUS_SCHEMA {
        return Err(TrustError::UnsupportedSchema(raw.schema));
    }
    if raw.channel != channel {
        return Err(TrustError::WrongChannel);
    }
    if raw.statement_id == 0 || raw.issued_at < 0 {
        return Err(TrustError::InvalidField("statement_id/issued_at"));
    }
    let validity = raw.valid_until.checked_sub(raw.issued_at);
    if !validity.is_some_and(|v| v > 0 && v <= MAX_STATUS_VALIDITY_SECONDS) {
        return Err(TrustError::InvalidField("valid_until"));
    }
    if raw.release_keys.is_empty() || raw.release_keys.len() > MAX_RELEASE_KEYS {
        return Err(TrustError::InvalidField("release_keys"));
    }
    if raw.revoked_key_ids.len() > MAX_REVOKED_KEYS {
        return Err(TrustError::InvalidField("revoked_key_ids"));
    }
    let mut release_keys: Vec<ReleaseKey> = Vec::new();
    for item in raw.release_keys {
        let bytes =
            hex_decode::<32>(&item.public_key).ok_or(TrustError::InvalidField("public_key"))?;
        let key_id = KeyId::new(&item.key_id)?;
        // The id is derived, never trusted as stated.
        if KeyId::of_public_key(&bytes) != key_id {
            return Err(TrustError::InvalidField("key_id"));
        }
        let key =
            VerifyingKey::from_bytes(&bytes).map_err(|_| TrustError::InvalidField("public_key"))?;
        if key.is_weak() || item.not_before < 0 {
            return Err(TrustError::InvalidField("public_key"));
        }
        if release_keys.iter().any(|k| k.key_id == key_id) {
            return Err(TrustError::InvalidField("release_keys"));
        }
        release_keys.push(ReleaseKey {
            key_id,
            key,
            not_before: item.not_before,
        });
    }
    let mut revoked_key_ids: Vec<KeyId> = Vec::new();
    for text in &raw.revoked_key_ids {
        let id = KeyId::new(text)?;
        if revoked_key_ids.contains(&id) {
            return Err(TrustError::InvalidField("revoked_key_ids"));
        }
        // A key cannot be authorised and revoked in one statement.
        if release_keys.iter().any(|k| k.key_id == id) {
            return Err(TrustError::InvalidField("revoked_key_ids"));
        }
        revoked_key_ids.push(id);
    }
    let version_ceiling = parse_release_version(&raw.version_ceiling)?;
    if raw.sequence_floor > raw.sequence_ceiling {
        return Err(TrustError::InvalidField("sequence_floor"));
    }
    Ok(KeyStatus {
        statement_id: raw.statement_id,
        issued_at: raw.issued_at,
        valid_until: raw.valid_until,
        release_keys,
        revoked_key_ids,
        version_ceiling,
        sequence_floor: raw.sequence_floor,
        sequence_ceiling: raw.sequence_ceiling,
    })
}

/// A key-status statement whose signature, channel, validity and freshness
/// were verified. Obtainable only through [`verify_key_status`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedKeyStatus {
    status: KeyStatus,
    digest: String,
}

impl VerifiedKeyStatus {
    pub fn status(&self) -> &KeyStatus {
        &self.status
    }

    /// SHA-256 (hex) of the verified bytes.
    pub fn digest(&self) -> &str {
        &self.digest
    }
}

/// Verifies `key-status.json` against the embedded root keys.
///
/// Fails closed on: no root key, unknown signer, bad signature (including any
/// change to the document), wrong channel/schema, a statement that is expired
/// or from the future, a replay (older id, same id with other content, older
/// `issued_at`) and a local clock that went backwards.
pub fn verify_key_status(
    document: &[u8],
    signature: &[u8],
    anchors: &TrustAnchors,
    now_unix: i64,
    state: &TrustState,
) -> Result<VerifiedKeyStatus, TrustError> {
    verify_key_status_at(document, signature, anchors, Some(now_unix), state)
}

/// Verify an archived predecessor at its signed issue time. Used only to
/// reconstruct the offline signer continuity state; the new statement is
/// always checked against the actual current clock.
#[cfg(feature = "offline-signer")]
pub(super) fn verify_key_status_from_history(
    document: &[u8],
    signature: &[u8],
    anchors: &TrustAnchors,
    state: &TrustState,
) -> Result<VerifiedKeyStatus, TrustError> {
    verify_key_status_at(document, signature, anchors, None, state)
}

fn verify_key_status_at(
    document: &[u8],
    signature: &[u8],
    anchors: &TrustAnchors,
    now_unix: Option<i64>,
    state: &TrustState,
) -> Result<VerifiedKeyStatus, TrustError> {
    state.validate().map_err(|_| TrustError::InvalidState)?;
    anchors.validate()?;
    if document.len() > MAX_STATUS_BYTES {
        return Err(TrustError::Oversized);
    }
    let signature = SignatureFile::parse(signature)?;
    if anchors.is_empty() {
        return Err(TrustError::NoTrustedRoot);
    }
    let root = anchors
        .root_key(&signature.key_id)
        .ok_or(TrustError::UnknownSigner)?;
    verify_detached(
        SignedKind::KeyStatus,
        anchors.channel,
        document,
        &signature,
        root,
    )?;
    let status = parse_key_status(document, anchors.channel)?;
    let digest = sha256_hex(document);

    let check_time = now_unix.unwrap_or(status.issued_at);
    state
        .check_status(&status, &digest, check_time)
        .map_err(|rejected| match rejected {
            StatusRejected::ClockRolledBack => TrustError::ClockRolledBack,
            StatusRejected::FromFuture => TrustError::StatusFromFuture,
            StatusRejected::Expired => TrustError::StatusExpired,
            StatusRejected::Replay => TrustError::StatusReplay,
            StatusRejected::KeyRevival => TrustError::RevokedKeyAuthorised,
        })?;
    Ok(VerifiedKeyStatus { status, digest })
}

// ------------------------------------------------------------------ manifest

/// A manifest that was authenticated by a key a verified statement authorises.
/// Obtainable only through [`verify_manifest`]; its metadata is trustworthy
/// only because of that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedManifest {
    manifest: Manifest,
    digest: String,
    status_digest: String,
}

impl VerifiedManifest {
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// SHA-256 (hex) of the verified manifest bytes.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// Digest of the key-status statement it was verified with.
    pub fn status_digest(&self) -> &str {
        &self.status_digest
    }
}

/// Verifies `release-manifest.json` with the release key `status` authorises.
///
/// The signature is checked over the exact bytes **before** anything is parsed.
/// manifest's `published_at`, and the manifest's `key_status_id` must **equal**
/// the id of `status`: every release carries its own statement, so a manifest
/// is never valid under an older or a newer one.
/// that is not newer than `status`.
pub fn verify_manifest(
    document: &[u8],
    signature: &[u8],
    status: &VerifiedKeyStatus,
    anchors: &TrustAnchors,
    now_unix: i64,
) -> Result<VerifiedManifest, TrustError> {
    anchors.validate()?;
    if document.len() > MAX_MANIFEST_BYTES {
        return Err(TrustError::Oversized);
    }
    let signature = SignatureFile::parse(signature)?;
    let s = status.status();
    if now_unix >= s.valid_until {
        return Err(TrustError::StatusExpired);
    }
    if s.revoked_key_ids.contains(&signature.key_id) {
        return Err(TrustError::KeyRevoked);
    }
    let release_key = s
        .release_keys
        .iter()
        .find(|k| k.key_id == signature.key_id)
        .ok_or(TrustError::KeyNotAuthorised)?;
    verify_detached(
        SignedKind::Manifest,
        anchors.channel,
        document,
        &signature,
        &release_key.key,
    )?;
    let manifest = manifest::parse_authenticated(document, anchors.channel)?;
    if manifest.key_id != signature.key_id {
        return Err(TrustError::InvalidField("key_id"));
    }
    if manifest.key_status_id != s.statement_id {
        return Err(TrustError::StatusIdMismatch);
    }
    if manifest.published_at < release_key.not_before {
        return Err(TrustError::KeyNotYetValid);
    }
    if manifest.published_at > now_unix.saturating_add(CLOCK_SKEW_SECONDS) {
        return Err(TrustError::ManifestFromFuture);
    }
    Ok(VerifiedManifest {
        manifest,
        digest: sha256_hex(document),
        status_digest: status.digest().to_string(),
    })
}
