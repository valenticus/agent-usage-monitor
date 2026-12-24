//! Strict reader for the Windows Portable package (F9.5c).
//!
//! This is **not** a general ZIP reader. It accepts exactly the one shape that
//! `packaging/windows/New-PortableZip.ps1` writes and rejects everything else, so
//! the parser itself has nothing to be tricked with:
//!
//! * the five known names only (exact, case-sensitive, flat), each exactly once;
//! * STORE or DEFLATE, no encryption, no data descriptors, no extra fields, no
//!   comments, no ZIP64, no multi-disk, no directory entries;
//! * no symlink, directory or reparse attributes, whatever the host system says;
//! * local and central headers must agree on every field (no cloaking), entries are
//!   contiguous (no gap, overlap, prefix or trailing data) and end exactly at the
//!   central directory, which ends exactly at the end record;
//! * hard limits on archive size, per-entry size, total size and expansion ratio,
//!   enforced from the *declared* values before inflating and again while inflating;
//! * CRC-32 and exact sizes of every entry.
//!
//! Nothing is returned until the **whole** archive is verified ([`read_package`]
//! and [`Archive::read_all`] are all-or-nothing and work in memory), so an invalid
//! archive can never leave partial files and never touches the live installation:
//! this module writes no file. The channel adapter consumes only a fully
//! validated package and owns the later staging and swap operations.
//!
//! The marker inside the package is checked against the extracted executables, but
//! it is provenance evidence only: the package is authorized by the signed manifest
//! (F9.2), which covers the SHA-256 of the whole ZIP and is verified before this
//! reader ever sees a byte.
#![forbid(unsafe_code)]
// Only Windows Portable installs use it; macOS compiles it but never calls it.
#![cfg_attr(not(windows), allow(dead_code))]

use std::io::{Read, Write};

use sha2::{Digest, Sha256};

use crate::portable_channel::{APP_EXE, BRIDGE_EXE, MARKER_FILE, parse_marker};

/// The five entries, in the order the packager writes them.
pub const ENTRY_NAMES: [&str; 5] = [APP_EXE, BRIDGE_EXE, "LICENSE", "README.md", MARKER_FILE];

pub const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_EXE_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_TEXT_BYTES: u64 = 1024 * 1024;
pub const MAX_MARKER_BYTES: u64 = 4096;
pub const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
/// Largest accepted expansion ratio for an entry bigger than [`RATIO_FLOOR`].
pub const MAX_RATIO: u64 = 200;
const RATIO_FLOOR: u64 = 64 * 1024;
const CHUNK: usize = 64 * 1024;
const FIXED_TIME: u16 = 0;
const FIXED_DATE: u16 = 0x0021;

/// Why an archive was rejected (a fixed reason, never a path or user data).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZipError(pub &'static str);

impl std::fmt::Display for ZipError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid portable package: {}", self.0)
    }
}

impl std::error::Error for ZipError {}

type Result<T> = std::result::Result<T, ZipError>;

fn fail<T>(reason: &'static str) -> Result<T> {
    Err(ZipError(reason))
}

fn u16le(bytes: &[u8], at: usize) -> Result<u16> {
    match bytes.get(at..at.checked_add(2).ok_or(ZipError("offset"))?) {
        Some(s) => Ok(u16::from_le_bytes([s[0], s[1]])),
        None => fail("truncated"),
    }
}

fn u32le(bytes: &[u8], at: usize) -> Result<u32> {
    match bytes.get(at..at.checked_add(4).ok_or(ZipError("offset"))?) {
        Some(s) => Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]])),
        None => fail("truncated"),
    }
}

fn entry_cap(name: &str) -> u64 {
    match name {
        APP_EXE | BRIDGE_EXE => MAX_EXE_BYTES,
        MARKER_FILE => MAX_MARKER_BYTES,
        _ => MAX_TEXT_BYTES,
    }
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    name: &'static str,
    method: u16,
    crc: u32,
    compressed: usize,
    size: usize,
    data_start: usize,
}

