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
