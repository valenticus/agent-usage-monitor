//! Per-install update-management consent identity for macOS.
//!
//! This record is separate from the general update-check preference. A caller
//! must obtain `current` from fresh native bundle and code-signature checks;
//! persisted values alone never prove the running installation's identity.

use serde::{Deserialize, Serialize};
use std::io::{self, Read};

pub const AUM_MACOS_BUNDLE_ID: &str = "com.valenticus.agent-usage-monitor";
const CONSENT_SCHEMA: u8 = 1;

/// Generate a per-install UUID v4 from an injected cryptographic random source.
/// The macOS adapter supplies the OS random device; tests use fixed bytes.
pub fn generate_install_id(mut random: impl Read) -> io::Result<String> {
    let mut bytes = [0u8; 16];
    random.read_exact(&mut bytes)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    ))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacInstallIdentity {
    install_id: String,
    bundle_id: String,
    canonical_bundle_path: String,
    designated_requirement: String,
    team_id: String,
}

impl MacInstallIdentity {
    pub fn new(
        install_id: String,
        bundle_id: String,
        canonical_bundle_path: String,
        designated_requirement: String,
        team_id: String,
    ) -> Result<Self, MacIdentityError> {
        let identity = Self {
            install_id,
            bundle_id,
            canonical_bundle_path,
            designated_requirement,
            team_id,
        };
        identity.validate()?;
        Ok(identity)
    }

    fn validate(&self) -> Result<(), MacIdentityError> {
        if !is_uuid_v4(&self.install_id) {
            return Err(MacIdentityError::InvalidInstallId);
        }
        if self.bundle_id != AUM_MACOS_BUNDLE_ID {
            return Err(MacIdentityError::WrongBundleId);
        }
        if !is_canonical_absolute_path(&self.canonical_bundle_path) {
            return Err(MacIdentityError::InvalidBundlePath);
        }
        let valid_requirement = if !self.team_id.is_empty() {
            let team_id = &self.team_id;
            is_team_id(team_id)
                && self.designated_requirement.contains("anchor apple generic")
                && self
                    .designated_requirement
                    .contains(&format!("identifier \"{}\"", self.bundle_id))
                && self
                    .designated_requirement
                    .contains(&format!("certificate leaf[subject.OU] = \"{}\"", team_id))
        } else {
            self.designated_requirement == format!("identifier \"{}\"", self.bundle_id)
        };
        if !valid_requirement {
            return Err(MacIdentityError::InvalidSigningIdentity);
        }
        Ok(())
    }

    pub fn install_id(&self) -> &str {
        &self.install_id
    }

    pub fn bundle_id(&self) -> &str {
        &self.bundle_id
    }

    pub fn canonical_bundle_path(&self) -> &str {
        &self.canonical_bundle_path
    }

    pub fn designated_requirement(&self) -> &str {
        &self.designated_requirement
    }

    pub fn team_id(&self) -> &str {
        &self.team_id
    }
}

/// Explicit update-management choice, bound to one validated AUM installation.
/// `granted = false` records revocation; missing, malformed, or mismatched
/// records also deny management.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MacUpdateManagementConsent {
    schema: u8,
    granted: bool,
    identity: MacInstallIdentity,
}

impl MacUpdateManagementConsent {
    pub fn record(identity: MacInstallIdentity, granted: bool) -> Self {
        Self {
            schema: CONSENT_SCHEMA,
            granted,
            identity,
        }
    }

    /// Whether a persisted consent record has a supported schema and a valid
    /// installation identity. Invalid records must be treated as no consent.
    pub fn is_valid(&self) -> bool {
        self.schema == CONSENT_SCHEMA && self.identity.validate().is_ok()
    }

    pub fn identity(&self) -> &MacInstallIdentity {
        &self.identity
    }

    /// Consent applies only to an exact fresh identity snapshot. A copied or
    /// moved bundle, new install UUID, different bundle ID, or different
    /// validated signing identity invalidates it.
    pub fn grants_for(&self, current: &MacInstallIdentity) -> bool {
        self.is_valid() && current.validate().is_ok() && self.granted && self.identity == *current
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacIdentityError {
    InvalidInstallId,
    WrongBundleId,
    InvalidBundlePath,
    InvalidSigningIdentity,
}

fn is_uuid_v4(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && [8, 13, 18, 23]
            .into_iter()
            .all(|index| bytes[index] == b'-')
        && bytes.iter().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                true
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(byte)
            }
        })
        && bytes[14] == b'4'
        && matches!(bytes[19], b'8'..=b'b')
}