/// A structurally verified archive. Parsing inflates nothing; the data is checked
/// by [`Archive::verify`], [`Archive::copy_to`] and [`Archive::read_all`].
#[derive(Debug)]
pub struct Archive<'a> {
    bytes: &'a [u8],
    /// In archive (offset) order.
    entries: Vec<Entry>,
}

struct Central {
    name: &'static str,
    need: u16,
    flags: u16,
    method: u16,
    crc: u32,
    compressed: u32,
    size: u32,
    local: u32,
}

impl<'a> Archive<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Archive<'a>> {
        if bytes.len() < 22 || bytes.len() > MAX_ARCHIVE_BYTES {
            return fail("archive size out of range");
        }
        let end = bytes.len() - 22;
        if u32le(bytes, end)? != 0x0605_4b50 {
            return fail("end record is not at the exact end (comment, trailing or prefix data)");
        }
        if u16le(bytes, end + 4)? != 0 || u16le(bytes, end + 6)? != 0 {
            return fail("multi-disk archive");
        }
        let count = usize::from(u16le(bytes, end + 8)?);
        if u16le(bytes, end + 10)? as usize != count {
            return fail("entry counts disagree");
        }
        if count != ENTRY_NAMES.len() {
            return fail("entry count is not five");
        }
        if u16le(bytes, end + 20)? != 0 {
            return fail("archive comment");
        }
        let cd_size = u32le(bytes, end + 12)?;
        let cd_start = u32le(bytes, end + 16)?;
        if cd_size == u32::MAX || cd_start == u32::MAX {
            return fail("zip64");
        }
        let (cd_size, cd_start) = (cd_size as usize, cd_start as usize);
        if cd_start.checked_add(cd_size) != Some(end) {
            return fail("central directory is not adjacent to the end record");
        }
        let directory = &bytes[cd_start..end];

        let mut centrals: Vec<Central> = Vec::with_capacity(count);
        let mut seen = [false; 5];
        let mut at = 0usize;
        for _ in 0..count {
            if u32le(directory, at)? != 0x0201_4b50 {
                return fail("central signature");
            }
            let made_by = u16le(directory, at + 4)?;
            let need = u16le(directory, at + 6)?;
            let flags = u16le(directory, at + 8)?;
            let method = u16le(directory, at + 10)?;
            let (time, date) = (u16le(directory, at + 12)?, u16le(directory, at + 14)?);
            let crc = u32le(directory, at + 16)?;
            let compressed = u32le(directory, at + 20)?;
            let size = u32le(directory, at + 24)?;
            let name_len = usize::from(u16le(directory, at + 28)?);
            let (extra, comment) = (u16le(directory, at + 30)?, u16le(directory, at + 32)?);
            let (disk, internal) = (u16le(directory, at + 34)?, u16le(directory, at + 36)?);
            let external = u32le(directory, at + 38)?;
            let local = u32le(directory, at + 42)?;

            if flags != 0 && flags != 0x0800 {
                return fail("flags (encryption, data descriptor or unknown bit)");
            }
            if method != 0 && method != 8 {
                return fail("compression method");
            }
            if need > 20 || (made_by & 0xff) > 63 {
                return fail("version fields");
            }
            if extra != 0 || comment != 0 || disk != 0 || internal != 0 {
                return fail("extra field, comment, disk number or internal attributes");
            }
            if compressed == u32::MAX || size == u32::MAX || local == u32::MAX {
                return fail("zip64 sentinel");
            }
            if time != FIXED_TIME || date != FIXED_DATE {
                return fail("timestamp is not the fixed DOS epoch");
            }
            let host = (made_by >> 8) as u8;
            if !matches!(host, 0 | 3 | 10) {
                return fail("host system");
            }
            let dos = external & 0xffff;
            if dos & 0x10 != 0 || dos & 0x400 != 0 {
                return fail("directory or reparse attribute");
            }
            // The Unix mode bits are inspected whatever the host byte claims.
            let mode = external >> 16;
            if mode != 0 && mode & 0xf000 != 0x8000 {
                return fail("symlink or special file mode");
            }
            if mode & 0o6000 != 0 {
                return fail("setuid or setgid bit");
            }
            let name_start = at.checked_add(46).ok_or(ZipError("offset"))?;
            let name_end = name_start.checked_add(name_len).ok_or(ZipError("offset"))?;
            let raw = directory
                .get(name_start..name_end)
                .ok_or(ZipError("truncated name"))?;
            let name = std::str::from_utf8(raw).map_err(|_| ZipError("name is not UTF-8"))?;
            let Some(index) = ENTRY_NAMES.iter().position(|allowed| *allowed == name) else {
                return fail("entry name is not one of the five package files");
            };
            if std::mem::replace(&mut seen[index], true) {
                return fail("duplicate name");
            }
            let cap = entry_cap(ENTRY_NAMES[index]);
            if u64::from(size) > cap {
                return fail("entry larger than its limit");
            }
            if u64::from(size) > RATIO_FLOOR
                && u64::from(size) / u64::from(compressed).max(1) > MAX_RATIO
            {
                return fail("expansion ratio too high");
            }
            centrals.push(Central {
                name: ENTRY_NAMES[index],
                need,
                flags,
                method,
                crc,
                compressed,
                size,
                local,
            });
            at = name_end;
        }
        if at != directory.len() {
            return fail("unexpected bytes in the central directory");
        }

