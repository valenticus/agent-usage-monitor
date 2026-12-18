//! F9.5c tests: the 34 hostile fixtures of spike S3 as permanent regression tests,
//! a deterministic mutation test, limits, all-or-nothing behaviour, and real ZIPs from
//! `New-PortableZip.ps1` in Windows PowerShell 5.1 and pwsh 7.

use std::io::Write;

use super::*;

// ------------------------------------------------------------- raw ZIP builder

#[derive(Clone)]
struct Spec {
    name: Vec<u8>,
    data: Vec<u8>,
    method: u16,
    flags: u16,
    extra: Vec<u8>,
    made_by: u16,
    ext: u32,
    descriptor: bool,
    lname: Option<Vec<u8>>,
    csize_claim: Option<u32>,
    usize_claim: Option<u32>,
    crc_claim: Option<u32>,
    raw: Option<Vec<u8>>,
}

fn spec(name: &str, data: &[u8], method: u16) -> Spec {
    Spec {
        name: name.as_bytes().to_vec(),
        data: data.to_vec(),
        method,
        flags: 0x0800,
        extra: vec![],
        made_by: 0x0A14,
        ext: 0x20,
        descriptor: false,
        lname: None,
        csize_claim: None,
        usize_claim: None,
        crc_claim: None,
        raw: None,
    }
}

#[derive(Clone, Default)]
struct Pkg {
    specs: Vec<Spec>,
    eocd_comment: Vec<u8>,
    trailing: Vec<u8>,
    prefix: Vec<u8>,
    n_claim: Option<u16>,
    dup_lho: bool,
    gap: usize,
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

fn deflate(data: &[u8]) -> Vec<u8> {
    let mut encoder =
        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn build(p: &Pkg) -> Vec<u8> {
    let mut out = p.prefix.clone();
    let base = out.len();
    let mut central = Vec::new();
    let mut first_local = 0u32;
    for (i, s) in p.specs.iter().enumerate() {
        let comp = s.raw.clone().unwrap_or_else(|| {
            if s.method == 8 {
                deflate(&s.data)
            } else {
                s.data.clone()
            }
        });
        let crc = s.crc_claim.unwrap_or_else(|| crc32(&s.data));
        let cs = s.csize_claim.unwrap_or(comp.len() as u32);
        let us = s.usize_claim.unwrap_or(s.data.len() as u32);
        let local = if p.dup_lho && i == 1 {
            first_local
        } else {
            (out.len() - base) as u32
        };
        if i == 0 {
            first_local = local;
        }
        let flags = s.flags | if s.descriptor { 8 } else { 0 };
        if !(p.dup_lho && i == 1) {
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&flags.to_le_bytes());
            out.extend_from_slice(&s.method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0x21u16.to_le_bytes());
            let (lc, lcs, lus) = if s.descriptor {
                (0, 0, 0)
            } else {
                (crc, cs, us)
            };
            out.extend_from_slice(&lc.to_le_bytes());
            out.extend_from_slice(&lcs.to_le_bytes());
            out.extend_from_slice(&lus.to_le_bytes());
            let name = s.lname.clone().unwrap_or_else(|| s.name.clone());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&(s.extra.len() as u16).to_le_bytes());
            out.extend_from_slice(&name);
            out.extend_from_slice(&s.extra);
            out.extend_from_slice(&comp);
            if s.descriptor {
                out.extend_from_slice(&0x0807_4b50u32.to_le_bytes());
                out.extend_from_slice(&crc.to_le_bytes());
                out.extend_from_slice(&cs.to_le_bytes());
                out.extend_from_slice(&us.to_le_bytes());
            }
            out.extend(std::iter::repeat_n(0u8, p.gap));
        }
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&s.made_by.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&flags.to_le_bytes());
        central.extend_from_slice(&s.method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x21u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&cs.to_le_bytes());
        central.extend_from_slice(&us.to_le_bytes());
        central.extend_from_slice(&(s.name.len() as u16).to_le_bytes());
        central.extend_from_slice(&(s.extra.len() as u16).to_le_bytes());
        for _ in 0..3 {
            central.extend_from_slice(&0u16.to_le_bytes());
        }
        central.extend_from_slice(&s.ext.to_le_bytes());
        central.extend_from_slice(&local.to_le_bytes());
        central.extend_from_slice(&s.name);
        central.extend_from_slice(&s.extra);
    }
    let start = (out.len() - base) as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    let n = p.n_claim.unwrap_or(p.specs.len() as u16);
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&n.to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&(p.eocd_comment.len() as u16).to_le_bytes());
    out.extend_from_slice(&p.eocd_comment);
    out.extend_from_slice(&p.trailing);
    out
}

