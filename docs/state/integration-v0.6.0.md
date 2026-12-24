# State: integration/v0.6.0

Temporary branch for stage C (integration of v0.6.0). Merge into `main`, release, tags and package
publishing are not approved.

## Independent audit of integration/v0.6.0: PASS WITH CONDITIONS
Recorded on 2026-12-24 from the owner's message. The auditor's own list of conditions was not passed
to the implementing agent: the checklist below is assembled from `experiment-updater-minimal.md`,
`experiment-app-minimal.md` and the integration itself, not from the auditor's wording.

## Git state
- Base: `origin/main` 324de8d (v0.5.2).
- f43aa65: merge of `experiment/updater-minimal` 48c641c (includes base 5c1e389).
- f23961b: merge of `experiment/app-minimal` 3c8c57b (the audited code).
- HEAD before the state commit: f23961b30ff535f8bd632c79201ec4a3da81ea29.

## Conflict decisions
- Version 0.6.0 everywhere the two sides differed (0.5.2 vs 0.6.0); the Homebrew cask stays on the published 0.5.2.
- `update_service.rs`: the v0.5.2 `RecordingTransport` is gone (documents travel with `AuthorizedOffer::documents()`); the redirect-chain guarantee is now the core test `documents_behind_the_github_redirect_chain_reach_the_offer`.
- `main.rs`: `macos_recovery` stays removed; preview states use the app's `ENTRIES` table plus `FailedInstallLeftovers`, and `ALL` takes its length from the table.
- UI crate keeps `thiserror` (used by `update_helper/tx.rs`).

## Checks on the merged tree (2026-12-24, Windows laptop, before CI)
- `cargo fmt --check`, `git diff --check`: pass.
- Clippy `--all-targets -D warnings`: Windows, x86_64 and aarch64 macOS (also `macos-qa`): pass (cross-checks, not native macOS builds).
- `cargo test --workspace --locked` on Windows: core 318, UI 362 + 3 ignored, pass on the second run.
- Lab patch targets of `New-LabBuild.ps1`: 28 checked, none drifted (no lab build).

## Known unstable test
`codex::tests::cancellation_kills_child_and_returns_cancelled_error` failed in the first local run
(`mock app-server descendant did not start`, 40 s budget, while the workspace was still busy), then
passed 5/5 alone and in one full rerun. `codex.rs` is identical to 3c8c57b. The load explanation is
an inference, not a proven cause: the test stays unstable until it is shown otherwise. If it fails in
CI, keep the logs and do not rerun automatically.

## CI run 51569086169 on 8ecc02a (push, 2026-12-24): FAILED, not rerun
Logs: `C:\project\aum-ci-logs\51569086169` (on the Windows laptop, not in the repository).
`windows-x64` passed; the cancellation test did not fail. All three failures are in code that the merge
took unchanged from 3c8c57b:
- `windows-packaging`: `build.rs` no longer writes `aum-app.ico`, which `build-installer.ps1` (and
  `New-LabBuild.ps1` line 198) still require. The MSIX steps after it did not run.
- `macos-intel`, `macos-arm64`: `process_tools::tests::cli_resolution_uses_absolute_path_entries_only`
  expects `.exe`/`.cmd` resolution on every platform; the new resolver does that on Windows only.
- `macos-intel`, `macos-arm64`: `claude_socket::tests::deadlines_close_stalled_connections_and_bound_a_blocked_write`:
  `claude_ipc::serve_framed_snapshot` now writes a 0 byte to a stalled client after the deadline; before,
  the connection was dropped without a reply.
- Because cargo stopped at the core tests, UI tests and the release app were not run on macOS.

