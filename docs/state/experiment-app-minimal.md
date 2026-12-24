# State: experiment/app-minimal

Branch: `experiment/app-minimal` (worktree `C:\project\aum-app-minimal`, based on `feat/v0.6.0-optimization`).
Do NOT edit `docs/state/feat-v0.6.0-optimization.md` or other worktrees.

## Scope and constraints
- Main application architectural optimization only (exclude updater/signer: `core/src/update/*`, `core/src/bin/{release_signer,verify_macos_release}.rs`, `ui/src/update_*`, `ui/src/portable_*`, `ui/src/transport_*`).
- Preserve all functionality, visual design, DPI scaling, 4 locales (Uk/En/Pl/Ru), PNG/SVG icon overrides (`AUM_PROVIDER_ICONS_DIR` + runtime folder), Windows COM/MTA & MSIX/EXE isolation, macOS `SMAppService` & notification feedback, rapid click handling, and QA harnesses.
- No commit, push, merge, or full CI without owner approval.

## Roadmap
- **Stages 1–5** — **DONE** (dead code, agent/IPC consolidation, Slint/main.rs split, Shell/tray/flyout/notifications cleanup, Stage 5 selective deduplication).
- **B6** — **DONE (verified on Windows host; audit PASS WITH CONDITIONS closed in B7)** — Lazy Settings + `adapter.rs` cleanup (item 3), lightweight provider icons (item 6), autostart & shared Registry simplification (item 7), global state / `SharedLocale` / `STATUSLINE` simplification (item 8).
- **B7** — **DONE (verified on Windows host)** — B6 Registry semantics fix (`read_run_command` malformed-as-missing without silencing real Registry errors + regression test), event-driven Tray (`invoke_from_event_loop` + startup buffer + `WM_MOUSEMOVE` coalescing), elimination of 20 Hz idle `_ui_tick_timer`, synchronous `WM_STYLECHANGING` guard (`WS_EX_TOOLWINDOW` + Preview `WS_EX_NOACTIVATE`) + single-shot post-show verify + on-demand `Flyout` poll timer, `reinforce_window_style`, macOS dead timer field gating, and `MacosHover` timer consolidation (`4 → 2` timers).
- **B8** — **DONE (verified on Windows host)** — Event-driven Settings geometry (`settings_layout_timer` 500 ms removed; `WM_EXITSIZEMOVE` / `WM_DPICHANGED` / `WM_DISPLAYCHANGE` / `WM_SETTINGCHANGE` handled via coalesced `settings_size_tracker_proc` dispatch; unified `apply_settings_geometry` and `retry_until`), macOS appearance observer/timer simplification (removed 2 undocumented `NSDistributedNotificationCenter` observers; collapsed 2 `slint::Timer`s into 1), and offscreen `NSWindow`/`NSVisualEffectView` evaluation (retained pending Mac visual verification).
- **B9** — **DONE (Windows verified + macOS Intel/ARM64 cross-Clippy verified)** — Architectural simplification of `macos_discovery.rs` (`is_trusted_metadata`, single-FD TOCTOU-hardened `validate_candidate` using `O_NOFOLLOW | O_NONBLOCK`, grouped `ExtensionPin` replacing 7 coupled `Option` fields, new `extension_pin_invalidates_cache_and_rejects_escape_or_non_executable` test) and 5 macOS cross-Clippy fixes in `main.rs` and `autostart.rs`. All 12 Clippy gates (Windows ×4, macOS ARM64 ×4, macOS Intel ×4) pass with `-D warnings`.
- **B10** — **DONE** — Final independent audit **B1–B9: PASS WITH CONDITIONS** recorded; comparative release benchmarks (`5c1e389` vs `experiment/app-minimal`, EXE size + 3 interleaved isolated runtime repetitions) completed without stopping production AUM (`PID 33556`). No new code optimizations made.

