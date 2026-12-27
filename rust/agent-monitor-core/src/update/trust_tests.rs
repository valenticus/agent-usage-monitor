//! Cross-module tests of the signed-manifest chain: key status, manifest,
//! artifact selection, package verification and the anti-downgrade policy.
//! Test keys only.

use ed25519_dalek::Signer;
use serde_json::{Value, json};

use super::artifact::{SelectError, select_in};
use super::authorization::AuthorizedOffer;
use super::channel::Channel;
use super::manifest::ManifestError;
use super::package::{PackageError, PackageVerifier, verify_reader};
use super::rollback::{OfferInputs, OfferRejected, TrustState, evaluate_offer};
use super::testkit::*;
use super::trust::{
    SignatureFile, SignedKind, TrustAnchors, TrustChannel, TrustError, VerifiedKeyStatus,
    VerifiedManifest, signing_input, verify_key_status, verify_manifest,
};

fn status_with(edit: impl FnOnce(&mut Value)) -> (Vec<u8>, Vec<u8>) {
    let mut value = status_value();
    edit(&mut value);
    signed_status(&value)
}

fn manifest_with(edit: impl FnOnce(&mut Value)) -> (Vec<u8>, Vec<u8>) {
    let mut value = manifest_value();
    edit(&mut value);
    signed_manifest(&value)
}

fn verified_status() -> VerifiedKeyStatus {
    let (doc, sig) = signed_status(&status_value());
    verify_key_status(&doc, &sig, &anchors(), NOW, &TrustState::default()).unwrap()
}

fn verified_manifest() -> (VerifiedKeyStatus, VerifiedManifest) {
    let status = verified_status();
    let (doc, sig) = signed_manifest(&manifest_value());
    let manifest = verify_manifest(&doc, &sig, &status, &anchors(), NOW).unwrap();
    (status, manifest)
}

fn manifest_result(edit: impl FnOnce(&mut Value)) -> Result<VerifiedManifest, TrustError> {
    let status = verified_status();
    let (doc, sig) = manifest_with(edit);
    verify_manifest(&doc, &sig, &status, &anchors(), NOW)
}

fn offer(
    current: &str,
    status: &VerifiedKeyStatus,
    manifest: &VerifiedManifest,
    state: &TrustState,
) -> Result<AuthorizedOffer, OfferRejected> {
    evaluate_offer(OfferInputs {
        current,
        channel: Channel::WindowsInstaller,
        manifest: Some(manifest),
        status: Some(status),
        state,
        now_unix: NOW,
    })
}

fn forged_signature(kind: SignedKind, doc: &[u8], claimed_id: u8, signer: u8) -> String {
    let signature = key(signer).sign(&signing_input(kind, TrustChannel::Test, doc));
    SignatureFile::to_text(&id(claimed_id), &signature.to_bytes())
}

// ------------------------------------------------------------ signatures

#[test]
fn a_valid_chain_verifies_end_to_end() {
    let (status, manifest) = verified_manifest();
    assert_eq!(manifest.manifest().version.to_string(), "0.5.1");
    let offer = offer("0.5.0", &status, &manifest, &TrustState::default()).unwrap();
    assert_eq!(offer.target().to_string(), "0.5.1");
    assert_eq!(offer.sequence(), 10);
    assert!(offer.current_revoked(), "0.5.0 is listed as revoked");
    assert_eq!(offer.next_state().sequence_high, 10);
    assert_eq!(offer.next_state().statement_id, 5);
}

#[test]
fn a_damaged_signature_is_rejected() {
    let status = verified_status();
    let (doc, mut sig) = signed_manifest(&manifest_value());
    let last = sig.len() - 2;
    sig[last] = if sig[last] == b'0' { b'1' } else { b'0' };
    assert_eq!(
        verify_manifest(&doc, &sig, &status, &anchors(), NOW),
        Err(TrustError::BadSignature)
    );
    for malformed in [
        &b""[..],
        b"zz:zz",
        b"nocolon",
        &sig[..sig.len() - 3],
        b"0000000000000000:00\n",
    ] {
        assert_eq!(
            verify_manifest(&doc, malformed, &status, &anchors(), NOW),
            Err(TrustError::MalformedSignature),
            "{malformed:?}"
        );
    }
    assert_eq!(
        verify_manifest(&doc, &[b'a'; 4096], &status, &anchors(), NOW),
        Err(TrustError::Oversized)
    );
}

#[test]
fn any_change_to_the_signed_bytes_is_rejected() {
    let status = verified_status();
    let (doc, sig) = signed_manifest(&manifest_value());
    let mut changed = doc.clone();
    changed.push(b' ');
    assert_eq!(
        verify_manifest(&changed, &sig, &status, &anchors(), NOW),
        Err(TrustError::BadSignature),
        "trailing whitespace changes the bytes"
    );
    let text = String::from_utf8(doc.clone()).unwrap();
    for (from, to) in [
        ("\"sequence\":10", "\"sequence\":11"),
        ("0.5.1", "0.5.2"),
        ("windows", "windowz"),
    ] {
        let tampered = text.replacen(from, to, 1);
        assert_ne!(tampered, text);
        assert_eq!(
            verify_manifest(tampered.as_bytes(), &sig, &status, &anchors(), NOW),
            Err(TrustError::BadSignature),
            "{from}"
        );
    }
    let (other_doc, other_sig) = manifest_with(|v| v["sequence"] = json!(11));
    assert_eq!(
        verify_manifest(&doc, &other_sig, &status, &anchors(), NOW),
        Err(TrustError::BadSignature)
    );
    assert!(verify_manifest(&other_doc, &other_sig, &status, &anchors(), NOW).is_ok());
}

