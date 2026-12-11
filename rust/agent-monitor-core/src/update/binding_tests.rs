//! Regression tests: a manifest is bound to exactly one key-status statement
//! (`key_status_id == statement_id` and the statement's digest), and recovery
//! of the high-water marks happens only with a strictly newer statement.
//! Test keys only.

use serde_json::{Value, json};

use super::authorization::AuthorizedOffer;
use super::channel::Channel;
use super::rollback::{OfferInputs, OfferRejected, TrustState, evaluate_offer};
use super::testkit::*;
use super::trust::{
    TrustError, VerifiedKeyStatus, VerifiedManifest, verify_key_status, verify_manifest,
};

fn status(id: u64, edit: impl FnOnce(&mut Value)) -> VerifiedKeyStatus {
    let mut value = status_value();
    value["statement_id"] = json!(id);
    edit(&mut value);
    let (doc, sig) = signed_status(&value);
    verify_key_status(&doc, &sig, &anchors(), NOW, &TrustState::default()).unwrap()
}

/// A manifest issued with statement `id` (the release ceremony creates both).
fn manifest(
    id: u64,
    under: &VerifiedKeyStatus,
    edit: impl FnOnce(&mut Value),
) -> Result<VerifiedManifest, TrustError> {
    let mut value = manifest_value();
    value["key_status_id"] = json!(id);
    edit(&mut value);
    let (doc, sig) = signed_manifest(&value);
    verify_manifest(&doc, &sig, under, &anchors(), NOW)
}

fn evaluate(
    state: &TrustState,
    status: &VerifiedKeyStatus,
    manifest: &VerifiedManifest,
) -> Result<AuthorizedOffer, OfferRejected> {
    evaluate_offer(OfferInputs {
        current: "0.5.0",
        channel: Channel::WindowsInstaller,
        manifest: Some(manifest),
        status: Some(status),
        state,
        now_unix: NOW,
    })
}

// ------------------------------------------------ manifest <-> status binding

#[test]
fn manifest_n_with_status_n_is_allowed() {
    let n = status(5, |_| {});
    let m = manifest(5, &n, |_| {}).unwrap();
    assert!(evaluate(&TrustState::default(), &n, &m).is_ok());
}

#[test]
fn manifest_n_under_status_n_plus_1_is_rejected() {
    let n1 = status(6, |_| {});
    // At verification time.
    assert_eq!(
        manifest(5, &n1, |_| {}).err(),
        Some(TrustError::StatusIdMismatch)
    );
    // And at evaluation time: a manifest verified under N cannot be paired
    // with the newer statement N+1.
    let n = status(5, |_| {});
    let m = manifest(5, &n, |_| {}).unwrap();
    assert_eq!(
        evaluate(&TrustState::default(), &n1, &m).err(),
        Some(OfferRejected::StatusMismatch)
    );
}

#[test]
fn manifest_n_plus_1_under_status_n_is_rejected() {
    let n = status(5, |_| {});
    assert_eq!(
        manifest(6, &n, |_| {}).err(),
        Some(TrustError::StatusIdMismatch)
    );
    assert_eq!(
        manifest(u64::MAX, &n, |_| {}).err(),
        Some(TrustError::StatusIdMismatch)
    );
}

#[test]
fn a_replaced_status_digest_is_rejected() {
    // Same id, different content (so a different digest).
    let a = status(5, |_| {});
    let b = status(5, |v| v["version_ceiling"] = json!("8.0.0"));
    assert_eq!(a.status().statement_id, b.status().statement_id);
    assert_ne!(a.digest(), b.digest());
    let m = manifest(5, &a, |_| {}).unwrap();
    assert_eq!(m.status_digest(), a.digest());
    assert_eq!(
        evaluate(&TrustState::default(), &b, &m).err(),
        Some(OfferRejected::StatusMismatch)
    );
}

