# State: feat/v0.6.3-optimization

One branch for the whole v0.6.3 cycle. Base: `main` at `f41421f`. Updated 2026-12-28.
**Block A (release profile E3 and symbols) is complete and accepted**: commit `b2dad22`, audit PASS,
Rust CI 4/4, macOS DMGs 3/3. **Block B (audit defects B1-B5) is accepted by the owner (2026-12-26)**: independent audits PASS,
Rust CI 4/4 on `e0ceb23`, physical QA on macOS Intel (below), with the deferred checks listed there.
**Block C, items C1-C3 are accepted**: commit `493b322`, audit (Antigravity) PASS, visual QA of the
C1 icon done (below), Rust CI 52007363787 4/4 PASS. **Block C is complete and accepted**: C4
(`ea8018b`) independent audit PASS, live toast QA PASS, Rust CI 52012900918 4/4 PASS; C5-C8 finally
rejected as not worthwhile (audit PASS).
**Block D**: D1, D2, D4 not taken (below); **D3 (Job Objects) approved by the owner for v0.6.3,
independent audit (Antigravity) PASS, Rust CI 52088806501 4/4 PASS on `f7481f5`, physical QA of
the CI EXE with real providers PASS (below); MSIX is left to the final release package.**
**Blocks A-E are complete (owner, 2026-12-27); Block E is `cf2a233`, Rust CI 52100727772 4/4 PASS,
`test_dmg_checksum.py` ran and passed on both macOS runners (7/7). Final Windows QA of the EXE and
MSIX is done and passed (owner), with the limits listed below. The deferred macOS Intel checks were
run on 2026-12-27 (below): no regression found. The owner confirmed the physical macOS QA
(2026-12-27). The final macOS Intel QA of `581c420` is accepted by the owner (2026-12-28), with
VoiceOver and a real right click confirmed by the owner; the published-release update stays BLOCKED.**

## Done (stage A, profile E3)

- `rust/Cargo.toml`: release profile `opt-level = "s"`, `lto = "fat"`, `codegen-units = 1`. Panic
  stays `unwind`, Windows CRT stays static, Cargo `strip` is not set.
- `packaging/macos/build-app.sh` (release builds only, not `--qa-notifications`): unstripped copies
  and dSYMs go to `<output-dir>/symbols/`, the bundle copies are stripped before `codesign`, and the
  build fails if the Mach-O UUIDs of bundle, unstripped copy and dSYM differ. Bundle and symbols
  are replaced together with rollback; the bundle goes in last.
- CI symbol artifacts, separate from packages and never release assets: Windows PDBs in `rust.yml`
  (`windows-packaging`), macOS symbols in `macos-dmg.yml` (both bundle jobs). 90 days on `main`,
  14 days elsewhere (repository limit checked: 90, maximum 90). Both PDBs are required by name;
  macOS symbols are zipped with `ditto` before upload.
- Release symbol archiving policy: [docs/release-symbols.md](../release-symbols.md).

## Verified on Windows (rustc 1.101.0)

- Flags: `opt-level=s`, `lto=fat`, `codegen-units=1`, `+crt-static`, no `panic=abort`; neither EXE
  names a VC runtime DLL.
- Sizes equal to experiment E3: app 14 450 688, bridge 422 400 bytes.
- `cargo test --workspace`: dev profile all pass (core 325, UI 384 + 3 ignored, rest 22).
  `--release`: one failure, `update_actions_have_equal_widths_and_fill_the_row`, also with the
  previous release profile (see block E below). Offline signer age tests pass with `--release`.
- `bash -n build-app.sh` passes. Its install block was run on fixtures under Git Bash with each
  `mv` failing in turn: the previous bundle and symbols are restored, and a new bundle is never left
  without its symbols. Not run: Clippy and fmt (no Rust source changed).
- Production AUM data (18 files), toast `IconUri` and `Run` entries unchanged after tests and QA.

## Verified in CI for b2dad22

- Rust CI 51970703084: 4/4 jobs pass. Both Windows PDBs match (GUID and age) the app and bridge
  EXE in the portable ZIP and the MSIX. The installer's payload was not unpacked.
- macOS DMGs 51975493941: 3/3 jobs pass. DMG checksums match; DMG executables equal the bundle
  ones; no symbols inside. UUIDs of shipped binary, unstripped copy and dSYM match on both
  architectures; the symbol ZIPs keep modes and the dSYM layout. `dsymutil` warned "no debug
  symbols": the dSYMs carry symbol names only.
- DMG bytes: Intel 6 957 332 (v0.6.2: 9 265 136), Apple Silicon 6 597 205 (v0.6.2: 8 983 690).
  These builds are still numbered 0.6.2 and must not be published.
- All artifacts of this branch expire 2027-01-09 (14 days).
- Still open: run both apps on a Mac, `atos` on one address, update from the v0.6.2 DMG.

## Block B: audit defects (2026-12-26)

All four were confirmed on `b2dad22` and fixed; the audit follow-ups are included.

- B1 macOS links: `open_url` did nothing outside Windows. It now runs `/usr/bin/open -- <address>`
  for HTTPS addresses only, standard streams to null, on its own thread (GitHub Repository, Report
  an issue, Open release). The command is tested on macOS only (CI).
- B2 macOS update-management toggle: `save_setting` repainted before `installer_ready` changed, and
  nothing repainted afterwards. `store_installer_ready` stores, then repaints. A behaviour test
  checks that the Update button follows readiness true and false; it fails with the old order. It
  covers the helper: the handler itself needs a signed bundle.
- B3 Display card: the divider before the hidden duration row is now conditional with it. UI test
  for debug builds only (release has no element lookups); it fails without the fix (5 against 4).
- B4 Windows Claude pipe: a second bridge got `ERROR_PIPE_BUSY` (231) at once. The client now
  retries every 20 ms within the existing 750 ms `CONNECT_TIME`, including the moment between two
  clients when the name is absent (only after busy was seen). With no listener it still fails at
  once with `NotFound`. A listener busy for the whole budget ends as `TimedOut`: bridge exit 3
  (`MonitorUnavailable`), where it was exit 5 before. Server and pipe security are unchanged.
  Tests: missing, busy then free (the pipe is released only after the send is seen waiting), busy
  for the whole budget; 25 repeated runs pass.

Checked on Windows with rustc 1.101.0: fmt, Clippy `-D warnings`, the B1-B4 tests, the UI suite in
dev (386 passed, 3 ignored) and in release (only the old block E failure). The last full workspace
run, before these audit follow-ups, passed. Clippy `--all-targets -D warnings` passes for
`x86_64-apple-darwin` and `aarch64-apple-darwin`: macOS code and tests compile, nothing was run.
The targets and Clippy were added to the isolated toolchain in `C:\project\aum-profile-exp\rustup`.
To check on a Mac: all three links open the browser; the toggle shows and hides "Update" at once
while an update is offered; Notifications → Display has no trailing line.

