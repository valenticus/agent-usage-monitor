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
