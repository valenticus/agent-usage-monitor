//! Offline verification of macOS release documents and DMG assets.
//!
//! The production API has no trust-root parameter and always uses the
//! application's compiled production anchors. The injectable verifier exists
//! only in unit-test builds so test keys cannot become a runtime override.

use super::paths::{is_link_or_reparse, read_bounded_nofollow};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::manifest::{Arch, MAX_MANIFEST_BYTES};
use super::package::{DmgArtifactError, verify_macos_dmg_asset};
use super::rollback::TrustState;
use super::trust::{
    MAX_STATUS_BYTES, TrustAnchors, TrustError, VerifiedManifest, hex_encode, verify_key_status,
    verify_manifest,
};

const MAX_SIGNATURE_BYTES: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacReleasePaths {
    pub status: PathBuf,
    pub status_signature: PathBuf,
    pub manifest: PathBuf,
    pub manifest_signature: PathBuf,
    pub version: String,
    pub intel_dmg: PathBuf,
    pub arm64_dmg: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDmgSummary {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacReleaseSummary {
    pub version: String,
    pub statement_id: u64,
    pub manifest_sha256: String,
    pub intel: VerifiedDmgSummary,
    pub arm64: VerifiedDmgSummary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacReleaseError {
    InvalidVersion,
    InvalidClock,
    WrongDmgName {
        expected: String,
        actual: String,
    },
    WrongDmgCount,
    Io {
        path: String,
        kind: std::io::ErrorKind,
    },
    Trust(TrustError),
    VersionMismatch,
    Dmg(DmgArtifactError),
}

impl std::fmt::Display for MacReleaseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, kind } => write!(f, "cannot read {path}: {kind:?}"),
            Self::Trust(error) => write!(f, "signed release verification failed: {error}"),
            Self::Dmg(error) => error.fmt(f),
            other => write!(f, "macOS release verification failed: {other:?}"),
        }
    }
}

impl std::error::Error for MacReleaseError {}

/// Verify release documents and both DMGs using only compiled production roots.
/// No caller, CLI argument, environment variable or file can supply anchors.
pub fn verify_production_macos_release(
    paths: &MacReleasePaths,
) -> Result<MacReleaseSummary, MacReleaseError> {
    let anchors = TrustAnchors::production();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| MacReleaseError::InvalidClock)?
        .as_secs()
        .try_into()
        .map_err(|_| MacReleaseError::InvalidClock)?;
    verify_inner(paths, &anchors, now)
}

#[cfg(test)]
fn verify_with_anchors(
    paths: &MacReleasePaths,
    anchors: &TrustAnchors,
    now: i64,
) -> Result<MacReleaseSummary, MacReleaseError> {
    verify_inner(paths, anchors, now)
}

fn verify_inner(
    paths: &MacReleasePaths,
    anchors: &TrustAnchors,
    now: i64,
) -> Result<MacReleaseSummary, MacReleaseError> {
    let version = super::manifest::parse_release_version(&paths.version)
        .map_err(|_| MacReleaseError::InvalidVersion)?;
    if version.to_string() != paths.version {
        return Err(MacReleaseError::InvalidVersion);
    }
    let expected_intel = expected_macos_dmg_name(&paths.version, Arch::X86_64);
    let expected_arm64 = expected_macos_dmg_name(&paths.version, Arch::Arm64);
    check_name(&paths.intel_dmg, &expected_intel)?;
    check_name(&paths.arm64_dmg, &expected_arm64)?;

    let status_document = read_bounded(&paths.status, MAX_STATUS_BYTES)?;
    let status_signature = read_bounded(&paths.status_signature, MAX_SIGNATURE_BYTES)?;
    let status = verify_key_status(
        &status_document,
        &status_signature,
        anchors,
        now,
        &TrustState::default(),
    )
    .map_err(MacReleaseError::Trust)?;

    let manifest_document = read_bounded(&paths.manifest, MAX_MANIFEST_BYTES)?;
    let manifest_signature = read_bounded(&paths.manifest_signature, MAX_SIGNATURE_BYTES)?;
    let manifest = verify_manifest(
        &manifest_document,
        &manifest_signature,
        &status,
        anchors,
        now,
    )
    .map_err(MacReleaseError::Trust)?;
    if manifest.manifest().version != version {
        return Err(MacReleaseError::VersionMismatch);
    }
    let dmg_count = manifest
        .manifest()
        .artifacts
        .iter()
        .filter(|asset| {
            asset.key.platform == super::manifest::Platform::Macos
                && asset.key.distribution == super::manifest::Distribution::Dmg
        })
        .count();
    if dmg_count != 2 {
        return Err(MacReleaseError::WrongDmgCount);
    }

    let intel = verify_asset(&manifest, Arch::X86_64, &paths.intel_dmg)?;
    let arm64 = verify_asset(&manifest, Arch::Arm64, &paths.arm64_dmg)?;
    Ok(MacReleaseSummary {
        version: paths.version.clone(),
        statement_id: status.status().statement_id,
        manifest_sha256: manifest.digest().to_owned(),
        intel,
        arm64,
    })
}

