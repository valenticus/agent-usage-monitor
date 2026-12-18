//! Regression tests of the typed authorization chain
//! (`evaluate_offer -> AuthorizedOffer -> AuthorizedArtifact -> PackageVerifier
//! -> VerifiedPackage`) and of the staleness checks. Test keys only.

use serde_json::{Value, json};

use super::artifact::SelectError;
use super::authorization::{AuthorizationError, AuthorizedOffer, Current};
use super::channel::Channel;
use super::package::{PackageError, PackageVerifier, verify_reader};
use super::rollback::{OfferInputs, OfferRejected, TrustState, evaluate_offer};
use super::testkit::*;
use super::trust::{VerifiedKeyStatus, VerifiedManifest, verify_key_status, verify_manifest};

fn status(id: u64, edit: impl FnOnce(&mut Value)) -> VerifiedKeyStatus {
    let mut value = status_value();
    value["statement_id"] = json!(id);
    edit(&mut value);
    let (doc, sig) = signed_status(&value);
    verify_key_status(&doc, &sig, &anchors(), NOW, &TrustState::default()).unwrap()
}

fn manifest(id: u64, under: &VerifiedKeyStatus) -> VerifiedManifest {
    let mut value = manifest_value();
    value["key_status_id"] = json!(id);
    let (doc, sig) = signed_manifest(&value);
    verify_manifest(&doc, &sig, under, &anchors(), NOW).unwrap()
}

/// Release N: its statement, offer, persisted state.
struct Release {
    status: VerifiedKeyStatus,
    manifest: VerifiedManifest,
    offer: AuthorizedOffer,
    state: TrustState,
}

fn release(id: u64) -> Release {
    let status = status(id, |_| {});
    let manifest = manifest(id, &status);
    let offer = offer_for(&status, &manifest, &TrustState::default()).unwrap();
    let state = offer.next_state().clone();
    Release {
        status,
        manifest,
        offer,
        state,
    }
}

fn ctx(state: &TrustState) -> Current {
    current(state)
}

fn at(state: &TrustState, now_unix: i64, channel: Channel) -> Current {
    Current::for_test(state, now_unix, channel)
}

/// The state after the newer statement `id` was accepted.
fn moved_on(r: &Release, id: u64) -> TrustState {
    r.state.accept_status(&status(id, |_| {}), NOW).unwrap()
}

// ------------------------------------------------------------ regular path

#[test]
fn the_regular_path_goes_through_every_typed_step() {
    let r = release(5);
    assert_eq!(r.offer.target().to_string(), "0.5.1");
    assert_eq!(r.offer.statement_id(), 5);
    assert_eq!(r.offer.channel(), Channel::WindowsInstaller);
    assert_eq!(r.offer.manifest_digest(), r.manifest.digest());
    assert_eq!(r.offer.status_digest(), r.status.digest());
    r.offer.ensure_current(&ctx(&r.state)).unwrap();
    // The offer is also current against the state from before it was persisted.
    r.offer
        .ensure_current(&ctx(&TrustState::default()
            .accept_status(&r.status, NOW)
            .unwrap()))
        .unwrap();

    let artifact = r.offer.authorize_artifact(&ctx(&r.state)).unwrap();
    assert_eq!(artifact.artifact().name.as_str(), "AUM-Setup-0.5.1.exe");
    artifact.ensure_current(&ctx(&r.state)).unwrap();

    let mut verifier = PackageVerifier::new(&artifact, &ctx(&r.state)).unwrap();
    verifier.update(PACKAGE).unwrap();
    let package = verifier.finish(&ctx(&r.state)).unwrap();
    assert_eq!(package.artifact(), artifact.artifact());
    assert_eq!(package.target().to_string(), "0.5.1");
    package.ensure_current(&ctx(&r.state)).unwrap();

    // The reader entry point is the same chain.
    assert_eq!(
        verify_reader(&artifact, &ctx(&r.state), PACKAGE).unwrap(),
        package
    );
}

