# State: refactor/ff2-autostart-trace

_Handoff file for this branch. Only this branch's agent edits it._

## Goal and constraints

FF-2 from the Fastframe audit backlog (table in [refactor state](refactor-test-suite-cleanup.md)):
remove the macOS autostart timing trace. Keep state and error messages; do not change login item or
ServiceManagement behaviour. No FF-3, FF-4, merge or release.

## Done (2026-12-27) - ACCEPTED

Commit `9f0e64a`. Independent audit: PASS (reported by the owner). Rust CI
[52176868148](https://github.com/valenticus/agent-usage-monitor/actions/runs/52176868148) 4/4 PASS
on the first attempt; on both macOS runners core 310 and UI 353 (+1 ignored), autostart tests
included.

- Removed `AUM_AUTOSTART_TRACE`, `trace_macos_timing`, all `AUTOSTART_TIMING` stages and the
  `Instant` timers and temporaries that only fed them (`autostart.rs`, `settings_ui.rs`).
- Unchanged: order and arguments of `status` / `register` / `unregister`, the verification read,
  `after_failed_change`, and every `AUTOSTART:` message (state, `NSError` domain/code/description,
  read, save and worker failures).
- LOC: production code 31 439 -> 31 355 (-84), raw 37 138 -> 37 051 (-87). Test code unchanged
  (25 592), `#[test]` 852.

## Decision (owner, 2026-12-27)

The analysis verdict was GO and the owner ordered the removal. The trace was added for the M7.2
toggle latency investigation (2026-12-04, [feat-macos](feat-macos.md)), which is closed; CI,
packaging and QA scripts never used it.

**What is lost:** only the per-stage latency measurement. It printed durations, never states or
errors, and only for a process started from a terminal. If the switch is slow again, restore the
timers temporarily (this commit reverted) or use external macOS tools (not verified here).

## Git state

- Branch from `c534050`; code commit `9f0e64a`, pushed. The branch is kept.
- On the owner's command `feat/v0.6.3-optimization` is fast-forwarded to the commit with this record
  (it changes only this document after `9f0e64a`).

## Checks (Windows, Rust 1.101.0)

- fmt, `git diff --check`: PASS.
- Clippy `-D warnings`: workspace and core `offline-signer` on Windows and both Apple targets,
  ui `macos-qa` on both Apple targets: PASS.
- `cargo test --workspace --locked`: core 306, UI 348 (+2 ignored), others 22; `--release`: UI 346
  (+2 ignored): PASS.
- No reference to the trace left in `rust/*/src`, `rust/*/tests`, `packaging`, `.github`, `README.md`.

## Limitations

- The changed code is macOS-only: compiled here, not run. The login item switch was not exercised on
  a Mac. Offline-signer tests not rerun (core unchanged).

## Next actions

- FF-3 and FF-4 only on the owner's command. No merge or release without the owner.
