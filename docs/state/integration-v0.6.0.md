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
- HEAD before the D1-D3 fix commit: 00a463a5846e270167bae9857a300cb1d95f9e0e.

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

## Fixes after run 51569086169 (audit PASS)
Committed and pushed as 00a463a5846e270167bae9857a300cb1d95f9e0e (signed) on top of 8ecc02a.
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
(also `macos-qa`); fmt. The Unix resolver test and the Darwin socket tests ran later in CI run 51597946169.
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

## Physical Windows QA of 00a463a (2026-12-24): FAIL
Full report (local, not in git): `C:\project\aum-qa-v060\REPORT.md`. Lab identity, throw-away keys;
production AUM unchanged. No production code changed.
- On 00a463a: D1 (OneDrive sets ReadOnly on folders, `_aum-update` stays and blocks the next
  update; same in v0.5.2), D2 (helper/Setup killed while Inno rewrites the uninstall key: AUM never
  opens again; regression against v0.5.2 by code reading), D3 (one failed OneDrive preparation,
  not reproduced, reason discarded).
- Observations: the CLI bridge status line is always Ukrainian (also in `main`); Settings switches
  have no accessible name.
- Passed: all other installer and Portable scenarios, installer flash (4 languages and the language
  dialog), CI package checks, languages, themes, resize, autostart toggle, toast, CLI bridge,
  synthetic TaskbarCreated / resume / hover.

## Fixes for D1, D2, D3 (2026-12-24, approved)
- D1: `remove_own_empty_dir` clears ReadOnly only on an empty, real updater folder after Windows
  refused to remove it; junction/reparse checks unchanged.
- D2: `recovery_layout` uses the live `InstallLocation`, else the verified backup of the current
  transaction. Impossible recovery is marked broken before any helper starts; an unreadable
  registry concludes nothing.
- D3: the exact reason goes to `update\update-last-error.txt` (one bounded line). No behaviour change.
- Checks: 717 tests pass (3 ignored), fmt, clippy for Windows and both macOS targets. Native macOS
  tests not run (Windows-only files changed).
- Physical (lab builds of this tree): P13c in OneDrive 13/13 pass; D2 recovery 2/2 pass; D2 with a
  destroyed backup passes (no loop, error shown). Other physical scenarios not rerun.
- LOC: updater production 14140 (+217), updater tests 12355 (+424); app unchanged.
- Open: after an impossible recovery the journal stays `installing`, so later in-app updates do not
  start until it is removed (same as other broken recoveries before this change). Leftovers of a
  0.5.2 helper are covered by a test only, not by a real 0.5.2 update.

## Audit conditions on D1-D3 (Antigravity: PASS WITH CONDITIONS), fixed
- Live `InstallLocation` is used only when it is a real, link-free folder holding the application;
  otherwise the verified backup of this transaction (also used when the executable is missing and
  one file there is identical to the backup).
- Portable and backup read errors: only answers about the object itself mark recovery broken;
  others are retried at the next start and no helper is started.
- D3: more reasons recorded; a linked `_aum-update` is neither listed nor removed.
- ReadOnly folders are removed through one verified handle held without delete sharing.
- Journal is never removed automatically.
- Checks: 726 tests pass (3 ignored), fmt, clippy for Windows and both macOS targets; each fix
  disabled in turn fails its tests. 40/40 removals in an OneDrive temp folder.
- Physical retest on this tree (lab 0.6.0/0.6.1/0.6.2), 35 runs PASS: OneDrive two-update chains 5/5
  and P13c 13/13; installer interruption 9/9 (InstallLocation missing or damaged, no executable,
  damaged/removed/busy backup, K1, K2); Portable 8/8 (busy sidecar, P1, P2-installing,
  P2-installed, P6, P7, N1 sidecar). No helper loop. Production unchanged.
- Not rerun: L1, X1, N1 trust variants, P1b-P5, P8-P12, P14, live 0.5.2 to 0.6.0. Missing
  executable was simulated and its recovery started by hand.