#[test]
fn an_old_manifest_cannot_be_reused_after_the_trust_state_moved_on() {
    let n = status(5, |_| {});
    let old = manifest(5, &n, |_| {}).unwrap();
    let n1 = status(6, |_| {});
    let new = manifest(6, &n1, |v| v["sequence"] = json!(11)).unwrap();
    let state = TrustState::default()
        .accept_status(&n, NOW)
        .unwrap()
        .accept_status(&n1, NOW)
        .unwrap();
    // The old manifest with its own (now outdated) statement.
    assert_eq!(
        evaluate(&state, &n, &old).err(),
        Some(OfferRejected::StatusReplay)
    );
    // The old manifest with the current statement.
    assert_eq!(
        evaluate(&state, &n1, &old).err(),
        Some(OfferRejected::StatusMismatch)
    );
    // The current pair works.
    assert!(evaluate(&state, &n1, &new).is_ok());
}

// ----------------------------------------------------------------- recovery

fn poisoned_state(id: u64) -> TrustState {
    let n = status(id, |_| {});
    let mut state = TrustState::default().accept_status(&n, NOW).unwrap();
    // A mark above any sane ceiling (for example from a damaged file or an
    // earlier poisoned manifest).
    state.sequence_high = 9_000_000;
    state.manifest_digest = Some(sha_hex(b"poisoned"));
    state.version_high = Some("99.0.0".into());
    state
}

#[test]
fn the_same_statement_again_is_idempotent_and_never_resets_marks() {
    let n = status(5, |_| {});
    let state = poisoned_state(5);
    let again = state.accept_status(&n, NOW).unwrap();
    // Nothing was reset or lowered, and nothing else changed.
    assert_eq!(again.sequence_high, 9_000_000);
    assert_eq!(again.version_high.as_deref(), Some("99.0.0"));
    assert_eq!(again, state);
    // Offers stay blocked under the same statement (fail closed): the poisoned
    // mark is above the signed ceiling and only a newer statement repairs it.
    let m = manifest(5, &n, |_| {}).unwrap();
    assert_eq!(
        evaluate(&state, &n, &m).err(),
        Some(OfferRejected::SequenceRollback)
    );
    // Identical digest twice in a row keeps being accepted without drift.
    assert_eq!(
        again.accept_status(&n, NOW + 5).unwrap().sequence_high,
        9_000_000
    );
}

#[test]
fn a_strictly_newer_statement_recovers_poisoned_marks() {
    let state = poisoned_state(5);
    let n1 = status(6, |_| {});
    let recovered = state.accept_status(&n1, NOW).unwrap();
    assert_eq!(recovered.statement_id, 6);
    assert_eq!(recovered.sequence_high, 0);
    assert_eq!(recovered.manifest_digest, None);
    assert_eq!(recovered.version_high, None);
    // The release issued with that statement is offered.
    let m = manifest(6, &n1, |_| {}).unwrap();
    let offer = evaluate(&state, &n1, &m).unwrap();
    assert_eq!(offer.next_state().sequence_high, 10);
    assert_eq!(offer.next_state().version_high.as_deref(), Some("0.5.1"));
}

#[test]
fn recovery_never_goes_back_to_an_older_statement() {
    let n = status(5, |_| {});
    let n1 = status(6, |_| {});
    let after = poisoned_state(5).accept_status(&n1, NOW).unwrap();
    // N+1 then N: rejected, and the recovered state is untouched.
    assert_eq!(
        after.accept_status(&n, NOW),
        Err(OfferRejected::StatusReplay)
    );
    assert_eq!(after.statement_id, 6);
    assert_eq!(after.sequence_high, 0);
    // The same id with another digest is rejected too.
    let other = status(6, |v| v["sequence_ceiling"] = json!(5000));
    assert_eq!(
        after.accept_status(&other, NOW),
        Err(OfferRejected::StatusReplay)
    );
}

#[test]
fn recovery_does_not_allow_a_downgrade() {
    // Marks are discarded by recovery, but the installed version still bounds
    // what may be offered.
    let state = poisoned_state(5);
    let n1 = status(6, |_| {});
    let m = manifest(6, &n1, |_| {}).unwrap();
    let at = |current: &str| {
        evaluate_offer(OfferInputs {
            current,
            channel: Channel::WindowsInstaller,
            manifest: Some(&m),
            status: Some(&n1),
            state: &state,
            now_unix: NOW,
        })
    };
    assert!(at("0.5.0").is_ok());
    assert_eq!(at("0.5.1").err(), Some(OfferRejected::AlreadyCurrent));
    assert_eq!(at("0.6.0").err(), Some(OfferRejected::Downgrade));
}

