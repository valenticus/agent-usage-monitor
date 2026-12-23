# experiment/updater-minimal

## Final independent audit (2026-12-23): PASS WITH CONDITIONS
Commit, push and native CI (windows-x64, windows-packaging, macos-intel, macos-arm64) are allowed.
Merge, release, tags and package publishing are not. `rust.yml` does not run on push to
`experiment/**`; dispatch it on this branch. The open QA below is still required.

## CI run 51401585194 on a78eb12, and the fix
windows-x64 and windows-packaging passed. macos-intel was cancelled: no hosted runner took the job.
macos-arm64 failed one core test: the refactor had dropped the read-back hash of the part file in
`download_package`, so a same-user in-place rewrite during a download was published. Restored as in
5c1e389. Reproduced on Windows by temporarily allowing outside writes to the part file (reverted):
the test failed without the fix and passed with it; core tests, fmt and Windows and arm64 clippy pass.
UI tests never ran on macOS, because cargo stopped at the failed core tests. Targeted independent audit of
`download.rs` and `store.rs`: PASS. Commit, push and one new CI run are approved.
HEAD before this commit: a78eb12a97232b839e7e2743d2c567a14bf96897

## LOC (non-blank lines; baseline `feat/v0.6.0-optimization` 5c1e389)
| | Before | After |
|---|--:|--:|
| Updater production | 25406 | 13846 |
| Updater tests | 27056 | 11779 |
| All Rust production | 48120 | 36560 |
| All Rust tests | 42625 | 27347 |

## Done (2026-12-23, final audit fixes)
- macOS DMG TOCTOU: only a sealed private snapshot under `/private/tmp` is authorized and mounted
  (`with_authorized_dmg` in `macos_runtime.rs`). `hdiutil` takes a path, so protection against a
  same-user process is detection (ctime/inode seal, fail closed), not prevention.
- Windows static CRT ported from v0.5.1 (`.cargo/config.toml`, MSIX comments/docs).
- Version 0.6.0: both crates, `Cargo.lock`, Inno Setup default, portable ZIP example.

## Checks (Windows host)
- `clippy --workspace --all-targets -D warnings`: x86_64-pc-windows-msvc, x86_64-apple-darwin,
  aarch64-apple-darwin pass; `cargo fmt --check`, `git diff --check` pass.
- `cargo test -p agent-usage-monitor-ui version`: 7 passed.
- Release EXEs (app, claude-bridge): no VCRUNTIME/MSVCP/api-ms-win-crt imports.
- `build-msix.ps1 -ValidateManifestOnly`: pass.

## Mandatory QA still open (not verified)
- macOS (Intel and Apple Silicon): run `only_the_authorized_dmg_content_is_accepted` (never run yet);
  it also checks that renaming the folder moves its ctime on APFS and that `hdiutil attach` leaves
  the sealed snapshot unchanged.
- macOS: a real end-to-end update, including a quarantined DMG (quarantine copy is untested).
- Windows: clean machine without the Visual C++ Redistributable.

## Not covered
- A same-user process replacing the mounted volume or the extracted bundle in `.aum-<tx>`.

## Next
- At release time: README download links, Homebrew cask, `docs/release-notes/v0.6.0.md`.
- Run the native Windows QA (never run against the new architecture).

## Done (second pass)
- Unused import `UpdateConsent` in release builds removed (`main.rs`).
- `native-qa` adapted to the new updater files and versions 0.6.0 -> 0.6.1; all lab patches apply and
  the patched copy passes `cargo check --release`. Scripts parse in Windows PowerShell 5.1.

## Fixed finding
- A failure shown in the running session is written to `update-reported.json` again, only when the
  journal already has a final (or broken) verdict; an outcome without one is still told at the next
  start. Test `a_shown_failure_is_not_repeated_and_an_unshown_one_is_not_lost` covers the failure
  before the hand-over and the marking rules; the in-session verdict after the hand-over is covered
  only by native QA X1 (not run).

## Git state
HEAD before this commit: 5c1e389f332ffe46277288d664fcbe06447d8fe9