- LOC: updater production 14351, updater tests 12704.
- Auditor patch: `C:\project\aum-audit\integration-v0.6.0-audit-fixes-retested-on-00a463a.patch`.
- Limits: with helper and Setup both dead and no executable, nothing starts recovery; a live
  `InstallLocation` of another folder holding the application still wins; an apply-stage failure
  reason is not recorded.

## Final audit of the D1-D3 fixes: PASS (Antigravity)
Recorded on 2026-12-24 from the owner's message. Audited patch:
`integration-v0.6.0-audit-fixes-retested-on-00a463a.patch`, SHA-256
`BD1A77F87BD770D9AB985D216CFA370C444BD99FEE72F3F39B394863B98F53AE`; the tree matched it
byte for byte before this entry was added. The owner approved a signed commit, a push and the
automatic CI. CI for this commit is not recorded here: see the run of the commit on GitHub.

## macOS QA of 0e2310e and the swap fix (2026-12-25, Intel, macOS 15.8.1)
Full report (outside the repository): `~/Documents/AUM-QA/v0.6.0/final-0e2310e/REPORT.md`.
- Blocker found on 0e2310e: every in-app update from 0.6.0 ended `rolled_back install` (3/3).
  `volume_supports_swap` read the `fgetattrlist` reply into 32 bytes and took the reply length for a
  capability word, so it refused every volume. CI did not exercise a real swap. ARM64 runs the same code.
- Fix: the v0.5.2 reading again (length
  check, words 2 and 6, a read error is reported as such), parser split into `swap_supported`. The
  swap call, the same-volume check and the refusal of an unsupported volume are unchanged.
- Tests: `swap_capability_is_read_from_the_interfaces_words`, `atomic_swap_exchanges_bundles_on_apfs`
  (real exchange and exchange back; it failed before the fix).
- Checks on the Mac: fmt, `clippy -D warnings` (also `macos-qa`), `cargo test --workspace --locked`
  (core 329, UI 401 + 2 ignored, bridge 15, others 6 + 1 ignored), F9.6 harness, packaging tests: pass. `macos-qa`
  UI tests: 400 pass, 1 fails: `app_updates_run_only_for_channels_that_may_contact_the_release_server`
  expects QA isolation to disable updates, which the feature deliberately enables (`main.rs` untouched;
  CI does not test with this feature). aarch64 was not compiled (no target installed).
- Physical, QA builds 0.6.0/0.6.1/0.6.2 with the fix, throw-away keys, local feed: 0.6.0 -> 0.6.1 ->
  0.6.2; health timeout rollback; helper killed before the swap (the next start resumes the install),
  after the swap (new app finalizes) and during rollback (next start finishes it). A later update
  succeeded after the rollback and after the interruptions before the swap and during rollback. All PASS.
- Correction: the first QA pass reported "rolled back" for a helper killed before the swap; that was the
  resumed install failing on the blocker.
- LOC (non-blank): +18 production, +77 tests, all updater. Updater 14381 production and 12821 tests;
  total Rust 35319 production (app 20938) and 27386 tests (app 14565).
- Audit patch: `aum-v0.6.0-macos-swap-fix-on-0e2310e.patch` next to the report (code and tests only),
  SHA-256 `5121dfc3f0251edc81db00f82ae31bd82d1442993d9975f53c11f59684dc812c`.
- Not fixed by the owner's decision: Settings has no minimum height on macOS; High Contrast Dark
  contrast 2.28:1 (both also in 0.5.2).
- Not verified: physical ARM64, Developer ID/notarization, browser-download Gatekeeper, autostart
  (needs the production bundle ID), logout/login, several displays, admin-owned install, Homebrew.

## Independent audit of the macOS swap fix: PASS (2026-12-25)
Recorded from the owner's message. Audited patch: SHA-256
`5121dfc3f0251edc81db00f82ae31bd82d1442993d9975f53c11f59684dc812c`; `macos_runtime.rs` still matches
it byte for byte.
- After the audit, approved by the owner, tests only: the `macos-qa` failure above is fixed by making
  `app_updates_run_only_for_channels_that_may_contact_the_release_server` expect the service in QA
  isolation when the feature is on. Production logic unchanged. The test passes with and without the
  feature; fmt, `git diff --check`, `clippy -D warnings` (both ways) pass. No physical QA rerun.
