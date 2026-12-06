//! Streaming verification of a downloaded package against the **verified**
//! manifest: expected size and SHA-256, without holding the package in memory.
//!
//! The expectations come only from a [`SelectedArtifact`] (which exists only
//! for a signature-verified manifest). A package that is too long is rejected
//! as soon as the extra byte arrives, so a hostile server cannot make the
//! updater read or hash more than the declared size.

use std::io::Read;

use sha2::{Digest, Sha256};

use super::artifact::SelectedArtifact;

const CHUNK: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageError {
    /// More bytes than the manifest declares.
    TooLong,
    /// Fewer bytes than the manifest declares.
    TooShort,
    HashMismatch,
    Io(std::io::ErrorKind),
}

impl std::fmt::Display for PackageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "package verification failed: {self:?}")
    }
}

impl std::error::Error for PackageError {}

/// Incremental verifier for transports that deliver chunks.
pub struct PackageVerifier {
    expected_size: u64,
    expected_sha256: [u8; 32],
    seen: u64,
    hasher: Sha256,
}

impl PackageVerifier {
    pub fn new(selected: &SelectedArtifact<'_>) -> Self {
        let artifact = selected.artifact();
        PackageVerifier {
            expected_size: artifact.size,
            expected_sha256: artifact.sha256,
            seen: 0,
            hasher: Sha256::new(),
        }
    }

    pub fn update(&mut self, chunk: &[u8]) -> Result<(), PackageError> {
        let seen = self
            .seen
            .checked_add(chunk.len() as u64)
            .ok_or(PackageError::TooLong)?;
        if seen > self.expected_size {
            return Err(PackageError::TooLong);
        }
        self.hasher.update(chunk);
        self.seen = seen;
        Ok(())
    }

    pub fn finish(self) -> Result<(), PackageError> {
        if self.seen != self.expected_size {
            return Err(PackageError::TooShort);
        }
        if self.hasher.finalize().as_slice() != self.expected_sha256 {
            return Err(PackageError::HashMismatch);
        }
        Ok(())
    }
}

/// Verifies everything a reader yields, in 64 KiB chunks.
pub fn verify_reader<R: Read>(
    selected: &SelectedArtifact<'_>,
    mut reader: R,
) -> Result<(), PackageError> {
    let mut verifier = PackageVerifier::new(selected);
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
    verifier.finish()
}