#[test]
fn the_wrong_key_is_rejected() {
    let status = verified_status();
    let doc = bytes(&manifest_value());
    let sig = sign(SignedKind::Manifest, TrustChannel::Test, &doc, ROGUE);
    assert_eq!(
        verify_manifest(&doc, &sig, &status, &anchors(), NOW),
        Err(TrustError::KeyNotAuthorised)
    );
    let forged = forged_signature(SignedKind::Manifest, &doc, P1, ROGUE);
    assert_eq!(
        verify_manifest(&doc, forged.as_bytes(), &status, &anchors(), NOW),
        Err(TrustError::BadSignature)
    );
    let sdoc = bytes(&status_value());
    let by_release_key = sign(SignedKind::KeyStatus, TrustChannel::Test, &sdoc, P1);
    assert_eq!(
        verify_key_status(
            &sdoc,
            &by_release_key,
            &anchors(),
            NOW,
            &TrustState::default()
        ),
        Err(TrustError::UnknownSigner)
    );
    let rogue_as_root = forged_signature(SignedKind::KeyStatus, &sdoc, ROOT, ROGUE);
    assert_eq!(
        verify_key_status(
            &sdoc,
            rogue_as_root.as_bytes(),
            &anchors(),
            NOW,
            &TrustState::default()
        ),
        Err(TrustError::BadSignature)
    );
}

#[test]
fn the_manifest_must_name_the_key_that_signed_it() {
    let mut status_doc = status_value();
    status_doc["release_keys"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "key_id": id(P2).as_str(), "public_key": hex(&public(P2)), "not_before": 0
        }));
    let (sdoc, ssig) = signed_status(&status_doc);
    let status = verify_key_status(&sdoc, &ssig, &anchors(), NOW, &TrustState::default()).unwrap();
    let mut value = manifest_value();
    value["key_id"] = json!(id(P2).as_str());
    let (doc, sig) = signed_manifest(&value);
    assert_eq!(
        verify_manifest(&doc, &sig, &status, &anchors(), NOW),
        Err(TrustError::InvalidField("key_id"))
    );
}

// ------------------------------------------------- key status and trust

#[test]
fn a_revoked_release_key_is_rejected_and_a_rotated_key_works() {
    let mut value = status_value();
    value["release_keys"] = json!([
        { "key_id": id(P2).as_str(), "public_key": hex(&public(P2)), "not_before": NOW - 86_400 }
    ]);
    value["revoked_key_ids"] = json!([id(P1).as_str()]);
    let (sdoc, ssig) = signed_status(&value);
    let status = verify_key_status(&sdoc, &ssig, &anchors(), NOW, &TrustState::default()).unwrap();
    let (doc, sig) = signed_manifest(&manifest_value());
    assert_eq!(
        verify_manifest(&doc, &sig, &status, &anchors(), NOW),
        Err(TrustError::KeyRevoked)
    );
    let mut m = manifest_value();
    m["key_id"] = json!(id(P2).as_str());
    let doc = bytes(&m);
    let sig = sign(SignedKind::Manifest, TrustChannel::Test, &doc, P2);
    assert!(verify_manifest(&doc, &sig, &status, &anchors(), NOW).is_ok());
    m["published_at"] = json!(NOW - 2 * 86_400);
    let doc = bytes(&m);
    let sig = sign(SignedKind::Manifest, TrustChannel::Test, &doc, P2);
    assert_eq!(
        verify_manifest(&doc, &sig, &status, &anchors(), NOW),
        Err(TrustError::KeyNotYetValid)
    );
}

#[test]
fn contradictory_or_malformed_key_statements_are_rejected() {
    type Edit = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(&str, Edit)> = vec![
        (
            "authorised and revoked",
            Box::new(|v| v["revoked_key_ids"] = json!([id(P1).as_str()])),
        ),
        (
            "id does not match key",
            Box::new(|v| v["release_keys"][0]["key_id"] = json!(id(P2).as_str())),
        ),
        (
            "no release keys",
            Box::new(|v| v["release_keys"] = json!([])),
        ),
        (
            "bad public key",
            Box::new(|v| v["release_keys"][0]["public_key"] = json!("00")),
        ),
        (
            "floor above ceiling",
            Box::new(|v| v["sequence_floor"] = json!(2000)),
        ),
        (
            "zero statement id",
            Box::new(|v| v["statement_id"] = json!(0)),
        ),
        (
            "validity too long",
            Box::new(|v| v["valid_until"] = json!(NOW + 1000 * 86_400)),
        ),
        (
            "validity before issue",
            Box::new(|v| v["valid_until"] = json!(NOW - 2 * 86_400)),
        ),
        (
            "bad ceiling version",
            Box::new(|v| v["version_ceiling"] = json!("1.0")),
        ),
        ("unknown field", Box::new(|v| v["extra"] = json!(1))),
        ("other schema", Box::new(|v| v["schema"] = json!(2))),
    ];
    for (label, edit) in cases {
        let (doc, sig) = status_with(edit);
        assert!(
            verify_key_status(&doc, &sig, &anchors(), NOW, &TrustState::default()).is_err(),
            "{label}"
        );
    }
    let big = vec![b' '; super::trust::MAX_STATUS_BYTES + 1];
    let sig = sign(SignedKind::KeyStatus, TrustChannel::Test, &big, ROOT);
    assert_eq!(
        verify_key_status(&big, &sig, &anchors(), NOW, &TrustState::default()),
        Err(TrustError::Oversized)
    );
}

