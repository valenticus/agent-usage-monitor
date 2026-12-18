//! Regression tests of the security remediation: key-status TTL (365 days),
//! monotonic `TrustState`, and the terminal failure state of `PackageVerifier`.
//! Test keys only.

use serde_json::{Value, json};

use super::authorization::AuthorizedOffer;
use super::channel::Channel;
use super::package::{PackageError, PackageVerifier, verify_reader};
use super::rollback::{OfferInputs, OfferRejected, TrustState, evaluate_offer};
use super::testkit::*;
use super::trust::{
    MAX_STATUS_VALIDITY_SECONDS, TrustError, VerifiedKeyStatus, VerifiedManifest,
    verify_key_status, verify_manifest,
};

const DAY: i64 = 86_400;

// ---------------------------------------------------------------- TTL 365 days

fn status_json(edit: impl FnOnce(&mut Value)) -> Value {
    let mut value = status_value();
    edit(&mut value);
    value
}

fn verify(value: &Value, now: i64, state: &TrustState) -> Result<VerifiedKeyStatus, TrustError> {
    let (doc, sig) = signed_status(value);
    verify_key_status(&doc, &sig, &anchors(), now, state)
}

fn with_id(id: u64) -> Value {
    status_json(|v| v["statement_id"] = json!(id))
}

#[test]
fn the_maximum_validity_is_exactly_365_days() {
    assert_eq!(MAX_STATUS_VALIDITY_SECONDS, 365 * DAY);
    let none = TrustState::default();
    let at = |validity: i64| {
        status_json(|v| {
            v["issued_at"] = json!(NOW);
            v["valid_until"] = json!(NOW + validity);
        })
    };
    // Exactly 365 days is allowed.
    assert!(verify(&at(365 * DAY), NOW, &none).is_ok());
    // One second more is not.
    assert_eq!(
        verify(&at(365 * DAY + 1), NOW, &none),
        Err(TrustError::InvalidField("valid_until"))
    );
    // The old 400-day and 120-day figures are no longer special.
    assert!(verify(&at(120 * DAY), NOW, &none).is_ok());
    assert!(verify(&at(400 * DAY), NOW, &none).is_err());
    // Zero or negative validity is invalid.
    for validity in [0, -1, -365 * DAY] {
        assert_eq!(
            verify(&at(validity), NOW, &none),
            Err(TrustError::InvalidField("valid_until")),
            "{validity}"
        );
    }
}

#[test]
fn expired_future_and_invalid_timestamps_are_rejected() {
    let none = TrustState::default();
    let value = status_json(|v| {
        v["issued_at"] = json!(NOW);
        v["valid_until"] = json!(NOW + 365 * DAY);
    });
    // The last valid second, then expiry.
    assert!(verify(&value, NOW + 365 * DAY - 1, &none).is_ok());
    assert_eq!(
        verify(&value, NOW + 365 * DAY, &none),
        Err(TrustError::StatusExpired)
    );
    assert_eq!(
        verify(&value, NOW + 366 * DAY, &none),
        Err(TrustError::StatusExpired)
    );
    // A statement from the future beyond the skew.
    assert_eq!(
        verify(&value, NOW - 3601, &none),
        Err(TrustError::StatusFromFuture)
    );
    assert!(verify(&value, NOW - 3600, &none).is_ok());
    // Negative or absurd timestamps.
    for (issued, valid) in [(-1, NOW), (-NOW, NOW), (i64::MIN, 0), (NOW, i64::MIN)] {
        let bad = status_json(|v| {
            v["issued_at"] = json!(issued);
            v["valid_until"] = json!(valid);
        });
        assert!(verify(&bad, NOW, &none).is_err(), "{issued} {valid}");
    }
}