## Fixes after run 51569086169 (approved; not committed, no CI)
HEAD: 8ecc02a74974a7235462f8c21996e1e4e9c6a7f8, changes in the working tree only.
- `build.rs` writes `aum-app.ico` again (`AUM_ICON_PATH` stays removed: nothing reads it).
- IPC server semantics of 5c1e389 (`claude_ipc::Refusal`): the Windows pipe closes on a rejected
  frame without a reply, sends 0 after the 2 s deadline and 1 for a valid frame; the Darwin socket
  sends 0 for a rejected frame and closes a stalled client without a reply. 3c8c57b had made both send
  0 in both cases. The only difference from 5c1e389 on Windows: the 0 after the deadline is one
  non-blocking attempt (there it was an unbounded write).
- Audit history: an audit asked for a 0 on a rejected Windows frame as baseline behaviour. It had
  misread `result.is_err()` after `timeout().await`, which is true only on the deadline. A probe of the
  5c1e389 pipe server and a check of the source on GitHub confirmed it; the finding was withdrawn.
- The Windows pipe test is now `replies_are_ack_nothing_for_a_bad_frame_and_zero_for_a_stall` (empty
  size, oversized, bad JSON, stalled client, valid frame).
- Left as in 3c8c57b: the Windows client bounds the whole exchange by 2 s (before, only the wait for
  the reply).
- Resolver test split: `.exe`/`.cmd` expectations are Windows-only; a Unix test covers the plain name.

Checks after the final IPC version: core IPC and pipe tests 11 passed; the real-pipe tests 20 runs out of 20;
bridge process test 1 passed; UI `bridge` tests 8 passed; Clippy on Windows and both macOS targets
(also `macos-qa`); fmt. The Unix resolver test and the Darwin socket tests have not run (no macOS host).
The packaging run below was made before the last IPC edits (only the three `claude_*` core files changed
since) and was not repeated.

Packaging, clean target and output folders (`C:\project\aum-pkgcheck`), steps of the CI job:
MSIX manifest validation, portable ZIP and installer, portable ZIP strict check with 15 mutations,
MSIX from the same binaries, `Test-SilentUpdate.ps1`: pass.

`Test-SilentUpdate.ps1` (approved fix): its static check looked for `NextButton.Visible :=
WizardSilent;` twice, a line removed by the installer flash fix in 48c641c. It now checks both halves
of the rule: silent runs keep a zero-size Next on every page, and an interactive run does not hide
Next before Inno has skipped the Welcome page; no further assignment of Next visibility is allowed.
The check block passes on the current `.iss` and rejected 9 mutated copies (including be825dd with the
flash). Full run of the test: all checks pass.

Flash, lab-identity installer from the current `.iss`, frames read from its own window
(`C:\project\aum-pkgcheck\flash`): Ukrainian, English, Polish, Russian and the language-dialog
launch open on the license page, 0 Welcome frames; the be825dd control shows 3 Welcome frames.

Note: the `.iss` has had no UTF-8 byte-order mark since 823abc8 (v0.5.1; the merge kept that side of
`main`). With the local Inno Setup 6 the non-ASCII texts of all languages render correctly, so nothing
was changed. The CI runner's pinned 6.7.4 build was not checked visually.

LOC (non-blank; method as before): production Rust 34861 (app 20938, updater 13923), tests 26496
(app 14565, updater 11931), Slint 2512.

## Open checklist
No physical QA has run on the merged tree. PASS results recorded on the experiment branches are
for earlier builds and do not close any item here.

### CI
- [ ] Rust CI on the final SHA: `windows-x64`, `windows-packaging`, `macos-intel`, `macos-arm64`
      (the result is reported with the run, not in this file).

### Windows updater QA (native QA, lab identity, throw-away keys)
- [ ] Full native QA against the new architecture on a lab build of the merged tree: P1-P14, P1b,
      C1, C2, X1, X1R, I1, U1, N1, L1, K1, K2 and the other installer scenarios, themes, tray, toast.
      (On the updater branch, P1b, P2-P6, P8-P12, P14, N1 and most installer scenarios were not rerun
      after the last fixes, P13 last ran before the leftovers change, and most scenarios were not
      rerun after the process-ownership change in the harness.)