#[test]
fn an_expired_or_future_key_status_is_rejected() {
    let (doc, sig) = signed_status(&status_value());
    let state = TrustState::default();
    let expiry = NOW + 100 * 86_400;
    assert!(verify_key_status(&doc, &sig, &anchors(), expiry - 1, &state).is_ok());
    assert_eq!(
        verify_key_status(&doc, &sig, &anchors(), expiry, &state),
        Err(TrustError::StatusExpired)
    );
    assert_eq!(
        verify_key_status(&doc, &sig, &anchors(), NOW - 3 * 86_400, &state),
        Err(TrustError::StatusFromFuture)
    );
    let status = verified_status();
    let (mdoc, msig) = signed_manifest(&manifest_value());
    assert_eq!(
        verify_manifest(&mdoc, &msig, &status, &anchors(), expiry + 1),
        Err(TrustError::StatusExpired)
    );
}

#[test]
fn key_status_replay_and_clock_rollback_are_rejected() {
    let (doc, sig) = signed_status(&status_value());
    let good = verify_key_status(&doc, &sig, &anchors(), NOW, &TrustState::default()).unwrap();
    let after = TrustState::default().accept_status(&good, NOW).unwrap();
    assert!(verify_key_status(&doc, &sig, &anchors(), NOW + 10, &after).is_ok());
    let (old_doc, old_sig) = status_with(|v| v["statement_id"] = json!(4));
    assert_eq!(
        verify_key_status(&old_doc, &old_sig, &anchors(), NOW, &after),
        Err(TrustError::StatusReplay)
    );
    let (alt_doc, alt_sig) = status_with(|v| v["version_ceiling"] = json!("8.0.0"));
    assert_eq!(
        verify_key_status(&alt_doc, &alt_sig, &anchors(), NOW, &after),
        Err(TrustError::StatusReplay)
    );
    let (back_doc, back_sig) = status_with(|v| {
        v["statement_id"] = json!(6);
        v["issued_at"] = json!(NOW - 10 * 86_400);
    });
    assert_eq!(
        verify_key_status(&back_doc, &back_sig, &anchors(), NOW, &after),
        Err(TrustError::StatusReplay)
    );
    let (new_doc, new_sig) = status_with(|v| v["statement_id"] = json!(6));
    assert!(verify_key_status(&new_doc, &new_sig, &anchors(), NOW, &after).is_ok());
    assert_eq!(
        verify_key_status(&doc, &sig, &anchors(), NOW - 86_400, &after),
        Err(TrustError::ClockRolledBack)
    );
    let damaged = TrustState {
        statement_digest: Some("zz".into()),
        statement_id: 1,
        ..TrustState::default()
    };
    assert_eq!(
        verify_key_status(&doc, &sig, &anchors(), NOW, &damaged),
        Err(TrustError::InvalidState)
    );
}

#[test]
fn a_manifest_must_name_exactly_the_statement_it_is_checked_with() {
    assert_eq!(
        manifest_result(|v| v["key_status_id"] = json!(6)).err(),
        Some(TrustError::StatusIdMismatch)
    );
    assert_eq!(
        manifest_result(|v| v["key_status_id"] = json!(3)).err(),
        Some(TrustError::StatusIdMismatch),
        "an older statement id is no longer accepted either"
    );
    assert_eq!(
        manifest_result(|v| v["published_at"] = json!(NOW + 7200)).err(),
        Some(TrustError::ManifestFromFuture)
    );
}

// ------------------------------------------------- test/production split

#[test]
fn production_trust_holds_only_root_b_and_rejects_every_test_signed_document() {
    let production = TrustAnchors::production();
    assert_eq!(production.channel(), TrustChannel::Production);
    assert!(!production.is_empty());
    assert_eq!(
        production.root_key_ids(),
        vec!["750c0e542ff0ff4a".to_owned()],
        "exactly one production root: B"
    );
    assert_eq!(anchors().channel(), TrustChannel::Test);
    assert!(!anchors().is_empty());
    let (doc, sig) = signed_status(&status_value());
    assert_eq!(
        verify_key_status(&doc, &sig, &production, NOW, &TrustState::default()),
        Err(TrustError::UnknownSigner)
    );
    // Even a production-channel document signed with the test root cannot
    // verify: it is not the production root B.
    let pdoc = bytes(&{
        let mut v = status_value();
        v["channel"] = json!("production");
        v
    });
    let psig = sign(SignedKind::KeyStatus, TrustChannel::Production, &pdoc, ROOT);
    assert_eq!(
        verify_key_status(&pdoc, &psig, &production, NOW, &TrustState::default()),
        Err(TrustError::UnknownSigner)
    );
}

