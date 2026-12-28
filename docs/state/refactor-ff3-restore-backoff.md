# State: refactor/ff3-restore-backoff

_Handoff file for this branch. Only this branch's agent edits it._

## Goal and constraints

FF-3 from the Fastframe audit backlog (table in [refactor state](refactor-test-suite-cleanup.md)):
pace the three rollback restore runs on Windows (1 s before the second, 4 s before the third). Keep
the attempt limit, the journal, the hash checks and the rollback guarantees. No macOS behaviour
change, no FF-4, merge or release.

## Status (2026-12-28) - ACCEPTED

Branched from `32db9ef`. Commit `a4c4b01`. Independent audit (Antigravity): PASS (reported by the
owner). Rust CI [52284785701](https://github.com/valenticus/agent-usage-monitor/actions/runs/52284785701)
4/4 PASS on `a4c4b01`. `macos-arm64` was cancelled in the first three attempts because GitHub
assigned no hosted runner, and passed by attempt 5. The new test is `ok` on `windows-x64` (UI 349,
2 ignored); both macOS jobs ran core 310 and UI 353 (+1 ignored).

- `tx.rs`: `PlatformHelper::restore_retry_pause(completed_runs)`, a no-op by default, called by
  `rollback_loop` between runs, before the next run is counted.
- `windows_handoff.rs`: the Windows adapter sleeps 1 s / 4 s. The macOS adapter keeps the default.
- One test: `a_briefly_locked_file_is_restored_on_the_third_paced_run` (real installer backup and
  restore, 2.5 s lock, takes 5 s). It fails with `Broken` when the sleep is removed.
- LOC: production code 31 355 -> 31 366 (+11), tests 25 592 -> 25 655 (+63), `#[test]` 852 -> 853.
- Local checks: `cargo test --workspace` pass (UI 349, 2 ignored), clippy `-D warnings` for Windows,
  `x86_64-apple-darwin` and `aarch64-apple-darwin`, `fmt --check`.

## Reproduction and verification (isolated, temporary folders)

- Before: a 100-500 ms lock spent all three runs within 80 ms and left the transaction `Broken`, on
  both Installer and portable; the file was restorable as soon as the lock was released.
- After, with the real pauses, both channels: lock 100 / 500 ms -> run 2 succeeds; 2.5 s -> run 3;
  8 s -> still `Broken` (limit unchanged).
- AUM started during a pause (built exe, isolated `APPDATA`, journal `RollingBack`, helper lock
  held): refused by `start_gate`, exit 0, journal and update folder unchanged. Installer layout only;
  the gate does not depend on the channel.
- Restore while a process runs from the target exe: installer restore fails and leaves the file
  untouched, succeeds after exit; portable restore renames it away and succeeds.

## Limits

- Locks were simulated with `share_mode`; no real antivirus, no physical install or rollback.
- A refused copy of AUM holds its exe briefly (about 1.9 s on its first launch here), so it can cost
  one installer run.
- macOS behaviour is covered by CI tests only; no rollback was run on a real Mac.