- LOC (non-blank): this test change +7 app tests. Updater 14381 production and 12821 tests; total
  Rust 35319 production (app 20938) and 27393 tests (app 14572).
- HEAD before the swap fix commit: 0e2310e1c2643ff6d827d09d21d90177d96b9b93. The owner approved a
  signed commit and a push, with no merge and no release. CI for this commit is not recorded here: see
  the run of the commit on GitHub.

## Release risk: updating from macOS v0.5.x (S1, open)
During an upgrade the helper of the **installed old version** runs, and the parent waits 15 s for it
to report ready (`HELPER_READY_WAIT`, the same in v0.5.0 and v0.5.2). Released builds cannot be fixed.

R2 physical session, 2026-12-19, Intel MacBookPro12,1, QA-0.5.0 (tag plus test trust root) to QA-0.6.0
built from 5c1e389:
- Run 1: **FAIL**, readiness timed out at 15020 ms (steps not timed).
- Run 2 (QA-0.5.0 with diagnostic logging): **FAIL**, timed out at 15003 ms.
  `MacChannelOps::for_forward_handoff` alone took 11574 ms; which inner call dominates is unknown.
  It re-verifies the staged bundle and DMG, so the cost depends on the 0.6.0 package and the machine.
- Both failed safely: journal `failed`/`prepare`, the old version unchanged, the UI said the previous
  version was restored.
- Between the two, one targeted retry was BLOCKED before S1 (`hdiutil create` waiting on DiskImages).

2026-12-25, same model, QA-0.5.2 to the unfixed 0.6.0: passed, helper ready in 3164 and 3703 ms. Why
the timings differ is not established, so the risk stays open. Mitigation: the v0.6.0 release notes
tell macOS users to install the official DMG by hand if the in-app update fails.

Scenarios of the R2 protocol and what covers them:
- **Not run:** S1a (install under an administrator-owned folder), S3 (0.5.x helper dies before the
  swap), S5 (orphaned `ditto`), S6 (renamed transaction folder), S7 (published binary).
- **Partly, on 2026-12-25 with QA-0.5.2:** S4, health-timeout rollback to 0.5.2 restored the files,
  but the restored app was not relaunched (seen once, not repeated). S2 was run with the 0.6.0 helper
  only, after the swap fix.
- A real update from the published 0.5.x binaries can only be seen after the release: they do not
  accept a test feed.
- The protocol (`docs/qa/r2-intel-physical-qa-protocol.md`) predates the merged updater: its QA hooks
  `aum-qa-suppress-health` and `aum-qa-crash-helper-before-install` exist in v0.5.x only.
- Evidence (outside the repository): `~/Documents/AUM-QA/v0.6.0/r2-physical-qa-report.md`,
  `r2-qa-evidence/`, `r2-readiness-20261219/`. The uncommitted 2026-12-19/23 edits of the two
  `feat/v0.6.0-optimization` documents are archived in
  `uncommitted-docs-feat-v0.6.0-optimization-2026-12-25/` (patches, copies, `SHA256SUMS`).

## Open checklist
Items not ticked were not verified physically on the merged tree; PASS results from the experiment
branches are for earlier builds and do not close them.

### CI
- [x] Final integration CI on 5a0295fe2fd9e317644d27b86e6427e7bd22a2df: run 51819532003, first attempt,
      `windows-x64`, `windows-packaging`, `macos-intel`, `macos-arm64` all pass (read 2026-12-25).