// --------------------------------------------------------------- staleness

#[test]
fn an_old_manifest_is_refused_after_status_n_plus_1() {
    let r = release(5);
    let n1 = status(6, |_| {});
    let state = moved_on(&r, 6);
    let again = |s: &VerifiedKeyStatus| {
        evaluate_offer(OfferInputs {
            current: "0.5.0",
            channel: Channel::WindowsInstaller,
            manifest: Some(&r.manifest),
            status: Some(s),
            state: &state,
            now_unix: NOW,
        })
        .err()
    };
    assert_eq!(again(&r.status), Some(OfferRejected::StatusReplay));
    assert_eq!(again(&n1), Some(OfferRejected::StatusMismatch));
}

#[test]
fn an_old_offer_is_refused_after_status_n_plus_1() {
    let r = release(5);
    let state = moved_on(&r, 6);
    assert_eq!(
        r.offer.ensure_current(&ctx(&state)),
        Err(AuthorizationError::StatementSuperseded)
    );
    assert_eq!(
        r.offer.authorize_artifact(&ctx(&state)).err(),
        Some(AuthorizationError::StatementSuperseded)
    );
}

#[test]
fn an_old_artifact_is_refused_everywhere_after_status_n_plus_1() {
    let r = release(5);
    let artifact = r.offer.authorize_artifact(&ctx(&r.state)).unwrap();
    // A download that started while the artifact was current ...
    let mut verifier = PackageVerifier::new(&artifact, &ctx(&r.state)).unwrap();
    verifier.update(PACKAGE).unwrap();
    let verified = verify_reader(&artifact, &ctx(&r.state), PACKAGE).unwrap();

    let state = moved_on(&r, 6);
    let superseded = AuthorizationError::StatementSuperseded;
    assert_eq!(
        artifact.ensure_current(&ctx(&state)),
        Err(superseded.clone())
    );
    assert_eq!(
        PackageVerifier::new(&artifact, &ctx(&state)).err(),
        Some(superseded.clone())
    );
    assert_eq!(
        verify_reader(&artifact, &ctx(&state), PACKAGE).err(),
        Some(PackageError::Authorization(superseded.clone()))
    );
    // ... cannot finish after the statement was superseded, although the bytes
    // are exactly right,
    assert_eq!(
        verifier.finish(&ctx(&state)).err(),
        Some(PackageError::Authorization(superseded.clone()))
    );
    // and a package verified earlier is refused right before installation.
    assert_eq!(verified.ensure_current(&ctx(&state)), Err(superseded));
}

#[test]
fn an_expired_statement_stops_the_authorization() {
    let r = release(5);
    let artifact = r.offer.authorize_artifact(&ctx(&r.state)).unwrap();
    let valid_until = r.status.status().valid_until;
    let expired = at(&r.state, valid_until, Channel::WindowsInstaller);
    let before = at(&r.state, valid_until - 1, Channel::WindowsInstaller);
    assert!(r.offer.ensure_current(&before).is_ok());
    for result in [
        r.offer.ensure_current(&expired),
        artifact.ensure_current(&expired),
        r.offer.authorize_artifact(&expired).map(|_| ()),
        PackageVerifier::new(&artifact, &expired).map(|_| ()),
    ] {
        assert_eq!(result, Err(AuthorizationError::StatementExpired));
    }
    // Expiry during the download is caught at the end of it.
    let mut verifier = PackageVerifier::new(&artifact, &before).unwrap();
    verifier.update(PACKAGE).unwrap();
    assert_eq!(
        verifier.finish(&expired).err(),
        Some(PackageError::Authorization(
            AuthorizationError::StatementExpired
        ))
    );
}

