# experiment/updater-minimal

## Independent audit of the changes against be825dd (2026-12-23): PASS WITH CONDITIONS
Audited: `changes-since-be825dd.patch` (SHA-256 `3AA0839A4F11A1CB589464803F977F3B66C5749B621CE1EC5B7A32D94EA104F6`);
the commit holds that content plus this state file update. Commit and push are approved; merge is not.
The auditor's own list of conditions was not passed to the implementing agent: the open items below are
the ones recorded in the audit package (`C:\aumlab-be825dd\audit\REPORT.md`), not the auditor's wording.

Open:
- Waiting for Antigravity to finish its work (owner's note). Do not touch `experiment/app-minimal`.
- Native CI has not run on this commit (last run: 51418339690 on be825dd, 4/4 passed).
- Not rerun after these changes: P1b, P2-P6, P8-P12, P14, N1 and the installer scenarios other than K1,
  K2, I1, U1, X1, X1R, C1. P13 last ran before the leftovers change.
- Unlistable `_aum-update`: unit test only. macOS tests and x86_64-apple-darwin Clippy not run.
- Not verified: OneDrive, a really full disk, logout/reboot, a clean machine without VC++.
- A failed Portable preparation reports foreign files whenever they are there, even if it failed for
  another reason.

## Earlier independent audit (2026-12-23, before a78eb12): PASS WITH CONDITIONS
Commit, push and native CI (windows-x64, windows-packaging, macos-intel, macos-arm64) are allowed.
Merge, release, tags and package publishing are not. `rust.yml` does not run on push to
`experiment/**`; dispatch it on this branch. The open QA below is still required.

## Native Windows QA on be825dd (2026-12-23, lab identity, throw-away keys)
Evidence: `C:\aumlab-be825dd` (`evidence`, `ui-qa`, `flash`). Two product failures (both fixed since):
- **P13-long: FAIL, then fixed.** `rename_no_replace` / `rename_held` in `win_fs.rs` passed
  paths over 260 characters to Win32 without `\\?\`. Reparse checks are unchanged. Test
  `renames_work_beyond_max_path_and_keep_their_checks` fails without the fix. Lab rerun: PASS (p13a, p13b).
- **P7: FAIL, then fixed.** A failed Portable preparation with foreign entries in
  `_aum-update` shows its own message (`Failure::ForeignLeftovers`, four languages) naming the folder;
  nothing foreign is touched.
- **Unlistable `_aum-update`.** `leftovers()` returns `Unreadable` (never `Clean`) when the
  folder exists and cannot be listed, including a file in its place and a junction that leads nowhere;
  the preparation is then `Unconfirmed`. Covered by a unit test, not by a physical scenario.

### Harness fixes now in the repository
Window handle in `Wizard-Step.ps1`; `Update-Dir` and a PID-scoped tray window in `Run-UiQa.ps1`, toast
frames limited to the bottom-right corner; providers disabled in lab settings and `CODEX_HOME` /
`CLAUDE_CONFIG_DIR` isolated; own Claude pipe name; `Lab.ps1` no longer deletes `%TEMP%\is-*.tmp`;
`ScenariosExtra.ps1` (c1, c2, x1r); lab root from `AUM_LAB_ROOT` (default `C:\aumlab`); P7 now requires
the new message.

Verified with the repository harness on rebuilt lab packages: P7, C1, C2, X1, X1R, I1, U1, themes, tray
PASS; toast SENT, banner seen in the frames. The other scenarios were not rerun. UI crate tests 365
passed (3 ignored); Clippy (Windows and aarch64-apple-darwin) and fmt pass.

**Process ownership (later):** `Lab-Tree.ps1` replaces the `is-*.tmp` / uninstaller-path
searches in `Wizard-Step.ps1`, K1, `Wizard-Window`, `Drive-Wizard` and `Stop-Lab`: only the tree of a
process the harness started, or of the Setup its confirmed helper launched, is clicked or stopped;
unconfirmed ownership stops the scenario; a covered control is never clicked. `Test-LabTree.ps1`
(test processes only) passes 27/27. The `%TEMP%\is-*\AUMLab*` pattern of `Lab-Processes` is removed too.
K1, I1 and U1 were rerun on the built lab packages: the first run showed two harness defects (K1 missed a
silent Setup because WMI snapshots were too slow; I1 waited for timeouts because the app that Setup starts
joined the tree); both fixed, then K1, I1 and U1 PASS. K2 then PASS, with new checks that the Setup tree
hung under the killed helper and none of it outlived the helper. The other scenarios were not rerun after
the ownership change. P1 (successful Portable update 0.6.0 -> 0.6.1, file integrity, health report and
a second start, now always checked) PASS on the current build. Audit package: `C:\aumlab-be825dd\audit` (patch against be825dd and report).
Not verified: OneDrive folder (p13c), a really full disk, logout/reboot, a clean machine without VC++.

## Installer flash
`AgentUsageMonitor.iss`: Next stays visible until Inno has skipped the disabled Welcome page, so the
window first appears on the styled license page. Checked: frames before/after, language-dialog launch,
silent update (N1), I1, U1, L1 and the `installer_migration` tests.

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
| | Baseline | a78eb12 | After the audited changes |
|---|--:|--:|--:|
| Updater production | 25406 | 13846 | 13923 |
| Updater tests | 27056 | 11779 | 11886 |
| All Rust production | 48120 | 36560 | 36637 |
| All Rust tests | 42625 | 27347 | 27461 |

Rust only; PowerShell harness, Inno script and Slint are not in these numbers.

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
HEAD before this commit: be825dd1c6e9acd913e03e00f6e09c6aeaaad937