#[test]
fn the_channel_and_the_context_separate_test_from_production() {
    let doc = bytes(&status_value());
    let sig = sign(SignedKind::KeyStatus, TrustChannel::Production, &doc, ROOT);
    assert_eq!(
        verify_key_status(&doc, &sig, &anchors(), NOW, &TrustState::default()),
        Err(TrustError::BadSignature)
    );
    let (pdoc, psig) = status_with(|v| v["channel"] = json!("production"));
    assert_eq!(
        verify_key_status(&pdoc, &psig, &anchors(), NOW, &TrustState::default()),
        Err(TrustError::WrongChannel)
    );
    let status = verified_status();
    let (mdoc, msig) = manifest_with(|v| v["channel"] = json!("production"));
    assert_eq!(
        verify_manifest(&mdoc, &msig, &status, &anchors(), NOW),
        Err(TrustError::Manifest(ManifestError::WrongChannel))
    );
    // A signature made in the manifest context is not a key-status signature.
    let sdoc = bytes(&status_value());
    let wrong_context = sign(SignedKind::Manifest, TrustChannel::Test, &sdoc, ROOT);
    assert_eq!(
        verify_key_status(
            &sdoc,
            &wrong_context,
            &anchors(),
            NOW,
            &TrustState::default()
        ),
        Err(TrustError::BadSignature)
    );
}

#[test]
fn malformed_weak_and_duplicate_trust_anchors_fail_closed_without_shrinking_the_set() {
    let (doc, sig) = signed_status(&status_value());
    let invalid_key = (0u8..=u8::MAX)
        .map(|byte| [byte; 32])
        .find(|bytes| ed25519_dalek::VerifyingKey::from_bytes(bytes).is_err())
        .expect("a malformed compressed Edwards point exists");
    let malformed = TrustAnchors::for_tests(&[public(ROOT), invalid_key]);
    assert!(
        !malformed.is_empty(),
        "the configured count is two, not zero"
    );
    assert_eq!(
        verify_key_status(&doc, &sig, &malformed, NOW, &TrustState::default()),
        Err(TrustError::InvalidTrustAnchors),
        "one valid root must not hide a malformed configured root"
    );

    let weak = TrustAnchors::for_tests(&[[0; 32]]);
    assert!(
        !weak.is_empty(),
        "a weak configured root is not an empty set"
    );
    assert_eq!(
        verify_key_status(&doc, &sig, &weak, NOW, &TrustState::default()),
        Err(TrustError::InvalidTrustAnchors)
    );

    let duplicate = TrustAnchors::for_tests(&[public(ROOT), public(ROOT)]);
    assert_eq!(
        verify_key_status(&doc, &sig, &duplicate, NOW, &TrustState::default()),
        Err(TrustError::InvalidTrustAnchors)
    );
}

