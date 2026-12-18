//! Offline-only helpers for the feature-gated release signer binary.
//!
//! This module is not enabled in normal builds. It reuses the verifier's exact
//! signed-byte format and parsers, and validates each document before writing
//! a detached signature.

use ed25519_dalek::{Signer, SigningKey};

use super::manifest::MAX_MANIFEST_BYTES;
use super::rollback::{OfferRejected, TrustState};
use super::trust::{
    KeyId, MAX_STATUS_BYTES, SignatureFile, SignedKind, TrustAnchors, TrustChannel, TrustError,
    signing_input, verify_key_status, verify_key_status_from_history, verify_manifest,
};

/// Sign the first status in a newly bootstrapped trust history.
///
/// Bootstrap is explicit and requires statement ID 1. The document is signed
/// exactly as supplied; its bytes are never reserialized or normalized.
pub fn sign_initial_key_status(
    document: &[u8],
    key: &SigningKey,
    expected_root_public_key: &[u8; 32],
    channel: TrustChannel,
    now_unix: i64,
) -> Result<Vec<u8>, TrustError> {
    if document.len() > MAX_STATUS_BYTES {
        return Err(TrustError::Oversized);
    }
    let public = key.verifying_key().to_bytes();
    if &public != expected_root_public_key {
        return Err(TrustError::SigningKeyMismatch);
    }
    let signature = sign_status_document(document, key, &public, channel)?;
    let anchors = TrustAnchors::offline_signing(channel, &[public]);
    let status = verify_key_status(
        document,
        &signature,
        &anchors,
        now_unix,
        &TrustState::default(),
    )?;
    if status.status().statement_id != 1 {
        return Err(TrustError::StatusReplay);
    }
    TrustState::default()
        .accept_status(&status, now_unix)
        .map_err(map_state_error)?;
    Ok(signature)
}

/// Sign a rotated status after verifying the operator's currently published
/// signed status. `trusted_minimum_statement_id` is maintained offline by the
/// operator and must equal the supplied predecessor's statement ID.
#[allow(clippy::too_many_arguments)]
pub fn sign_rotated_key_status(
    document: &[u8],
    key: &SigningKey,
    expected_root_public_key: &[u8; 32],
    previous_document: &[u8],
    previous_signature: &[u8],
    trusted_minimum_statement_id: u64,
    channel: TrustChannel,
    now_unix: i64,
) -> Result<Vec<u8>, TrustError> {
    if document.len() > MAX_STATUS_BYTES || previous_document.len() > MAX_STATUS_BYTES {
        return Err(TrustError::Oversized);
    }
    if trusted_minimum_statement_id == 0 {
        return Err(TrustError::StatusReplay);
    }
    let public = key.verifying_key().to_bytes();
    if &public != expected_root_public_key {
        return Err(TrustError::SigningKeyMismatch);
    }
    let anchors = TrustAnchors::offline_signing(channel, &[public]);
    let previous = verify_key_status_from_history(
        previous_document,
        previous_signature,
        &anchors,
        &TrustState::default(),
    )?;
    if previous.status().statement_id != trusted_minimum_statement_id {
        return Err(TrustError::StatusReplay);
    }
    let previous_state = TrustState::default()
        .accept_status(&previous, previous.status().issued_at)
        .map_err(map_state_error)?;

    let signature = sign_status_document(document, key, &public, channel)?;
    let current = verify_key_status(document, &signature, &anchors, now_unix, &previous_state)?;
    if current.status().statement_id <= previous.status().statement_id
        || current.status().issued_at <= previous.status().issued_at
    {
        return Err(TrustError::StatusReplay);
    }
    if previous_state.revoked_key_ids.iter().any(|revoked| {
        !current
            .status()
            .revoked_key_ids
            .iter()
            .any(|candidate| candidate.as_str() == revoked)
    }) {
        return Err(TrustError::RevocationHistoryDropped);
    }
    previous_state
        .accept_status(&current, now_unix)
        .map_err(map_state_error)?;
    Ok(signature)
}

fn sign_status_document(
    document: &[u8],
    key: &SigningKey,
    public_key: &[u8; 32],
    channel: TrustChannel,
) -> Result<Vec<u8>, TrustError> {
    let candidate = key.sign(&signing_input(SignedKind::KeyStatus, channel, document));
    Ok(
        SignatureFile::to_text(&KeyId::of_public_key(public_key), &candidate.to_bytes())
            .into_bytes(),
    )
}