#[test]
fn timestamp_arithmetic_cannot_overflow() {
    let none = TrustState::default();
    // valid_until - issued_at would overflow i64 without checked arithmetic.
    let huge = status_json(|v| {
        v["issued_at"] = json!(i64::MIN);
        v["valid_until"] = json!(i64::MAX);
    });
    assert!(verify(&huge, NOW, &none).is_err());
    let max = status_json(|v| {
        v["issued_at"] = json!(i64::MAX - 1);
        v["valid_until"] = json!(i64::MAX);
    });
    // Valid in shape but far in the future: rejected without panicking, also
    // with extreme local clocks.
    for now in [0, NOW, i64::MAX, i64::MIN] {
        assert!(verify(&max, now, &none).is_err(), "{now}");
        let _ = verify(&status_value(), now, &none);
    }
    // Extreme persisted clock marks cannot overflow the skew arithmetic.
    let extreme = TrustState {
        last_seen_unix: i64::MAX,
        ..TrustState::default()
    };
    assert_eq!(
        verify(&status_value(), NOW, &extreme),
        Err(TrustError::ClockRolledBack)
    );
    // The manifest times are checked without overflow as well.
    let status = verify(&status_value(), NOW, &none).unwrap();
    let mut manifest = manifest_value();
    manifest["published_at"] = json!(i64::MAX);
    let (doc, sig) = signed_manifest(&manifest);
    assert_eq!(
        verify_manifest(&doc, &sig, &status, &anchors(), NOW),
        Err(TrustError::ManifestFromFuture)
    );
    manifest["published_at"] = json!(-5);
    let (doc, sig) = signed_manifest(&manifest);
    assert!(verify_manifest(&doc, &sig, &status, &anchors(), NOW).is_err());
}

#[test]
fn a_new_valid_status_restores_updates_after_expiry() {
    let old = status_json(|v| {
        v["issued_at"] = json!(NOW - 400 * DAY);
        v["valid_until"] = json!(NOW - 35 * DAY);
        v["statement_id"] = json!(3);
        v["release_keys"][0]["not_before"] = json!(0);
    });
    let none = TrustState::default();
    // Expired: blocks verification (and so updates), nothing else.
    assert_eq!(verify(&old, NOW, &none), Err(TrustError::StatusExpired));
    // The release after it carries a fresh statement valid for 365 days.
    let fresh = status_json(|v| {
        v["statement_id"] = json!(4);
        v["issued_at"] = json!(NOW);
        v["valid_until"] = json!(NOW + 365 * DAY);
    });
    assert!(verify(&fresh, NOW, &none).is_ok());
}

// ------------------------------------------------------- TrustState monotonic

fn statement(id: u64) -> VerifiedKeyStatus {
    verify(&with_id(id), NOW, &TrustState::default()).unwrap()
}

fn manifest_for(status: &VerifiedKeyStatus) -> VerifiedManifest {
    let mut value = manifest_value();
    value["key_status_id"] = json!(status.status().statement_id);
    let (doc, sig) = signed_manifest(&value);
    verify_manifest(&doc, &sig, status, &anchors(), NOW).unwrap()
}