- [ ] X1: the in-session verdict after the hand-over (covered only by this scenario).
- [ ] P7 and an unlistable `_aum-update` (the latter has a unit test only).
- [ ] Known behaviour to accept or change: a failed Portable preparation reports foreign files
      whenever they are there, even if it failed for another reason.
- [ ] OneDrive folder (p13c).
- [ ] A really full disk.
- [ ] Logout / reboot.
- [ ] Clean machine without the Visual C++ Redistributable.

### Windows GUI and runtime QA
- [ ] Settings dragged between monitors with different DPI; `WM_DPICHANGED`, `WM_DISPLAYCHANGE`,
      `WM_SETTINGCHANGE`; manual size kept across close and reopen.
- [ ] Icons at each DPI.
- [ ] `WS_EX_NOACTIVATE` / `WS_EX_TOOLWINDOW`, Alt+Tab and taskbar behaviour under `WM_STYLECHANGING`.
- [ ] Real Explorer restart (`TaskbarCreated`).
- [ ] Sleep / resume (`WM_POWERBROADCAST`).
- [ ] Startup tray buffer (`MAX_PENDING_TRAY_EVENTS = 32`): early `TaskbarCreated` / `Resumed` are not
      dropped before `install_dispatcher`, and `Pointer` events stay out of the buffer.
- [ ] Rapid tray hover / leave / refresh hold.
- [ ] Lazy Settings; rapid login-item clicks.
- [ ] MSIX runtime, including `StartupTask`.

### Packaging
- [ ] `windows-packaging` artifacts installed and started on a real machine (EXE ZIP, installer, MSIX);
      CI builds them unsigned and does not prove runtime behaviour.
- [ ] macOS downloaded-app Gatekeeper behaviour.
- [ ] Developer ID signing, notarization and Store signing (manual, owner-approved).

### macOS (Intel and Apple Silicon)
- [ ] Native test execution (CI jobs cover the automated part): `macos_discovery` including
      `extension_pin_invalidates_cache_and_rejects_escape_or_non_executable`,
      `macos_appearance::observe_changes`, `macos_hover`,
      `macos_settings_fit_leaves_no_scroll_on_any_page_or_language`, `compact_settings_fit_every_language`,
      `MacosStartupState`, `only_the_authorized_dmg_content_is_accepted` (never run yet: folder rename
      moves ctime on APFS, `hdiutil attach` leaves the sealed snapshot unchanged).
- [ ] A real end-to-end update, including a quarantined DMG.
- [ ] GUI runtime on a Mac, including Apple Silicon: visible banners, real clicks, logout/login.
- [ ] Visual check (Light, Dark, High Contrast, Reduce Transparency) before any replacement of
      `sample_window_surface`; the current implementation is kept until then.

### TOCTOU boundaries (residual, to be accepted by the owner)
- [ ] `macos_discovery.rs::validate_candidate`: checks use one open descriptor, but the child is run by
      path (`Command::new`, `/usr/bin/codesign`); mitigated by directory trust, `FileIdentity` recheck
      and `codesign`.
- [ ] Updater DMG: `hdiutil` takes a path, so protection against a same-user process is detection
      (ctime/inode seal, fail closed), not prevention.
- [ ] A same-user process replacing the mounted volume or the extracted bundle in `.aum-<tx>` is not covered.

### Production benchmark
- [ ] Startup and idle measurement with pure release binaries (`debug_assertions = false`) on a clean
      host with production AUM stopped. The earlier figures used debug-assertion release builds of
      `experiment/app-minimal`, not the merged tree.

### Release time
- [ ] CHANGELOG entries, `docs/release-notes/v0.6.0.md`, README download links, Homebrew cask.

## Next actions
- Waiting for the owner: CI result review, then the open checklist. No merge, release or tags.
