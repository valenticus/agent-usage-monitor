# State: feat/v0.6.0-optimization

_Handoff file for this branch, in the Agent Kit `handoff` skill format. Only this branch's agent edits it._

## Goal and constraints
- v0.6.0 = optimisation and simplification: shrink production code, redundant tests, architecture, duplication and dependencies; speed is secondary. 20% fewer lines is an orientation, not a quota.
- Frozen v0.5.0 contracts (D5): manifest/key-status schema 1, journal schema 1, macOS handoff protocol 1, Windows `recovery-<tx>.json`, `macos_update_management_consent` in settings, TrustStore file. DMG stays (D2). Threat model is not weakened (D1). QA harnesses stay until the final QA (D6). One physical Intel Gate X at the end of the macOS block (D9).
- No version bump, no new dependencies, no new features, no production keys B/P, no merge or release. Commit/push only on request.
- Full Stage 0 report (outside the repo): `C:\Users\fetis\AUM-archive\AUM-v0.6.0-stage0.md`. LOC counter and its output are not in the repo; the method is described in that report.

## Done
- Stage 0 (Foundation): LOC baseline with one reproducible method, subsystem split, test baseline, contract coverage review, 6 golden checks (5 new tests + 1 extended) + 4 byte fixtures. No production code changed (production LOC identical before/after).
- Stage 0 committed as `83c8880`, CI 4/4 green.
- Stage 1 (Safe Code Reduction), uncommitted, awaiting owner acceptance: dead `UpdateState` machine + `update_orchestration` + dead policy/recovery/store items removed; `Prepared` journal on macOS startup is now closed (F-01); duplicate helpers/hash loops merged; all `allow(dead_code)` narrowed or removed. Full report: `C:\Users\fetis\AUM-archive\AUM-v0.6.0-stage1.md`. Production non-blank 47 774 -> 47 171, tests 43 716 -> 43 263.
- Baseline v0.5.0 (= `rust/` at HEAD, non-blank lines): production Rust 47 774 + QA-only Rust 2 024, test Rust 43 539, Slint 2 620, total 95 957 (independent `git grep` check: 95 953).

## Git state
- Branch `feat/v0.6.0-optimization`; HEAD `83c88804c6ab4b907f5d410c90d8929a89e5a4fb` (Stage 0, pushed). Stage 1 changes are uncommitted.

## Changed files
- Tests only: `journal.rs`, `store.rs`, `trust_tests.rs` (core); `settings.rs`, `update_helper/engine.rs`, `update_helper/macos_handoff.rs` (ui): +194 lines, all inside `#[cfg(test)]`.
- New fixtures: `rust/agent-monitor-core/tests/fixtures/v0.5.0/{key-status.json,key-status.json.sig,release-manifest.json,release-manifest.json.sig}` (published v0.5.0 bytes, public data).
- New: this state file.

## Checks
- Windows host: `cargo fmt --all --check` OK; `cargo clippy --workspace --all-targets --locked -- -D warnings` OK; `cargo test --workspace --locked --no-fail-fast` OK (core 340, bridge 3, verifier 4, bridge process 1, UI 535 + 4 ignored, doctests 18).
- One earlier cold-build run failed `codex::tests::cancellation_kills_child_and_returns_cancelled_error` ("mock app-server descendant did not start"); it passes alone and in two later full runs: a pre-existing timing flake, unchanged code.
- NOT RUN (limitations): macOS jobs (`macos-intel`, `macos-arm64`), so the new macOS-only test `protocol_1_files_keep_their_names_and_wire_shape` is unverified; `windows-packaging` (Inno, MSIX); Python packaging tests (no Python on this machine).

- Stage 1 checks: fmt OK; clippy -D warnings OK on x86_64-pc-windows-msvc, aarch64-apple-darwin and x86_64-apple-darwin (cross `cargo clippy --all-targets`, compile only); `cargo test --workspace` on Windows OK (core 326, UI 531 + 4 ignored, doctests 18); `git diff --check` OK.
- Stage 1 limitation: macOS code (F-01 fix + its test, hash dedup, HandoffStep flattening) is only compiled/linted locally via cross-check, NOT run; macOS tests need CI after an owner-approved push.

## Decisions (and why)
- D1–D9 as listed under constraints; profile = groups 1+2+3a, group 3b not implemented.
- Golden tests use the real published v0.5.0 documents (verified under production anchors) instead of synthetic ones, because a synthetic document cannot catch a drift from what installed v0.5.0 clients actually read and wrote.

## Blockers
- Stage 0 acceptance by the owner. macOS CI for the new macOS test needs a push (owner decision).

## Next actions
1. Owner accepts Stage 1 and decides commit/push (macOS CI confirms F-01 test and macOS-only edits).
3. Stage 2: F-14, F-12, F-19, F-26, F-11, F-27, F-13, test reduction, Windows regression QA N1/B1/P1.
4. Stage 3: M12 → M5 → M6 + M4 → M3, one Intel Gate X. Final: regression, performance, QA, release.

## Stage 2 (uncommitted, independent audit PASS WITH CONDITIONS; finalized, CI pending)
- Done: F-14 (shared discovery cache), F-12 (RecordingTransport removed; `AuthorizedOffer.documents()`), PENDING_UPDATE duplicate removed, shared test doubles/helpers. F-11, F-26, `Distribution`/`Channel` merge deliberately NOT done (reasons in `C:\Users\fetis\AUM-archive\AUM-v0.6.0-stage2.md`).
- Finalization: F-19 codex setups merged via `install_extension`; F-11/F-26/F-13/Distribution↔Channel reviewed and deferred (reasons in the report).
- D8: prod 47 018, tests 43 044, QA 2 015 (total Rust+Slint 94 697; -1 260 vs v0.5.0).
- Limitations: macOS tests not run (cross-clippy only); known Codex flake failed once in the full Windows run, passes alone; Windows N1/B1/P1 pending.

## Stage 3 (uncommitted, awaiting acceptance)
- Done: 3.1 M12 (VerifiedHelperIdentity wraps PersistedHelperIdentity; single FileIdentity in macos_recovery). Prod -30 (D8 prod 46 988; total 94 667; -1 290 vs v0.5.0).
- Not done, needs native macOS evidence or owner decision: M5 private record (schema-2 sidecars are cross-version; legacy reader cancels the saving), M6/M4 RENAME_SWAP slot, M3 copyfile vs ditto (ditto kept), F-11/F-13/F-26 (no net gain). Experiments and acceptance criteria: C:\Users\fetis\AUM-archive\AUM-v0.6.0-stage3.md.
- Limitations: no macOS tests run locally (cross-clippy only); nothing pushed.
