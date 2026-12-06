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
        current: &Current<'_>,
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
    pub fn finish(mut self, current: &Current<'_>) -> Result<VerifiedPackage, PackageError> {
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
    current: &Current<'_>,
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
