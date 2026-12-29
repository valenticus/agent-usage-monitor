# State: refactor/ff4-settings-refresh

Base: `feat/v0.6.3-optimization` at `1bd5059`. Updated 2026-12-28. **ACCEPTED** by the
owner: code `e0502c5`, to be fast-forwarded into `feat/v0.6.3-optimization`. No merge into `main`
and no release.

## Defects (Windows EXE builds)

1. The sign-in row was re-read only on a full Settings rebuild. Reopening a clean window, or returning
   to it, kept the old state until AUM restarted (with providers off nothing marks Settings dirty).
   After Enable the toggle stayed Off and locked.
2. FF-4 recognized only Task Manager's records (`03` off, `02` on). Settings > Apps > Startup writes
   `01 00 00 00 <FILETIME>` (off) and `00 …` (on), measured on Windows 11 26300. After turning AUM off
   there the toggle showed On, and a click deleted the `Run` value.

## Fix

- `autostart.rs`: `01` counts as off besides `03`. Other first bytes still count as on.
- `settings_ui.rs`: `refresh_startup_row` re-reads the row (read-only); called when a clean Settings
  window is shown.
- `settings_geometry.rs`: the existing Settings window subclass calls it on `WM_ACTIVATE`.
- No timers, polling, dependencies or `StartupApproved` writes. MSIX returns early (startup task);
  macOS code path is unchanged.
- Net lines: production +53, tests +30.

## Verification

- `cargo test --locked --workspace`, fmt, clippy `-D warnings` (Windows, both macOS targets),
  `git diff --check`: pass. The new test fails without the refresh call.
- Physical, isolated debug copy (value `AUMTest-SR`, own profile, providers and updates off), real
  mouse clicks: baseline reproduced both defects; the fixed build passed disable/enable while open,
  focus return, close/reopen, restart, clicks in each state, and AUM's own off/on.
  Windows Settings > Startup was operated for real (`01`/`00`); Task Manager's `03`/`02` records were
  written directly to the test value.
- Real Task Manager on the fixed build: PASS. Disable and Enable with Settings open and closed, focus
  return, close/reopen, the locked toggle ignores a click, and after Enable the toggle works. Done with
  a one-off elevated helper the owner approved: it could only read and click inside Task Manager; AUM
  ran unelevated. The test row was verified as the only selection before every press. UAC settings
  unchanged, helper and Task Manager closed. Windows does not pass unelevated clicks while Task Manager
  is in front, so focus was returned by minimizing it first.
- Test values, profile and tray record removed; production AUM untouched (same process).

## CI

Rust CI 52357813651 on `e0502c5`: 4/4 PASS on attempt 2 (GitHub assigned no `macos-arm64` runner to
the first one). Both new or changed tests ran on `windows-x64`.

## Acceptance

- Code commit `e0502c5`; Rust CI 52357813651: 4/4 PASS.
- Independent audit by Antigravity: PASS, with the remarks below.
- Physical QA, Task Manager and Windows Settings: PASS.

Audit remarks, none blocking (as reported by the owner):

1. Opening Settings can read HKCU twice, through `flush_settings_before_show` and `WM_ACTIVATE`. It
   creates no loop and no background polling. `WM_ACTIVATE` also does not exclude the minimized state
   reported in `HIWORD(wparam)`.
2. A theoretical TOCTOU between the probe and the read in `turned_off_at`: after the size check,
   `data.len() == 12` is not checked again. The practical risk is minimal.
3. At audit time this document had an uncommitted update with the CI and physical QA results.
   Resolved by the acceptance commit.

## Limitations

- An open, unfocused Settings window updates only when activated.
- The hint says `AgentUsageMonitor`; Windows lists the file as `agent-usage-monitor`.
- Windows 10 not checked.

## Next actions

- None on this branch; it is kept. Remaining v0.6.3 work is in the `feat/v0.6.3-optimization` state
  document.
