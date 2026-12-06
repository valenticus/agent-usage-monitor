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