## Final independent audit (B1–B9)
- Verdict: **PASS WITH CONDITIONS** (all code-level optimizations and 12/12 Clippy gates verified; open native/runtime QA conditions retained below).
- **TOCTOU boundary (auditor finding):** `macos_discovery.rs::validate_candidate` closes the TOCTOU window between metadata, Mach-O slice parsing (`macho_architectures_from`), and `FileIdentity` on a single open FD (`O_NOFOLLOW | O_NONBLOCK`). A residual TOCTOU boundary remains between discovery/revalidation and path-based child execution (`Command::new` / `/usr/bin/codesign`) because macOS does not spawn via `fexecve`; this residual boundary is mitigated by ancestor `directory_trust`, `FileIdentity` recheck, and `codesign`.

## LOC progression
Method: `count_main_app_loc.ps1` (main app, updater/signer excluded). No code changes in B10.

| Stage | Files | `prod_nb` | `prod_code` | `test_nb` | `test_code` | `slint_nb` | `slint_code` | Total `nb` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Baseline (`feat/v0.6.0-optimization`) | 43 | 22 714 | 21 024 | 15 569 | 14 944 | 2 620 | 2 375 | 40 903 |
| After Stage 4 | 44 | 20 967 | 19 501 | 14 063 | 13 448 | 2 512 | 2 270 | 37 542 |
| After Stage 5 | 44 | 20 843 | 19 377 | 14 052 | 13 437 | 2 512 | 2 270 | 37 407 |
| After B6 | 44 | 20 716 | 19 249 | 14 075 | 13 460 | 2 512 | 2 270 | 37 303 |
| After B7 | 44 | 20 904 | 19 422 | 14 231 | 13 611 | 2 512 | 2 270 | 37 647 |
| After B8 | 44 | 20 912 | 19 430 | 14 276 | 13 656 | 2 512 | 2 270 | 37 700 |
| **After B9** | **44** | **20 891** | **19 407** | **14 409** | **13 786** | **2 512** | **2 270** | **37 812** |
| **B9 Δ vs B8** | 0 | **−21 (−0.10%)** | **−23 (−0.12%)** | +133 | +130 | 0 | 0 | **+112** |
| **Cumulative vs Baseline** | +1 | **−1 823 (−8.03%)** | **−1 617 (−7.69%)** | **−1 160 (−7.45%)** | **−1 158 (−7.75%)** | **−108 (−4.12%)** | **−105 (−4.42%)** | **−3 091 (−7.56%)** |

Per-file `prod_nb` delta in B9: `macos_discovery.rs` −14, `main.rs` −5, `autostart.rs` −2. `test_nb` grew +133 due to the new `extension_pin_invalidates_cache_and_rejects_escape_or_non_executable` regression test and moving macOS test-only items under `#[cfg(test)]`.
Excluded updater/signer unchanged: 63 files, `prod_nb = 25 406`, `test_nb = 27 056`.

## B9 architectural assessment & verification
- **Simplified:**
  - `is_trusted_metadata` shared across `directory_trust`, `read_extension_metadata`, and `validate_candidate`.
  - `validate_candidate` now opens the canonical path once with `O_NOFOLLOW | O_NONBLOCK` (`ELOOP` -> `UnsafeExecutable`) and reads metadata, Mach-O slices (`macho_architectures_from`), and `FileIdentity` from the same open FD (eliminating 3 redundant path resolutions and the TOCTOU window).
  - 7 coupled `Option` extension fields on `DiscoveredExecutable` grouped into `ExtensionPin` with `ExtensionPin::still_current`.
  - Public `macho_architectures` / `macho_architectures_from` signatures preserved for updater callers (`update_channel.rs`, `update_helper/macos_runtime.rs`).
- **Kept intentionally (cannot simplify without weakening security):**
  - `codesign --verify --strict --all-architectures` with vendor Team IDs and Claude code identifier (cannot be replaced by blind execution).
  - `FileIdentity` pinning and ancestor `directory_trust` checks (protect against symlink/swap tampering).
  - `read_extension_metadata` (`O_NOFOLLOW | O_NONBLOCK`, size/entry caps, single-component `relativeLocation`), semver + `.obsolete` + ambiguity check, and `package.json` verification.
  - `run_bounded_command` (`process_group(0)`, `macos_child_has_exited`, `kill(-pid, SIGKILL)`, deadlines, cancellation) and isolated `claude_probe_env`.
  - Note: a large structural reduction of `macos_discovery.rs` is not possible without relaxing these invariants.
