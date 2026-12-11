//! Streaming verification of a downloaded package against the **authorized**
//! artifact: expected size and SHA-256, without holding the package in memory.
//!
//! The expectations come only from an [`AuthorizedArtifact`], which exists only
//! after `evaluate_offer` succeeded and was re-checked against the current
//! trust state; there is no constructor from a raw artifact and no other
//! production entry point ([`verify_reader`] goes through the same checks). A
//! successful run yields a [`VerifiedPackage`]. A package that is too long is
//! rejected as soon as the extra byte arrives, so a hostile server cannot make
//! the updater read or hash more than the declared size.

use std::io::Read;

use sha2::{Digest, Sha256};

use super::authorization::{
    AuthorizationError, AuthorizedArtifact, Current, PackageBinding, VerifiedPackage,
};
use super::manifest::{Arch, Artifact, ArtifactKey, Distribution, Platform};
use super::trust::VerifiedManifest;

const CHUNK: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageError {
    /// More bytes than the manifest declares.
    TooLong,
    /// Fewer bytes than the manifest declares.
    TooShort,
    HashMismatch,
    Io(std::io::ErrorKind),
    /// The authorization was no longer current when it was used.
    Authorization(AuthorizationError),
}

/// Failure while checking a packaged macOS DMG against an authenticated
/// release manifest. This validates package bytes only; it does not authorize
/// installation or bypass the normal update authorization chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DmgArtifactError {
    NoArtifactForArchitecture,
    NameMismatch,
    TooLong,
    TooShort,
    HashMismatch,
    SizeOverflow,
    Io(std::io::ErrorKind),
}

impl std::fmt::Display for DmgArtifactError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "macOS DMG verification failed: {self:?}")
    }
}

impl std::error::Error for DmgArtifactError {}

/// Verifies a DMG against an already authenticated status/manifest chain.
///
/// `VerifiedManifest` can only be constructed by the shared F9.2 verifier,
/// which binds the manifest to its exact signed key-status statement. The
/// returned artifact is a descriptor only, never an installation capability.
/// The reader is limited to the declared size plus one byte.
pub fn verify_macos_dmg_asset<'a, R: Read>(
    manifest: &'a VerifiedManifest,
    arch: Arch,
    file_name: &str,
    mut reader: R,
) -> Result<&'a Artifact, DmgArtifactError> {
    let key = ArtifactKey {
        platform: Platform::Macos,
        arch,
        distribution: Distribution::Dmg,
    };
    let artifact = manifest
        .manifest()
        .artifacts
        .iter()
        .find(|artifact| artifact.key == key)
        .ok_or(DmgArtifactError::NoArtifactForArchitecture)?;
    if artifact.name.as_str() != file_name {
        return Err(DmgArtifactError::NameMismatch);
    }
    let limit = artifact
        .size
        .checked_add(1)
        .ok_or(DmgArtifactError::SizeOverflow)?;
    let mut reader = reader.by_ref().take(limit);
    let mut digest = Sha256::new();
    let mut seen = 0u64;
    let mut buffer = [0u8; CHUNK];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(DmgArtifactError::Io(error.kind())),
        };
        seen += read as u64;
        if seen > artifact.size {
            return Err(DmgArtifactError::TooLong);
        }
        digest.update(&buffer[..read]);
    }
    if seen < artifact.size {
        return Err(DmgArtifactError::TooShort);
    }
    if digest.finalize().as_slice() != artifact.sha256 {
        return Err(DmgArtifactError::HashMismatch);
    }
    Ok(artifact)
}

impl std::fmt::Display for PackageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "package verification failed: {self:?}")
    }
}

impl std::error::Error for PackageError {}

/// Incremental verifier for transports that deliver chunks.
///
/// **Failure is terminal.** The first error (too long, a size overflow, a
/// failed finish) puts the verifier into a failed state that nothing can
/// undo: every later `update` returns that same first error without touching
/// the hash, and `finish` can never return success. A new attempt needs a new
/// verifier.
pub struct PackageVerifier {
    binding: PackageBinding,
    expected_size: u64,
    expected_sha256: [u8; 32],
    seen: u64,
    hasher: Sha256,
    failed: Option<PackageError>,
}

impl PackageVerifier {
    /// Starts a verification. The authorization is re-checked against
    /// `current` first, so a stale `AuthorizedArtifact` cannot start one.
    pub fn new(
        authorized: &AuthorizedArtifact,
        current: &Current,
    ) -> Result<Self, AuthorizationError> {
        authorized.ensure_current(current)?;
        let binding = authorized.binding_snapshot();
        let (expected_size, expected_sha256) = {
            let artifact = binding.artifact();
            (artifact.size, artifact.sha256)
        };
        Ok(PackageVerifier {
            binding,
            expected_size,
            expected_sha256,
            seen: 0,
            hasher: Sha256::new(),
            failed: None,
        })
    }

    /// True once any error occurred; it never becomes false again.
    pub fn is_failed(&self) -> bool {
        self.failed.is_some()
    }

    fn fail(&mut self, error: PackageError) -> PackageError {
        // Keep the first error: later calls report the original cause.
        self.failed.get_or_insert(error).clone()
    }

    pub fn update(&mut self, chunk: &[u8]) -> Result<(), PackageError> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        let Some(seen) = self
            .seen
            .checked_add(chunk.len() as u64)
            .filter(|seen| *seen <= self.expected_size)
        else {
            return Err(self.fail(PackageError::TooLong));
        };
        self.hasher.update(chunk);
        self.seen = seen;
        Ok(())
    }

    /// Success only for a verifier that never failed, received exactly the
    /// declared number of bytes, whose SHA-256 matches **and** whose
    /// authorization is still current (a download can outlive the key-status
    /// or be overtaken by a newer statement).
    pub fn finish(mut self, current: &Current) -> Result<VerifiedPackage, PackageError> {
        if let Some(error) = self.failed.take() {
            return Err(error);
        }
        if self.seen != self.expected_size {
            return Err(PackageError::TooShort);
        }
        if self.hasher.finalize().as_slice() != self.expected_sha256 {
            return Err(PackageError::HashMismatch);
        }
        self.binding
            .ensure_current(current)
            .map_err(PackageError::Authorization)?;
        Ok(self.binding.into_verified())
    }
}

