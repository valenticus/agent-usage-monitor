# State: refactor/ff4-settings-refresh

Base: `feat/v0.6.3-optimization` at `1bd5059`. Updated 2026-12-28. **Not committed; waiting for the
owner.** No merge or release.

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

## Limitations

- An open, unfocused Settings window updates only when activated.
- The hint says `AgentUsageMonitor`; Windows lists the file as `agent-usage-monitor`.
- CI not run (no commit). Windows 10 not checked.

## Next actions

- Owner: commit, CI and integration.