#[test]
fn a_revoked_key_or_version_stops_the_authorization() {
    let r = release(5);
    let artifact = r.offer.authorize_artifact(&ctx(&r.state)).unwrap();

    let mut key_revoked = r.state.clone();
    key_revoked
        .revoked_key_ids
        .push(id(P1).as_str().to_string());
    assert_eq!(
        r.offer.ensure_current(&ctx(&key_revoked)),
        Err(AuthorizationError::KeyRevoked)
    );
    assert_eq!(
        artifact.ensure_current(&ctx(&key_revoked)),
        Err(AuthorizationError::KeyRevoked)
    );

    let mut version_revoked = r.state.clone();
    version_revoked.revoked_versions.push("0.5.1".into());
    assert_eq!(
        r.offer.ensure_current(&ctx(&version_revoked)),
        Err(AuthorizationError::VersionRevoked)
    );
    assert_eq!(
        PackageVerifier::new(&artifact, &ctx(&version_revoked)).err(),
        Some(AuthorizationError::VersionRevoked)
    );

    // Through the real route: a newer statement that revokes the key.
    let revoking = status(6, |v| {
        v["release_keys"] = json!([
            { "key_id": id(P2).as_str(), "public_key": hex(&public(P2)), "not_before": 0 }
        ]);
        v["revoked_key_ids"] = json!([id(P1).as_str()]);
    });
    let state = r.state.accept_status(&revoking, NOW).unwrap();
    assert!(artifact.ensure_current(&ctx(&state)).is_err());
}

#[test]
fn a_replaced_digest_or_a_newer_offer_stops_the_authorization() {
    let r = release(5);
    // The same statement id with another digest.
    let mut other_status = r.state.clone();
    other_status.statement_digest = Some(sha_hex(b"another statement"));
    assert_eq!(
        r.offer.ensure_current(&ctx(&other_status)),
        Err(AuthorizationError::StatementSuperseded)
    );
    // The same sequence with another manifest digest.
    let mut other_manifest = r.state.clone();
    other_manifest.manifest_digest = Some(sha_hex(b"another manifest"));
    assert_eq!(
        r.offer.ensure_current(&ctx(&other_manifest)),
        Err(AuthorizationError::OfferSuperseded)
    );
    // A later sequence or a higher version was accepted.
    let mut later = r.state.clone();
    later.sequence_high = 11;
    later.manifest_digest = Some(sha_hex(b"later"));
    assert_eq!(
        r.offer.ensure_current(&ctx(&later)),
        Err(AuthorizationError::OfferSuperseded)
    );
    let mut higher = r.state.clone();
    higher.version_high = Some("0.6.0".into());
    assert_eq!(
        r.offer.ensure_current(&ctx(&higher)),
        Err(AuthorizationError::OfferSuperseded)
    );
}

#[test]
fn a_rolled_back_clock_or_a_malformed_state_stops_the_authorization() {
    let r = release(5);
    let mut later_clock = r.state.clone();
    later_clock.last_seen_unix = NOW + 10 * 86_400;
    assert_eq!(
        r.offer.ensure_current(&ctx(&later_clock)),
        Err(AuthorizationError::ClockRolledBack)
    );
    let mut malformed = r.state.clone();
    malformed.statement_digest = None;
    assert_eq!(
        r.offer.ensure_current(&ctx(&malformed)),
        Err(AuthorizationError::InvalidState)
    );
}

// ----------------------------------------------------------------- channel