- **Verification:**
  - `cargo fmt --all` and `cargo fmt --all -- --check`: PASS.
  - **12/12 Clippy gates** (`--workspace`, `--locked`, `-D warnings`):
    - Windows: `--all-targets` dev (`4.89s`), `--all-targets --release` (`9.81s`), `--bins` dev (`3.18s`), `--bins --release` (`6.19s`) — PASS.
    - macOS `aarch64-apple-darwin`: `--all-targets` dev (`10.26s`), `--all-targets --release` (`10.81s`), `--bins` dev (`8.93s`), `--bins --release` (`10.02s`) — PASS.
    - macOS `x86_64-apple-darwin`: `--all-targets` dev (`14.55s`), `--all-targets --release` (`30.01s`), `--bins` dev (`11.82s`), `--bins --release` (`10.19s`) — PASS.
  - Windows tests (`--locked`):
    - `agent-usage-monitor-core`: **356 passed, 0 failed** (lib: 331 in `64.47s`, `claude_status_line_bridge`: 2, `verify_macos_release`: 4, `claude_bridge_process`: 1 in `0.26s`, doc-tests: 18 in `0.33s`).
    - `agent-usage-monitor-ui` (`autostart:: settings_geometry::`): **17 passed, 0 failed** (`0.00s`; `autostart`: 16, `settings_geometry`: 1).

## B10 comparative release measurements (`5c1e389` vs `experiment/app-minimal`)
- **Production AUM safety:** `PID 33556` (`C:\Users\fetis\AppData\Local\Programs\AgentUsageMonitor\agent-usage-monitor.exe`, start `2026-12-23T00:45:55.1042495+01:00`) verified identical before and after all runs.
- **Methodology & limitation:** Pure production `release` builds (`debug_assertions = false`, `opt-level = "s"`) were built into scratch dirs solely for exact EXE size comparison. Pure production binaries cannot run concurrently alongside live production AUM (`PID 33556`, `"Local\\AgentUsageMonitor.Singleton"`, production HKCU side effects), so runtime measurements used identical `release` profile builds with `opt-level = "s"` and `debug-assertions = true` under `--qa-isolated --empty` with fresh isolated `APPDATA`/`LOCALAPPDATA`, 3 interleaved repetitions (`baseline #1, candidate #1, ...`), 2 s post-show settle, `WM_CLOSE` to hide `SettingsWindow` (filtered by `Window Class`, ignoring hidden `Winit Thread Event Target`), 3 s hidden idle warm-up, and 20 s hidden idle sampling on a 16-logical-CPU Windows host.
- **EXE size (pure production `release`, `opt-level = "s"`, `debug_assertions = false`):**
  - Baseline `5c1e389`: `16 877 568` bytes (`16.10 MiB`)
  - Candidate `experiment/app-minimal`: `16 369 664` bytes (`15.61 MiB`)
  - Delta: **`−507 904` bytes (`−496.0 KiB`, `−3.01%`)**
- **Runtime comparison (3 interleaved repetitions, 20 s hidden idle):**