- [x] Rust CI on 00a463a: `windows-x64`, `windows-packaging`, `macos-intel`, `macos-arm64` all pass
      (https://github.com/valenticus/agent-usage-monitor/actions/runs/51597946169, first attempt).
      The cancellation test passed on every platform that ran it.

### Windows updater QA (native QA, lab identity, throw-away keys)
- [x] Full native QA on the merged tree, lab identity: the whole updater matrix passed on the b7d8766 code
      (audit retest plus the second pass below), themes, tray and toast included.
- [x] Live update 0.5.2 (built from tag `v0.5.2`) -> 0.6.0 -> 0.6.1, installer and Portable, rollback to
      0.5.2, and the 0.6.0 wizard over a used 0.5.2. Lab keys and local feed only.
- [x] X1: the in-session verdict after the hand-over (covered only by this scenario).
- [x] P7 and an unlistable `_aum-update` (P7U: nothing changed, foreign file intact).
- [ ] Known behaviour to accept or change: a failed Portable preparation reports foreign files
      whenever they are there, even if it failed for another reason.
- [x] OneDrive folder (p13c): 13/13 and two-update chains 5/5 after the
      audit fixes (failed on 00a463a). D3 not reproduced.
- [ ] A really full disk.
- [ ] Logout / reboot.
- [ ] Clean machine without the Visual C++ Redistributable.

### Windows GUI and runtime QA
- [ ] Settings dragged between monitors with different DPI; `WM_DPICHANGED`, `WM_DISPLAYCHANGE`,
      `WM_SETTINGCHANGE`; manual size kept across close and reopen.
- [ ] Icons at each DPI.
- [ ] `WS_EX_NOACTIVATE` / `WS_EX_TOOLWINDOW`, Alt+Tab and taskbar behaviour under `WM_STYLECHANGING`.
- [x] Real Explorer restart (`TaskbarCreated`), owner-approved, 2026-12-25 (restarted twice): icon back
      in about 3 s, same process, one instance; real hover on the restored icon 3/3 (control 3/3).
- [x] Sleep / resume, owner-driven, 2026-12-25, about 12 min, S0 Modern Standby only (the machine has no
      S3): same process, one instance, icon, real hover 3/3, data kept (shown as stale) and new
      status-line data accepted, menu Refresh hold, Settings, update check and a full update
      0.6.0 -> 0.6.1 after the wake. Delivery of `WM_POWERBROADCAST` itself is not observable from outside.
- [ ] Startup tray buffer (`MAX_PENDING_TRAY_EVENTS = 32`): early `TaskbarCreated` / `Resumed` are not
      dropped before `install_dispatcher`, and `Pointer` events stay out of the buffer. (A burst of 100
      tray events right after the window appeared was survived 5/5; the pre-UI buffer itself cannot be
      observed from outside, so this stays covered by unit tests only.)
- [x] Rapid tray hover / leave / refresh hold (real cursor hover, menu refresh, 5 s hold).
- [x] Lazy Settings; rapid login-item clicks.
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
      `MacosStartupState`.
- [x] `only_the_authorized_dmg_content_is_accepted` (and `atomic_swap_exchanges_bundles_on_apfs`)
      passed on Intel and Apple Silicon runners in CI run 51819532003 (job logs read 2026-12-25). This
      is an automated test, not a physical update on Apple Silicon.
- [x] Real end-to-end update on Intel with QA builds and a local feed (0.6.0 -> 0.6.1 -> 0.6.2, rollback,
      interruptions; "macOS QA" above).
- [ ] A quarantined (browser-downloaded) DMG, and any update on physical Apple Silicon.
- [ ] GUI runtime on a Mac, including Apple Silicon: visible banners, real clicks, logout/login.
- [ ] Visual check (Light, Dark, High Contrast, Reduce Transparency) before any replacement of
      `sample_window_surface`; the current implementation is kept until then.

### TOCTOU boundaries (residual, open: not accepted by the owner)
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
- [x] CHANGELOG, `release-notes/v0.6.0.md`, `release-v0.6.0.md`: audited 2026-12-25 (PASS WITH
      CONDITIONS; conditions added).
- [ ] READMEs and `update-checker.md`: drafted, to be committed after publication.
- [ ] Release date in CHANGELOG; Homebrew cask and tap (after publication).

## Second physical QA pass on b7d8766 (2026-12-24)

CI run 51647496476 on b7d8766: all four jobs success, first attempt. Updater: UP1, UP1P, UP2, UP2P, UM
and 28 further scenarios PASS. GUI: themes, toast, rollback text, update menu item, real hover, refresh
hold, lazy Settings PASS. No production code changed; production AUM verified identical before and after.
Details: `REPORT.md` in the QA folder outside the repository.

Findings about update messages and v0.5.2, not fixed (owner decision; no code changed):
- F1 (0.6.0, low, message). After a rollback, pressing Update for the same version within 24 h shows
  "The update folder could not be used." The refusal itself is correct (24 h block, no side effects);
  the folder is fine. Cause: `tx.rs`, `JournalStaging::begin`, maps every `Journal::begin` error,
  including `RetryBlocked`, to `Failure::Storage`. Reproduced by scenario B1R.
- F2 (released 0.5.2, installer channel, behaviour). Any sub-folder in the program folder makes the
  0.5.2 auto-update fail every time: its backup refuses non-files (`fsx.rs` `list_files`, `NotAFile`),
  the transaction ends `failed`/`prepare` before Setup, nothing changes. The message says "The update
  could not be installed. The previous version was restored and is unchanged." 0.6.0 skips folders
  (0.6.0 -> 0.6.1 passed with one present). The released 0.5.2 cannot be fixed; a 0.6.0 release note
  should say: if the update fails, run the 0.6.0 setup manually (verified: scenario UM).
- F3 (released 0.5.2, message). The same refused retry as F1 shows "Updates are not available for this
  build right now."
Correction: the "real hover PASS" of the second pass was invalid (the script clicked the icon first and
moved the cursor with `SetCursorPos`, which Windows does not treat as a hover). It is replaced by the
2026-12-25 results, taken with real mouse input, no click on the icon, and the preview absent before.

Not verified: MSIX runtime and `StartupTask` (unsigned, Developer Mode off, no admin), classic S3 sleep,
other DPI / two monitors, `WM_STYLECHANGING` with Alt+Tab, logout/reboot, clean machine, full disk,
runtime of the CI artifacts (production identity).

## F1-F3 decisions (owner, 2026-12-25)

- F1 fixed: `Failure::RetryBlocked`; `tx.rs` maps `JournalError::RetryBlocked` to it,
  other journal errors stay `Storage`. New text in uk/en/pl/ru covers both cases of the policy (24 h,
  or after `MAX_ATTEMPTS` = 3 until a newer version). The policy itself is unchanged; the "Try again"
  button is unchanged. Shared code, so macOS shows the same text.
  Test `a_blocked_retry_is_reported_as_such_and_leaves_the_journal_alone` (fails with the old mapping);
  the text is also in the translation and state-table tests.
- F2: release note drafted in `docs/release-notes/v0.6.0.md` (four languages, that note only).
- F3: documented above only; 0.5.2 is released, no change.
- Checks on Windows: `cargo test --workspace --locked` core 321, UI 384 + 3 ignored, others 22, pass;
  `cargo fmt --check`, `git diff --check`, `clippy -D warnings` for windows-msvc and both apple-darwin
  targets clean. macOS tests not run (no Mac); no CI.
- GUI check of the F1 text (2026-12-25, Windows, lab 0.6.0 built from this tree, real rolled-back
  update to 0.6.1): PASS 36/36. 4 languages x graphite / bluish_dark / light x Settings at default
  (736x759) and minimum (696x459) window size: message wraps in 2-3 lines with nothing clipped, "Try
  again" and "Open release" enabled, inside the window and uncovered, auto-check switch visible; "Try
  again" at minimum size keeps the message, the journal and version 0.6.0. 100% scaling only.
- Seen during that check, not fixed, not tried with a physical mouse; спостереження не порівнювали зі
  збіркою без F1:
  - After "Check for updates", a synthetic press on "Update" with no pointer move since the previous
    click was ignored in 3 of 4 tries; the second press worked, and 2 of 2 tries with a 1 px move
    worked. The matrix moves the pointer before every click.
  - The first programmatic shrink of Settings to its minimum height (696x459) is taken back to 696x719
    within 50 ms; a second one stays. A border drag by hand was not tried.
- LOC (non-blank): this change +12 production, +40 tests, all updater. Updater 14363 production and
  12744 tests; total Rust 35301 production (app 20938) and 27309 tests (app 14565).

## Independent audit of the F1 change: PASS (Antigravity, 2026-12-25)
Audited patch: `v060-f1-final.patch` (outside the repository), SHA-256
`26e1d653a9ba419d2aa1f5a41f097956a8e8e568a895deafe5e767dbe4be8fee`; the tree matched it byte for byte
before this entry. The owner approved a signed commit, a push and the automatic CI, with no merge and
no release. CI for this commit is not recorded here: see the run of the commit on GitHub.

## Final state before release documentation (2026-12-25)
- Code: 5a0295f (signed, verified by GitHub). Final CI 4/4 pass (see checklist). CI run 51818211095 of
  8e064c0 ended cancelled (`macos-intel` cancelled, the other three passed); 5a0295f differs from it in
  documents only and supersedes it.
- Physical QA: Windows updater, GUI and F1 check on b7d8766 / the F1 tree; macOS Intel QA on 0e2310e
  plus the swap fix. Not repeated for 5a0295f. No artifact built from the merge commit exists yet.
- Release documentation drafted: CHANGELOG, release notes in four languages, READMEs,
  `update-checker.md`, `docs/release-v0.6.0.md` (release order and offline signing).
- Signing, by reading the code and public release data, no build and no private key: formats unchanged
  since v0.5.2; v0.6.0 needs a new status statement 4 and manifest sequence 4, signed with the same
  keys `B` and `P` (no key rotation, although the command is `key-status rotate`; not the v0.5.0
  bootstrap commands);
  the signer runs on Unix only; CI does not build `offline-signer`, so build and test it on the Mac
  before the ceremony.
- Published figures: only LOC (production 48120 -> 35319, tests 42625 -> 27393, baseline 5c1e389). The
  idle and size measurements were taken on `experiment/app-minimal` with debug assertions, not on the
  release binaries, so the release documents give no performance numbers.

## Independent audit of the release documents: FAIL (2026-12-25)
Recorded from the owner's message: 12 findings (Settings wording, DMG signing wording, DMG test state,
residual risks shown as accepted, statement vs key rotation, one merge SHA for signer and artifacts,
pre-signing comparison, strict four-package check, working directories, `release_signer` CLI tests,
emergency procedure, quarantine / `SHA256SUMS.txt` / nine-file checks). Addressed in documentation
only; the commands were not run.