        // Local entries: contiguous from offset 0 to the central directory.
        centrals.sort_by_key(|c| c.local);
        let mut expect = 0usize;
        let mut total = 0u64;
        let mut entries = Vec::with_capacity(count);
        for central in &centrals {
            let local = central.local as usize;
            if local != expect {
                return fail("gap, overlap or prefix data before an entry");
            }
            if u32le(bytes, local)? != 0x0403_4b50 {
                return fail("local signature");
            }
            if u16le(bytes, local + 4)? != central.need {
                return fail("local version needed differs");
            }
            if u16le(bytes, local + 6)? != central.flags
                || u16le(bytes, local + 8)? != central.method
            {
                return fail("local flags or method differ");
            }
            if u16le(bytes, local + 10)? != FIXED_TIME || u16le(bytes, local + 12)? != FIXED_DATE {
                return fail("local timestamp differs");
            }
            if u32le(bytes, local + 14)? != central.crc
                || u32le(bytes, local + 18)? != central.compressed
                || u32le(bytes, local + 22)? != central.size
            {
                return fail("local crc or sizes differ");
            }
            let name_len = usize::from(u16le(bytes, local + 26)?);
            if u16le(bytes, local + 28)? != 0 {
                return fail("local extra field");
            }
            let name_start = local + 30;
            let name_end = name_start.checked_add(name_len).ok_or(ZipError("offset"))?;
            if bytes.get(name_start..name_end) != Some(central.name.as_bytes()) {
                return fail("local name differs from the central name (cloaking)");
            }
            let data_end = name_end
                .checked_add(central.compressed as usize)
                .ok_or(ZipError("offset"))?;
            if data_end > cd_start {
                return fail("entry data runs into the central directory");
            }
            expect = data_end;
            total += u64::from(central.size);
            if total > MAX_TOTAL_BYTES {
                return fail("total size too large");
            }
            if central.method == 0 && central.compressed != central.size {
                return fail("stored entry sizes differ");
            }
            entries.push(Entry {
                name: central.name,
                method: central.method,
                crc: central.crc,
                compressed: central.compressed as usize,
                size: central.size as usize,
                data_start: name_end,
            });
        }
        if expect != cd_start {
            return fail("bytes between the last entry and the central directory");
        }
        Ok(Archive { bytes, entries })
    }

    /// Names in archive order.
    #[cfg(test)]
    pub fn names(&self) -> Vec<&'static str> {
        self.entries.iter().map(|entry| entry.name).collect()
    }

    fn entry(&self, name: &str) -> Result<&Entry> {
        self.entries
            .iter()
            .find(|entry| entry.name == name)
            .ok_or(ZipError("entry not found"))
    }

    /// Streams one entry into `sink`, enforcing the declared size exactly, the CRC
    /// and (for DEFLATE) that the compressed stream ends exactly where declared.
    /// The sink may already have received data when this fails: callers that write
    /// files must verify first ([`Archive::verify`]) and write into a scratch area.
    pub fn copy_to(&self, name: &str, sink: &mut impl Write) -> Result<()> {
        let entry = *self.entry(name)?;
        let raw = &self.bytes[entry.data_start..entry.data_start + entry.compressed];
        let mut crc = flate2::Crc::new();
        let mut total = 0usize;
        let mut buffer = vec![0u8; CHUNK];
        let mut write_chunk = |chunk: &[u8]| -> Result<()> {
            total += chunk.len();
            if total > entry.size {
                return fail("entry inflates beyond its declared size");
            }
            crc.update(chunk);
            sink.write_all(chunk).map_err(|_| ZipError("write failed"))
        };
        if entry.method == 0 {
            for chunk in raw.chunks(CHUNK) {
                write_chunk(chunk)?;
            }
        } else {
            let mut decoder = flate2::read::DeflateDecoder::new(raw);
            loop {
                let read = decoder
                    .read(&mut buffer)
                    .map_err(|_| ZipError("deflate stream is damaged"))?;
                if read == 0 {
                    break;
                }
                write_chunk(&buffer[..read])?;
            }
            if decoder.total_in() != raw.len() as u64 {
                return fail("compressed stream does not fill its declared length");
            }
        }
        if total != entry.size {
            return fail("entry size differs from its header");
        }
        if crc.sum() != entry.crc {
            return fail("crc mismatch");
        }
        Ok(())
    }

    /// Inflates and checks every entry with bounded memory and writes nothing.
    #[cfg(test)]
    pub fn verify(&self) -> Result<()> {
        for entry in &self.entries {
            self.copy_to(entry.name, &mut std::io::sink())?;
        }
        Ok(())
    }

    /// All-or-nothing: every entry fully verified, in memory, or an error and no data.
    pub fn read_all(&self) -> Result<Vec<(&'static str, Vec<u8>)>> {
        let mut out = Vec::with_capacity(self.entries.len());
        for entry in &self.entries {
            let mut data = Vec::with_capacity(entry.size.min(MAX_EXE_BYTES as usize));
            self.copy_to(entry.name, &mut data)?;
            out.push((entry.name, data));
        }
        out.sort_by_key(|(name, _)| ENTRY_NAMES.iter().position(|n| n == name));
        Ok(out)
    }
}