fn exe_bytes() -> Vec<u8> {
    (0..4000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect()
}

fn baseline() -> Pkg {
    let exe = exe_bytes();
    Pkg {
        specs: vec![
            spec(APP_EXE, &exe, 8),
            spec(BRIDGE_EXE, &exe[..1500], 8),
            spec("LICENSE", b"MIT License\nCopyright\n", 0),
            spec("README.md", b"# AUM\nportable\n", 8),
            spec(
                MARKER_FILE,
                br#"{"schema":1,"channel":"windows-portable","version":"0.5.0"}"#,
                0,
            ),
        ],
        ..Default::default()
    }
}

fn with(mut p: Pkg, i: usize, f: impl FnOnce(&mut Spec)) -> Pkg {
    f(&mut p.specs[i]);
    p
}

fn renamed(p: &Pkg, i: usize, name: &str) -> Pkg {
    with(p.clone(), i, |s| s.name = name.as_bytes().to_vec())
}

fn read(bytes: &[u8]) -> Result<Vec<(&'static str, Vec<u8>)>> {
    Archive::parse(bytes)?.read_all()
}

// ------------------------------------------------------------- the 34 fixtures

/// `(label, archive, expected reason fragments)`; an empty list means "must accept".
fn fixtures() -> Vec<(&'static str, Vec<u8>, Vec<&'static str>)> {
    let b = baseline();
    let mut v: Vec<(&'static str, Vec<u8>, Vec<&'static str>)> = Vec::new();
    v.push(("baseline (must accept)", build(&b), vec![]));
    for (label, name) in [
        ("zip-slip ../", "../evil.exe"),
        ("absolute C:\\", "C:\\evil.exe"),
        ("UNC", "\\\\host\\share\\x.exe"),
        ("backslash subdir", "sub\\agent-usage-monitor.exe"),
        ("alternate data stream", "README.md:evil"),
        ("trailing dot", "LICENSE."),
        ("device name CON", "CON"),
        ("case variant", "license"),
        ("entry beyond the list", "extra.exe"),
        ("directory-like name", "dir/"),
        ("NUL in name", "LICENSE\0x"),
    ] {
        v.push((
            label,
            build(&renamed(&b, 2, name)),
            vec!["not one of the five"],
        ));
    }
    v.push((
        "duplicate name",
        build(&renamed(&b, 3, "LICENSE")),
        vec!["duplicate name"],
    ));
    v.push((
        "symlink (unix mode)",
        build(&with(b.clone(), 3, |s| {
            s.made_by = 0x031E;
            s.ext = 0xA1FF_0000;
        })),
        vec!["symlink or special"],
    ));
    // The tightening found by the fuzz: the symlink bits count under ANY host byte.
    v.push((
        "symlink bits under an NTFS host byte",
        build(&with(b.clone(), 3, |s| s.ext = 0xA1FF_0020)),
        vec!["symlink or special"],
    ));
    v.push((
        "directory attribute",
        build(&with(b.clone(), 3, |s| s.ext = 0x10)),
        vec!["directory or reparse"],
    ));
    v.push((
        "reparse attribute",
        build(&with(b.clone(), 3, |s| s.ext = 0x420)),
        vec!["directory or reparse"],
    ));
    v.push((
        "encrypted flag",
        build(&with(b.clone(), 3, |s| s.flags |= 1)),
        vec!["flags"],
    ));
    v.push((
        "data descriptor",
        build(&with(b.clone(), 3, |s| s.descriptor = true)),
        vec!["flags"],
    ));
    v.push((
        "extra field present",
        build(&with(b.clone(), 3, |s| {
            s.extra = vec![0x0A, 0x00, 0x04, 0x00, 1, 2, 3, 4]
        })),
        vec!["extra field"],
    ));
    v.push((
        "unsupported method 14",
        build(&with(b.clone(), 3, |s| s.method = 14)),
        vec!["compression method"],
    ));
    v.push((
        "EOCD comment",
        build(&Pkg {
            eocd_comment: b"hello".to_vec(),
            ..b.clone()
        }),
        vec!["exact end"],
    ));
    v.push((
        "trailing garbage",
        build(&Pkg {
            trailing: vec![0xAA; 9],
            ..b.clone()
        }),
        vec!["exact end"],
    ));
    v.push((
        "prefix junk (polyglot)",
        build(&Pkg {
            prefix: vec![0x4D, 0x5A, 0x90, 0],
            ..b.clone()
        }),
        vec!["adjacent", "gap, overlap or prefix"],
    ));
    v.push((
        "gap between entries",
        build(&Pkg {
            gap: 3,
            ..b.clone()
        }),
        vec!["gap, overlap or prefix"],
    ));
    v.push((
        "overlapping entries (shared offset)",
        build(&Pkg {
            dup_lho: true,
            ..b.clone()
        }),
        vec!["gap, overlap or prefix"],
    ));
    v.push((
        "entry count claims 9",
        build(&Pkg {
            n_claim: Some(9),
            ..b.clone()
        }),
        vec!["not five"],
    ));
    v.push((
        "zip64 sentinel size",
        build(&with(b.clone(), 3, |s| s.usize_claim = Some(0xFFFF_FFFF))),
        vec!["zip64"],
    ));
    v.push((
        "wrong crc",
        build(&with(b.clone(), 3, |s| s.crc_claim = Some(1))),
        vec!["crc mismatch"],
    ));
    v.push((
        "claimed size smaller than the stream",
        build(&with(b.clone(), 0, |s| s.usize_claim = Some(10))),
        vec!["beyond its declared size"],
    ));
    v.push((
        "claimed csize beyond the file",
        build(&with(b.clone(), 2, |s| s.csize_claim = Some(900_000))),
        vec!["runs into the central directory"],
    ));
    v.push((
        "huge claimed usize, stored",
        build(&with(b.clone(), 2, |s| s.usize_claim = Some(0x7FFF_FFF0))),
        vec!["larger than its limit"],
    ));
    v.push((
        "cloaking: local name differs",
        build(&with(b.clone(), 3, |s| {
            s.lname = Some(APP_EXE.as_bytes().to_vec())
        })),
        vec!["cloaking"],
    ));
    let zeros = vec![0u8; 8 * 1024 * 1024];
    let mut bomb = b.clone();
    bomb.specs[3].raw = Some(deflate(&zeros));
    bomb.specs[3].data = zeros.clone();
    v.push((
        "bomb: 8 MiB of zeros, honest size",
        build(&bomb),
        vec!["larger than its limit"],
    ));
    let mut liar = bomb.clone();
    liar.specs[3].usize_claim = Some(10);
    liar.specs[3].crc_claim = Some(crc32(&zeros[..10]));
    v.push((
        "bomb: 8 MiB of zeros, claims 10 B",
        build(&liar),
        vec!["beyond its declared size"],
    ));
    v
}

#[test]
fn there_are_34_fixtures_and_each_is_rejected_for_its_reason() {
    let fixtures = fixtures();
    // 33 hostile fixtures of S3 plus the baseline, plus the one added by the fuzz tightening.
    assert_eq!(fixtures.len(), 35);
    for (label, bytes, reasons) in fixtures {
        let result = read(&bytes);
        if reasons.is_empty() {
            let files = result.unwrap_or_else(|e| panic!("{label}: {e}"));
            assert_eq!(
                files.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
                ENTRY_NAMES
            );
            continue;
        }
        let error = result.expect_err(label);
        assert!(
            reasons.iter().any(|r| error.0.contains(r)),
            "{label}: rejected for the wrong reason: {error}"
        );
    }
}

// ------------------------------------------------------------- mutation test

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

#[test]
fn deterministic_mutation_test_never_panics_and_never_returns_different_content() {
    let base = build(&baseline());
    let reference = read(&base).expect("baseline");
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let (mut accepted, mut rejected) = (0u32, 0u32);
    for _ in 0..40_000 {
        let mut m = base.clone();
        match rng.below(6) {
            0..=2 => {
                for _ in 0..1 + rng.below(3) {
                    let pos = if rng.below(2) == 0 {
                        rng.below(m.len().min(120))
                    } else {
                        m.len() - 1 - rng.below(m.len().min(300))
                    };
                    m[pos] = rng.next() as u8;
                }
            }
            3 => {
                let n = rng.below(m.len());
                m.truncate(n);
            }
            4 => {
                let at = rng.below(m.len());
                let l = 1 + rng.below(8);
                m.splice(at..at, std::iter::repeat_n(rng.next() as u8, l));
            }
            _ => {
                let at = rng.below(m.len());
                let l = (1 + rng.below(8)).min(m.len() - at);
                m.drain(at..at + l);
            }
        }
        match read(&m) {
            // A mutation of a byte nobody checks may still be accepted, but then the
            // verified content must be exactly the original.
            Ok(files) => {
                assert_eq!(
                    files, reference,
                    "an accepted mutant must carry identical content"
                );
                accepted += 1;
            }
            Err(_) => rejected += 1,
        }
    }
    assert!(
        rejected > accepted * 4,
        "the reader must reject almost every mutant ({accepted} accepted, {rejected} rejected)"
    );
}

#[test]
fn every_prefix_of_a_valid_archive_is_rejected() {
    let base = build(&baseline());
    for len in 0..base.len() {
        assert!(
            read(&base[..len]).is_err(),
            "prefix of {len} bytes was accepted"
        );
    }
}

#[test]
fn every_single_byte_change_in_the_headers_is_caught_or_harmless() {
    let base = build(&baseline());
    let reference = read(&base).unwrap();
    for at in 0..base.len() {
        for flip in [0x01u8, 0x80, 0xff] {
            let mut m = base.clone();
            m[at] ^= flip;
            if let Ok(files) = read(&m) {
                assert_eq!(
                    files, reference,
                    "byte {at} ^ {flip:#x} changed accepted content"
                );
            }
        }
    }
}

// ------------------------------------------------------------- limits and bounded work

#[derive(Default)]
struct Counting {
    written: usize,
    largest_write: usize,
}

impl Write for Counting {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.written += buf.len();
        self.largest_write = self.largest_write.max(buf.len());
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_decompression_bomb_stops_after_one_chunk_not_after_the_whole_stream() {
    let zeros = vec![0u8; 8 * 1024 * 1024];
    let mut liar = baseline();
    liar.specs[3].raw = Some(deflate(&zeros));
    liar.specs[3].data = zeros.clone();
    liar.specs[3].usize_claim = Some(10);
    liar.specs[3].crc_claim = Some(crc32(&zeros[..10]));
    let bytes = build(&liar);
    let archive = Archive::parse(&bytes).expect("the headers are consistent");
    let mut sink = Counting::default();
    let error = archive.copy_to("README.md", &mut sink).unwrap_err();
    assert!(error.0.contains("beyond its declared size"));
    assert!(
        sink.written <= CHUNK + 10,
        "inflated {} bytes before stopping",
        sink.written
    );
    assert!(
        sink.largest_write <= CHUNK,
        "one write must never exceed a chunk"
    );
}

#[test]
fn the_ratio_limit_applies_to_large_entries_only() {
    // 1 MiB of zeros compresses by far more than 200:1: refused by the header alone.
    let zeros = vec![0u8; 1024 * 1024];
    let mut p = baseline();
    p.specs[3].data = zeros.clone();
    p.specs[3].raw = Some(deflate(&zeros));
    let error = Archive::parse(&build(&p)).unwrap_err();
    assert!(error.0.contains("ratio"), "{error}");
    // A small, highly compressible text file is fine.
    let mut p = baseline();
    p.specs[3].data = vec![b'a'; 4000];
    assert!(read(&build(&p)).is_ok());
}

#[test]
fn archive_total_and_entry_limits_hold() {
    assert!(Archive::parse(&vec![0u8; MAX_ARCHIVE_BYTES + 1]).is_err());
    assert!(Archive::parse(&[]).is_err());
    assert!(Archive::parse(&[0u8; 21]).is_err());
    assert!(Archive::parse(&[0u8; 22]).is_err());
    // Each executable may be 32 MiB, text 1 MiB, the marker 4 KiB.
    let mut p = baseline();
    p.specs[4].usize_claim = Some(4097);
    assert!(Archive::parse(&build(&p)).unwrap_err().0.contains("limit"));
    let mut p = baseline();
    p.specs[2].usize_claim = Some(1024 * 1024 + 1);
    assert!(Archive::parse(&build(&p)).unwrap_err().0.contains("limit"));
}

#[test]
fn a_failing_entry_yields_no_data_at_all() {
    // The LAST entry is the damaged one: nothing of the first four may be returned.
    let b = with(baseline(), 4, |s| s.crc_claim = Some(7));
    let bytes = build(&b);
    let archive = Archive::parse(&bytes).expect("structure is fine");
    assert!(archive.verify().is_err());
    assert!(archive.read_all().is_err(), "all or nothing");
    assert!(read_package(&bytes, "0.5.0").is_err());
}

#[test]
fn the_reader_never_writes_to_the_file_system() {
    let source = include_str!("../portable_zip.rs");
    let production = source.split("#[cfg(test)]").next().unwrap();
    assert!(production.contains("#![forbid(unsafe_code)]"));
    for forbidden in [
        "std::fs",
        "File::",
        "OpenOptions",
        "create_dir",
        "remove_",
        "rename",
        "std::process",
    ] {
        assert!(
            !production.contains(forbidden),
            "the reader must not use {forbidden}"
        );
    }
}

#[test]
fn no_zip_crate_is_a_dependency() {
    for manifest in [
        include_str!("../../Cargo.toml"),
        include_str!("../../../Cargo.toml"),
        include_str!("../../../agent-monitor-core/Cargo.toml"),
    ] {
        assert!(
            !manifest.contains("zip ="),
            "the zip crate is not a production dependency"
        );
        assert!(!manifest.contains("zip="));
    }
    let ui = include_str!("../../Cargo.toml");
    assert!(ui.contains(
        "flate2 = { version = \"1.1\", default-features = false, features = [\"rust_backend\"] }"
    ));
    let workspace = include_str!("../../../Cargo.toml");
    assert!(
        workspace.contains("rust-version = \"1.85\""),
        "MSRV stays 1.85"
    );
}

// ------------------------------------------------------------- package level

fn marker_for(version: &str, app: &[u8], bridge: &[u8]) -> Vec<u8> {
    format!(
        "{{\"schema\":1,\"channel\":\"windows-portable\",\"version\":\"{version}\",\"files\":[{{\"name\":\"{APP_EXE}\",\"size\":{},\"sha256\":\"{}\"}},{{\"name\":\"{BRIDGE_EXE}\",\"size\":{},\"sha256\":\"{}\"}}]}}\n",
        app.len(),
        sha256_hex(app),
        bridge.len(),
        sha256_hex(bridge)
    )
    .into_bytes()
}

fn package(version: &str) -> Pkg {
    let (app, bridge) = (exe_bytes(), exe_bytes()[..1500].to_vec());
    let marker = marker_for(version, &app, &bridge);
    let mut p = baseline();
    p.specs[4] = spec(MARKER_FILE, &marker, 0);
    p
}

#[test]
fn a_consistent_package_is_read_and_cross_checked() {
    let bytes = build(&package("0.5.0"));
    let read = read_package(&bytes, "0.5.0").expect("valid package");
    assert_eq!(read.version, "0.5.0");
    assert_eq!(read.app, exe_bytes());
    assert_eq!(read.bridge, exe_bytes()[..1500]);
    assert!(read.license.starts_with(b"MIT"));
    assert_eq!(
        read_package(&bytes, "0.5.1").unwrap_err().0,
        "marker version differs from the release version"
    );
}

#[test]
fn a_marker_that_does_not_match_the_files_is_refused() {
    // Marker names other bytes than the archive carries.
    let mut p = package("0.5.0");
    let other = vec![9u8; 4000];
    p.specs[4] = spec(
        MARKER_FILE,
        &marker_for("0.5.0", &other, &exe_bytes()[..1500]),
        0,
    );
    assert_eq!(
        read_package(&build(&p), "0.5.0").unwrap_err().0,
        "marker does not match an executable"
    );
    // Marker that is not a marker.
    let mut p = package("0.5.0");
    p.specs[4] = spec(MARKER_FILE, b"{}", 0);
    assert_eq!(
        read_package(&build(&p), "0.5.0").unwrap_err().0,
        "marker is not valid"
    );
}

// ------------------------------------------------------------- real packager output

#[cfg(windows)]
mod real_packager {
    use super::*;
    use std::path::Path;
    use std::process::Command;

    fn run(shell: &str, script: &Path, stage: &Path, out: &Path) -> Option<bool> {
        let status = Command::new(shell)
            .args(["-NoProfile", "-NonInteractive", "-File"])
            .arg(script)
            .args(["-StageDirectory"])
            .arg(stage)
            .args(["-Version", "0.4.1", "-OutputZip"])
            .arg(out)
            .output();
        match status {
            Ok(output) => {
                if !output.status.success() {
                    panic!(
                        "{shell} failed: {}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
                Some(true)
            }
            Err(_) => None,
        }
    }

    #[test]
    fn zips_written_by_windows_powershell_5_1_and_pwsh_7_are_accepted() {
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packaging/windows/New-PortableZip.ps1");
        let temp = tempfile::tempdir().unwrap();
        let stage = temp.path().join("stage");
        std::fs::create_dir(&stage).unwrap();
        let (app, bridge) = (exe_bytes(), exe_bytes()[..1500].to_vec());
        std::fs::write(stage.join(APP_EXE), &app).unwrap();
        std::fs::write(stage.join(BRIDGE_EXE), &bridge).unwrap();
        std::fs::write(stage.join("LICENSE"), b"MIT License\r\nCopyright\r\n").unwrap();
        std::fs::write(stage.join("README.md"), "# AUM\nпортативна\n".as_bytes()).unwrap();
        let mut ran = 0;
        let mut zips = Vec::new();
        for (index, shell) in ["powershell.exe", "pwsh.exe"].into_iter().enumerate() {
            let zip = temp.path().join(format!("{index}.zip"));
            if run(shell, &script, &stage, &zip).is_some() {
                ran += 1;
                let bytes = std::fs::read(&zip).unwrap();
                let package =
                    read_package(&bytes, "0.4.1").unwrap_or_else(|e| panic!("{shell}: {e}"));
                assert_eq!(package.app, app, "{shell}");
                assert_eq!(package.bridge, bridge, "{shell}");
                assert_eq!(package.license, b"MIT License\r\nCopyright\r\n");
                let archive = Archive::parse(&bytes).unwrap();
                assert_eq!(archive.names(), ENTRY_NAMES, "{shell}: packager order");
                zips.push(bytes);
            } else {
                eprintln!("skipped: {shell} is not installed");
            }
        }
        if std::env::var_os("GITHUB_ACTIONS").is_some() {
            assert_eq!(ran, 2, "CI has both Windows PowerShell 5.1 and pwsh 7");
        }
        assert!(
            ran >= 1,
            "at least one PowerShell must be available on Windows"
        );
        // A mutated real package is rejected like any other.
        for bytes in zips {
            let mut broken = bytes.clone();
            let last = broken.len() - 1;
            broken[last / 2] ^= 0x55;
            assert!(read_package(&broken, "0.4.1").is_err());
        }
    }
}

// ------------------------------------------------------------- differential corpus (manual)

/// Writes the fixtures and a deterministic mutant corpus plus `verdicts.tsv`
/// (`file<TAB>accept|reject<TAB>sha256 of "name:sha256(content);" lines`) into the folder
/// named by `AUM_ZIP_CORPUS`, for the TEMPORARY external oracles (`zip 9.9.0` in a scratch
/// crate, .NET `ZipArchive` in PowerShell) described in docs/f9-5c-zip-reader.md. Nothing
/// of this ships; it never runs in CI.
#[test]
#[ignore = "manual: writes a corpus for the external differential oracles"]
fn write_differential_corpus() {
    let dir =
        std::path::PathBuf::from(std::env::var("AUM_ZIP_CORPUS").expect("set AUM_ZIP_CORPUS"));
    std::fs::create_dir_all(&dir).unwrap();
    let digest = |files: &[(&'static str, Vec<u8>)]| {
        let mut lines: Vec<String> = files
            .iter()
            .map(|(name, data)| format!("{name}:{};", sha256_hex(data)))
            .collect();
        lines.sort();
        sha256_hex(lines.join("\n").as_bytes())
    };
    let mut verdicts = String::new();
    let mut record = |name: String, bytes: &[u8]| {
        std::fs::write(dir.join(&name), bytes).unwrap();
        let verdict = match read(bytes) {
            Ok(files) => format!("accept\t{}", digest(&files)),
            Err(_) => "reject\t-".to_string(),
        };
        verdicts.push_str(&format!("{name}\t{verdict}\n"));
    };
    for (index, (_, bytes, _)) in fixtures().iter().enumerate() {
        record(format!("fixture-{index:02}.zip"), bytes);
    }
    let base = build(&package("0.5.0"));
    record("package.zip".into(), &base);
    let mut rng = Rng(0xC0FF_EE00_1234_5678);
    for index in 0..8000 {
        let mut m = base.clone();
        match rng.below(6) {
            0..=2 => {
                for _ in 0..1 + rng.below(3) {
                    let pos = if rng.below(2) == 0 {
                        rng.below(m.len().min(120))
                    } else {
                        m.len() - 1 - rng.below(m.len().min(300))
                    };
                    m[pos] = rng.next() as u8;
                }
            }
            3 => {
                let n = rng.below(m.len());
                m.truncate(n);
            }
            4 => {
                let at = rng.below(m.len());
                let l = 1 + rng.below(8);
                m.splice(at..at, std::iter::repeat_n(rng.next() as u8, l));
            }
            _ => {
                let at = rng.below(m.len());
                let l = (1 + rng.below(8)).min(m.len() - at);
                m.drain(at..at + l);
            }
        }
        record(format!("mutant-{index:05}.zip"), &m);
    }
    std::fs::write(dir.join("verdicts.tsv"), verdicts).unwrap();
}