#[test]
fn a_qa_root_override_is_one_valid_non_production_key_or_fails_closed() {
    let (doc, sig) = signed_status(&status_value());
    let hex = |key: [u8; 32]| {
        key.iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let good = TrustAnchors::from_qa_override(&hex(public(ROOT)));
    assert_eq!(good.channel(), TrustChannel::Test);
    assert!(verify_key_status(&doc, &sig, &good, NOW, &TrustState::default()).is_ok());
    assert!(
        TrustAnchors::from_qa_override(&hex(public(ROOT)).to_uppercase()).root_key_ids()
            == good.root_key_ids()
    );
    let production = TrustAnchors::production_root_hex();
    let bad = [
        String::new(),
        "zz".repeat(32),
        hex(public(ROOT))[..62].to_owned(),
        format!("{}00", hex(public(ROOT))),
        format!(" {}", &hex(public(ROOT))[..63]),
        hex([0; 32]),
        production,
    ];
    for candidate in bad {
        let anchors = TrustAnchors::from_qa_override(&candidate);
        assert!(
            !anchors.is_empty(),
            "{candidate:?} must not look like an empty set"
        );
        assert_eq!(
            verify_key_status(&doc, &sig, &anchors, NOW, &TrustState::default()),
            Err(TrustError::InvalidTrustAnchors),
            "{candidate:?}"
        );
    }
}

#[cfg(not(feature = "macos-qa"))]
#[test]
fn without_the_qa_feature_the_test_channel_has_no_root_and_production_keeps_its_key() {
    assert!(TrustAnchors::for_channel(TrustChannel::Test).is_empty());
    let production = TrustAnchors::production();
    assert_eq!(production.channel(), TrustChannel::Production);
    assert_eq!(production.root_key_ids(), ["750c0e542ff0ff4a"]);
}

// ------------------------------------------------------- manifest parsing

#[test]
fn malformed_and_ambiguous_manifests_are_rejected() {
    let status = verified_status();
    let check = |doc: Vec<u8>| {
        let sig = sign(SignedKind::Manifest, TrustChannel::Test, &doc, P1);
        verify_manifest(&doc, &sig, &status, &anchors(), NOW)
    };
    let malformed = Err(TrustError::Manifest(ManifestError::Malformed));
    let text = String::from_utf8(bytes(&manifest_value())).unwrap();
    let dup_schema = text.replacen("\"schema\":1", "\"schema\":1,\"schema\":1", 1);
    assert_eq!(check(dup_schema.into_bytes()), malformed);
    let dup_nested = text.replacen("\"size\":18", "\"size\":18,\"size\":18", 1);
    assert_eq!(check(dup_nested.into_bytes()), malformed);
    for garbage in [
        b"".to_vec(),
        b"{".to_vec(),
        b"null".to_vec(),
        b"[]".to_vec(),
        b"\xef\xbb\xbf{}".to_vec(),
        [text.as_bytes(), b"{}"].concat(),
        text.replacen("\"sequence\":10", "\"sequence\":10.5", 1)
            .into_bytes(),
        text.replacen("\"sequence\":10", "\"sequence\":-1", 1)
            .into_bytes(),
        text.replacen("\"sequence\":10", "\"sequence\":\"10\"", 1)
            .into_bytes(),
    ] {
        assert_eq!(
            check(garbage.clone()),
            malformed,
            "{}",
            String::from_utf8_lossy(&garbage)
        );
    }
    let huge = vec![b' '; super::manifest::MAX_MANIFEST_BYTES + 1];
    assert_eq!(check(huge), Err(TrustError::Oversized));

    type Edit = Box<dyn Fn(&mut Value)>;
    let cases: Vec<(&str, Edit, ManifestError)> = vec![
        (
            "unknown field",
            Box::new(|v| v["extra"] = json!(1)),
            ManifestError::Malformed,
        ),
        (
            "schema",
            Box::new(|v| v["schema"] = json!(2)),
            ManifestError::UnsupportedSchema(2),
        ),
        (
            "version build metadata",
            Box::new(|v| v["version"] = json!("0.5.1+1")),
            ManifestError::InvalidField("version"),
        ),
        (
            "version not semver",
            Box::new(|v| v["version"] = json!("0.5")),
            ManifestError::InvalidField("version"),
        ),
        (
            "no artifacts",
            Box::new(|v| v["artifacts"] = json!([])),
            ManifestError::InvalidField("artifacts"),
        ),
        (
            "sequence zero",
            Box::new(|v| v["sequence"] = json!(0)),
            ManifestError::InvalidField("key_status_id/sequence/published_at"),
        ),
        (
            "self revoked",
            Box::new(|v| v["revoked_versions"] = json!(["0.5.1"])),
            ManifestError::SelfRevoked,
        ),
        (
            "duplicate revoked",
            Box::new(|v| v["revoked_versions"] = json!(["0.5.0", "0.5.0"])),
            ManifestError::InvalidField("revoked_versions"),
        ),
    ];
    for (label, edit, expected) in cases {
        let mut value = manifest_value();
        edit(&mut value);
        assert_eq!(
            check(bytes(&value)),
            Err(TrustError::Manifest(expected)),
            "{label}"
        );
    }
}

fn artifacts_result(artifacts: Value) -> Result<VerifiedManifest, TrustError> {
    let mut value = manifest_value();
    value["artifacts"] = artifacts;
    let (doc, sig) = signed_manifest(&value);
    verify_manifest(&doc, &sig, &verified_status(), &anchors(), NOW)
}

#[test]
fn artifact_entries_are_validated_and_never_duplicated() {
    let win = |name: &str| artifact("windows", "x86_64", "installer", name, "0.5.1");
    let cases: Vec<(&str, Value, ManifestError)> = vec![
        (
            "duplicate platform/arch/distribution",
            json!([win("AUM-Setup-0.5.1.exe"), win("Other-Setup-0.5.1.exe")]),
            ManifestError::DuplicateArtifact,
        ),
        (
            "windows arm64 does not exist",
            json!([artifact("windows", "arm64", "installer", "A.exe", "0.5.1")]),
            ManifestError::UnsupportedCombination,
        ),
        (
            "windows dmg",
            json!([artifact("windows", "x86_64", "dmg", "A.dmg", "0.5.1")]),
            ManifestError::UnsupportedCombination,
        ),
        (
            "wrong extension",
            json!([artifact("windows", "x86_64", "installer", "A.zip", "0.5.1")]),
            ManifestError::InvalidField("name"),
        ),
        (
            "path in the name",
            json!([artifact(
                "windows",
                "x86_64",
                "installer",
                "../A.exe",
                "0.5.1"
            )]),
            ManifestError::InvalidField("name"),
        ),
        (
            "url for another version",
            json!([artifact("windows", "x86_64", "installer", "A.exe", "0.5.2")]),
            ManifestError::UrlNotAllowed,
        ),
    ];
    for (label, artifacts, expected) in cases {
        assert_eq!(
            artifacts_result(artifacts),
            Err(TrustError::Manifest(expected)),
            "{label}"
        );
    }
    // Two artifacts that share a file name.
    let mut shared = artifact("windows", "x86_64", "portable", "X.zip", "0.5.1");
    shared["name"] = json!("AUM-Setup-0.5.1.exe");
    let result = artifacts_result(json!([win("AUM-Setup-0.5.1.exe"), shared]));
    assert!(result.is_err());
    // Same name across installer and (hypothetical) other kind is rejected too.
    let result = artifacts_result(json!([
        artifact("windows", "x86_64", "installer", "same-0.5.1.exe", "0.5.1"),
        artifact("macos", "x86_64", "dmg", "same-0.5.1.exe", "0.5.1"),
    ]));
    assert!(result.is_err());
}

#[test]
fn only_the_exact_release_url_is_accepted() {
    for url in [
        "http://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.1/AUM-Setup-0.5.1.exe",
        "https://evil.example/valenticus/agent-usage-monitor/releases/download/v0.5.1/AUM-Setup-0.5.1.exe",
        "https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.1/AUM-Setup-0.5.1.exe?x=1",
        "https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.1/AUM-Setup-0.5.1.exe#f",
        "https://github.com/other/agent-usage-monitor/releases/download/v0.5.1/AUM-Setup-0.5.1.exe",
        "https://github.com@evil.example/valenticus/agent-usage-monitor/releases/download/v0.5.1/AUM-Setup-0.5.1.exe",
        "https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.1/other.exe",
    ] {
        assert_eq!(
            manifest_result(|v| v["artifacts"][0]["url"] = json!(url)).err(),
            Some(TrustError::Manifest(ManifestError::UrlNotAllowed)),
            "{url}"
        );
    }
}

#[test]
fn size_hash_and_count_limits_are_enforced() {
    for (field, bad) in [
        ("size", json!(0)),
        ("size", json!(super::manifest::MAX_ARTIFACT_BYTES + 1)),
        ("sha256", json!("AB".repeat(32))),
        ("sha256", json!("ab".repeat(31))),
        ("sha256", json!("zz".repeat(32))),
    ] {
        assert!(
            manifest_result(|v| v["artifacts"][0][field] = bad).is_err(),
            "{field}"
        );
    }
    let too_many = manifest_result(|v| {
        let first = v["artifacts"][0].clone();
        v["artifacts"] = json!(vec![first; 9]);
    });
    assert_eq!(
        too_many.err(),
        Some(TrustError::Manifest(ManifestError::TooMany("artifacts")))
    );
}

// ------------------------------------------------------ artifact selection

#[test]
fn each_confirmed_channel_gets_exactly_its_artifact() {
    let (_, manifest) = verified_manifest();
    let name = |channel| {
        select_in(&manifest.manifest().artifacts, channel).map(|a| a.name.as_str().to_string())
    };
    assert_eq!(
        name(Channel::WindowsInstaller).unwrap(),
        "AUM-Setup-0.5.1.exe"
    );
    assert_eq!(
        name(Channel::WindowsPortable).unwrap(),
        "AUM-Portable-0.5.1.zip"
    );
    for channel in [
        Channel::Msix,
        Channel::Homebrew,
        Channel::Unmanaged,
        Channel::Unknown,
    ] {
        assert_eq!(
            name(channel),
            Err(SelectError::NotSelfUpdating),
            "{channel:?}"
        );
        assert!(!channel.may_replace_files());
    }
}

#[test]
fn macos_artifacts_are_selectable_in_production_per_architecture() {
    let (_, manifest) = verified_manifest();
    for channel in [Channel::MacDmgIntel, Channel::MacDmgArm64] {
        let selected = select_in(&manifest.manifest().artifacts, channel).unwrap();
        assert!(selected.name.as_str().ends_with(".dmg"), "{channel:?}");
    }
}

#[test]
fn a_manifest_without_the_channels_artifact_selects_nothing() {
    let manifest = artifacts_result(json!([artifact(
        "windows",
        "x86_64",
        "portable",
        "AUM-Portable-0.5.1.zip",
        "0.5.1"
    )]))
    .unwrap();
    assert_eq!(
        select_in(&manifest.manifest().artifacts, Channel::WindowsInstaller).err(),
        Some(SelectError::NoArtifact)
    );
    assert!(select_in(&manifest.manifest().artifacts, Channel::WindowsPortable).is_ok());
}

// --------------------------------------------------- package verification

fn manifest_for_package(edit: impl FnOnce(&mut Value)) -> VerifiedManifest {
    manifest_result(edit).unwrap()
}

#[test]
fn a_matching_package_verifies_in_chunks_and_from_a_reader() {
    let manifest = manifest_for_package(|_| {});
    let (selected, state) = authorized(&manifest);
    let cur = current(&state);
    verify_reader(&selected, &cur, PACKAGE).unwrap();
    let mut verifier = PackageVerifier::new(&selected, &cur).unwrap();
    for chunk in PACKAGE.chunks(3) {
        verifier.update(chunk).unwrap();
    }
    assert!(!verifier.is_failed());
    verifier.finish(&cur).unwrap();
}

#[test]
fn a_corrupt_short_long_or_wrongly_hashed_package_is_rejected() {
    let manifest = manifest_for_package(|_| {});
    let (selected, state) = authorized(&manifest);
    let cur = current(&state);
    let mut corrupt = PACKAGE.to_vec();
    corrupt[0] ^= 1;
    assert_eq!(
        verify_reader(&selected, &cur, &corrupt[..]),
        Err(PackageError::HashMismatch)
    );
    assert_eq!(
        verify_reader(&selected, &cur, &PACKAGE[..PACKAGE.len() - 1]),
        Err(PackageError::TooShort)
    );
    assert_eq!(
        verify_reader(&selected, &cur, &b""[..]),
        Err(PackageError::TooShort)
    );
    let mut long = PACKAGE.to_vec();
    long.push(0);
    assert_eq!(
        verify_reader(&selected, &cur, &long[..]),
        Err(PackageError::TooLong)
    );

    let manifest = manifest_for_package(|v| {
        v["artifacts"][0]["sha256"] = json!(sha_hex(b"something else"));
    });
    let (selected, state) = authorized(&manifest);
    let cur = current(&state);
    assert_eq!(
        verify_reader(&selected, &cur, PACKAGE),
        Err(PackageError::HashMismatch)
    );
    let manifest = manifest_for_package(|v| v["artifacts"][0]["size"] = json!(5));
    let (selected, state) = authorized(&manifest);
    let cur = current(&state);
    assert_eq!(
        verify_reader(&selected, &cur, PACKAGE),
        Err(PackageError::TooLong)
    );
    let manifest = manifest_for_package(|v| v["artifacts"][0]["size"] = json!(500));
    let (selected, state) = authorized(&manifest);
    let cur = current(&state);
    assert_eq!(
        verify_reader(&selected, &cur, PACKAGE),
        Err(PackageError::TooShort)
    );
}

#[test]
fn an_endless_stream_is_stopped_at_the_declared_size() {
    struct Endless(u64);
    impl std::io::Read for Endless {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.0 += buf.len() as u64;
            buf.fill(7);
            Ok(buf.len())
        }
    }
    let manifest = manifest_for_package(|_| {});
    let (selected, state) = authorized(&manifest);
    let cur = current(&state);
    let mut reader = Endless(0);
    assert_eq!(
        verify_reader(&selected, &cur, &mut reader),
        Err(PackageError::TooLong)
    );
    assert!(reader.0 <= 64 * 1024, "stopped within the first chunk");
}

