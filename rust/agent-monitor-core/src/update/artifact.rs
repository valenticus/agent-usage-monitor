//! Unambiguous artifact selection for a confirmed distribution channel.
//!
//! * Windows Installer → the x86_64 Inno Setup `.exe`
//! * Windows Portable → the x86_64 `.zip`
//! * macOS Intel → the x86_64 `.dmg`; macOS Apple Silicon → the arm64 `.dmg`
//! * MSIX, Homebrew, Unmanaged, Unknown → **nothing**: they never replace files.
//!
//! The production classifier never yields a macOS DMG channel before F9.6, and
//! this module repeats the rule (`NATIVE_MACOS_SELF_UPDATE`) so a hand-built
//! `Channel` value cannot be used to bypass it.

use super::channel::{Channel, NATIVE_MACOS_SELF_UPDATE};
use super::manifest::{Arch, Artifact, ArtifactKey, Distribution, Platform};
use super::trust::VerifiedManifest;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectError {
    /// The channel never replaces its own files.
    NotSelfUpdating,
    /// Native macOS self-update is forbidden until F9.6.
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

/// An artifact chosen from a **verified** manifest. Only this type can start a
/// package verification, so unverified metadata can never drive one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectedArtifact<'a> {
    artifact: &'a Artifact,
}

impl<'a> SelectedArtifact<'a> {
    pub fn artifact(&self) -> &'a Artifact {
        self.artifact
    }
}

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

pub fn select_artifact(
    manifest: &VerifiedManifest,
    channel: Channel,
) -> Result<SelectedArtifact<'_>, SelectError> {
    select_with_policy(manifest, channel, NATIVE_MACOS_SELF_UPDATE)
}

/// Private on purpose (see `channel::classify_with`): the macOS mapping is
/// testable here without a public bypass.
fn select_with_policy(
    manifest: &VerifiedManifest,
    channel: Channel,
    native_macos_self_update: bool,
) -> Result<SelectedArtifact<'_>, SelectError> {
    let key = artifact_key_for(channel).ok_or(SelectError::NotSelfUpdating)?;
    if key.platform == Platform::Macos && !native_macos_self_update {
        return Err(SelectError::NativeMacosDisabled);
    }
    let mut matches = manifest
        .manifest()
        .artifacts
        .iter()
        .filter(|artifact| artifact.key == key);
    match (matches.next(), matches.next()) {
        (Some(artifact), None) => Ok(SelectedArtifact { artifact }),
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
            select_with_policy(&manifest, channel, allow)
                .map(|s| s.artifact().name.as_str().to_string())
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
}