/// Verifies everything a reader yields, in 64 KiB chunks. Same checks as
/// [`PackageVerifier`]; there is no variant without an authorization.
pub fn verify_reader<R: Read>(
    authorized: &AuthorizedArtifact,
    current: &Current,
    mut reader: R,
) -> Result<VerifiedPackage, PackageError> {
    let mut verifier =
        PackageVerifier::new(authorized, current).map_err(PackageError::Authorization)?;
    let mut buffer = vec![0u8; CHUNK];
    loop {
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(PackageError::Io(error.kind())),
        };
        verifier.update(&buffer[..read])?;
    }
    verifier.finish(current)
}

#[cfg(test)]
mod dmg_asset_tests {
    use super::*;
    use crate::update::rollback::TrustState;
    use crate::update::testkit::{
        NOW, PACKAGE, anchors, manifest_value, signed_manifest, signed_status, status_value,
    };
    use crate::update::trust::{verify_key_status, verify_manifest};

    fn verified_manifest() -> VerifiedManifest {
        let (status_document, status_signature) = signed_status(&status_value());
        let status = verify_key_status(
            &status_document,
            &status_signature,
            &anchors(),
            NOW,
            &TrustState::default(),
        )
        .unwrap();
        let (document, signature) = signed_manifest(&manifest_value());
        verify_manifest(&document, &signature, &status, &anchors(), NOW).unwrap()
    }

    #[test]
    fn authenticated_manifest_binds_intel_and_arm64_dmg_names_sizes_and_hashes() {
        let manifest = verified_manifest();
        for (arch, name) in [
            (Arch::X86_64, "AUM-Intel-0.5.1.dmg"),
            (Arch::Arm64, "AUM-ARM64-0.5.1.dmg"),
        ] {
            let artifact = verify_macos_dmg_asset(&manifest, arch, name, PACKAGE).unwrap();
            assert_eq!(artifact.name.as_str(), name);
            assert_eq!(artifact.key.distribution, Distribution::Dmg);
        }
    }

    #[test]
    fn dmg_verification_rejects_wrong_architecture_name_and_missing_asset() {
        let manifest = verified_manifest();
        assert_eq!(
            verify_macos_dmg_asset(&manifest, Arch::Arm64, "AUM-Intel-0.5.1.dmg", PACKAGE),
            Err(DmgArtifactError::NameMismatch)
        );

        let mut value = manifest_value();
        value["artifacts"]
            .as_array_mut()
            .unwrap()
            .retain(|asset| asset["arch"] != "arm64" || asset["platform"] != "macos");
        let (document, signature) = signed_manifest(&value);
        let (status_document, status_signature) = signed_status(&status_value());
        let status = verify_key_status(
            &status_document,
            &status_signature,
            &anchors(),
            NOW,
            &TrustState::default(),
        )
        .unwrap();
        let manifest = verify_manifest(&document, &signature, &status, &anchors(), NOW).unwrap();
        assert_eq!(
            verify_macos_dmg_asset(&manifest, Arch::Arm64, "AUM-ARM64-0.5.1.dmg", PACKAGE),
            Err(DmgArtifactError::NoArtifactForArchitecture)
        );
    }

    #[test]
    fn dmg_verification_rejects_short_long_and_modified_bytes() {
        let manifest = verified_manifest();
        let name = "AUM-Intel-0.5.1.dmg";
        assert_eq!(
            verify_macos_dmg_asset(&manifest, Arch::X86_64, name, &PACKAGE[..PACKAGE.len() - 1]),
            Err(DmgArtifactError::TooShort)
        );
        let mut long = PACKAGE.to_vec();
        long.push(0);
        assert_eq!(
            verify_macos_dmg_asset(&manifest, Arch::X86_64, name, long.as_slice()),
            Err(DmgArtifactError::TooLong)
        );
        let mut changed = PACKAGE.to_vec();
        changed[0] ^= 1;
        assert_eq!(
            verify_macos_dmg_asset(&manifest, Arch::X86_64, name, changed.as_slice()),
            Err(DmgArtifactError::HashMismatch)
        );
    }

    #[test]
    fn dmg_verification_fails_closed_on_reader_errors() {
        struct BrokenReader;
        impl Read for BrokenReader {
            fn read(&mut self, _buffer: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::PermissionDenied.into())
            }
        }

        assert_eq!(
            verify_macos_dmg_asset(
                &verified_manifest(),
                Arch::X86_64,
                "AUM-Intel-0.5.1.dmg",
                BrokenReader
            ),
            Err(DmgArtifactError::Io(std::io::ErrorKind::PermissionDenied))
        );
    }

    #[test]
    fn manifest_signature_must_bind_to_the_exact_status_statement() {
        let (status_document, status_signature) = signed_status(&status_value());
        let status = verify_key_status(
            &status_document,
            &status_signature,
            &anchors(),
            NOW,
            &TrustState::default(),
        )
        .unwrap();
        let mut value = manifest_value();
        value["key_status_id"] = serde_json::json!(6);
        let (document, signature) = signed_manifest(&value);
        assert_eq!(
            verify_manifest(&document, &signature, &status, &anchors(), NOW),
            Err(crate::update::trust::TrustError::StatusIdMismatch)
        );
    }
}