#[test]
fn a_read_error_is_reported_not_swallowed() {
    struct Broken;
    impl std::io::Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset))
        }
    }
    let manifest = manifest_for_package(|_| {});
    let (selected, state) = authorized(&manifest);
    let cur = current(&state);
    assert_eq!(
        verify_reader(&selected, &cur, Broken),
        Err(PackageError::Io(std::io::ErrorKind::ConnectionReset))
    );
}

// ------------------------------------------------------------ anti-downgrade

fn offer_with(
    current: &str,
    state: &TrustState,
    manifest_edit: impl FnOnce(&mut Value),
    status_edit: impl FnOnce(&mut Value),
) -> Result<AuthorizedOffer, OfferRejected> {
    let (sdoc, ssig) = status_with(status_edit);
    let status = verify_key_status(&sdoc, &ssig, &anchors(), NOW, &TrustState::default()).unwrap();
    let (mdoc, msig) = manifest_with(manifest_edit);
    let manifest = verify_manifest(&mdoc, &msig, &status, &anchors(), NOW).unwrap();
    offer(current, &status, &manifest, state)
}

fn retarget(v: &mut Value, version: &str) {
    v["version"] = json!(version);
    for a in v["artifacts"].as_array_mut().unwrap() {
        let name = a["name"].as_str().unwrap().replace("0.5.1", version);
        a["url"] = json!(format!(
            "https://github.com/valenticus/agent-usage-monitor/releases/download/v{version}/{name}"
        ));
        a["name"] = json!(name);
    }
}

