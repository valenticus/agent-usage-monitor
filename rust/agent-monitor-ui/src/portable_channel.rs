//! Platform-independent Windows Portable marker parser and channel gate facade.
//!
//! `parse_marker` compiles on every platform (used by `portable_zip.rs`).
//! `apply_gate` delegates to `update_helper::windows_portable::apply_gate` on Windows.

use std::path::Path;

use agent_usage_monitor_core::update::Channel;
use serde::Deserialize;

pub const MARKER_FILE: &str = "aum-portable.json";
pub const APP_EXE: &str = "agent-usage-monitor.exe";
pub const BRIDGE_EXE: &str = "agent-usage-monitor-claude-bridge.exe";
const MAX_MARKER_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkerFile {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortableMarker {
    pub version: String,
    pub app: MarkerFile,
    pub bridge: MarkerFile,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMarker {
    schema: u32,
    channel: String,
    version: String,
    files: Vec<RawMarkerFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMarkerFile {
    name: String,
    size: u64,
    sha256: String,
}

/// Strict schema-1 `aum-portable.json` parser (no BOM, exact 2 EXEs, lowercase SHA-256).
pub fn parse_marker(bytes: &[u8]) -> Result<PortableMarker, &'static str> {
    if bytes.len() > MAX_MARKER_BYTES {
        return Err("marker too large");
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "marker not utf8")?;
    if text.starts_with('\u{feff}') {
        return Err("marker has bom");
    }
    let raw: RawMarker = serde_json::from_str(text).map_err(|_| "marker malformed")?;
    if raw.schema != 1 || raw.channel != "windows-portable" {
        return Err("marker schema/channel");
    }
    let ok_ver = semver::Version::parse(&raw.version)
        .is_ok_and(|v| v.pre.is_empty() && v.build.is_empty() && v.to_string() == raw.version);
    if !ok_ver {
        return Err("marker version");
    }
    let [app, bridge] = <[RawMarkerFile; 2]>::try_from(raw.files).map_err(|_| "marker files")?;
    let ok_hash = |s: &str| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    if app.name != APP_EXE
        || bridge.name != BRIDGE_EXE
        || app.size == 0
        || bridge.size == 0
        || !ok_hash(&app.sha256)
        || !ok_hash(&bridge.sha256)
    {
        return Err("marker entries");
    }
    Ok(PortableMarker {
        version: raw.version,
        app: MarkerFile {
            name: app.name,
            size: app.size,
            sha256: app.sha256,
        },
        bridge: MarkerFile {
            name: bridge.name,
            size: bridge.size,
            sha256: bridge.sha256,
        },
    })
}

#[cfg(windows)]
pub fn apply_gate(channel: Channel, exe: &Path, expected_version: Option<&str>) -> Channel {
    crate::update_helper::windows_portable::apply_gate(channel, exe, expected_version)
}

#[cfg(not(windows))]
pub fn apply_gate(channel: Channel, _exe: &Path, _expected_version: Option<&str>) -> Channel {
    channel
}