fn offer(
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

#[test]
fn an_older_verified_status_cannot_be_reused_after_a_newer_one() {
    let n = statement(5);
    let n1 = statement(6);
    let manifest_n = manifest_for(&n);
    let manifest_n1 = manifest_for(&n1);

    // N is accepted first, then N+1.
    let after_n = TrustState::default().accept_status(&n, NOW).unwrap();
    let after_n1 = after_n.accept_status(&n1, NOW).unwrap();
    assert_eq!(after_n1.statement_id, 6);

    // The earlier, still validly signed N must not be usable again: neither
    // to move the state back nor to evaluate an offer.
    assert_eq!(
        after_n1.accept_status(&n, NOW),
        Err(OfferRejected::StatusReplay)
    );
    assert_eq!(
        offer(&after_n1, &n, &manifest_n).err(),
        Some(OfferRejected::StatusReplay)
    );
    // The state itself was not changed by the failed calls.
    assert_eq!(after_n1.statement_id, 6);
    assert!(offer(&after_n1, &n1, &manifest_n1).is_ok());
}

#[test]
fn the_same_statement_id_needs_the_same_digest() {
    let a = statement(5);
    let different = verify(
        &status_json(|v| v["version_ceiling"] = json!("8.0.0")),
        NOW,
        &TrustState::default(),
    )
    .unwrap();
    assert_eq!(a.status().statement_id, different.status().statement_id);
    assert_ne!(a.digest(), different.digest());
    let state = TrustState::default().accept_status(&a, NOW).unwrap();
    // Identical id and identical digest: idempotent.
    assert_eq!(state.accept_status(&a, NOW).unwrap(), state);
    // Same id, other digest: replay.
    assert_eq!(
        state.accept_status(&different, NOW),
        Err(OfferRejected::StatusReplay)
    );
    let manifest = manifest_for(&different);
    assert_eq!(
        offer(&state, &different, &manifest).err(),
        Some(OfferRejected::StatusReplay)
    );
}

#[test]
fn an_older_issue_time_is_a_replay_even_with_a_higher_id() {
    let state = TrustState::default()
        .accept_status(&statement(5), NOW)
        .unwrap();
    let back_dated = verify(
        &status_json(|v| {
            v["statement_id"] = json!(6);
            v["issued_at"] = json!(NOW - 10 * DAY);
        }),
        NOW,
        &TrustState::default(),
    )
    .unwrap();
    assert_eq!(
        state.accept_status(&back_dated, NOW),
        Err(OfferRejected::StatusReplay)
    );
}

#[test]
fn a_status_that_expired_since_verification_is_rejected_at_evaluation() {
    let status = statement(5);
    let manifest = manifest_for(&status);
    let state = TrustState::default();
    let expiry = status.status().valid_until;
    let at = |now| {
        evaluate_offer(OfferInputs {
            current: "0.5.0",
            channel: Channel::WindowsInstaller,
            manifest: Some(&manifest),
            status: Some(&status),
            state: &state,
            now_unix: now,
        })
    };
    assert!(at(expiry - 1).is_ok());
    assert_eq!(at(expiry).err(), Some(OfferRejected::StatusExpired));
    assert_eq!(at(i64::MAX).err(), Some(OfferRejected::StatusExpired));
    // A clock that went backwards past the persisted mark.
    let seen = TrustState {
        last_seen_unix: NOW,
        statement_id: 0,
        ..TrustState::default()
    };
    assert_eq!(
        evaluate_offer(OfferInputs {
            current: "0.5.0",
            channel: Channel::WindowsInstaller,
            manifest: Some(&manifest),
            status: Some(&status),
            state: &seen,
            now_unix: NOW - 3601,
        })
        .err(),
        Some(OfferRejected::ClockRolledBack)
    );
}

#[test]
fn a_revoked_key_is_never_trusted_again() {
    // Statement 5 authorises P1 and a manifest by P1 is verified under it.
    let old = statement(5);
    let manifest = manifest_for(&old);
    // Statement 6 revokes P1 and authorises P2.
    let revoking = verify(
        &status_json(|v| {
            v["statement_id"] = json!(6);
            v["release_keys"] = json!([
                { "key_id": id(P2).as_str(), "public_key": hex(&public(P2)), "not_before": 0 }
            ]);
            v["revoked_key_ids"] = json!([id(P1).as_str()]);
        }),
        NOW,
        &TrustState::default(),
    )
    .unwrap();
    let state = TrustState::default()
        .accept_status(&old, NOW)
        .unwrap()
        .accept_status(&revoking, NOW)
        .unwrap();
    assert_eq!(state.revoked_key_ids, vec![id(P1).as_str().to_string()]);

    // The pre-revocation statement and manifest can no longer be evaluated.
    assert_eq!(
        offer(&state, &old, &manifest).err(),
        Some(OfferRejected::StatusReplay)
    );
    // A later statement that authorises P1 again is rejected by verification
    // and by the state.
    let reviving = status_json(|v| v["statement_id"] = json!(7));
    assert_eq!(
        verify(&reviving, NOW, &state),
        Err(TrustError::RevokedKeyAuthorised)
    );
    let unchecked = verify(&reviving, NOW, &TrustState::default()).unwrap();
    assert_eq!(
        state.accept_status(&unchecked, NOW),
        Err(OfferRejected::KeyRevivalRejected)
    );
    // A manifest signed by the revoked key is not offered even under the
    // statement that revoked it (the manifest was verified earlier, with P1
    // listed in a statement whose digest differs, so the digests disagree).
    assert_eq!(
        offer(&state, &revoking, &manifest).err(),
        Some(OfferRejected::StatusMismatch)
    );
}

#[test]
fn statement_id_boundaries() {
    let none = TrustState::default();
    // 0 is not a valid id; 1 and u64::MAX are.
    assert!(verify(&with_id(0), NOW, &none).is_err());
    let first = verify(&with_id(1), NOW, &none).unwrap();
    let last = verify(&with_id(u64::MAX), NOW, &none).unwrap();
    let after_first = none.accept_status(&first, NOW).unwrap();
    assert_eq!(after_first.statement_id, 1);
    let after_last = after_first.accept_status(&last, NOW).unwrap();
    assert_eq!(after_last.statement_id, u64::MAX);
    // Nothing can follow u64::MAX, and nothing lower is accepted.
    assert_eq!(
        after_last.accept_status(&first, NOW),
        Err(OfferRejected::StatusReplay)
    );
    assert_eq!(
        verify(&with_id(u64::MAX - 1), NOW, &after_last),
        Err(TrustError::StatusReplay)
    );
    assert!(verify(&with_id(u64::MAX), NOW, &after_last).is_ok());
    // N and N+1 around the boundary of a stored id.
    let state = TrustState::default()
        .accept_status(&statement(5), NOW)
        .unwrap();
    assert_eq!(
        verify(&with_id(4), NOW, &state),
        Err(TrustError::StatusReplay)
    );
    assert!(verify(&with_id(5), NOW, &state).is_ok());
    assert!(verify(&with_id(6), NOW, &state).is_ok());
}

#[test]
fn high_water_marks_never_go_down_and_failures_change_nothing() {
    let status = statement(5);
    let manifest = manifest_for(&status);
    let first = offer(&TrustState::default(), &status, &manifest).unwrap();
    let state = first.next_state().clone();
    assert_eq!(state.sequence_high, 10);
    assert_eq!(state.version_high.as_deref(), Some("0.5.1"));

    // Re-accepting the same statement keeps every mark.
    let again = state.accept_status(&status, NOW).unwrap();
    assert_eq!(again.sequence_high, 10);
    assert_eq!(again.version_high.as_deref(), Some("0.5.1"));

    // A rejected evaluation returns an error and has no state to persist;
    // the caller's state is untouched (it is only ever borrowed).
    let snapshot = state.clone();
    let mut lower = manifest_value();
    lower["sequence"] = json!(9);
    let (doc, sig) = signed_manifest(&lower);
    let lower = verify_manifest(&doc, &sig, &status, &anchors(), NOW).unwrap();
    assert_eq!(
        offer(&state, &status, &lower).err(),
        Some(OfferRejected::SequenceRollback)
    );
    assert_eq!(state, snapshot);

    // Only a newer, verified statement may discard marks above its ceilings.
    let lower_ceiling = verify(
        &status_json(|v| {
            v["statement_id"] = json!(6);
            v["sequence_ceiling"] = json!(5);
        }),
        NOW,
        &TrustState::default(),
    )
    .unwrap();
    let recovered = state.accept_status(&lower_ceiling, NOW).unwrap();
    assert_eq!(recovered.sequence_high, 0);
    assert_eq!(recovered.statement_id, 6);
}

#[test]
fn the_persisted_state_with_revoked_keys_validates_strictly() {
    let mut state = TrustState {
        revoked_key_ids: vec!["not hex".into()],
        ..TrustState::default()
    };
    assert_eq!(state.validate(), Err(OfferRejected::InvalidState));
    state.revoked_key_ids = vec![id(P1).as_str().to_string()];
    assert!(state.validate().is_ok());
    // Older files without the field still load.
    let text = r#"{"statement_id":0,"statement_issued_at":0,"statement_digest":null,
        "last_seen_unix":0,"sequence_high":0,"manifest_digest":null,"version_high":null,
        "revoked_versions":[]}"#;
    let loaded: TrustState = serde_json::from_str(text).unwrap();
    assert!(loaded.revoked_key_ids.is_empty());
}