#[test]
fn downgrade_and_equal_versions_are_rejected() {
    let none = TrustState::default();
    assert_eq!(
        offer_with("0.5.1", &none, |_| {}, |_| {}).err(),
        Some(OfferRejected::AlreadyCurrent)
    );
    assert_eq!(
        offer_with("0.6.0", &none, |_| {}, |_| {}).err(),
        Some(OfferRejected::Downgrade)
    );
    // SemVer precedence, not string order: 0.10.0 > 0.9.0.
    assert!(offer_with("0.9.0", &none, |v| retarget(v, "0.10.0"), |_| {}).is_ok());
    assert_eq!(
        offer_with("0.5.0", &none, |v| retarget(v, "0.6.0-rc.1"), |_| {}).err(),
        Some(OfferRejected::PrereleaseNotOffered)
    );
    // A prerelease installation may move to the release.
    assert!(offer_with("0.5.1-beta.1", &none, |_| {}, |_| {}).is_ok());
}

#[test]
fn sequence_rollback_replay_floor_and_ceiling_are_enforced() {
    let (status, manifest) = verified_manifest();
    let first = offer("0.5.0", &status, &manifest, &TrustState::default()).unwrap();
    let state = first.next_state().clone();
    assert!(offer("0.5.0", &status, &manifest, &state).is_ok());
    assert_eq!(
        offer_with(
            "0.5.0",
            &state,
            |v| v["published_at"] = json!(NOW - 100),
            |_| {}
        )
        .err(),
        Some(OfferRejected::SequenceReplayConflict)
    );
    assert_eq!(
        offer_with("0.5.0", &state, |v| v["sequence"] = json!(9), |_| {}).err(),
        Some(OfferRejected::SequenceRollback)
    );
    let next = offer_with("0.5.0", &state, |v| v["sequence"] = json!(11), |_| {}).unwrap();
    assert_eq!(next.next_state().sequence_high, 11);
    assert_eq!(
        offer_with(
            "0.5.0",
            &TrustState::default(),
            |v| v["sequence"] = json!(1001),
            |_| {}
        )
        .err(),
        Some(OfferRejected::AboveSequenceCeiling)
    );
    assert_eq!(
        offer_with(
            "0.5.0",
            &TrustState::default(),
            |_| {},
            |v| v["sequence_floor"] = json!(11)
        )
        .err(),
        Some(OfferRejected::SequenceBelowFloor)
    );
    // A poisoned persisted sequence is recovered only by a strictly newer
    // statement (id 5 here, over a state that last saw id 4).
    let poisoned = TrustState {
        statement_id: 4,
        sequence_high: 9_000_000,
        manifest_digest: Some(sha_hex(b"x")),
        ..state.clone()
    };
    let recovered = offer_with("0.5.0", &poisoned, |_| {}, |_| {}).unwrap();
    assert_eq!(recovered.next_state().sequence_high, 10);
}

#[test]
fn version_ceiling_version_rollback_and_revocations_are_enforced() {
    let none = TrustState::default();
    assert_eq!(
        offer_with(
            "0.5.0",
            &none,
            |_| {},
            |v| v["version_ceiling"] = json!("0.5.0")
        )
        .err(),
        Some(OfferRejected::AboveVersionCeiling)
    );
    let seen = TrustState {
        version_high: Some("0.7.0".into()),
        ..none.clone()
    };
    assert_eq!(
        offer_with("0.5.0", &seen, |_| {}, |_| {}).err(),
        Some(OfferRejected::VersionRollback)
    );
    let poisoned = TrustState {
        statement_id: 4,
        statement_digest: Some(sha_hex(b"older statement")),
        version_high: Some("99.0.0".into()),
        ..none.clone()
    };
    assert!(offer_with("0.5.0", &poisoned, |_| {}, |_| {}).is_ok());
    let revoked = TrustState {
        revoked_versions: vec!["0.5.1".into()],
        ..none.clone()
    };
    assert_eq!(
        offer_with("0.5.0", &revoked, |_| {}, |_| {}).err(),
        Some(OfferRejected::Revoked)
    );
    let accepted = offer_with("0.5.0", &none, |_| {}, |_| {}).unwrap();
    assert_eq!(
        accepted.next_state().revoked_versions,
        vec!["0.5.0".to_string()]
    );
}