## B5: macOS CLI discovery race (2026-12-26, independent audit by Antigravity: PASS)

- Seen on production v0.6.2 (Intel) after a reboot: "Claude CLI did not pass verification". VS Code
  deleted two old Claude Code folders and rewrote `.obsolete` while AUM was verifying the current
  one. The cause is reconstructed from timestamps; the app's own failure category was not captured.
- Reproduced by a test on `90ec7ca` before the fix: removing an unrelated folder during the check
  gave `UnsafeExecutable`.
- Fix (`macos_discovery.rs`): after a successful verification, if only the catalog listing and/or
  `.obsolete` differ, the whole discovery runs once more under the same deadline and cancellation,
  which are checked before the retry is reported.
  Catalog device/inode/mode/owner, extension root, manifest, registry or binary changes are not
  retried. The final current-state check is unchanged; stderr now names what differed. It also
  applies to Codex (shared code).
- Checked on macOS Intel, rustc 1.99.1: core tests (339 + 21) pass, the discovery tests 20 times
  in a row (the last one-line check was followed by the discovery tests, Clippy and fmt only); Clippy `-D warnings` for the core crate and fmt pass. Not run: CI, Apple Silicon, UI
  tests (UI unchanged), a real reboot with a VS Code cleanup.
- Not covered: a half-written `.obsolete` (`InvalidExtension`) or an `extensions.json` rewrite
  during discovery still fails and waits the 10-minute cooldown. A Login Item's stderr is not
  visible, so the new line helps only when AUM is started from a terminal.

## Block B physical QA on macOS Intel (2026-12-26, e0ceb23)

