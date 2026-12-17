//! Unambiguous artifact selection for a confirmed distribution channel.
//!
//! * Windows Installer → the x86_64 Inno Setup `.exe`
//! * Windows Portable → the x86_64 `.zip`
//! * macOS Intel → the x86_64 `.dmg`; macOS Apple Silicon → the arm64 `.dmg`
//! * MSIX, Homebrew, Unmanaged, Unknown → **nothing**: they never replace files.
//!
//! Selection is crate-private: the public route to an artifact is
//! `AuthorizedOffer::authorize_artifact` (see `authorization.rs`).
//!
//! Production activation keeps the macOS self-update mapping disabled, and
//! this module repeats the rule (`NATIVE_MACOS_SELF_UPDATE`) so a hand-built
//! `Channel` value cannot be used to bypass it.

use super::channel::Channel;
#[cfg(not(feature = "macos-qa"))]
use super::channel::NATIVE_MACOS_SELF_UPDATE;
use super::manifest::{Arch, Artifact, ArtifactKey, Distribution, Platform};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectError {
    /// The channel never replaces its own files.
    NotSelfUpdating,
    /// Native macOS self-update remains disabled by production policy.
    NativeMacosDisabled,
    /// The verified manifest has no artifact for the channel.
    NoArtifact,
}

impl std::fmt::Display for SelectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "artifact selection failed: {self:?}")
    }
}

impl std::error::Error for SelectError {}

/// The artifact kind a channel installs, or `None` for channels that never do.
pub fn artifact_key_for(channel: Channel) -> Option<ArtifactKey> {
    let (platform, arch, distribution) = match channel {
        Channel::WindowsInstaller => (Platform::Windows, Arch::X86_64, Distribution::Installer),
        Channel::WindowsPortable => (Platform::Windows, Arch::X86_64, Distribution::Portable),
        Channel::MacDmgIntel => (Platform::Macos, Arch::X86_64, Distribution::Dmg),
        Channel::MacDmgArm64 => (Platform::Macos, Arch::Arm64, Distribution::Dmg),
        Channel::Msix | Channel::Homebrew | Channel::Unmanaged | Channel::Unknown => return None,
    };
    Some(ArtifactKey {
        platform,
        arch,
        distribution,
    })
}

/// Not public on purpose: the only caller is `AuthorizedOffer::authorize_artifact`,
/// so an artifact can be chosen only after `evaluate_offer` succeeded and the
/// authorization was re-checked. `artifacts` comes from a verified manifest.
pub(super) fn select_in(
    artifacts: &[Artifact],
    channel: Channel,
) -> Result<&Artifact, SelectError> {
    #[cfg(feature = "macos-qa")]
    let native_macos_self_update = matches!(channel, Channel::MacDmgIntel | Channel::MacDmgArm64);
    #[cfg(not(feature = "macos-qa"))]
    let native_macos_self_update = NATIVE_MACOS_SELF_UPDATE;
    select_with_policy(artifacts, channel, native_macos_self_update)
}

/// Private (see `channel::classify_with`): the macOS mapping is testable here
/// without a public bypass.
fn select_with_policy(
    artifacts: &[Artifact],
    channel: Channel,
    native_macos_self_update: bool,
) -> Result<&Artifact, SelectError> {
    let key = artifact_key_for(channel).ok_or(SelectError::NotSelfUpdating)?;
    if key.platform == Platform::Macos && !native_macos_self_update {
        return Err(SelectError::NativeMacosDisabled);
    }
    let mut matches = artifacts.iter().filter(|artifact| artifact.key == key);
    match (matches.next(), matches.next()) {
        (Some(artifact), None) => Ok(artifact),
        // Duplicates are rejected at parse time; two matches would be a bug.
        _ => Err(SelectError::NoArtifact),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::rollback::TrustState;
    use crate::update::testkit::*;
    use crate::update::trust::{verify_key_status, verify_manifest};

    #[test]
    fn macos_mapping_is_tested_in_isolation_with_the_policy_on() {
        let (sdoc, ssig) = signed_status(&status_value());
        let status =
            verify_key_status(&sdoc, &ssig, &anchors(), NOW, &TrustState::default()).unwrap();
        let (doc, sig) = signed_manifest(&manifest_value());
        let manifest = verify_manifest(&doc, &sig, &status, &anchors(), NOW).unwrap();
        let name = |channel, allow| {
            select_with_policy(&manifest.manifest().artifacts, channel, allow)
                .map(|a| a.name.as_str().to_string())
        };
        assert_eq!(
            name(Channel::MacDmgIntel, true).unwrap(),
            "AUM-Intel-0.5.1.dmg"
        );
        assert_eq!(
            name(Channel::MacDmgArm64, true).unwrap(),
            "AUM-ARM64-0.5.1.dmg"
        );
        // With the production policy neither is reachable.
        for channel in [Channel::MacDmgIntel, Channel::MacDmgArm64] {
            assert_eq!(name(channel, false), Err(SelectError::NativeMacosDisabled));
        }
        // The policy switch never opens non-self-updating channels.
        for channel in [
            Channel::Msix,
            Channel::Homebrew,
            Channel::Unmanaged,
            Channel::Unknown,
        ] {
            assert_eq!(name(channel, true), Err(SelectError::NotSelfUpdating));
        }
        // Windows channels are unaffected by the macOS policy.
        assert!(name(Channel::WindowsInstaller, false).is_ok());
    }

    #[test]
    fn normal_artifact_selection_keeps_macos_update_qa_feature_gated() {
        let (sdoc, ssig) = signed_status(&status_value());
        let status =
            verify_key_status(&sdoc, &ssig, &anchors(), NOW, &TrustState::default()).unwrap();
        let (doc, sig) = signed_manifest(&manifest_value());
        let manifest = verify_manifest(&doc, &sig, &status, &anchors(), NOW).unwrap();
        let selected = select_in(&manifest.manifest().artifacts, Channel::MacDmgIntel);
        #[cfg(feature = "macos-qa")]
        assert_eq!(selected.unwrap().name.as_str(), "AUM-Intel-0.5.1.dmg");
        #[cfg(not(feature = "macos-qa"))]
        assert_eq!(selected, Err(SelectError::NativeMacosDisabled));
    }
}