## Final audit of the release documents: PASS WITH CONDITIONS (2026-12-25)
Recorded from the owner's message. Audited patch: `v060-release-docs-r2.patch` (outside the
repository), SHA-256 `4f79b6fc9adfde7519bceee3c5d0adf2322cfdee466b3b1d9eb04fdc56431fb3`.
Three conditions, added to `docs/release-v0.6.0.md` after the audit (those additions were not
re-audited; no command was run):
- all four packages are checked against the signed manifest after signing (step 10);
- the maximum `statement_id` and `sequence` in the offline history are checked (steps 8 and 9);
- the nine public files are checked after publication (step 13), and `latest` after an emergency hide.

The audit does not accept any open risk.

## Next actions
- Documentation prepared for a signed commit: CHANGELOG, release notes, this file and
  `docs/release-v0.6.0.md`. READMEs, `docs/update-checker.md` and the Homebrew cask stay out until
  publication. No commit, push, PR, merge, tag or release without the owner's request.
- Open before release: the macOS v0.5.x update risk (S1; described in the release notes); offline
  signer preflight, library and CLI tests; checks of the final packages from the exact merge SHA;
  quarantine check of a browser-downloaded DMG; physical Apple Silicon.
- Open risks, **none accepted**: S1; physical Apple Silicon not verified; macOS Settings minimum height
  and High Contrast Dark contrast; the two observations from the Windows GUI check; the
  `UnfinishedTransaction` message (0.5.2 said "busy", 0.6.0 says the folder cannot be used); Portable
  foreign-files message; the TOCTOU boundaries. A risk is accepted only when the owner says so
  explicitly, by name; an earlier "not fixed" decision is not acceptance.