fn verify_asset(
    manifest: &VerifiedManifest,
    arch: Arch,
    path: &Path,
) -> Result<VerifiedDmgSummary, MacReleaseError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| MacReleaseError::WrongDmgName {
            expected: expected_macos_dmg_name(&manifest.manifest().version.to_string(), arch),
            actual: path.display().to_string(),
        })?;
    let expected = expected_macos_dmg_name(&manifest.manifest().version.to_string(), arch);
    if name != expected {
        return Err(MacReleaseError::WrongDmgName {
            expected,
            actual: name.to_owned(),
        });
    }
    let file = open_regular_file(path)?;
    let asset = verify_macos_dmg_asset(manifest, arch, name, file).map_err(MacReleaseError::Dmg)?;
    Ok(VerifiedDmgSummary {
        name: asset.name.as_str().to_owned(),
        size: asset.size,
        sha256: hex_encode(&asset.sha256),
    })
}

fn check_name(path: &Path, expected: &str) -> Result<(), MacReleaseError> {
    let actual = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if actual == expected {
        Ok(())
    } else {
        Err(MacReleaseError::WrongDmgName {
            expected: expected.to_owned(),
            actual: actual.to_owned(),
        })
    }
}

pub fn expected_macos_dmg_name(version: &str, arch: Arch) -> String {
    let flavor = match arch {
        Arch::X86_64 => "Intel",
        Arch::Arm64 => "Apple-Silicon",
    };
    format!("Agent-Usage-Monitor-{version}-macOS-{flavor}.dmg")
}

fn read_bounded(path: &Path, max_bytes: usize) -> Result<Vec<u8>, MacReleaseError> {
    read_bounded_nofollow(path, max_bytes).map_err(|error| io_error(path, error.kind()))
}

/// Opens without following a link and checks the object actually opened, so the
/// check cannot be raced by swapping the name.
fn open_regular_file(path: &Path) -> Result<std::fs::File, MacReleaseError> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options
        .open(path)
        .map_err(|error| io_error(path, error.kind()))?;
    let meta = file
        .metadata()
        .map_err(|error| io_error(path, error.kind()))?;
    if is_link_or_reparse(&meta) || !meta.is_file() {
        return Err(io_error(path, std::io::ErrorKind::InvalidInput));
    }
    Ok(file)
}

