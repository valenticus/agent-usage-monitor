//! Typed, strictly validated `release-manifest.json` (schema 1).
//!
//! A manifest is **untrusted input until its signature has been verified**
//! (see [`super::trust`]). This module therefore exposes no public parser: the
//! only way to obtain a [`Manifest`] is `trust::verify_manifest`, which checks
//! the detached signature over the exact bytes first and parses afterwards.
//!
//! # Format (UTF-8 JSON, at most 64 KiB)
//!
//! ```json
//! {
//!   "schema": 1,
//!   "channel": "production",
//!   "key_id": "<16 hex: first 8 bytes of SHA-256 of the signing public key>",
//!   "key_status_id": 7,
//!   "version": "0.5.1",
//!   "sequence": 12,
//!   "published_at": 1790000000,
//!   "artifacts": [
//!     { "platform": "windows", "arch": "x86_64", "distribution": "installer",
//!       "name": "Agent-Usage-Monitor-Setup-0.5.1.exe",
//!       "url": "https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.1/Agent-Usage-Monitor-Setup-0.5.1.exe",
//!       "size": 12345678, "sha256": "<64 lowercase hex>" }
//!   ],
//!   "revoked_versions": ["0.5.0"]
//! }
//! ```
//!
//! Unknown fields, duplicate fields (serde rejects them for typed structs),
//! other schema versions, floats, negative numbers, duplicate artifacts and
//! duplicate names are all rejected. Times are Unix seconds.

use semver::Version;
use serde::Deserialize;

use super::paths::TxName;
use super::trust::{KeyId, TrustChannel};

pub const MANIFEST_SCHEMA: u32 = 1;
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;
pub const MAX_ARTIFACTS: usize = 8;
pub const MAX_REVOKED_PER_MANIFEST: usize = 256;
/// Largest artifact the updater will ever accept (1 GiB).
pub const MAX_ARTIFACT_BYTES: u64 = 1 << 30;
/// The only place assets may be downloaded from.
pub const RELEASE_URL_PREFIX: &str =
    "https://github.com/valenticus/agent-usage-monitor/releases/download/";
#[cfg(feature = "macos-qa")]
pub const MACOS_QA_URL_PREFIX: &str = "https://aum-update-qa.local:8443/";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Windows,
    Macos,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
pub enum Arch {
    #[serde(rename = "x86_64")]
    X86_64,
    #[serde(rename = "arm64")]
    Arm64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Distribution {
    /// Inno Setup `.exe`.
    Installer,
    /// Portable `.zip`.
    Portable,
    /// macOS `.dmg`.
    Dmg,
}

impl Distribution {
    fn extension(self) -> &'static str {
        match self {
            Distribution::Installer => ".exe",
            Distribution::Portable => ".zip",
            Distribution::Dmg => ".dmg",
        }
    }
}

/// What an artifact is for. Only these four combinations exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ArtifactKey {
    pub platform: Platform,
    pub arch: Arch,
    pub distribution: Distribution,
}

