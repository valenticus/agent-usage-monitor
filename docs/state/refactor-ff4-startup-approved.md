# State: refactor/ff4-startup-approved

_Handoff file for this branch. Only this branch's agent edits it._

## Goal and constraints

FF-4 from the Fastframe audit backlog (table in [refactor state](refactor-test-suite-cleanup.md)):
the unpackaged Windows build honours `StartupApproved\Run`. Read it, never write it; leave
`reconcile_autostart` and `is_enabled_for` alone; no macOS or MSIX change, new dependency, UI
element or translation. No merge or release.

## Status (2026-12-28) - ACCEPTED

Branched from `7f1aa1f`.
Commit `1f47722`, pushed.

Rust CI [52309245511](https://github.com/valenticus/agent-usage-monitor/actions/runs/52309245511)
4/4 PASS on `1f47722`. `macos-arm64` was cancelled in the first three attempts because GitHub
assigned no hosted runner, and passed on attempt 4. Independent audit (Antigravity): PASS (reported
by the owner). Physical Windows QA: PASS with two non-blocking remarks (below).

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

## Physical QA of the fix (2026-12-28, build of `1f47722`, owner's clicks): PASS with two remarks

Isolated unpackaged EXE (own value name and mutex,
own `APPDATA`, `--empty`), real Task Manager, real mouse.

- A window still showing On 28 s after **Disable**: the click wrote nothing, `Run` stayed, the
  toggle became Off and locked with the hint; the same after a restart.
- **Enable**: On after a restart; Off and On by mouse removed and restored `Run`.
- Non-blocking remark 1: the app name in the hint is inaccurate. It says `AgentUsageMonitor`;
  Settings > Apps > Startup and Task Manager list the EXE as `agent-usage-monitor`.
- Non-blocking remark 2: updating the autostart state after **Enable** without restarting AUM is not
  confirmed. The open window stayed Off and locked until the restart; closing and reopening Settings
  was not checked.
- Test values removed; production `Run`, approval record, settings hash and process unchanged.

## Limits

- The record format is undocumented; only `02` and `03` were seen, on one Windows 11 machine.
- No sign-out/sign-in, Windows 10 or installed (Inno) copy check.
