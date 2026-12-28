# State: refactor/ff4-startup-approved

_Handoff file for this branch. Only this branch's agent edits it._

## Goal and constraints

FF-4 from the Fastframe audit backlog (table in [refactor state](refactor-test-suite-cleanup.md)):
the unpackaged Windows build honours `StartupApproved\Run`. Read it, never write it; leave
`reconcile_autostart` and `is_enabled_for` alone; no macOS or MSIX change, new dependency, UI
element or translation. No merge or release.

## Status (2026-12-28) - implemented, CI and audit pending

Branched from `7f1aa1f`.

- `autostart.rs`: `status_for` returns `DisabledInWindows` when AUM's `Run` value matches this EXE
  and its approval record is off. Off means exactly 12 `REG_BINARY` bytes starting `03 00 00 00`;
  absent, `02`, unknown, damaged or unreadable counts as on. New `click_target`.
- `settings_ui.rs`: the toggle handler reads `status_for` and writes nothing when Windows owns the
  state, so a window drawn earlier cannot delete the `Run` value.
- LOC: production code 31 366 -> 31 395 (+29), tests 25 655 -> 25 705 (+50), `#[test]` 853 -> 855.
- Local checks: `cargo test --workspace` pass (UI 351, 2 ignored), clippy `-D warnings` for Windows,
  `x86_64-apple-darwin` and `aarch64-apple-darwin`, `fmt --check`, `git diff --check`.

## Problem and verification (isolated test build: own value name and mutex, own `APPDATA`)

- Before (`7f1aa1f`, real Task Manager, owner's clicks): **Disable** wrote `03 00 00 00 ...`; AUM
  still showed On after a restart, and Off then On in AUM left `03`. **Enable** wrote `02`. AUM never
  changed the record.
- After (record written by the test script, real Settings window): with a window still showing On,
  a click after `03` kept the `Run` value and showed Off; after a restart the toggle is Off with the
  "turned off in Windows" hint and a click writes nothing; `launch_at_startup` stays true; `02` and
  an unknown `07` show On; Off and On still work.
- Production `Run`, approval record, settings hash and process were unchanged.

## Limits

- The record format is undocumented; only `02` and `03` were seen, on one Windows 11 machine.
- Real Task Manager was not used again on the fixed build. No sign-out/sign-in, Windows 10,
  installed (Inno) copy or Settings > Apps > Startup check.
- The existing hint names `AgentUsageMonitor` in Settings > Apps > Startup; the name shown there for
  the EXE was not checked.
- The locked toggle was clicked through UI Automation, not with a mouse.