#[test]
fn recovery_does_not_resurrect_revoked_keys_or_versions() {
    // Statement 5 -> 6 revokes P1; the earlier release revoked version 0.5.0.
    let n = status(5, |_| {});
    let first = manifest(5, &n, |_| {}).unwrap();
    let mut state = evaluate(&TrustState::default(), &n, &first)
        .unwrap()
        .next_state()
        .clone();
    assert_eq!(state.revoked_versions, vec!["0.5.0".to_string()]);
    let revoking = status(6, |v| {
        v["release_keys"] = json!([
            { "key_id": id(P2).as_str(), "public_key": hex(&public(P2)), "not_before": 0 }
        ]);
        v["revoked_key_ids"] = json!([id(P1).as_str()]);
    });
    state = state.accept_status(&revoking, NOW).unwrap();
    // A later recovering statement cannot authorise P1 again ...
    let reviving = {
        let mut value = status_value();
        value["statement_id"] = json!(7);
        let (doc, sig) = signed_status(&value);
        (doc, sig)
    };
    assert_eq!(
        verify_key_status(&reviving.0, &reviving.1, &anchors(), NOW, &state),
        Err(TrustError::RevokedKeyAuthorised)
    );
    // ... and the memory of revoked keys and versions survives every recovery.
    let n7 = status(7, |v| {
        v["release_keys"] = json!([
            { "key_id": id(P2).as_str(), "public_key": hex(&public(P2)), "not_before": 0 }
        ]);
        v["revoked_key_ids"] = json!([id(P1).as_str()]);
    });
    let recovered = state.accept_status(&n7, NOW).unwrap();
    assert_eq!(recovered.revoked_key_ids, vec![id(P1).as_str().to_string()]);
    assert_eq!(recovered.revoked_versions, vec!["0.5.0".to_string()]);
}

#[test]
fn after_recovery_old_or_dangerous_manifests_are_still_rejected() {
    let n = status(5, |_| {});
    let old = manifest(5, &n, |v| v["sequence"] = json!(9)).unwrap();
    let n1 = status(6, |_| {});
    let state = poisoned_state(5).accept_status(&n1, NOW).unwrap();
    // The manifest of the previous release: bound to statement 5.
    assert_eq!(
        evaluate(&state, &n, &old).err(),
        Some(OfferRejected::StatusReplay)
    );
    assert_eq!(
        evaluate(&state, &n1, &old).err(),
        Some(OfferRejected::StatusMismatch)
    );
    // A manifest of the new release that reaches beyond the signed ceilings.
    let high = manifest(6, &n1, |v| v["sequence"] = json!(5000)).unwrap();
    assert_eq!(
        evaluate(&state, &n1, &high).err(),
        Some(OfferRejected::AboveSequenceCeiling)
    );
    let beyond = manifest(6, &n1, |v| {
        v["version"] = json!("9.0.1");
        for a in v["artifacts"].as_array_mut().unwrap() {
            let name = a["name"].as_str().unwrap().replace("0.5.1", "9.0.1");
            a["url"] = json!(format!(
                "https://github.com/valenticus/agent-usage-monitor/releases/download/v9.0.1/{name}"
            ));
            a["name"] = json!(name);
        }
    })
    .unwrap();
    assert_eq!(
        evaluate(&state, &n1, &beyond).err(),
        Some(OfferRejected::AboveVersionCeiling)
    );
}

#[test]
fn an_authorised_recovery_followed_by_the_current_release_is_allowed() {
    // The sanctioned flow: poisoned state, newer statement, its own manifest.
    let state = poisoned_state(5);
    let n1 = status(6, |_| {});
    let m = manifest(6, &n1, |_| {}).unwrap();
    let offer = evaluate(&state, &n1, &m).unwrap();
    // Persisting the result and evaluating again is stable.
    let again = evaluate(offer.next_state(), &n1, &m).unwrap();
    assert_eq!(again.next_state(), offer.next_state());
}