// ------------------------------------------------------- PackageVerifier

fn selected_manifest() -> VerifiedManifest {
    let status = statement(5);
    manifest_for(&status)
}

#[test]
fn an_exact_package_without_errors_succeeds() {
    let manifest = selected_manifest();
    let (selected, state) = authorized(&manifest);
    let cur = current(&state);
    let mut verifier = PackageVerifier::new(&selected, &cur).unwrap();
    verifier.update(PACKAGE).unwrap();
    assert!(!verifier.is_failed());
    assert!(verifier.finish(&cur).is_ok());
    assert!(verify_reader(&selected, &cur, PACKAGE).is_ok());
}

#[test]
fn an_extra_chunk_is_terminal_and_finish_cannot_succeed() {
    let manifest = selected_manifest();
    let (selected, state) = authorized(&manifest);
    let cur = current(&state);
    // The exact package, then one extra byte, then an ignored error, then finish.
    let mut verifier = PackageVerifier::new(&selected, &cur).unwrap();
    verifier.update(PACKAGE).unwrap();
    assert_eq!(verifier.update(b"x"), Err(PackageError::TooLong));
    assert!(verifier.is_failed());
    // The caller ignores the error and finishes: still a failure.
    assert_eq!(verifier.finish(&cur), Err(PackageError::TooLong));
}