| Metric | Baseline `5c1e389` (mean / median) | Candidate `experiment/app-minimal` (mean / median) | Δ (mean / median) |
|---|---:|---:|---:|
| Startup to visible `SettingsWindow` (ms) | `162.3` / `153.0` (`151.6, 153.0, 182.2`) | `318.4` / `120.6` (`718.4*, 120.6, 116.2`) | `+156.1 (+96.22%)` / **`−32.4 (−21.18%)`** |
| Idle CPU (`TotalProcessorTime`, ms / 20 s) | `57.29` / `62.50` (`31.25, 62.50, 78.12`) | **`0.00` / `0.00`** (`0.00, 0.00, 0.00`) | **`−57.29` (below 15.625 ms quantum)** |
| Idle CPU (% of 1 core / % of 16-CPU system) | `0.2863%` / `0.0179%` (med `0.3123%` / `0.0195%`) | **`0.0000%` / `0.0000%`** | **`−0.2863 pp` / `−0.0179 pp`** |
| Idle wake-ups proxy (`ContextSwitches/s`) | `36.31` / `36.22` (`36.22, 36.18, 36.54`) | **`0.05` / `0.05`** (`0.05, 0.05, 0.05`) | **`−36.26/s (−99.86%, ~726× fewer)`** |
| Working Set — Settings open (MiB) | `29.31` / `29.33` | **`28.56` / `28.25`** | **`−0.75 (−2.56%)`** / **`−1.08`** |
| Working Set — hidden idle (MiB) | `29.31` / `29.33` | **`28.56` / `28.26`** | **`−0.75 (−2.56%)`** / **`−1.07`** |
| Private Bytes — Settings open (MiB) | `8.09` / `8.09` | **`7.19` / `7.18`** | **`−0.90 (−11.13%)`** / **`−0.91`** |
| Private Bytes — hidden idle (MiB) | `8.09` / `8.09` | **`7.19` / `7.18`** | **`−0.90 (−11.13%)`** / **`−0.91`** |
| Thread count (hidden idle) | `11` (`11–11`) | `11` (`11–11`) | `0` (`0.00%`) |

  *`candidate rep #1` (`718.4 ms`) was the first ever launch of the newly compiled candidate EXE (cold OS/AV scan); baseline had already been run once during the window-handle probe. Warm runs #2 and #3 were `120.6 ms` and `116.2 ms` vs baseline `153.0 ms` and `182.2 ms`.
  **Note on CPU granularity:** Windows `TotalProcessorTime` uses a 15.625 ms tick quantum, so `0.00 ms` over 20 s means `< 15.6 ms` (`< 0.08%` of 1 core); this is independently corroborated by kernel context switches falling from `36.31/s` to `0.05/s`.

## Unverified limitations / Final QA checklist
- **Clean-host unisolated production release measurement:** repeat startup/idle benchmark with pure `debug_assertions = false` release binaries when production AUM is stopped (not possible in this session without stopping `PID 33556`).
- **Residual macOS TOCTOU boundary:** see Final independent audit above (`validate_candidate` open-FD pinning vs path-based `Command::new` / `/usr/bin/codesign`).
- **B7 startup tray buffer (`MAX_PENDING_TRAY_EVENTS = 32` in `tray.rs`):** verify in final QA that rapid early startup broadcasts (`TaskbarCreated`, `Resumed`) are not dropped before `install_dispatcher` runs and that `Pointer` events remain properly excluded from the buffer.
- **B8.2 Mac visual verification acceptance condition:** required on macOS (Light, Dark, High Contrast, Reduce Transparency) before approving any replacement of `sample_window_surface` (offscreen `NSWindow`/`NSVisualEffectView`) with direct `NSColor::windowBackgroundColor()`.
- **Native macOS test execution (both Intel & Apple Silicon):** cross-Clippy passes cleanly for all 8 macOS gates (`aarch64-apple-darwin` and `x86_64-apple-darwin`), but **native macOS test execution** (`macos_discovery` incl. new `extension_pin_invalidates_cache_and_rejects_escape_or_non_executable`, `macos_appearance::observe_changes`, `macos_hover`, `macos_settings_fit_leaves_no_scroll_on_any_page_or_language`, `compact_settings_fit_every_language`, `MacosStartupState`, `SharedLocale` removal) remains open until run on a Mac host.
- **Live runtime GUI QA (Windows & macOS):** Settings drag between monitors with different DPI, `WM_DPICHANGED`, `WM_DISPLAYCHANGE`, `WM_SETTINGCHANGE`, manual resize retention across close/reopen, live `WS_EX_NOACTIVATE` / `WS_EX_TOOLWINDOW` / Alt+Tab / taskbar behavior under `WM_STYLECHANGING`, real Explorer restart (`TaskbarCreated`), sleep/resume (`WM_POWERBROADCAST`), rapid tray `WM_MOUSEMOVE` hover/leave/refresh hold, DPI icon inspection, lazy Settings, rapid login-item clicks, and MSIX `StartupTask` runtime.
- No commit, push, merge, or full CI executed.

## Next action
Branch `experiment/app-minimal` is ready for owner integration review (pending the open native/runtime QA conditions above).
