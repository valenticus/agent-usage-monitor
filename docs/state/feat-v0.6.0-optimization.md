# State: feat/v0.6.0-optimization

_Handoff file for this branch, in the Agent Kit `handoff` skill format. Only this branch's agent edits it._

## Goal and constraints
- v0.6.0 = optimisation and simplification: shrink production code, redundant tests, architecture, duplication and dependencies; speed is secondary. 20% fewer lines is an orientation, not a quota.
- Frozen v0.5.0 contracts (D5): manifest/key-status schema 1, journal schema 1, macOS handoff protocol 1, Windows `recovery-<tx>.json`, `macos_update_management_consent` in settings, TrustStore file. DMG stays (D2). Threat model is not weakened (D1). QA harnesses stay until the final QA (D6). One physical Intel Gate X at the end of the macOS block (D9).
- No version bump, no new dependencies, no new features, no production keys B/P, no merge or release. Commit/push only on request.
- Full Stage 0 report (outside the repo): `C:\Users\fetis\AUM-archive\AUM-v0.6.0-stage0.md`. LOC counter and its output are not in the repo; the method is described in that report.

## Done
- Stage 0 (Foundation): LOC baseline with one reproducible method, subsystem split, test baseline, contract coverage review, 6 golden checks (5 new tests + 1 extended) + 4 byte fixtures. No production code changed (production LOC identical before/after).
- Baseline v0.5.0 (= `rust/` at HEAD, non-blank lines): production Rust 47 774 + QA-only Rust 2 024, test Rust 43 539, Slint 2 620, total 95 957 (independent `git grep` check: 95 953).

## Git state
- Branch `feat/v0.6.0-optimization`, created from `main`; HEAD `4c07349801a294ba03d325993a88e56407e162f2` (= origin/main). Stage 0 changes are uncommitted.

## Changed files
- Tests only: `journal.rs`, `store.rs`, `trust_tests.rs` (core); `settings.rs`, `update_helper/engine.rs`, `update_helper/macos_handoff.rs` (ui): +194 lines, all inside `#[cfg(test)]`.
- New fixtures: `rust/agent-monitor-core/tests/fixtures/v0.5.0/{key-status.json,key-status.json.sig,release-manifest.json,release-manifest.json.sig}` (published v0.5.0 bytes, public data).
- New: this state file.

## Checks
- Windows host: `cargo fmt --all --check` OK; `cargo clippy --workspace --all-targets --locked -- -D warnings` OK; `cargo test --workspace --locked --no-fail-fast` OK (core 340, bridge 3, verifier 4, bridge process 1, UI 535 + 4 ignored, doctests 18).
- One earlier cold-build run failed `codex::tests::cancellation_kills_child_and_returns_cancelled_error` ("mock app-server descendant did not start"); it passes alone and in two later full runs: a pre-existing timing flake, unchanged code.
- NOT RUN (limitations): macOS jobs (`macos-intel`, `macos-arm64`), so the new macOS-only test `protocol_1_files_keep_their_names_and_wire_shape` is unverified; `windows-packaging` (Inno, MSIX); Python packaging tests (no Python on this machine).

## Decisions (and why)
- D1–D9 as listed under constraints; profile = groups 1+2+3a, group 3b not implemented.
- Golden tests use the real published v0.5.0 documents (verified under production anchors) instead of synthetic ones, because a synthetic document cannot catch a drift from what installed v0.5.0 clients actually read and wrote.

## Blockers
- Stage 0 acceptance by the owner. macOS CI for the new macOS test needs a push (owner decision).

## Next actions
1. Owner accepts Stage 0 (and decides commit/push so macOS CI can confirm the new test).
2. Stage 1: X1, X2, F-09, F-23, F-24, F-01, F-25, unused code, redundant tests (each removed test group with reason and remaining coverage).
3. Stage 2: F-14, F-12, F-19, F-26, F-11, F-27, F-13, test reduction, Windows regression QA N1/B1/P1.
4. Stage 3: M12 → M5 → M6 + M4 → M3, one Intel Gate X. Final: regression, performance, QA, release.