fn map_state_error(error: OfferRejected) -> TrustError {
    match error {
        OfferRejected::StatusReplay | OfferRejected::ManifestStatusMismatch => {
            TrustError::StatusReplay
        }
        OfferRejected::StatusExpired => TrustError::StatusExpired,
        OfferRejected::StatusFromFuture => TrustError::StatusFromFuture,
        OfferRejected::ClockRolledBack => TrustError::ClockRolledBack,
        OfferRejected::KeyRevivalRejected => TrustError::RevokedKeyAuthorised,
        OfferRejected::InvalidState => TrustError::InvalidState,
        _ => TrustError::InvalidState,
    }
}

/// Validate a release manifest against the accompanying root-signed status,
/// then sign it with an authorized release key.
#[allow(clippy::too_many_arguments)]
pub fn sign_release_manifest(
    document: &[u8],
    release_key: &SigningKey,
    status_document: &[u8],
    status_signature: &[u8],
    root_public_key: &[u8; 32],
    authoritative_status_id: u64,
    trusted_minimum_statement_id: u64,
    channel: TrustChannel,
    now_unix: i64,
) -> Result<Vec<u8>, TrustError> {
    if document.len() > MAX_MANIFEST_BYTES || status_document.len() > MAX_STATUS_BYTES {
        return Err(TrustError::Oversized);
    }
    let anchors = TrustAnchors::offline_signing(channel, &[*root_public_key]);
    let status = verify_key_status(
        status_document,
        status_signature,
        &anchors,
        now_unix,
        &TrustState::default(),
    )?;
    if status.status().statement_id != authoritative_status_id
        || authoritative_status_id < trusted_minimum_statement_id
    {
        return Err(TrustError::StatusReplay);
    }
    let public = release_key.verifying_key().to_bytes();
    let candidate = release_key.sign(&signing_input(SignedKind::Manifest, channel, document));
    let candidate_text =
        SignatureFile::to_text(&KeyId::of_public_key(&public), &candidate.to_bytes());
    let manifest = verify_manifest(
        document,
        candidate_text.as_bytes(),
        &status,
        &anchors,
        now_unix,
    )?;
    let policy = status.status();
    if manifest.manifest().sequence < policy.sequence_floor
        || manifest.manifest().sequence > policy.sequence_ceiling
        || manifest.manifest().version > policy.version_ceiling
    {
        return Err(TrustError::InvalidField("manifest_policy"));
    }
    Ok(candidate_text.into_bytes())
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::Signer;
    use serde_json::Value;

    use super::*;
    use crate::update::manifest::ManifestError;
    use crate::update::testkit::{
        NOW, P1, ROOT, anchors, bytes, key, manifest_value, public, signed_status, status_value,
    };
    use crate::update::trust::{TrustError, verify_manifest};

    fn status_at(id: u64, issued_at: i64) -> (Vec<u8>, Vec<u8>) {
        let mut status = status_value();
        status["statement_id"] = serde_json::json!(id);
        status["issued_at"] = serde_json::json!(issued_at);
        signed_status(&status)
    }

    #[test]
    fn signer_output_verifies_and_uses_the_existing_exact_byte_contract() {
        let (previous_doc, previous_sig) = status_at(4, NOW - 2 * 86_400);
        let (status_doc, _status_sig) = status_at(5, NOW - 86_400);
        let status_sig = sign_rotated_key_status(
            &status_doc,
            &key(ROOT),
            &public(ROOT),
            &previous_doc,
            &previous_sig,
            4,
            TrustChannel::Test,
            NOW,
        )
        .expect("valid status should sign");
        let manifest_doc = bytes(&manifest_value());
        let manifest_sig = sign_release_manifest(
            &manifest_doc,
            &key(P1),
            &status_doc,
            &status_sig,
            &public(ROOT),
            5,
            4,
            TrustChannel::Test,
            NOW,
        )
        .expect("authorized manifest should sign");
        let verified_status = verify_key_status(
            &status_doc,
            &status_sig,
            &anchors(),
            NOW,
            &TrustState::default(),
        )
        .unwrap();
        assert!(
            verify_manifest(
                &manifest_doc,
                &manifest_sig,
                &verified_status,
                &anchors(),
                NOW
            )
            .is_ok()
        );
    }

    #[test]
    fn bootstrap_is_explicit_and_requires_statement_one() {
        let mut value = status_value();
        value["statement_id"] = serde_json::json!(1);
        let doc = bytes(&value);
        let signature =
            sign_initial_key_status(&doc, &key(ROOT), &public(ROOT), TrustChannel::Test, NOW)
                .unwrap();
        assert!(SignatureFile::parse(&signature).is_ok());
        let invalid = bytes(&status_value());
        assert_eq!(
            sign_initial_key_status(&invalid, &key(ROOT), &public(ROOT), TrustChannel::Test, NOW),
            Err(TrustError::StatusReplay)
        );
    }

    #[test]
    fn status_signing_rejects_a_root_key_not_matching_the_recorded_public_key() {
        let (previous_doc, previous_sig) = status_at(4, NOW - 86_400);
        let (doc, _) = status_at(5, NOW - 100);
        assert_eq!(
            sign_rotated_key_status(
                &doc,
                &key(ROOT),
                &public(P1),
                &previous_doc,
                &previous_sig,
                4,
                TrustChannel::Test,
                NOW,
            ),
            Err(TrustError::SigningKeyMismatch)
        );
    }

    #[test]
    fn rotation_requires_authoritative_predecessor_and_strict_id_and_time_progression() {
        let (previous_doc, previous_sig) = status_at(4, NOW - 86_400);
        let (same_id_doc, _) = status_at(4, NOW - 100);
        assert_eq!(
            sign_rotated_key_status(
                &same_id_doc,
                &key(ROOT),
                &public(ROOT),
                &previous_doc,
                &previous_sig,
                4,
                TrustChannel::Test,
                NOW,
            ),
            Err(TrustError::StatusReplay)
        );
        let (same_time_doc, _) = status_at(5, NOW - 86_400);
        assert_eq!(
            sign_rotated_key_status(
                &same_time_doc,
                &key(ROOT),
                &public(ROOT),
                &previous_doc,
                &previous_sig,
                4,
                TrustChannel::Test,
                NOW,
            ),
            Err(TrustError::StatusReplay)
        );
        let (next_doc, _) = status_at(5, NOW - 100);
        assert_eq!(
            sign_rotated_key_status(
                &next_doc,
                &key(ROOT),
                &public(ROOT),
                &previous_doc,
                &previous_sig,
                3,
                TrustChannel::Test,
                NOW,
            ),
            Err(TrustError::StatusReplay)
        );
    }

    #[test]
    fn rotation_cannot_drop_a_previously_revoked_key() {
        let mut previous = status_value();
        previous["statement_id"] = serde_json::json!(4);
        previous["issued_at"] = serde_json::json!(NOW - 2 * 86_400);
        previous["release_keys"] = serde_json::json!([
            { "key_id": crate::update::testkit::id(0x33).as_str(),
              "public_key": crate::update::testkit::hex(&public(0x33)), "not_before": NOW - 100 }
        ]);
        previous["revoked_key_ids"] = serde_json::json!([crate::update::testkit::id(P1).as_str()]);
        let (previous_doc, previous_sig) = signed_status(&previous);

        let mut current = status_value();
        current["statement_id"] = serde_json::json!(5);
        current["issued_at"] = serde_json::json!(NOW - 86_400);
        current["release_keys"] = previous["release_keys"].clone();
        current["revoked_key_ids"] = serde_json::json!([]);
        let (current_doc, _) = signed_status(&current);
        assert_eq!(
            sign_rotated_key_status(
                &current_doc,
                &key(ROOT),
                &public(ROOT),
                &previous_doc,
                &previous_sig,
                4,
                TrustChannel::Test,
                NOW,
            ),
            Err(TrustError::RevocationHistoryDropped)
        );
    }

    #[test]
    fn manifest_signer_requires_the_authoritative_status_at_or_above_the_trusted_minimum() {
        let (status_doc, status_sig) = signed_status(&status_value());
        let document = bytes(&manifest_value());
        assert!(
            sign_release_manifest(
                &document,
                &key(P1),
                &status_doc,
                &status_sig,
                &public(ROOT),
                5,
                5,
                TrustChannel::Test,
                NOW,
            )
            .is_ok()
        );
        assert_eq!(
            sign_release_manifest(
                &document,
                &key(P1),
                &status_doc,
                &status_sig,
                &public(ROOT),
                6,
                4,
                TrustChannel::Test,
                NOW,
            ),
            Err(TrustError::StatusReplay)
        );
    }

    #[test]
    fn signer_rejects_malformed_documents_before_emitting_signatures() {
        assert_eq!(
            sign_initial_key_status(b"{}", &key(ROOT), &public(ROOT), TrustChannel::Test, NOW),
            Err(TrustError::MalformedDocument)
        );
        let (status_doc, status_sig) = signed_status(&status_value());
        assert_eq!(
            sign_release_manifest(
                b"{}",
                &key(P1),
                &status_doc,
                &status_sig,
                &public(ROOT),
                5,
                4,
                TrustChannel::Test,
                NOW,
            ),
            Err(TrustError::Manifest(ManifestError::Malformed))
        );
    }

    #[test]
    fn manifest_signer_rejects_bad_status_signature() {
        let (status_doc, _) = signed_status(&status_value());
        let bad_sig = b"0000000000000000:0000\n";
        let manifest_doc = bytes(&manifest_value());
        assert_eq!(
            sign_release_manifest(
                &manifest_doc,
                &key(P1),
                &status_doc,
                bad_sig,
                &public(ROOT),
                5,
                4,
                TrustChannel::Test,
                NOW,
            ),
            Err(TrustError::MalformedSignature)
        );
    }

    #[test]
    fn manifest_signer_rejects_mismatched_and_revoked_keys() {
        let (status_doc, status_sig) = signed_status(&status_value());
        let document = bytes(&manifest_value());
        for seed in [0x33, 0x44] {
            assert!(matches!(
                sign_release_manifest(
                    &document,
                    &key(seed),
                    &status_doc,
                    &status_sig,
                    &public(ROOT),
                    5,
                    4,
                    TrustChannel::Test,
                    NOW,
                ),
                Err(TrustError::KeyNotAuthorised)
            ));
        }

        let mut status: Value = serde_json::from_slice(&status_doc).unwrap();
        status["release_keys"] = serde_json::json!([
            { "key_id": crate::update::testkit::id(0x33).as_str(),
              "public_key": crate::update::testkit::hex(&public(0x33)), "not_before": NOW - 100 }
        ]);
        status["revoked_key_ids"] = serde_json::json!([crate::update::testkit::id(P1).as_str()]);
        let revoked_status_doc = bytes(&status);
        let revoked_status_sig = key(ROOT).sign(&signing_input(
            SignedKind::KeyStatus,
            TrustChannel::Test,
            &revoked_status_doc,
        ));
        let revoked_status_sig = SignatureFile::to_text(
            &crate::update::testkit::id(ROOT),
            &revoked_status_sig.to_bytes(),
        );
        assert_eq!(
            sign_release_manifest(
                &document,
                &key(P1),
                &revoked_status_doc,
                revoked_status_sig.as_bytes(),
                &public(ROOT),
                5,
                4,
                TrustChannel::Test,
                NOW,
            ),
            Err(TrustError::KeyRevoked)
        );
    }

    #[test]
    fn manifest_signer_rejects_a_valid_signature_outside_status_policy() {
        let mut status = status_value();
        status["sequence_ceiling"] = serde_json::json!(9);
        let status_doc = bytes(&status);
        let status_sig = key(ROOT).sign(&signing_input(
            SignedKind::KeyStatus,
            TrustChannel::Test,
            &status_doc,
        ));
        let status_sig =
            SignatureFile::to_text(&crate::update::testkit::id(ROOT), &status_sig.to_bytes());
        assert_eq!(
            sign_release_manifest(
                &bytes(&manifest_value()),
                &key(P1),
                &status_doc,
                status_sig.as_bytes(),
                &public(ROOT),
                5,
                4,
                TrustChannel::Test,
                NOW,
            ),
            Err(TrustError::InvalidField("manifest_policy"))
        );
    }
}