/// The verified content of a Portable package.
#[derive(Debug, PartialEq, Eq)]
pub struct PortablePackage {
    pub version: String,
    pub app: Vec<u8>,
    pub bridge: Vec<u8>,
    pub license: Vec<u8>,
    pub readme: Vec<u8>,
    pub marker: Vec<u8>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Reads, fully verifies and cross-checks a package: structure, CRCs and sizes, the
/// marker's strict syntax, its version against `expected_version`, and the size and
/// SHA-256 of both executables against the marker. Returns nothing on any failure.
pub fn read_package(bytes: &[u8], expected_version: &str) -> Result<PortablePackage> {
    let archive = Archive::parse(bytes)?;
    let mut files = archive.read_all()?.into_iter();
    let mut next = |name: &str| -> Result<Vec<u8>> {
        match files.next() {
            Some((got, data)) if got == name => Ok(data),
            _ => fail("package content order"),
        }
    };
    let (app, bridge, license, readme, marker_bytes) = (
        next(APP_EXE)?,
        next(BRIDGE_EXE)?,
        next("LICENSE")?,
        next("README.md")?,
        next(MARKER_FILE)?,
    );
    let marker = parse_marker(&marker_bytes).map_err(|_| ZipError("marker is not valid"))?;
    if marker.version != expected_version {
        return fail("marker version differs from the release version");
    }
    for (file, data) in [(&marker.app, &app), (&marker.bridge, &bridge)] {
        if file.size != data.len() as u64 || file.sha256 != sha256_hex(data) {
            return fail("marker does not match an executable");
        }
    }
    Ok(PortablePackage {
        version: marker.version,
        app,
        bridge,
        license,
        readme,
        marker: marker_bytes,
    })
}

#[cfg(test)]
mod tests;