impl ArtifactKey {
    fn is_supported(self) -> bool {
        matches!(
            (self.platform, self.arch, self.distribution),
            (Platform::Windows, Arch::X86_64, Distribution::Installer)
                | (Platform::Windows, Arch::X86_64, Distribution::Portable)
                | (Platform::Macos, Arch::X86_64, Distribution::Dmg)
                | (Platform::Macos, Arch::Arm64, Distribution::Dmg)
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub key: ArtifactKey,
    pub name: TxName,
    pub url: String,
    pub size: u64,
    pub sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub channel: TrustChannel,
    pub key_id: KeyId,
    /// The key-status statement this manifest is published with: it must equal the `statement_id` of the statement it is verified under (exact binding; every release has its own statement).
    pub key_status_id: u64,
    pub version: Version,
    pub sequence: u64,
    pub published_at: i64,
    pub artifacts: Vec<Artifact>,
    pub revoked_versions: Vec<Version>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    Oversized,
    Malformed,
    UnsupportedSchema(u32),
    WrongChannel,
    InvalidField(&'static str),
    TooMany(&'static str),
    UnsupportedCombination,
    DuplicateArtifact,
    DuplicateName,
    UrlNotAllowed,
    SizeOutOfRange,
    /// The manifest lists its own version as revoked.
    SelfRevoked,
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid release manifest: {self:?}")
    }
}

impl std::error::Error for ManifestError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    schema: u32,
    channel: TrustChannel,
    key_id: String,
    key_status_id: u64,
    version: String,
    sequence: u64,
    published_at: i64,
    artifacts: Vec<RawArtifact>,
    revoked_versions: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawArtifact {
    platform: Platform,
    arch: Arch,
    distribution: Distribution,
    name: String,
    url: String,
    size: u64,
    sha256: String,
}

/// Strict SemVer for release versions: parses, has no build metadata and
/// round-trips to the same text (no alternative spellings).
pub fn parse_release_version(text: &str) -> Result<Version, ManifestError> {
    let version = Version::parse(text).map_err(|_| ManifestError::InvalidField("version"))?;
    if !version.build.is_empty() || version.to_string() != text {
        return Err(ManifestError::InvalidField("version"));
    }
    Ok(version)
}

/// Parses **already authenticated** bytes. Callable only from this crate's
/// trust module (and tests): never feed it a document whose signature has not
/// been verified over the same bytes.
pub(super) fn parse_authenticated(
    bytes: &[u8],
    expected_channel: TrustChannel,
) -> Result<Manifest, ManifestError> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err(ManifestError::Oversized);
    }
    let raw: RawManifest = serde_json::from_slice(bytes).map_err(|_| ManifestError::Malformed)?;
    if raw.schema != MANIFEST_SCHEMA {
        return Err(ManifestError::UnsupportedSchema(raw.schema));
    }
    if raw.channel != expected_channel {
        return Err(ManifestError::WrongChannel);
    }
    let key_id = KeyId::new(&raw.key_id).map_err(|_| ManifestError::InvalidField("key_id"))?;
    if raw.key_status_id == 0 || raw.sequence == 0 || raw.published_at < 0 {
        return Err(ManifestError::InvalidField(
            "key_status_id/sequence/published_at",
        ));
    }
    let version = parse_release_version(&raw.version)?;
    if raw.artifacts.is_empty() {
        return Err(ManifestError::InvalidField("artifacts"));
    }
    if raw.artifacts.len() > MAX_ARTIFACTS {
        return Err(ManifestError::TooMany("artifacts"));
    }
    if raw.revoked_versions.len() > MAX_REVOKED_PER_MANIFEST {
        return Err(ManifestError::TooMany("revoked_versions"));
    }

    let mut artifacts: Vec<Artifact> = Vec::with_capacity(raw.artifacts.len());
    for item in raw.artifacts {
        let key = ArtifactKey {
            platform: item.platform,
            arch: item.arch,
            distribution: item.distribution,
        };
        if !key.is_supported() {
            return Err(ManifestError::UnsupportedCombination);
        }
        let name = TxName::new(&item.name).map_err(|_| ManifestError::InvalidField("name"))?;
        if !name.as_str().ends_with(key.distribution.extension()) {
            return Err(ManifestError::InvalidField("name"));
        }
        let production_url = format!("{RELEASE_URL_PREFIX}v{version}/{}", name.as_str());
        #[cfg(feature = "macos-qa")]
        let qa_url = format!("{MACOS_QA_URL_PREFIX}v{version}/{}", name.as_str());
        let allowed_url = item.url == production_url
            || (expected_channel == TrustChannel::Test && cfg!(feature = "macos-qa") && {
                #[cfg(feature = "macos-qa")]
                {
                    item.url == qa_url
                }
                #[cfg(not(feature = "macos-qa"))]
                {
                    false
                }
            });
        if !allowed_url {
            return Err(ManifestError::UrlNotAllowed);
        }
        if item.size == 0 || item.size > MAX_ARTIFACT_BYTES {
            return Err(ManifestError::SizeOutOfRange);
        }
        let sha256 = super::trust::hex_decode::<32>(&item.sha256)
            .ok_or(ManifestError::InvalidField("sha256"))?;
        if artifacts.iter().any(|a| a.key == key) {
            return Err(ManifestError::DuplicateArtifact);
        }
        if artifacts.iter().any(|a| a.name == name) {
            return Err(ManifestError::DuplicateName);
        }
        artifacts.push(Artifact {
            key,
            name,
            url: item.url,
            size: item.size,
            sha256,
        });
    }

    let mut revoked_versions: Vec<Version> = Vec::with_capacity(raw.revoked_versions.len());
    for text in &raw.revoked_versions {
        let revoked = parse_release_version(text)?;
        if revoked_versions.contains(&revoked) {
            return Err(ManifestError::InvalidField("revoked_versions"));
        }
        if revoked == version {
            return Err(ManifestError::SelfRevoked);
        }
        revoked_versions.push(revoked);
    }

    Ok(Manifest {
        channel: raw.channel,
        key_id,
        key_status_id: raw.key_status_id,
        version,
        sequence: raw.sequence,
        published_at: raw.published_at,
        artifacts,
        revoked_versions,
    })
}
