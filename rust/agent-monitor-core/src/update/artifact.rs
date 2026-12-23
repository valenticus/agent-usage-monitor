//! Unambiguous artifact selection for a confirmed distribution channel.

use super::channel::Channel;
use super::manifest::{Arch, Artifact, ArtifactKey, Distribution, Platform};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SelectError {
    /// The channel never replaces its own files.
    #[error("artifact selection failed: NotSelfUpdating")]
    NotSelfUpdating,
    /// The verified manifest has no artifact for the channel.
    #[error("artifact selection failed: NoArtifact")]
    NoArtifact,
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

/// Crate-private: the only caller is `AuthorizedOffer::authorize_artifact`.
pub(super) fn select_in(
    artifacts: &[Artifact],
    channel: Channel,
) -> Result<&Artifact, SelectError> {
    let key = artifact_key_for(channel).ok_or(SelectError::NotSelfUpdating)?;
    let mut matches = artifacts.iter().filter(|artifact| artifact.key == key);
    match (matches.next(), matches.next()) {
        (Some(artifact), None) => Ok(artifact),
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
    fn normal_artifact_selection_picks_the_macos_dmg_in_production() {
        let (sdoc, ssig) = signed_status(&status_value());
        let status =
            verify_key_status(&sdoc, &ssig, &anchors(), NOW, &TrustState::default()).unwrap();
        let (doc, sig) = signed_manifest(&manifest_value());
        let manifest = verify_manifest(&doc, &sig, &status, &anchors(), NOW).unwrap();
        assert_eq!(
            select_in(&manifest.manifest().artifacts, Channel::MacDmgIntel)
                .unwrap()
                .name
                .as_str(),
            "AUM-Intel-0.5.1.dmg"
        );
        assert_eq!(
            select_in(&manifest.manifest().artifacts, Channel::MacDmgArm64)
                .unwrap()
                .name
                .as_str(),
            "AUM-ARM64-0.5.1.dmg"
        );
        for channel in [
            Channel::Msix,
            Channel::Homebrew,
            Channel::Unmanaged,
            Channel::Unknown,
        ] {
            assert_eq!(
                select_in(&manifest.manifest().artifacts, channel),
                Err(SelectError::NotSelfUpdating)
            );
        }
        assert!(select_in(&manifest.manifest().artifacts, Channel::WindowsInstaller).is_ok());
    }
}