#[test]
fn missing_or_inconsistent_trust_metadata_fails_closed() {
    let (status, manifest) = verified_manifest();
    let state = TrustState::default();
    for (m, s) in [(None, Some(&status)), (Some(&manifest), None), (None, None)] {
        assert_eq!(
            evaluate_offer(OfferInputs {
                current: "0.5.0",
                channel: Channel::WindowsInstaller,
                manifest: m,
                status: s,
                state: &state,
                now_unix: NOW,
            })
            .err(),
            Some(OfferRejected::MissingTrustMetadata)
        );
    }
    let mut other = status_value();
    other["statement_id"] = json!(6);
    let (sdoc, ssig) = signed_status(&other);
    let other_status =
        verify_key_status(&sdoc, &ssig, &anchors(), NOW, &TrustState::default()).unwrap();
    assert_eq!(
        offer("0.5.0", &other_status, &manifest, &state).err(),
        Some(OfferRejected::StatusMismatch)
    );
    let damaged = TrustState {
        version_high: Some("garbage".into()),
        ..TrustState::default()
    };
    assert_eq!(
        offer("0.5.0", &status, &manifest, &damaged).err(),
        Some(OfferRejected::InvalidState)
    );
    assert_eq!(
        offer("not-a-version", &status, &manifest, &state).err(),
        Some(OfferRejected::InvalidVersion)
    );
}

#[test]
fn the_persisted_state_round_trips_and_rejects_unknown_fields() {
    let (status, manifest) = verified_manifest();
    let next = offer("0.5.0", &status, &manifest, &TrustState::default())
        .unwrap()
        .next_state()
        .clone();
    next.validate().unwrap();
    let text = serde_json::to_string(&next).unwrap();
    let back: TrustState = serde_json::from_str(&text).unwrap();
    assert_eq!(back, next);
    let with_extra = text.replacen('{', "{\"extra\":1,", 1);
    assert!(serde_json::from_str::<TrustState>(&with_extra).is_err());
}

// ------------------------------------------------- published v0.5.0 documents

/// The four signed documents of the published v0.5.0 release, byte for byte.
const V0_5_0_STATUS: &[u8] = include_bytes!("../../tests/fixtures/v0.5.0/key-status.json");
const V0_5_0_STATUS_SIG: &[u8] = include_bytes!("../../tests/fixtures/v0.5.0/key-status.json.sig");
const V0_5_0_MANIFEST: &[u8] = include_bytes!("../../tests/fixtures/v0.5.0/release-manifest.json");
const V0_5_0_MANIFEST_SIG: &[u8] =
    include_bytes!("../../tests/fixtures/v0.5.0/release-manifest.json.sig");

#[test]
fn the_published_v0_5_0_documents_verify_under_the_production_anchors() {
    use super::manifest::{Arch, Distribution, Platform};

    let anchors = TrustAnchors::production();
    let now = 1_797_553_305 + 86_400;
    let status = verify_key_status(
        V0_5_0_STATUS,
        V0_5_0_STATUS_SIG,
        &anchors,
        now,
        &TrustState::default(),
    )
    .unwrap();
    assert_eq!(status.status().statement_id, 1);
    assert_eq!(
        status.digest(),
        "d5a3f075cc0aaa6700f54ba9505a05f14eaa557da984f3537eb7d361f9696f37"
    );

    let manifest =
        verify_manifest(V0_5_0_MANIFEST, V0_5_0_MANIFEST_SIG, &status, &anchors, now).unwrap();
    assert_eq!(
        manifest.digest(),
        "8fcc6c9b2d2d708658ff462e84574fa5b63b17bb5fae725edcfee5f10a9f5649"
    );
    let manifest = manifest.manifest();
    assert_eq!(manifest.version.to_string(), "0.5.0");
    assert_eq!((manifest.sequence, manifest.key_status_id), (1, 1));
    let keys: Vec<_> = manifest
        .artifacts
        .iter()
        .map(|a| (a.key.platform, a.key.arch, a.key.distribution))
        .collect();
    assert_eq!(
        keys,
        [
            (Platform::Macos, Arch::X86_64, Distribution::Dmg),
            (Platform::Macos, Arch::Arm64, Distribution::Dmg),
            (Platform::Windows, Arch::X86_64, Distribution::Installer),
            (Platform::Windows, Arch::X86_64, Distribution::Portable),
        ]
    );
    for (channel, name) in [
        (
            Channel::MacDmgIntel,
            "Agent-Usage-Monitor-0.5.0-macOS-Intel.dmg",
        ),
        (
            Channel::MacDmgArm64,
            "Agent-Usage-Monitor-0.5.0-macOS-Apple-Silicon.dmg",
        ),
    ] {
        assert_eq!(
            select_in(&manifest.artifacts, channel)
                .unwrap()
                .name
                .as_str(),
            name
        );
    }
}