#[test]
fn the_authorization_is_bound_to_the_distribution_channel() {
    let r = release(5);
    let artifact = r.offer.authorize_artifact(&ctx(&r.state)).unwrap();
    let portable = at(&r.state, NOW, Channel::WindowsPortable);
    assert_eq!(
        r.offer.ensure_current(&portable),
        Err(AuthorizationError::ChannelChanged)
    );
    assert_eq!(
        artifact.ensure_current(&portable),
        Err(AuthorizationError::ChannelChanged)
    );
    assert_eq!(
        verify_reader(&artifact, &portable, PACKAGE).err(),
        Some(PackageError::Authorization(
            AuthorizationError::ChannelChanged
        ))
    );
    // An offer made for a channel that never replaces files is only a notice.
    let offer_for_channel = |channel| {
        evaluate_offer(OfferInputs {
            current: "0.5.0",
            channel,
            manifest: Some(&r.manifest),
            status: Some(&r.status),
            state: &TrustState::default(),
            now_unix: NOW,
        })
        .unwrap()
    };
    for channel in [
        Channel::Msix,
        Channel::Homebrew,
        Channel::Unmanaged,
        Channel::Unknown,
    ] {
        let offer = offer_for_channel(channel);
        assert_eq!(
            offer
                .authorize_artifact(&at(offer.next_state(), NOW, channel))
                .err(),
            Some(AuthorizationError::Select(SelectError::NotSelfUpdating))
        );
    }
    // macOS DMG channels authorize their own per-architecture artifact.
    for (channel, name) in [
        (Channel::MacDmgIntel, "AUM-Intel-0.5.1.dmg"),
        (Channel::MacDmgArm64, "AUM-ARM64-0.5.1.dmg"),
    ] {
        let offer = offer_for_channel(channel);
        let artifact = offer
            .authorize_artifact(&at(offer.next_state(), NOW, channel))
            .unwrap();
        assert_eq!(artifact.artifact().name.as_str(), name);
    }
    // The portable offer yields the portable artifact, never the installer.
    let offer = offer_for_channel(Channel::WindowsPortable);
    let artifact = offer
        .authorize_artifact(&at(offer.next_state(), NOW, Channel::WindowsPortable))
        .unwrap();
    assert_eq!(artifact.artifact().name.as_str(), "AUM-Portable-0.5.1.zip");
}

#[test]
fn transition_to_homebrew_invalidates_an_existing_offer_and_package_capability() {
    let r = release(5);
    let artifact = r.offer.authorize_artifact(&ctx(&r.state)).unwrap();
    let now_homebrew = at(&r.state, NOW, Channel::Homebrew);

    assert_eq!(
        r.offer.ensure_current(&now_homebrew),
        Err(AuthorizationError::ChannelChanged)
    );
    assert_eq!(
        artifact.ensure_current(&now_homebrew),
        Err(AuthorizationError::ChannelChanged)
    );
    assert_eq!(super::artifact::artifact_key_for(Channel::Homebrew), None);
    assert!(!Channel::Homebrew.may_replace_files());
}

// ----------------------------------------------------- no way around the chain

#[test]
fn the_package_checks_still_apply_to_an_authorized_artifact() {
    let r = release(5);
    let artifact = r.offer.authorize_artifact(&ctx(&r.state)).unwrap();
    let mut corrupt = PACKAGE.to_vec();
    corrupt[0] ^= 1;
    assert_eq!(
        verify_reader(&artifact, &ctx(&r.state), &corrupt[..]).err(),
        Some(PackageError::HashMismatch)
    );
    assert_eq!(
        verify_reader(&artifact, &ctx(&r.state), &PACKAGE[..PACKAGE.len() - 1]).err(),
        Some(PackageError::TooShort)
    );
}

#[test]
fn a_failed_offer_issues_nothing() {
    // No statement, a replayed statement and a downgrade each yield an error,
    // so there is no value to continue the chain with.
    let r = release(5);
    let none = evaluate_offer(OfferInputs {
        current: "0.5.0",
        channel: Channel::WindowsInstaller,
        manifest: Some(&r.manifest),
        status: None,
        state: &TrustState::default(),
        now_unix: NOW,
    });
    assert_eq!(none.err(), Some(OfferRejected::MissingTrustMetadata));
    let newer = evaluate_offer(OfferInputs {
        current: "0.5.1",
        channel: Channel::WindowsInstaller,
        manifest: Some(&r.manifest),
        status: Some(&r.status),
        state: &TrustState::default(),
        now_unix: NOW,
    });
    assert_eq!(newer.err(), Some(OfferRejected::AlreadyCurrent));
}
