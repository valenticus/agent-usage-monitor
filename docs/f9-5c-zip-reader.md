# F9.5c: strict Portable ZIP reader

Status: **implemented, awaiting acceptance.** F9.5d (extraction to the update area, swap, hand-over) is not started.
Unchanged: `APP_UPDATES_ENABLED=false`, every installer adapter inactive, empty production anchors, version
0.4.1, MSRV 1.85, F9.2 core, journal, helper and the approved UI. Decision DP-2 of F9.5a: an in-tree strict
reader on the existing `flate2`; the `zip` crate is not a production dependency.

## What was built

`rust/agent-monitor-ui/src/portable_zip.rs` (`#![forbid(unsafe_code)]`, no file or process API at all):

| Rule | Enforcement |
| --- | --- |
| One shape only | exactly the five names `agent-usage-monitor.exe`, `agent-usage-monitor-claude-bridge.exe`, `LICENSE`, `README.md`, `aum-portable.json`, exact and case-sensitive, each once; any other entry (path traversal, absolute, UNC, `\`, `:stream`, device names, directories, NUL, case variants) fails the name check |
| No exotic ZIP | STORE or DEFLATE; no encryption, data descriptor, extra field, entry or archive comment, ZIP64, multi-disk, internal attributes; flags 0 or the UTF-8 bit only |
| No links | directory and reparse DOS attributes refused; the Unix mode in the high attribute word is inspected under **any** host byte (symlink and special file types, setuid/setgid); this is the tightening found by the S3 fuzz |
| Header consistency | every local header must equal its central record: version needed, flags, method, DOS time and date (the fixed epoch the packager writes), CRC, both sizes, name length, name bytes (cloaking), no local extra field |
| Boundaries | end record exactly at the end (no comment, no trailing or prefix data), central directory adjacent to it and fully consumed, local entries contiguous from offset 0 to the central directory (no gap, overlap, shared offset) |
| Limits | archive 64 MiB; executables 32 MiB, text 1 MiB, marker 4 KiB each; total 64 MiB; expansion ratio at most 200:1 for entries over 64 KiB. Declared values are checked **before** inflating; while inflating the stream is cut at the declared size (a bomb that lies stops after one 64 KiB chunk), memory is one chunk plus the caller's sink |
| Integrity | CRC-32 (`flate2::Crc`), exact size, and the DEFLATE stream must end exactly at the declared compressed length |
| All or nothing | `read_all` / `read_package` return data only when every entry verified; `verify` streams with bounded memory and writes nothing. The reader never writes a file, so an invalid archive cannot leave partial output or touch the live installation. F9.5d must call `verify` before it extracts into a scratch area |
| Package level | `read_package(bytes, version)` also parses the marker strictly (`portable_channel::parse_marker`), compares its version with the release version and its size and SHA-256 with both executables |

The marker and its hashes remain provenance evidence. The package is authorized by the signed manifest (F9.2),
verified over the whole ZIP before this reader sees a byte.

`flate2` is already in `Cargo.lock` (PNG stack). The only lock change is the new dependency edge of the UI crate
(`flate2 = { version = "1.1", default-features = false, features = ["rust_backend"] }`); no crate is added, no
feature that was not already enabled, MSRV stays 1.85. A test guards that no `zip` dependency and no
MSRV change appear.

## Tests (all permanent, in `portable_zip/tests.rs`)

* The 34 S3 fixtures (baseline and 33 hostile) plus one added by the tightening (symlink bits under an NTFS host
  byte): every hostile one is checked against the **reason** it must be rejected for, not only "rejected".
* Deterministic mutation test: 40,000 xorshift mutants of a valid archive; no panic, every accepted mutant yields
  exactly the original content, at least four of five rejected; every prefix of a valid archive rejected; every
  single-byte change (three flips at every offset) caught or harmless.
* Bomb tests: an 8 MiB zero stream that lies about its size stops within one chunk; ratio limit; entry and total
  limits; all-or-nothing (damage in the last entry yields no data at all).
* Package tests: marker version, hashes and syntax cross-checks.
* Real packager output: `New-PortableZip.ps1` is run under Windows PowerShell 5.1 **and** pwsh 7 on Windows
  (CI asserts both are present) and the produced ZIPs are read and then mutated.
* Source guards: no file-system or process API in the reader, `forbid(unsafe_code)`, no `zip` crate, MSRV 1.85.

## Independent differential check (temporary external oracles)

Corpus: 35 fixtures, a real-shaped package and 8,000 deterministic mutants (8,036 files); production accepted 12
(baseline, package and harmless mutants of unchecked bytes), rejected 8,024.

| Oracle | Both accept | Both reject | Only oracle accepts (production stricter) | Only production accepts | Different content |
| --- | --- | --- | --- | --- | --- |
| `zip 9.9.0` (library wrapper) | 12 | 7,420 | 604 | 0 | 0 |
| .NET Framework 4 (Windows PowerShell 5.1) | 12 | 3,319 | 4,705 | 0 | 0 |
| .NET 11 (pwsh 7.7) | 12 | 3,792 | 4,232 | 0 | 0 |

Whatever the production reader accepts, all three oracles accept with identical content; everything else the
oracles accept is something this reader deliberately refuses. The oracles were a one-off comparison; their
sources and the corpus writer were removed afterwards and remain in git history (last present in `7dd38b3`).

## Not covered here (later sub-steps)

Extraction to disk, the update folder, the swap, hand-over, health check and rollback (F9.5d to F9.5f); real
removable and network media; the Apple targets are not affected (the module is platform independent and is
compiled and tested by the macOS CI jobs).