fn io_error(path: &Path, kind: std::io::ErrorKind) -> MacReleaseError {
    MacReleaseError::Io {
        path: path.display().to_string(),
        kind,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::testkit::{
        NOW, anchors, artifact, manifest_value, signed_manifest, signed_status, status_value,
    };
    use serde_json::Value;

    const VERSION: &str = "0.5.1";
    const INTEL_NAME: &str = "Agent-Usage-Monitor-0.5.1-macOS-Intel.dmg";
    const ARM64_NAME: &str = "Agent-Usage-Monitor-0.5.1-macOS-Apple-Silicon.dmg";
    const INTEL_BYTES: &[u8] = b"signed Intel DMG fixture";
    const ARM64_BYTES: &[u8] = b"signed ARM64 DMG fixture";

    #[test]
    fn only_a_real_regular_file_is_opened() {
        let dir = std::env::temp_dir().join(format!("aum-open-regular-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("asset.dmg");
        std::fs::write(&file, INTEL_BYTES).unwrap();

        assert!(open_regular_file(&file).is_ok());
        assert!(open_regular_file(&dir).is_err());
        // Creating a symlink needs a privilege on Windows; macOS CI covers it.
        #[cfg(unix)]
        {
            let link = dir.join("link.dmg");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert!(open_regular_file(&link).is_err());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn signed_inputs(mut manifest: Value) -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
        let artifacts = manifest["artifacts"].as_array_mut().unwrap();
        for asset in artifacts.iter_mut() {
            if asset["platform"] == "macos" && asset["arch"] == "x86_64" {
                asset["name"] = INTEL_NAME.into();
                asset["url"] = format!(
                    "https://github.com/valenticus/agent-usage-monitor/releases/download/v{VERSION}/{INTEL_NAME}"
                )
                .into();
                asset["size"] = INTEL_BYTES.len().into();
                asset["sha256"] = crate::update::testkit::sha_hex(INTEL_BYTES).into();
            } else if asset["platform"] == "macos" && asset["arch"] == "arm64" {
                asset["name"] = ARM64_NAME.into();
                asset["url"] = format!(
                    "https://github.com/valenticus/agent-usage-monitor/releases/download/v{VERSION}/{ARM64_NAME}"
                )
                .into();
                asset["size"] = ARM64_BYTES.len().into();
                asset["sha256"] = crate::update::testkit::sha_hex(ARM64_BYTES).into();
            }
        }
        let (status, status_signature) = signed_status(&status_value());
        let (manifest, manifest_signature) = signed_manifest(&manifest);
        (status, status_signature, manifest, manifest_signature)
    }

    fn fixture_paths(root: &Path) -> MacReleasePaths {
        MacReleasePaths {
            status: root.join("key-status.json"),
            status_signature: root.join("key-status.json.sig"),
            manifest: root.join("release-manifest.json"),
            manifest_signature: root.join("release-manifest.json.sig"),
            version: VERSION.into(),
            intel_dmg: root.join(INTEL_NAME),
            arm64_dmg: root.join(ARM64_NAME),
        }
    }

    fn write_inputs(paths: &MacReleasePaths, inputs: &(Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>)) {
        std::fs::write(&paths.status, &inputs.0).unwrap();
        std::fs::write(&paths.status_signature, &inputs.1).unwrap();
        std::fs::write(&paths.manifest, &inputs.2).unwrap();
        std::fs::write(&paths.manifest_signature, &inputs.3).unwrap();
        std::fs::write(&paths.intel_dmg, INTEL_BYTES).unwrap();
        std::fs::write(&paths.arm64_dmg, ARM64_BYTES).unwrap();
    }

    #[test]
    fn signed_status_manifest_and_both_dmg_assets_verify_end_to_end() {
        let directory = tempfile::tempdir().unwrap();
        let paths = fixture_paths(directory.path());
        let inputs = signed_inputs(manifest_value());
        write_inputs(&paths, &inputs);

        let result = verify_with_anchors(&paths, &anchors(), NOW).unwrap();
        assert_eq!(result.version, VERSION);
        assert_eq!(result.statement_id, 5);
        assert_eq!(
            result.intel.sha256,
            crate::update::testkit::sha_hex(INTEL_BYTES)
        );
        assert_eq!(
            result.arm64.sha256,
            crate::update::testkit::sha_hex(ARM64_BYTES)
        );
    }

    #[test]
    fn production_release_check_rejects_test_signed_manifest_and_assets() {
        let directory = tempfile::tempdir().unwrap();
        let paths = fixture_paths(directory.path());
        let inputs = signed_inputs(manifest_value());
        write_inputs(&paths, &inputs);

        // The release CLI has no test-anchor or environment override. Its
        // production root set holds only the owner's root B, so a document
        // signed by the test root has an unknown signer.
        assert_eq!(
            verify_production_macos_release(&paths),
            Err(MacReleaseError::Trust(TrustError::UnknownSigner))
        );
    }

    #[test]
    fn empty_test_anchors_fail_closed_independently_of_production_roots() {
        let directory = tempfile::tempdir().unwrap();
        let paths = fixture_paths(directory.path());
        let inputs = signed_inputs(manifest_value());
        write_inputs(&paths, &inputs);

        let empty_test_anchors = TrustAnchors::for_tests(&[]);
        assert_eq!(
            verify_with_anchors(&paths, &empty_test_anchors, NOW),
            Err(MacReleaseError::Trust(TrustError::NoTrustedRoot))
        );
    }

    #[test]
    fn release_version_must_match_the_signed_manifest() {
        let directory = tempfile::tempdir().unwrap();
        let mut paths = fixture_paths(directory.path());
        let inputs = signed_inputs(manifest_value());
        write_inputs(&paths, &inputs);
        paths.version = "0.5.2".into();
        paths.intel_dmg = directory
            .path()
            .join(expected_macos_dmg_name(&paths.version, Arch::X86_64));
        paths.arm64_dmg = directory
            .path()
            .join(expected_macos_dmg_name(&paths.version, Arch::Arm64));
        std::fs::write(&paths.intel_dmg, INTEL_BYTES).unwrap();
        std::fs::write(&paths.arm64_dmg, ARM64_BYTES).unwrap();
        assert_eq!(
            verify_with_anchors(&paths, &anchors(), NOW),
            Err(MacReleaseError::VersionMismatch)
        );
    }

    #[test]
    fn altered_dmg_bytes_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let paths = fixture_paths(directory.path());
        let inputs = signed_inputs(manifest_value());
        write_inputs(&paths, &inputs);
        let mut tampered = ARM64_BYTES.to_vec();
        tampered[0] ^= 1;
        std::fs::write(&paths.arm64_dmg, tampered).unwrap();
        assert_eq!(
            verify_with_anchors(&paths, &anchors(), NOW),
            Err(MacReleaseError::Dmg(DmgArtifactError::HashMismatch))
        );
    }

    #[test]
    fn swapped_architecture_paths_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let mut paths = fixture_paths(directory.path());
        let inputs = signed_inputs(manifest_value());
        write_inputs(&paths, &inputs);
        std::mem::swap(&mut paths.intel_dmg, &mut paths.arm64_dmg);
        assert!(matches!(
            verify_with_anchors(&paths, &anchors(), NOW),
            Err(MacReleaseError::WrongDmgName { .. })
        ));
    }

    #[test]
    fn missing_dmg_is_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let paths = fixture_paths(directory.path());
        let inputs = signed_inputs(manifest_value());
        std::fs::write(&paths.status, &inputs.0).unwrap();
        std::fs::write(&paths.status_signature, &inputs.1).unwrap();
        std::fs::write(&paths.manifest, &inputs.2).unwrap();
        std::fs::write(&paths.manifest_signature, &inputs.3).unwrap();
        std::fs::write(&paths.intel_dmg, INTEL_BYTES).unwrap();
        assert!(matches!(
            verify_with_anchors(&paths, &anchors(), NOW),
            Err(MacReleaseError::Io { .. })
        ));
    }

    #[test]
    fn extra_dmg_entry_is_rejected_by_the_shared_manifest_parser() {
        let mut manifest = manifest_value();
        manifest["artifacts"].as_array_mut().unwrap().push(artifact(
            "macos",
            "arm64",
            "dmg",
            "extra.dmg",
            VERSION,
        ));
        let directory = tempfile::tempdir().unwrap();
        let paths = fixture_paths(directory.path());
        let inputs = signed_inputs(manifest);
        write_inputs(&paths, &inputs);
        assert!(matches!(
            verify_with_anchors(&paths, &anchors(), NOW),
            Err(MacReleaseError::Trust(TrustError::Manifest(_)))
        ));
    }

    #[test]
    fn wrong_dmg_name_is_rejected_before_opening_the_asset() {
        let directory = tempfile::tempdir().unwrap();
        let mut paths = fixture_paths(directory.path());
        let inputs = signed_inputs(manifest_value());
        write_inputs(&paths, &inputs);
        paths.intel_dmg = directory.path().join("wrong-name.dmg");
        assert!(matches!(
            verify_with_anchors(&paths, &anchors(), NOW),
            Err(MacReleaseError::WrongDmgName { .. })
        ));
    }

    #[test]
    fn absent_dmg_entry_is_rejected() {
        let mut manifest = manifest_value();
        manifest["artifacts"]
            .as_array_mut()
            .unwrap()
            .retain(|asset| asset["platform"] != "macos" || asset["arch"] != "arm64");
        let directory = tempfile::tempdir().unwrap();
        let paths = fixture_paths(directory.path());
        let inputs = signed_inputs(manifest);
        write_inputs(&paths, &inputs);
        assert!(matches!(
            verify_with_anchors(&paths, &anchors(), NOW),
            Err(MacReleaseError::WrongDmgCount)
        ));
    }
}