fn is_team_id(value: &str) -> bool {
    value.len() == 10
        && value
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

fn is_canonical_absolute_path(value: &str) -> bool {
    value.starts_with('/')
        && value.len() > 1
        && !value.ends_with('/')
        && !value.contains('\\')
        && !value.bytes().any(|byte| byte.is_ascii_control())
        && value
            .split('/')
            .skip(1)
            .all(|component| !component.is_empty() && component != "." && component != "..")
}

/// The requirement stored in the consent and in health evidence. Without a Team ID
/// the system requirement is pinned to one build's CDHash and would change on every
/// release, so the exact bundle identifier is used; the signed manifest and package
/// digest authorize the release contents.
pub fn management_requirement(bundle_id: &str, team_id: Option<&str>, system: String) -> String {
    match team_id {
        Some(team) if !team.is_empty() => system,
        _ => format!("identifier \"{bundle_id}\""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSTALL_ID: &str = "8de2a9b4-2118-4c25-9a63-123456789abc";
    const TEST_TEAM: &str = "TESTTEAM42";
    const REQUIREMENT: &str = "identifier \"com.valenticus.agent-usage-monitor\" and anchor apple generic and certificate leaf[subject.OU] = \"TESTTEAM42\"";

    fn identity() -> MacInstallIdentity {
        MacInstallIdentity::new(
            INSTALL_ID.into(),
            AUM_MACOS_BUNDLE_ID.into(),
            "/Applications/Agent Usage Monitor.app".into(),
            REQUIREMENT.into(),
            TEST_TEAM.into(),
        )
        .unwrap()
    }

    #[test]
    fn consent_round_trips_and_is_bound_to_the_exact_install_identity() {
        let consent = MacUpdateManagementConsent::record(identity(), true);
        let bytes = serde_json::to_vec(&consent).unwrap();
        let saved: MacUpdateManagementConsent = serde_json::from_slice(&bytes).unwrap();
        assert!(saved.grants_for(&identity()));

        let moved = MacInstallIdentity::new(
            INSTALL_ID.into(),
            AUM_MACOS_BUNDLE_ID.into(),
            "/Users/alice/Applications/Agent Usage Monitor.app".into(),
            REQUIREMENT.into(),
            TEST_TEAM.into(),
        )
        .unwrap();
        assert!(!saved.grants_for(&moved));
    }

    #[test]
    fn proof_teamless_cdhash_requirement_is_replaced_by_the_stable_identifier() {
        let system = "cdhash H\"0123456789abcdef0123456789abcdef01234567\"".to_string();
        let identity = |dr: String, team: &str| {
            MacInstallIdentity::new(
                "01234567-89ab-4cde-8f01-23456789abcd".into(),
                AUM_MACOS_BUNDLE_ID.into(),
                "/Applications/Agent Usage Monitor.app".into(),
                dr,
                team.into(),
            )
        };
        let adhoc = management_requirement(AUM_MACOS_BUNDLE_ID, None, system.clone());
        assert!(identity(adhoc, "").is_ok());
        assert!(identity(system.clone(), "").is_err());
        let signed = management_requirement(AUM_MACOS_BUNDLE_ID, Some("TEAM"), system.clone());
        assert_eq!(signed, system);
    }

    #[test]
    fn ad_hoc_identity_requires_the_exact_bundle_identifier_requirement() {
        let identity = MacInstallIdentity::new(
            INSTALL_ID.into(),
            AUM_MACOS_BUNDLE_ID.into(),
            "/Users/alice/Applications/Agent Usage Monitor.app".into(),
            format!("identifier \"{AUM_MACOS_BUNDLE_ID}\""),
            String::new(),
        )
        .unwrap();
        assert!(MacUpdateManagementConsent::record(identity.clone(), true).grants_for(&identity));
        assert!(
            MacInstallIdentity::new(
                INSTALL_ID.into(),
                AUM_MACOS_BUNDLE_ID.into(),
                "/Users/alice/Applications/Agent Usage Monitor.app".into(),
                format!("identifier \"{AUM_MACOS_BUNDLE_ID}\" or anchor apple generic"),
                String::new(),
            )
            .is_err()
        );
    }

    #[test]
    fn install_id_uses_uuid_v4_and_rfc4122_variant_bits() {
        let id = generate_install_id(&[0u8; 16][..]).unwrap();
        assert_eq!(id, "00000000-0000-4000-8000-000000000000");
        assert!(is_uuid_v4(&id));
        assert!(generate_install_id(&[0u8; 15][..]).is_err());
    }

    #[test]
    fn revocation_and_changed_install_or_signing_identity_deny_management() {
        let revoked = MacUpdateManagementConsent::record(identity(), false);
        assert!(!revoked.grants_for(&identity()));

        for changed in [
            MacInstallIdentity::new(
                "8de2a9b4-2118-4c25-9a63-123456789abd".into(),
                AUM_MACOS_BUNDLE_ID.into(),
                "/Applications/Agent Usage Monitor.app".into(),
                REQUIREMENT.into(),
                TEST_TEAM.into(),
            )
            .unwrap(),
            MacInstallIdentity::new(
                INSTALL_ID.into(),
                AUM_MACOS_BUNDLE_ID.into(),
                "/Applications/Agent Usage Monitor.app".into(),
                "anchor apple generic and identifier \"com.valenticus.agent-usage-monitor\" and certificate leaf[subject.OU] = \"A1B2C3D4E5\"".into(),
                "A1B2C3D4E5".into(),
            )
            .unwrap(),
        ] {
            assert!(!MacUpdateManagementConsent::record(identity(), true).grants_for(&changed));
        }
    }

    #[test]
    fn invalid_or_noncanonical_identity_fields_fail_closed() {
        assert_eq!(
            MacInstallIdentity::new(
                "not-a-uuid".into(),
                AUM_MACOS_BUNDLE_ID.into(),
                "/Applications/Agent Usage Monitor.app".into(),
                REQUIREMENT.into(),
                TEST_TEAM.into(),
            ),
            Err(MacIdentityError::InvalidInstallId)
        );
        assert_eq!(
            MacInstallIdentity::new(
                INSTALL_ID.into(),
                "com.example.other".into(),
                "/Applications/Agent Usage Monitor.app".into(),
                REQUIREMENT.into(),
                TEST_TEAM.into(),
            ),
            Err(MacIdentityError::WrongBundleId)
        );
        for path in [
            "Applications/Agent Usage Monitor.app",
            "/Applications/../Applications/Agent Usage Monitor.app",
            "/Applications//Agent Usage Monitor.app",
            "/Applications/Agent Usage Monitor.app/",
        ] {
            assert_eq!(
                MacInstallIdentity::new(
                    INSTALL_ID.into(),
                    AUM_MACOS_BUNDLE_ID.into(),
                    path.into(),
                    REQUIREMENT.into(),
                    TEST_TEAM.into(),
                ),
                Err(MacIdentityError::InvalidBundlePath)
            );
        }
        assert_eq!(
            MacInstallIdentity::new(
                INSTALL_ID.into(),
                AUM_MACOS_BUNDLE_ID.into(),
                "/Applications/Agent Usage Monitor.app".into(),
                "identifier \"com.valenticus.agent-usage-monitor\"".into(),
                TEST_TEAM.into(),
            ),
            Err(MacIdentityError::InvalidSigningIdentity)
        );
        assert_eq!(
            MacInstallIdentity::new(
                INSTALL_ID.into(),
                AUM_MACOS_BUNDLE_ID.into(),
                "/Applications/Agent Usage Monitor.app".into(),
                REQUIREMENT.into(),
                "lowercase42".into(),
            ),
            Err(MacIdentityError::InvalidSigningIdentity)
        );
    }

    #[test]
    fn malformed_deserialized_consent_never_matches_a_valid_identity() {
        let mut value =
            serde_json::to_value(MacUpdateManagementConsent::record(identity(), true)).unwrap();
        value["identity"]["canonical_bundle_path"] =
            "/Applications/../Applications/Agent Usage Monitor.app".into();
        let corrupted: MacUpdateManagementConsent = serde_json::from_value(value).unwrap();
        assert!(!corrupted.grants_for(&identity()));
    }
}