#[test]
fn after_an_error_no_later_update_restores_a_valid_state() {
    let manifest = selected_manifest();
    let (selected, state) = authorized(&manifest);
    let cur = current(&state);
    // Over-long first chunk: the whole package plus one byte in one call.
    let mut long = PACKAGE.to_vec();
    long.push(0);
    let mut verifier = PackageVerifier::new(&selected, &cur).unwrap();
    assert_eq!(verifier.update(&long), Err(PackageError::TooLong));
    // Later updates keep failing with the first error, even an empty one or
    // one that would complete the package if the verifier were still valid.
    assert_eq!(verifier.update(b""), Err(PackageError::TooLong));
    assert_eq!(verifier.update(PACKAGE), Err(PackageError::TooLong));
    assert_eq!(verifier.update(&PACKAGE[..1]), Err(PackageError::TooLong));
    assert_eq!(verifier.finish(&cur), Err(PackageError::TooLong));

    // Several errors in a row report the first cause only.
    let mut verifier = PackageVerifier::new(&selected, &cur).unwrap();
    verifier.update(&PACKAGE[..5]).unwrap();
    assert_eq!(verifier.update(&[0; 4096]), Err(PackageError::TooLong));
    for _ in 0..3 {
        assert_eq!(verifier.update(&[1]), Err(PackageError::TooLong));
    }
    assert_eq!(verifier.finish(&cur), Err(PackageError::TooLong));

    // Starting over needs a new verifier, which works.
    let mut fresh = PackageVerifier::new(&selected, &cur).unwrap();
    fresh.update(PACKAGE).unwrap();
    assert!(fresh.finish(&cur).is_ok());
}

#[test]
fn an_overflowing_length_is_a_terminal_failure_too() {
    let manifest = selected_manifest();
    let (selected, state) = authorized(&manifest);
    let cur = current(&state);
    let mut verifier = PackageVerifier::new(&selected, &cur).unwrap();
    verifier.update(&PACKAGE[..3]).unwrap();
    // The checked addition and the size limit both end in TooLong.
    assert_eq!(
        verifier.update(&vec![0; PACKAGE.len()]),
        Err(PackageError::TooLong)
    );
    assert_eq!(verifier.update(&PACKAGE[3..]), Err(PackageError::TooLong));
    assert_eq!(verifier.finish(&cur), Err(PackageError::TooLong));
}

#[test]
fn truncated_oversized_and_wrongly_hashed_streams_fail_through_every_path() {
    let manifest = selected_manifest();
    let (selected, state) = authorized(&manifest);
    let cur = current(&state);
    // Truncated.
    let mut verifier = PackageVerifier::new(&selected, &cur).unwrap();
    verifier.update(&PACKAGE[..PACKAGE.len() - 1]).unwrap();
    assert_eq!(verifier.finish(&cur), Err(PackageError::TooShort));
    assert_eq!(
        verify_reader(&selected, &cur, &PACKAGE[..PACKAGE.len() - 1]),
        Err(PackageError::TooShort)
    );
    // Oversized.
    let mut oversized = PACKAGE.to_vec();
    oversized.extend_from_slice(b"tail");
    assert_eq!(
        verify_reader(&selected, &cur, &oversized[..]),
        Err(PackageError::TooLong)
    );
    // Right size, wrong content (wrong SHA-256).
    let mut wrong = PACKAGE.to_vec();
    wrong[3] ^= 0x40;
    let mut verifier = PackageVerifier::new(&selected, &cur).unwrap();
    verifier.update(&wrong).unwrap();
    assert_eq!(verifier.finish(&cur), Err(PackageError::HashMismatch));
    assert_eq!(
        verify_reader(&selected, &cur, &wrong[..]),
        Err(PackageError::HashMismatch)
    );
}
