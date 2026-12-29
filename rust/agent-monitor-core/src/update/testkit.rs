//! Test-only fixtures: deterministic **test** keys and document builders.
//! Compiled only under `cfg(test)`; no key here can ever be a production anchor.

use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::trust::{KeyId, SignatureFile, SignedKind, TrustAnchors, TrustChannel, signing_input};

pub const NOW: i64 = 1_790_000_000;

pub fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

pub const ROOT: u8 = 0x11;
pub const P1: u8 = 0x22;
pub const P2: u8 = 0x33;
pub const ROGUE: u8 = 0x44;

pub fn public(seed: u8) -> [u8; 32] {
    key(seed).verifying_key().to_bytes()
}

pub fn id(seed: u8) -> KeyId {
    KeyId::of_public_key(&public(seed))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn anchors() -> TrustAnchors {
    TrustAnchors::for_tests(&[public(ROOT)])
}

pub fn sign(kind: SignedKind, channel: TrustChannel, doc: &[u8], signer: u8) -> Vec<u8> {
    let signature = key(signer).sign(&signing_input(kind, channel, doc));
    SignatureFile::to_text(&id(signer), &signature.to_bytes()).into_bytes()
}

pub fn status_value() -> Value {
    json!({
        "schema": 1,
        "channel": "test",
        "statement_id": 5,
        "issued_at": NOW - 86_400,
        "valid_until": NOW + 100 * 86_400,
        "release_keys": [
            { "key_id": id(P1).as_str(), "public_key": hex(&public(P1)), "not_before": NOW - 365 * 86_400 }
        ],
        "revoked_key_ids": [],
        "version_ceiling": "9.0.0",
        "sequence_floor": 0,
        "sequence_ceiling": 1000
    })
}

/// Rotation edit of a status document: P1 is revoked, P2 takes over.
pub fn revoke_p1_for_p2(value: &mut Value, not_before: i64) {
    value["release_keys"] = json!([
        { "key_id": id(P2).as_str(), "public_key": hex(&public(P2)), "not_before": not_before }
    ]);
    value["revoked_key_ids"] = json!([id(P1).as_str()]);
}

pub fn sha_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

pub const PACKAGE: &[u8] = b"test package bytes";

pub fn artifact(
    platform: &str,
    arch: &str,
    distribution: &str,
    name: &str,
    version: &str,
) -> Value {
    json!({
        "platform": platform,
        "arch": arch,
        "distribution": distribution,
        "name": name,
        "url": format!("https://github.com/valenticus/agent-usage-monitor/releases/download/v{version}/{name}"),
        "size": PACKAGE.len(),
        "sha256": sha_hex(PACKAGE)
    })
}

pub fn manifest_value() -> Value {
    json!({
        "schema": 1,
        "channel": "test",
        "key_id": id(P1).as_str(),
        "key_status_id": 5,
        "version": "0.5.1",
        "sequence": 10,
        "published_at": NOW - 3600,
        "artifacts": [
            artifact("windows", "x86_64", "installer", "AUM-Setup-0.5.1.exe", "0.5.1"),
            artifact("windows", "x86_64", "portable", "AUM-Portable-0.5.1.zip", "0.5.1"),
            artifact("macos", "x86_64", "dmg", "AUM-Intel-0.5.1.dmg", "0.5.1"),
            artifact("macos", "arm64", "dmg", "AUM-ARM64-0.5.1.dmg", "0.5.1")
        ],
        "revoked_versions": ["0.5.0"]
    })
}

pub fn bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

pub fn signed_status(value: &Value) -> (Vec<u8>, Vec<u8>) {
    let doc = bytes(value);
    let sig = sign(SignedKind::KeyStatus, TrustChannel::Test, &doc, ROOT);
    (doc, sig)
}

pub fn signed_manifest(value: &Value) -> (Vec<u8>, Vec<u8>) {
    let doc = bytes(value);
    let sig = sign(SignedKind::Manifest, TrustChannel::Test, &doc, P1);
    (doc, sig)
}

// ------------------------------------------------- authorization chain helpers

use super::authorization::{AuthorizedArtifact, AuthorizedOffer, Current};
use super::channel::Channel;
use super::rollback::{OfferInputs, TrustState, evaluate_offer};
use super::trust::{
    TrustError, VerifiedKeyStatus, VerifiedManifest, verify_key_status, verify_manifest,
};

/// The default test statement for the id a manifest names (digest-compatible
/// with every manifest built from the default status content).
pub fn status_for(manifest: &VerifiedManifest) -> VerifiedKeyStatus {
    let mut value = status_value();
    value["statement_id"] = serde_json::json!(manifest.manifest().key_status_id);
    let (doc, sig) = signed_status(&value);
    verify_key_status(&doc, &sig, &anchors(), NOW, &TrustState::default()).unwrap()
}

/// The default test statement with id `id`, after `edit`.
pub fn statement_with(id: u64, edit: impl FnOnce(&mut Value)) -> VerifiedKeyStatus {
    let mut value = status_value();
    value["statement_id"] = serde_json::json!(id);
    edit(&mut value);
    let (doc, sig) = signed_status(&value);
    verify_key_status(&doc, &sig, &anchors(), NOW, &TrustState::default()).unwrap()
}

pub fn statement(id: u64) -> VerifiedKeyStatus {
    statement_with(id, |_| {})
}

/// A manifest that names statement `id`, verified under `under` (which may be another one).
pub fn manifest_under(
    id: u64,
    under: &VerifiedKeyStatus,
    edit: impl FnOnce(&mut Value),
) -> Result<VerifiedManifest, TrustError> {
    let mut value = manifest_value();
    value["key_status_id"] = serde_json::json!(id);
    edit(&mut value);
    let (doc, sig) = signed_manifest(&value);
    verify_manifest(&doc, &sig, under, &anchors(), NOW)
}

/// The default manifest issued together with `status`.
pub fn manifest_for(status: &VerifiedKeyStatus) -> VerifiedManifest {
    manifest_under(status.status().statement_id, status, |_| {}).unwrap()
}

/// A fresh context: `state`, the test clock and the Windows installer channel.
pub fn current(state: &TrustState) -> Current {
    Current::for_test(state, NOW, Channel::WindowsInstaller)
}

/// The offer for installed version 0.5.0 on the Windows installer channel.
pub fn offer_for(
    status: &VerifiedKeyStatus,
    manifest: &VerifiedManifest,
    state: &TrustState,
) -> Result<AuthorizedOffer, super::rollback::OfferRejected> {
    evaluate_offer(OfferInputs {
        current: "0.5.0",
        channel: Channel::WindowsInstaller,
        manifest: Some(manifest),
        status: Some(status),
        state,
        now_unix: NOW,
    })
}

/// The whole chain for the installer artifact; returns the artifact and the
/// state that holds the offer's persisted marks.
pub fn authorized(manifest: &VerifiedManifest) -> (AuthorizedArtifact, TrustState) {
    let status = status_for(manifest);
    let offer = offer_for(&status, manifest, &TrustState::default()).unwrap();
    let state = offer.next_state().clone();
    let artifact = offer.authorize_artifact(&current(&state)).unwrap();
    (artifact, state)
}