Rust CI 51994744024: 4/4 pass. PASS: B1 repository and issues links, B2 toggle (Update button follows
it at once), B3 divider, B5 discovery of Claude and Codex (release profile with debug assertions, not
the CI binary). Not run: B1 "Open release" (disabled in `macos-qa` builds; no release newer than the
CI app's 0.6.2), update install, a real reboot race, Apple Silicon GUI.

Accepted with these checks **deferred**: the real click on "Open release" and the update install. Report and evidence:
`~/Projects/aum-experiments/v0.6.3-B-qa/` on the Intel MacBook. The owner accepted block B.

## Block C, items C1-C3 (2026-12-26, base `8a8ba12`)

Each problem was confirmed on `e0ceb23` first; `8a8ba12` on top of it changes only this document.
Each new test fails with the old behaviour restored.

- C1 Windows ICO (`build.rs`): the 256 px frame is PNG, the other seven stay DIB, same pixels.
  `png` 0.18 (already a runtime dependency) is now also a build-dependency; `Cargo.lock` unchanged.
  Release bytes, before -> after: app EXE 14 459 904 -> 14 192 128 (-267 776), `aum.ico`
  313 398 -> 46 600, Setup 7 549 438 -> 7 284 629 (-264 809), Portable ZIP 6 758 204 -> 6 757 566
  (-638), MSIX 6 742 553 -> 6 744 107 (+1 554). Compression already hid the DIB in ZIP and MSIX.
  Icons extracted from EXE, Setup and `.ico` at 16-256 px (user32 and shell APIs) are pixel
  identical to before. MSIX carries the new EXE; its tile and taskbar assets are unchanged.
- C2 alert state (`AlertStateStore::save`): no write when the file already holds the same bytes; a
  missing, damaged or different file is replaced atomically as before. The comparison only reads a
  regular file (not a link) of the expected length, and at most one byte more than that length, so a
  tail added after the length check is seen (audit remark; its test fails with `take(length)`).
  Test: 10 unchanged saves give 0 writes; creation, a change, damaged content, same length with
  other bytes and the expected bytes plus more give 1 each. The link case (link replaced, target
  untouched) is `cfg(unix)`: not run yet. It also applies to macOS. `AlertStateStore::load` at
  startup still reads without a limit (unchanged).
- C3 Windows tray (`TrayNotifier::update_icon`): the cache key is checked before rendering. Key
  (values, taskbar theme, both thresholds) and invalidation are unchanged.
- LOC: C1 +29/-2 and 31 test; C2 +21/-2 and 61 test; C3 +21/-15 and 33 test.
- After the C2 remark: core alert tests (18), fmt, Clippy `-D warnings` (Windows workspace, core
  for both Apple targets) pass.
- Checked on Windows, rustc 1.101.0: `cargo test --workspace` (core 329, UI 388 + 3 ignored, rest
  22), fmt, Clippy `-D warnings`; Clippy for both Apple targets (compile only). Packages built
  locally, nothing installed. Not checked: a visual look at Explorer, Taskbar and Setup, an
  installed Setup or MSIX.

### C1 visual QA (2026-12-26, Windows 11)

On the already built old and new artifacts, copied to a temporary folder; nothing installed.

- Explorer: EXE, `.ico` and Setup at 256, 48, 32 and 16 px look the same before and after. A first
  48 px capture showed empty EXE icons for old and new alike; after a longer wait all were drawn.
- Setup: opened with `/LANG=english` up to the license page and closed without accepting. Title
  bar, header mark and taskbar button show the icon. The language dialog shows it too. The
  installed app, its data files and the `Run` entries were unchanged.
- Taskbar: the Setup button only. The running app was not started: the release EXE has no isolated
  mode beside the production instance. Its window icon is drawn at run time (`aum_icon_image`), not
  read from the ICO resource.

## Block C, items C4-C8 (2026-12-26, base `493b322`)

- C4 notification PNG, **kept**. Every unpackaged Windows start rendered and encoded the 256 px
  mark: 9.0 ms median (31 runs, release profile, render 6.3 of it). `build.rs` now encodes it and
  `notifications.rs` embeds it; the file is still written only when it differs, so it is rewritten
  once after the upgrade (same pixels). Release EXE 14 192 128 -> 14 148 096 bytes (-44 032; the
  PNG is 3 578 bytes; the "before" build predates the C2 audit refactor). LOC +12/-16, test +13.
  macOS takes its notification icon from the bundle and is unchanged.
- C4 live toast QA (2026-12-26, Windows 11): **PASS**. The PNG produced by the release build (also
  found byte for byte in the EXE) was shown under a disposable AUMID with the app's toast layout:
  sender icon and large logo render correctly. The test identity and its notification entry were
  removed; production AUM's registry keys, notification settings and icon file were unchanged. The
  app's own registration and send code was not run (it would use the production identity): a real
  AUM notification after upgrade stays in the final release QA. App start time was not measured
  end to end.
- C5 updater timer, **rejected**. A tick that is not due reads a clock, a flag and a mutex, once a
  minute, next to the 60 s countdown timer that stays. A single-shot timer would need re-arming
  when consent changes and after a check: more code around updater and sleep/wake for no
  measurable gain.
- C6 repeated system checks, **rejected**: nothing redundant found on the periodic paths. Theme and
  locale are plain matches (macOS: an atomic), package identity is cached, idle flyout timers
  already stop. Channel detection per update check and CLI discovery are safety checks, not cached.
- C7 hidden window updates, **rejected**: 13 us per update in a dev build (temporary probe, hidden
  main window), once a minute and per snapshot. Skipping it would add risk to flyout and macOS
  hover freshness.
- C8 unused features and platform modules, **rejected**. `chrono` without default features removes
  no crate on the three targets (271/293/292 before and after; Slint enables `clock` anyway).
  macOS transport code is already absent from the Windows EXE (`/usr/bin/curl` not found): LTO
  drops unused platform code, and gating modules would only move cross-platform tests.
  `objc2-quartz-core` is needed for the flyout's layer calls.
- Checked on Windows, rustc 1.101.0: `cargo test --workspace` (core 330, UI 389 + 3 ignored, rest
  22), fmt, Clippy `-D warnings`; Clippy for both Apple targets (compile only).

## D3: provider process trees in Job Objects (2026-12-27, base `ea8018b`)

Independent audit by Antigravity: **PASS**.

- New `agent-monitor-core/src/windows_job.rs`, used by Codex and Claude: the CLI is created
  suspended, assigned to a new `KILL_ON_JOB_CLOSE` job, then resumed (`NtResumeProcess`, as the
  updater already does). `terminate_child_tree` terminates the job and waits until it is empty;
  dropping the `ProcessTree` (cancellation, drop, AUM exit or crash) kills the tree.
- Failures are closed: if the job cannot be created or configured nothing is started; if assignment
  or resume fails the process is killed and the refresh fails. There is no `taskkill` fallback and
  `taskkill.exe` is no longer used anywhere.
- Fixed: descendants of an exited shim survived (`try_wait` returned early). The new Claude test
  fails on the `ea8018b` code and passes now. Claude cleanup now also runs after success and I/O
  errors, bounded by 2 s; Codex keeps `cleanup_timeout`. A background process started by a CLI
  during a refresh is now killed when the refresh ends.
- Updater, macOS behaviour and the EXE/CMD/PowerShell launch lines are unchanged.
- Tests: normal exit, exited shim, multi-level tree, drop, failed assignment (a non-job handle),
  outer Job Object, Codex drop, Claude timeout/cancel after the shim exited. A resume failure is not
  tested (cannot be induced without a test seam).
- Checked on Windows 11, rustc 1.101.0: `cargo test --workspace` (core 337, UI 390 + 3 ignored, rest
  22), fmt, Clippy `-D warnings`; Clippy for both Apple targets (compile only).
- Termination of a `cmd` + `ping` tree, release test, 40 runs: median 381.8 ms with `taskkill`,
  5.4 ms with the job; mean CPU 139 ms against below the 15.6 ms counter step (WMI service CPU not
  counted). An earlier 15-run `taskkill` probe gave 309 ms / 47 ms CPU. Suspended spawn plus assign
  and resume is not slower than a plain spawn (5.2 against 6.5 ms median).
- Outer job with UI restrictions: nesting succeeded on this Windows 11, so the refusal was not
  reproduced. Where Windows refuses it (possible on 1809 per the job documentation), refresh fails.
- Limitations, not verified: Windows 10 1809, installed MSIX runtime, real Claude/Codex CLIs (no
  requests made), whether the Claude CLI starts its own updater during a refresh (it would be cut
  off).
- Physical checks still required, each with the owner's permission for real requests: Codex and
  Claude refresh from the installed EXE and MSIX (success, timeout or quit during a refresh), no
  `cmd`/`node`/`codex`/`claude` processes left behind, no console window; the same on Windows 10
  1809 if available.

## D3 physical QA (2026-12-27, Windows 11, CI EXE of `f7481f5`): PASS

The owner allowed real Codex and Claude requests on the current account and closing production for
the QA. The `rust.yml` run 52088806501 portable EXE (SHA-256 `D2B6ED49...85F3`) ran from its own
folder with a private `APPDATA`; alerts, autostart and update checks off. Nothing was installed.
Every descendant of the test AUM was tracked from a 5 ms process snapshot.

| Scenario | Result |
|---|---|
| Startup refresh, then "Refresh limits" from the tray menu | both providers succeed both times (Codex 0.9 / 0.7 s, Claude 3.7 / 3.4 s), no descendant left |
| Tray "Exit" while both CLIs run (2 runs) | AUM exits in about 0.1 s, refresh cancelled, no descendant left |
| Test AUM killed while both CLIs run (2 runs) | no descendant 0.5 s later, `claude.exe` included |
| Exit, then kill, while Claude's own child `spark.exe` runs | whole tree gone, both cases |

- No visible window of any descendant. The 7 Claude/Codex processes that were already running
  stayed; none new was left.
- CLI side effects: no difference in size or time of the files in the `@anthropic-ai` and `@openai`
  npm packages, `.claude` settings and credentials, `.codex` config and auth (metadata only, files
  not opened). No `npm`/`node` or updater process appeared under AUM and no new `.claude-code-*`
  folder: no sign of a Claude auto-update being started or cut off. The older
  `.claude-code-OkmqZU9d` (2026-11-27, predates D3) is unchanged.
- Observation: the Claude CLI starts the user's MCP server (`spark.exe`, from a plugin) on every
  `/usage` refresh. This comes from the CLI and the user's configuration, not from D3; the job ends
  it with the refresh.
- Production: closed with its own tray "Exit". Data folder identical while closed, installed EXE
  unchanged. The test EXE rewrote the AUMID `IconUri` and removed the `Run` value (start-up
  reconciliation); both were restored from the backup, then production was started again through
  Explorer. Done twice.
- Backups and logs: `C:\project\aum-profile-exp\d3-qa-f7481f5\` (holds a copy of the production AUM
  data folder).
- Not covered: MSIX (owner: final release package), a timeout with real providers (not induced;
  covered by tests), Windows 10 1809, a real auto-update in progress (not forced).
## Block D research: D1, D2, D4 (analysis only, no code changes)

- D1 time zone data: `chrono-tz` tables take about 1.26 MB of the 14.1 MB EXE (about 151 KB
  compressed). Replacing them with system ICU / CoreFoundation is medium-high risk (+150-220 LOC).
  Not in v0.6.3.
- D2 Claude bridge without tokio: saves about 79 KB of 426 KB, no CPU gain (a bridge run takes about
  8 ms). Rejected.
- D4 lazy `SettingsWindow`: saves about 219 KiB of heap and 3 ms. Rejected.

## Block E audit (2026-12-27, base `f7481f5`, nothing built or changed)

- Code lines (no blanks or comments): Rust production 30 922, Rust tests 26 502 (953 test
  functions), QA-only Rust 1 973, build.rs 261, Slint 2 261, release signer 1 116, packaging
  scripts 2 815, script tests and QA harnesses 3 846, CI 447. Total 70 143 (80 393 physical lines,
  docs excluded).
- Test defects: `every_update_state_fits_every_tab_without_scrolling` walks tabs 0-2 of five and
  checks About values on the Notifications tab; `update_states_keep_every_element_inside_the_window`
  checks tab 2 where it means Updates (3); Updates bounds are never checked for Portable or Store;
  `assert_elements_inside_window` passes with no elements; `test_dmg_checksum.py` runs nowhere (CI
  discovers only `tests/`).
- Candidates (estimates): one layout matrix -130..-160; Claude scheduler test helper -90..-110;
  settings window test helper -45; ZIP mutation helper -16; dead `record_management_consent` and
  `management_consent_applies` -25; unused macOS `--qa-*-discovery` / `--qa-codex-once` -115 and
  font/surface probes -100 (owner decision); macOS CI matrix -65..-75. Keep: native-QA and uninstall
  harnesses, security helpers used only by tests.

## Block E implementation (2026-12-27, base `f7481f5`)

Owner priorities: shipped size, RAM and CPU, speed, production LOC, reliability. Test LOC is not a
goal; test helpers, ZIP generators, macOS discovery QA, diagnostic probes and CI jobs stay as is.

Test defects, all six from the audit closed, and a seventh found on the way:

- All five tabs are walked; update states are checked on Updates (3) for all three channels; About
  values are checked on About (4); the required height includes the Agents and Updates pages.
- `assert_elements_inside_window` fails when a page has no visible text. Release builds skip the
  element lookups explicitly, and `update_actions_have_equal_widths_and_fill_the_row` is debug only
  (no Slint debug info in release). Audit remark: the macOS
  `macos_update_cards_keep_the_card_gap` looks up elements too and is now debug only; no other test
  needs element lookups in release.
- `test_dmg_checksum.py` moved to `tests/`, which both macOS CI jobs discover.
- Seventh: the squeezed-caption check never ran, the testing backend does not find a
  `visible: false` element. `button-label-natural` is now `opacity: 0` with
  `accessible-role: none`. A temporarily widened caption makes the test fail. No UI defect was found.

Production code: removed `record_management_consent`, `management_consent_applies` (no callers;
consent is checked in `macos_runtime.rs`) and the wrapper `plist_bundle_identifier` (its test now
exercises `plist_value`). The module-wide `allow(dead_code)` stays: the rest it hides is
platform-specific. Kept: helpers that only tests call (`resolve_checked`, `validate_for_channel`,
`is_failed`, `may_replace_files`) and `parse_claude_cli_usage` (3 lines, used by about 20 test
sites).

| Metric (same counter and build commands) | `f7481f5` | block E |
|---|---:|---:|
| Rust production code lines | 30 922 | 30 899 |
| Slint code lines | 2 261 | 2 262 |
| Rust test code lines (reference) | 26 502 | 26 518 |
| `agent-usage-monitor.exe`, bytes | 14 170 112 | 14 170 112 |
| `agent-usage-monitor-claude-bridge.exe`, bytes | 425 984 | 425 984 (identical) |
| `cargo test --workspace`, dev | 337 + 390 (3 ignored) + 22 | the same, all pass |
| `cargo test --workspace --release` | 1 failure (UI 388 passed) | all pass (UI 388, 3 ignored) |

The source reduction does not change the binary size; RAM, CPU and start time were not measured.
Also checked: fmt, Clippy `-D warnings` for Windows and both Apple targets (Apple: compile only).
Not run: the DMG checksum test (needs POSIX symlinks; Windows has no privilege and there is no
WSL), so it first runs in CI; no macOS tests of any kind.
## E0 against E3 at run time

`C:\project\aum-profile-exp\perf.ps1`, results `results\perf-e0-e3.json`. `--demo`, private
`APPDATA`, alerts off, 5 iterations, medians (E0 / E3):

| Metric | E0 | E3 |
|---|---:|---:|
| First start of a fresh EXE copy to tray window, ms | 632 | 537 |
| Repeat start to tray window, ms | 57 | 54 |
| Idle CPU over 20 s, ms | 0 | 0 |
| Working set, MiB | 23.54 | 22.59 |
| Private bytes, MiB | 4.34 | 4.37 |
| Flyout window visible, ms | 27 | 24 |
| Settings window visible, ms | 38 | 36 |

No regression seen. A first start is not a cold boot, and "visible" is not "first frame painted".

## Final macOS Intel QA (2026-12-27, `cf2a233`, macOS 15.8.1)

| Check | Result | What was done and seen |
|---|---|---|
| AUM start (CI bundle of 52100727772) | PASS | copy with a disposable bundle ID, isolated HOME and TMPDIR; status item, flyout, Settings |
| Claude Bridge | PASS | bundled bridge, synthetic status line (used 37/64): exit 0, flyout shows 63% and 36% left. No real Claude request or global setting |
| Duplicated button captions | PASS (accessibility tree) | all five tabs: each button has its name and one child text, the visible caption; the hidden measuring text is not exposed |
| VoiceOver by ear | BLOCKED | VoiceOver was not switched on (system setting, speech): owner check |
| `atos` on one address | PASS | CI symbols of run 51975493941 (`b2dad22`): shipped binary stripped, address resolves to `claude_refresher::run_command` closure; names only, no file or line |
| Installed `.app` size | PASS | files 13 057 849 bytes (`du` 12 764 KB) against 22 741 609 (22 220 KB) for the installed v0.6.2: -42.6% |
| Open release | PASS | local build of `cf2a233` numbered 0.6.1 (production code paths) offers the real v0.6.2; the click opened its release page in Safari (second click, after activating the app) |
| Update from v0.6.2 | PASS, with limit | v0.6.2 tag and `cf2a233` as 0.6.3, both `--macos-update-qa`, test keys, local feed: download, install, relaunch; journal `healthy` in 19 s, installed binary equals the new one, `codesign --verify` passes, settings identical |
| Published v0.6.2 DMG to signed v0.6.3 | BLOCKED | needs a published v0.6.3 and a manifest signed with the production key: release QA |
| `test_dmg_checksum.py` | PASS | ran in both macOS jobs of 52100727772 |

No code changed. Not covered: Apple Silicon GUI, Gatekeeper on a downloaded app, a real reboot race.

Observations, not regressions from this cycle (markup unchanged since v0.6.2):

- Accessibility: switches and pop-up lists have no accessible name, and the selected sidebar tab
  reports value `false`. VoiceOver would likely read a switch without its label.
- Status menu: after "Settings" was chosen from it, a synthetic right click no longer opened the menu,
  also with Settings closed. Same on the `b2dad22` build. Not confirmed with a real mouse: owner check.

Production: process, `settings.json` (same hash) and `/Applications` untouched. The update and 0.6.1
copies had the production bundle ID; the 0.6.1 one showed "Open at login" on (it only queried the
status, the switch was not touched). The QA profile, keys, app copies, builds and their
LaunchServices entries were removed. Evidence: `~/Projects/aum-experiments/v0.6.3-final-qa/`.

## To check on a Mac

- Done on Intel (above). Notifications were not repeated. Apple Silicon has no physical QA.

## To check in CI

- All required jobs; duration against the 60 minute timeout; memory on the `macos-15` arm64 runner
  (the Windows experiment peaked near 5.7 GiB, arm64 was not measured).
- Windows symbol artifact holds both PDBs; macOS symbol artifacts keep the dSYM directory layout.

## Open decisions

- Artifacts of a public repository can be downloaded by any signed-in GitHub user.
- File and line information would need `debug = "line-tables-only"`; not part of the approved
  profile.

## v0.6.2 production QA, final (2026-12-26)

Windows GitHub Installer v0.6.1 -> v0.6.2: **PASS**. The automatic system notification arrived and
the built-in update succeeded. Confirmed by the owner from screenshots. Nothing is pending from
v0.6.2 for this path.

## Final Windows QA (2026-12-27, `cf2a233`): packages and sizes

Packages: unsigned CI artifacts of run 52100727772, kept outside the repository in
`C:\project\aum-profile-exp\final-qa-cf2a233`. They are still numbered **0.6.2** and must not be
published. Baseline: v0.6.2 release assets (hashes match `SHA256SUMS.txt`); MSIX baseline from the
v0.6.2 CI run 51910781259 (the release has no MSIX).

| Bytes | v0.6.2 | `cf2a233` | Change |
| --- | --- | --- | --- |
| Setup | 7 763 621 | 7 264 858 | -498 763 (-6.4%) |
| Portable ZIP | 7 306 851 | 6 734 842 | -572 009 (-7.8%) |
| MSIX | 7 281 816 | 6 724 190 | -557 626 (-7.7%) |
| `agent-usage-monitor.exe` | 16 328 704 | 14 148 608 | -2 180 096 (-13.4%) |
| Claude bridge | 482 304 | 426 496 | -55 808 (-11.6%) |
| Portable unpacked | 16 839 019 | 14 604 516 | -2 234 503 (-13.3%) |
| MSIX unpacked | 16 870 729 | 14 632 278 | -2 238 451 (-13.3%) |

Installed size, measured on this machine (install over v0.6.2): 20 074 771 bytes against
22 778 379 (-2 703 608, -11.9%).

### Physical checks (2026-12-27, Windows 11): PASS

Approved by the owner: closing production, installing test packages, limited real Codex and Claude
requests, a temporary certificate for MSIX. Installed builds ran with a private settings folder.

- EXE (CI Setup, silent install over production v0.6.2): startup and manual refresh succeeded for
  Codex and Claude; no descendant process or window left. The old notification PNG was replaced
  (3 490 -> 3 578 bytes). "Test notification" was handed to Windows (`NOTIFY: toast delivered`,
  present in the notification history).
- Settings, Ukrainian, all five tabs: buttons look right, each caption appears once, nothing
  clipped. The sidebar tabs have no UI Automation action (same markup as v0.6.2), so a screen
  reader probably cannot activate them; not tested with Narrator.
- MSIX (CI package, test-signed copy): startup refresh showed fresh Codex and Claude limits; tray
  Exit during a manual refresh ended AUM in 72 ms (menu included), no process left.
- Production restored: v0.6.2 running, application files, data and registry identical to the
  backup. MSIX and its data removed. Temporary certificate `85BA054F35698691D0A41240C4B13C12DB27D21D`:
  trusted only for the installation, private key deleted after signing, no store entry left.

Not verified: the notification banner on screen (not observed by the script; its icon not seen),
timeout with real providers, Windows 10 1809, a Store-signed package.

An older certificate with the same subject (`AUM MSIX TEST ONLY`,
`C63094CBBB6E4ABFB28606C679AEB0B4D03B8031`, expired 2026-12-06, from the v0.1.1 QA) is still in
`CurrentUser\My` and both `TrustedPeople` stores; left untouched, the owner decides.

## Version 0.6.3 (2026-12-27)

Both crates, `Cargo.lock`, the installer default, the Portable script example, the lab build patch
and the changelog (four languages) are at 0.6.3. No functional or test change. Checked locally on
Windows: fmt, Clippy, dev tests (core 337, UI 390 + 3 ignored, rest 22). The CI run of this push is
the gate for release packages. The physical QA above was done on builds numbered 0.6.2 and was not
repeated on 0.6.3. Still for the release itself, not done: release notes, Store update text, README
and Homebrew cask.

## 0.6.3 packages from CI (2026-12-27, `7b8bdb6`)

- Rust CI 52122099991: 4/4 PASS. Setup 7 263 271, Portable ZIP 6 735 310, MSIX (0.6.3.0) 6 724 654
  bytes, all unsigned; macOS bundles 0.6.3, minimum 14.0.
- macOS DMGs 52126050051 (hand-started on this branch): 3/3 PASS. Intel 6 960 405 (v0.6.2:
  9 265 136, -24.9%), Apple Silicon 6 602 440 (8 983 690, -26.5%). Checksums match the `.sha256`
  files; the app inside each DMG equals its bundle, version 0.6.3, no symbols. Symbol archives hold
  both binaries and both dSYMs, UUIDs equal the shipped ones (names only, no line information).
  Ad-hoc signed, not notarized; no production key used. Artifacts expire after 14 days.
- These DMGs are pre-release checks: the release ones are built by a run on `main`.

## Test-suite cleanup T1-T4 integrated (2026-12-27)

- The accepted cycle from `refactor/test-suite-cleanup` (T1-T4, independent audit PASS, reported by
  the owner) was fast-forwarded into this branch: `7b8bdb6` -> `47aab9d`, no merge commit. That branch
  is kept. Details, statistics and limits: [refactor state](refactor-test-suite-cleanup.md).
- Changes are tests, test helpers, QA scripts and docs; no production behaviour changed (production
  code LOC 31 553 before and after). Rust test code LOC 27 370 -> 25 552, `#[test]` 953 -> 850.
- Rust CI 52156006719 on `60ef9e1`: 4/4 PASS. `47aab9d` and this commit change only state documents.
- The packages and DMGs above were built from `7b8bdb6` and were not rebuilt after the integration.
- The changed QA scripts (`cleanup-notification-qa.sh`, `Lab.ps1`, `ScenariosPortable.ps1`) were not
  run end to end; CI does not execute them.
- Fastframe backlog FF-1-FF-5 (in the refactor state) is not implemented. The v0.6.3 release stays
  deferred.

## FF-5: background load measurement (2026-12-27) - MEASURED / COMPLETED

Accepted by the owner. This status supersedes "MEASURE FIRST" for FF-5 in the Fastframe backlog table
of [refactor state](refactor-test-suite-cleanup.md) (another branch's file, not edited from here).
FF-1-FF-4 are not started. No code, polling interval or dependency was changed.

### Method

- Windows 11, i5-1240P (16 logical CPUs), Balanced plan, on AC. Portable EXEs: v0.6.3 from CI of
  `7b8bdb6` (production code unchanged since), v0.6.2 release archive.
- Owner-approved: production AUM closed 21:04-21:39, real Codex and Claude requests. Two 17-minute
  runs, one per version (v0.6.3 first), redirected `APPDATA`, identical settings and environment:
  both providers, Claude CLI refresh on, bridge, alerts, update checks and autostart off. Each run
  had 4 successful Codex and 4 successful Claude refreshes (5-minute interval).
- Before that, 17 minutes of read-only sampling of the running production v0.6.2.
- Process tree sampled every 50 ms (memory and counters at 1 Hz) through limited query handles; the
  isolated runs were also in an accounting-only job object, which counts short-lived processes too.

### Results (isolated runs)

| | v0.6.3 AUM | v0.6.3 children | v0.6.2 AUM | v0.6.2 children |
|---|---|---|---|---|
| CPU time, s | 0.16 | 17.75 | 0.16 | 17.37 |
| Average CPU, % of one core | 0.015 | 1.74 | 0.015 | 1.70 |
| Working set, MiB | 34 | peak 324 | 26 | peak 305 |
| Private bytes, MiB | 4.5 | peak 591 | 4.6 | peak 591 |

- Peak CPU over 1 s: whole tree 203% of one core (v0.6.2: 225%), AUM alone 9%. Tree average about
  0.11% of the machine. About 25-27 s of the run had refresh activity; between refreshes there are no
  child processes and CPU is practically zero.
- Processes started, AUM included: 133 (v0.6.3), 141 (v0.6.2).
- Per refresh: Claude tree about 4 s CPU, 140 MiB read, 0.7 MiB written; Codex `app-server` about
  0.45 s, 61-68 MiB read, 0.7 MiB written. Claude is about 90% of the CPU and almost all memory.
- Extrapolated for v0.6.3 (not measured): about 21 minutes of one core's CPU per day.
- Passive production v0.6.2: AUM 0.11 s, children 25.3 s; AUM working set 25 MiB, private 5.7 MiB;
  child private peak 600 MiB; 4 Claude and 3 Codex refreshes, at least 37 processes. Not directly
  comparable with the isolated runs (other settings and working directory).
- `spark.exe` starts under Claude on each refresh (apparently a plugin of the user's CLI settings),
  about 4% of the CPU.
- v0.6.2 ran `taskkill.exe` to end Codex; v0.6.3 does not. The 8 MiB higher v0.6.3 working set was
  not investigated.

### Methodology error: repository working directory

The driver started AUM from the repository folder and the Claude CLI inherited it (AUM sets no working
directory for it). That caused 50-57 `git.exe` starts (about 10% of CPU), absent in production. Both
isolated runs were affected the same way; their Claude CPU and process counts are higher than from a
neutral folder by an amount not measured separately.

### Limits

One run per version; the machine was not idle. The sampler used about 15% of one core (not counted,
may affect durations). I/O counters include all I/O (cache, pipes), not only the physical disk. CPU
peaks are 1 s averages; summed working sets count shared pages twice. Windows Portable EXE only: no
MSIX, macOS or Claude bridge.

### Conclusions and options (none implemented)

1. AUM itself needs no optimisation: the load is the Claude CLI started on each refresh.
2. Biggest lever: run the Claude CLI less often (10-15 minutes); alerts may then be later.
3. Give the CLI a neutral working directory, so it cannot run `git` or pick up project settings of the
   folder AUM was started from. Effect not verified separately.
4. Pausing polling is justified at most for a locked screen or sleep (about 4.4 s CPU per cycle).

Restore verified: registry values equal the saved ones, production data file hashes unchanged,
production running. Raw data and scripts: `C:\project\aum-profile-exp\ff5`.

## FF-1: one module for the Windows registry (2026-12-27) - ACCEPTED

- `refactor/ff1-windows-registry` fast-forwarded into this branch (no merge commit; that branch is
  kept). Details: [FF-1 state](refactor-ff1-windows-registry.md). This supersedes "GO" for FF-1 in
  the Fastframe backlog table. FF-2-FF-4 are not started.
- Code commit `3a2110b`: independent audit PASS (reported by the owner), Rust CI 52170493260 4/4
  PASS. Later commits change only state documents.
- Production code LOC 31 553 -> 31 439 (-114); no new dependency, no intended behaviour change.
- Physical Windows QA of the CI portable EXE (`--demo`, isolated `APPDATA`): PASS - toast
  registration, test banner with name and icon (agent's screen capture), autostart on, kept after
  restart, off, and off again with the value absent. Production restored.
- Not run: **Installer channel detection (deferred to the final v0.6.3 installation)**, sign-in
  launch after logout, installer migration, installer update and rollback, MSIX, macOS GUI.
- Production code changed after `7b8bdb6`, so the packages and DMGs listed above do not contain it:
  release packages must be built again.

## FF-2: macOS autostart timing trace removed (2026-12-27) - ACCEPTED

- `refactor/ff2-autostart-trace` fast-forwarded into this branch (no merge commit; that branch is
  kept). Details: [FF-2 state](refactor-ff2-autostart-trace.md). This supersedes "GO after
  confirmation" for FF-2 in the Fastframe backlog table. FF-3 and FF-4 are not started.
- Code commit `9f0e64a`: independent audit PASS (reported by the owner), Rust CI 52176868148 4/4
  PASS. Later commits change only state documents.
- Production code LOC 31 439 -> 31 355 (-84). Login item and ServiceManagement behaviour unchanged;
  state and error messages kept. `AUM_AUTOSTART_TRACE` no longer exists (the M7.2 note in
  feat-macos describes the earlier build).
- Lost: only the per-stage latency measurement of the login item path.
- Not run: the login item switch on a real Mac.

## FF-3: paced rollback restore runs on Windows (2026-12-28) - ACCEPTED

- `refactor/ff3-restore-backoff` fast-forwarded into this branch (no merge commit; that branch is
  kept). Details: [FF-3 state](refactor-ff3-restore-backoff.md). This supersedes "CONDITIONAL GO" for
  FF-3 in the Fastframe backlog table. FF-4 is not started.
- Reproduced first: a 100-500 ms file lock spent all three restore runs within 80 ms and left the
  transaction `Broken` (Installer and portable). The Windows helper now waits 1 s before the second
  run and 4 s before the third. Run limit, journal and hash checks unchanged; macOS has no pauses.
- Code commit `a4c4b01`: independent audit (Antigravity) PASS (reported by the owner), Rust CI
  52284785701 4/4 PASS (`macos-arm64` by attempt 5; earlier attempts got no hosted runner). Later
  commits change only state documents.
- Production code LOC 31 355 -> 31 366 (+11), `#[test]` 852 -> 853.
- Limits: locks were simulated (`share_mode`), no real antivirus, no physical install or rollback. A
  lock longer than about 5 s still ends in `Broken`.
- The packages and DMGs built from `7b8bdb6` do not contain this change either.

## FF-4: autostart turned off in Windows is shown as off (2026-12-28) - ACCEPTED

- `refactor/ff4-startup-approved` fast-forwarded into this branch (no merge commit; that branch is
  kept). Details: [FF-4 state](refactor-ff4-startup-approved.md). This supersedes "CONDITIONAL GO" for
  FF-4 in the Fastframe backlog table.
- Reproduced first with real Task Manager: after **Disable**, AUM still showed On. The unpackaged
  build now reads `StartupApproved\Run` (never writes it), shows Off with the toggle locked and the
  existing hint, and a click from an older window writes nothing. MSIX and macOS unchanged.
- Code commit `1f47722`: independent audit (Antigravity) PASS (reported by the owner), Rust CI
  52309245511 4/4 PASS (`macos-arm64` by attempt 4; earlier attempts got no hosted runner), physical
  Windows QA PASS. Later commits change only state documents.
- Production code LOC 31 366 -> 31 395 (+29), `#[test]` 853 -> 855.
- Non-blocking remark 1: the hint says `AgentUsageMonitor`, Windows lists the EXE as
  `agent-usage-monitor`.
- Non-blocking remark 2: updating the autostart state after **Enable** without restarting AUM is not
  confirmed.
- Not checked: sign-out/sign-in, Windows 10, the installed (Inno) copy.

## Fastframe backlog FF-1-FF-5: complete (2026-12-28)

| Item | Outcome |
|---|---|
| FF-1, Windows registry module | implemented, accepted |
| FF-2, macOS autostart timing trace | removed, accepted |
| FF-3, paced rollback restore runs | implemented, accepted |
| FF-4, `StartupApproved` | implemented, accepted |
| FF-5, background load | measured, completed; no code change |

This supersedes the "not implemented" and "not started" notes in the sections above. The packages and
DMGs built from `7b8bdb6` contain none of FF-1-FF-4. The v0.6.3 release stays deferred.

## Pre-release packages from `0fec48b` (2026-12-28)

These supersede the `7b8bdb6` packages and contain FF-1-FF-4. Unsigned or ad-hoc signed, not
notarized, no production key, nothing installed. CI artifacts expire after 14 days; a local copy with
`SHA256SUMS.txt` is in `C:\project\aum-profile-exp\prerelease-0fec48b`.

- Rust CI 52330828735: 4/4 PASS. macOS DMGs 52330834320: 3/3 PASS on attempt 4 (GitHub assigned no
  `macos-15` arm64 runner to earlier attempts).
- Versions: Setup 0.6.3.0, Portable marker 0.6.3, MSIX 0.6.3.0 x64, both macOS apps 0.6.3 (minimum
  14.0, `com.valenticus.agent-usage-monitor`).
- Checks: artifact digests of the Windows packages and DMGs equal GitHub's; DMGs match their
  `.sha256`; Portable file hashes match the marker; MSIX carries the same EXE as the ZIP; the app in
  each DMG equals its bundle and the Rust CI bundle has the same executable.

| Bytes | v0.6.2 | `7b8bdb6` | `0fec48b` | vs v0.6.2 | vs `7b8bdb6` |
| --- | --- | --- | --- | --- | --- |
| Setup EXE | 7 763 621 | 7 263 271 | 7 263 071 | -500 550 (-6.4%) | -200 |
| Portable ZIP | 7 306 851 | 6 735 310 | 6 735 526 | -571 325 (-7.8%) | +216 |
| MSIX | 7 281 816 | 6 724 654 | 6 725 187 | -556 629 (-7.6%) | +533 |
| macOS Intel DMG | 9 265 136 | 6 960 405 | 6 958 924 | -2 306 212 (-24.9%) | -1 481 |
| macOS Apple Silicon DMG | 8 983 690 | 6 602 440 | 6 601 855 | -2 381 835 (-26.5%) | -585 |
| `agent-usage-monitor.exe` | 16 328 704 | 14 148 608 | 14 149 120 | -2 179 584 (-13.3%) | +512 |

SHA-256:

```
2f8696de6e7a64c48203507db489ce062a457192c80e050f274b70ab5fe8449f  Setup EXE
10d540733b7210f3ab2fdd3c0629f9f08559e50754ede4b751ad1c96f3b673e2  Portable ZIP
ccc71468c1e92a08102c21fc92cd9f28d385534549777aafbab07d1213543c72  MSIX
3981e891129cf38f9793b863b1578e6cc172e06fc58c8bb0c9f4d38d1dc891ba  macOS Intel DMG
79099e9311579079f149441bf60852577c25024a02a9ac04b2f21362988fb407  macOS Apple Silicon DMG
```

Not checked: installing or running any of these packages; symbol archives were not examined. These
are pre-release checks: release DMGs are built by a run on `main`. The Windows packages were
installed and run afterwards, in the QA below.

## Final Windows QA of the `0fec48b` packages (2026-12-28): PASS with one defect

Windows 11 (26300), the packages above. Test copies used isolated settings (both providers, alerts and
update checks off); no child processes were started. No code changed, no production signing key.

- Restore safety: v0.6.2 Setup refuses to downgrade, so production was backed up (install folder,
  data folder, Start menu shortcut, registry) and both restores were rehearsed before installing. The
  published v0.6.2 Setup with a matching SHA-256 was the fallback.
- Installer: silent upgrade over v0.6.2, exit 0, `DisplayVersion` 0.6.3.
  - Channel: `detect_installed`, run from a release-profile test build of the `0fec48b` source, gives
    `WindowsInstaller` for the installed EXE (`WindowsPortable` for the extracted ZIP). Settings
    shows `Distribution: GitHub Installer` and v0.6.3.
  - Installed size: 20 075 283 bytes, v0.6.2 22 778 379 (-2 703 096, -11.9%). `EstimatedSize` 19 326
    against 22 029 KB.
  - Test notification: banner shown with the AUM name and icon (confirmed by the owner).
- **Defect (not fixed): stale startup state after Enable.** Disable in Task Manager: Settings showed
  Off with the hint. Enable, then close and reopen Settings, AUM not restarted: still Off, while
  `StartupApproved` was `02`. The hint also still says `AgentUsageMonitor`, Windows lists
  `agent-usage-monitor`.
- Portable: starts, Settings shows `Distribution: GitHub Portable` and v0.6.3, exits from the tray.
- MSIX: a copy signed with a temporary self-signed certificate installs, starts, keeps the seeded
  `LocalState` settings, shows `Distribution: Microsoft Store (MSIX)` and v0.6.3, exits from the tray.
  Package, data and every copy of the certificate and key were removed (`New-SelfSignedCertificate`
  also leaves one in `CurrentUser\CA`). The older expired test certificate was not touched.
- Production: v0.6.2 restored; install files, data, shortcut and registry were identical to the backup
  before it was started again. It runs from the installed path.
- Not checked: the interactive Setup wizard, uninstall of 0.6.3, the in-app update path, banners of
  Portable and MSIX, the About tab, the Store-signed package, Windows 10 1809.
- Evidence and backup (local, not in git): `C:\project\aum-profile-exp\final-qa-0fec48b`.

## FF-4 settings refresh: startup toggle follows Windows (2026-12-28) - ACCEPTED

- `refactor/ff4-settings-refresh` fast-forwarded into this branch (no merge commit; that branch is
  kept). Details: [state](refactor-ff4-settings-refresh.md).
- Fixes both autostart defects: Settings now re-reads the row when shown and when it regains focus,
  and the Windows Settings "off" record (`01`) is recognized besides Task Manager's (`03`). The second
  one was found while fixing the first.
- Code commit `e0502c5`: independent audit (Antigravity) PASS (reported by the owner), Rust CI
  52357813651 4/4 PASS, physical QA with Task Manager and Windows Settings PASS.
- This closes the defect of the `0fec48b` Windows QA above and FF-4 remark 2. Remark 1 (hint name)
  stays.
- **The `0fec48b` packages do not contain this fix.** They are not release candidates any more; the
  release packages have to be built again.

## Final physical macOS Intel QA (2026-12-28, `581c420`, macOS 15.8.1)

Intel bundle of Rust CI 52357813651 (`e0502c5`; no difference from `581c420` outside `docs/`). No code
changed, no production key.

| Check | Result | Notes |
|---|---|---|
| Start, menu bar, Settings | PASS, with a remark | disposable bundle ID, isolated HOME; flyout, menu, five tabs, v0.6.3 |
| Open at login (after FF-2) | PASS | unmodified CI bundle: off removes the login item, on registers it, state kept after restart |
| VoiceOver: no double button speech | PASS (owner) | confirmed by the owner: speech is correct; the agent checked the accessibility tree only |
| Right click on the status item, real mouse | PASS (owner) | confirmed by the owner: the menu opens |
| Open release | PASS | local build of `581c420` numbered 0.6.1: offers v0.6.2, the click opens its page in Safari |
| Update v0.6.2 -> v0.6.3 | PASS, isolated | `--macos-update-qa` builds, test keys, local feed; `healthy` in 22 s, installed bundle equals the new one, `codesign --verify` passes |
| Settings kept after update | PASS | `settings.json` byte-identical (21 keys) |
| Published v0.6.2 -> signed v0.6.3 | BLOCKED | needs a published release signed with the production key |

- Remark: after "Settings" was chosen from the status menu, a synthetic right click opens the flyout
  instead of the menu, also with Settings closed. With a real mouse the menu opens (owner), so this is
  treated as a limit of the synthetic click; its cause was not investigated.
- Production AUM was closed for the test copies and started again. App files, `settings.json` and
  `alert-state.json` unchanged; its own daily update check (20:45, before it was closed) rewrote three
  files in `update/trust`. The login item is back on `/Applications`.
- Not covered: logout/login, Apple Silicon GUI, Gatekeeper on a downloaded app.
- **Accepted by the owner (2026-12-28).** The two owner results were reported without steps or build
  details; the agent did not repeat or observe them.
- Evidence and a copy of the production data folder:
  `~/Projects/aum-experiments/v0.6.3-release-qa/`.

## Post-release macOS Intel QA of published v0.6.3 (2026-12-29, macOS 15.8.1): PASS

No code or release asset changed. Production was updated and stays on v0.6.3.

| Check | Result | Notes |
|---|---|---|
| Backup of production v0.6.2 | done | app and data identical to the originals, signature valid |
| Published v0.6.2 -> signed v0.6.3 through Settings | PASS | `healthy` 75 s after "Update", attempt 1; trust digests equal the published manifest and key status |
| Settings | PASS | `settings.json` byte-identical; five tabs show the same choices |
| Restart, menu bar, updater | PASS | quit from the status menu, relaunch; re-check says latest version; login item kept |
| DMG from Safari | PASS | SHA-256 equals `SHA256SUMS.txt`, quarantine set; app in it equals the updated install |
| Gatekeeper | PASS (expected block) | quarantined Finder copy: "Not Opened", process held and never ran; "Done", no override |

- **Accepted by the owner (2026-12-29).**
- Observation: about 20 s after a start, Agents showed Claude "Needs setup"; about 4 min after the
  start it showed "Connected". Whether v0.6.2 does the same was not compared.
- Observation: a staged v0.6.1 download from an earlier update is still in `update/staging` (about 9 MB).
- Observation: on a v0.6.2 process running since the previous day, a synthetic right click and Control
  click did not open the status menu; after a restart the right click did. Not checked with a real
  mouse.
- Observation: the app from the downloaded DMG is ad-hoc signed and not notarized, so a user cannot
  start it without allowing it by hand in System Settings.
- Limits: Apple Silicon GUI **not verified**; "Open Anyway" not used, so no start from the downloaded
  copy; logout/login not run. GUI actions were synthetic clicks by the agent.
- Backup and evidence (on the Mac, not in git):
  `~/Projects/aum-experiments/v0.6.3-postrelease-qa/`.

## Post-release Windows QA of published v0.6.3 (2026-12-29, Windows 11 26300): PASS

No code, tag or release asset changed. Production was updated and stays on v0.6.3.

| Check | Result | Notes |
|---|---|---|
| Backup of production v0.6.2 | done | taken at 18:46Z for the pre-signing smoke test: files, data, shortcut, registry |
| Installer 0.6.2 -> 0.6.3 through the app | PASS, with limit | journal `healthy`, attempt 1. The update ran at 19:12:21Z, before the agent's checks: click and restart not observed |
| Installer afterwards | PASS | executable equals the release, v0.6.3, `GitHub installer`, settings 19/19 as in v0.6.2, Run value and shortcut kept, staging empty |
| Portable: isolated published 0.6.2 -> 0.6.3 | PASS | observed; `healthy` in 8 s, both executables equal the release, 15/15 seeded settings unchanged |
| Updater afterwards | PASS | both report the latest version; Portable helper, download and backup removed at the next start |

- **Accepted by the owner (2026-12-29).**
- Evidence (on the Windows PC, not in git): `C:\project\aum-profile-exp\post-release-v0.6.3`.

## Next actions

- v0.6.3 is released: GitHub (2026-12-29) and Microsoft Store (0.6.3.0, confirmed by the owner).
- Post-release QA passed on Windows and on macOS Intel (above).
- Remaining: Homebrew tap, Winget, signing archive; see the [release record](../release-v0.6.3.md).
- Windows 10 1809 stays unverified unless a machine is available.
- Not blocking: the hint says `AgentUsageMonitor`, Windows lists `agent-usage-monitor`.

## Release materials (2026-12-28)

- Drafts: [release notes](../release-notes/v0.6.3.md), [Store text](../store-listing-v0.6.3.md),
  [readiness and final actions](../release-v0.6.3.md). No code change, build, test, merge or signature.
- CHANGELOG (four languages) now lists FF-3, FF-4 and the startup refresh and marks the divider fix
  as macOS. v0.6.3 stays "not released yet"; package sizes are marked preliminary until the final
  build. README and the WinGet PR are unchanged.
- A pull request needs a head commit without `[skip ci]`.
