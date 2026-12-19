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
- Branch `feat/v0.6.0-optimization`; see "Re-engineering plan (R1-R4)" below for the current commits (latest code commit `f1406c5`). The Stage 0-3 sections further down are historical; the re-engineering plan replaces Stage 3 and WP1-WP4.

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

## Re-engineering plan (R1-R4), replaces Stage 3 and WP1-WP4
Source: `AUM-v0.6.0-updater-reengineering-plan.md` (owner, 19.12.2026). Goal: substantially reduce the updater's own production and test code while keeping every guarantee (auto-update on Windows Installer/Portable and macOS Intel/ARM64, Store/Homebrew isolation, consent, Gatekeeper, authenticity/integrity, anti-replay, downgrade protection, revocation, crash recovery, auto-rollback on a failed health check, threat model). 40k LOC is a hypothesis, not a quota. Frozen: manifest/key-status schema 1, journal schema 1, handoff protocol 1, `recovery-<tx>.json`, `macos_update_management_consent`, TrustStore files, DMG. Ledger, fence and ditto stay until E4/E5 equivalence is proven.
- **R1** macOS single-slot rollback candidate: DONE as a candidate, see below. Not final.
- **R2** verification: E1-complete, E3 R1/R3, E4/E5, Gate X on a physical Intel Mac in one session, Codex audit, then deletion of replaced code. A disposable QA signer needs separate approval.
- **R3** rest of the updater, based on the real diff. NOT started.
- **R4** final D8, CI 4/4, G1-G6, Gate X, B/P key migration before signing; version bump, merge and release only by separate approval.

## R1 (candidate, verified by CI, not finally accepted)
- Owner status: "R1 preliminarily accepted as a candidate; final acceptance after R2".
- Design: no second copy of the old app. After the forward `RENAME_SWAP` the original old inode sits in the transaction slot (`Agent Usage Monitor.app` in the tx dir) and is the rollback copy; rollback is the reverse exchange. Restore verifies the slot (signed bundle, `bundle_digest == swap-state digest`, helper provenance vs `recovery-identity.json`) and that the pinned pair is exactly (staged, old). Homebrew guard kept. Removed from production: ditto backup copy, restore.app copy with quarantine/resume, `remove_backup_checked` deferral, `RecoveryOperation::RemoveBackup`, `CopySourceValidation::PrivateRoot`. Kept: ledger, fence, ditto for staging, schema-2 sidecars, legacy cleanup names.
- Recorded-pair validation (`validate_swap_slots`) was relaxed on purpose: the copied backup is optional, and the digest file may remain after a Healthy cleanup without a backup (the digest still has to equal the swap-state digest). To be examined by the Codex audit in R2.
- Commits on `feat/v0.6.0-optimization`: `daa0caa` WP1 (Windows fixtures), `7de86b7` WP2 (core fixtures), `7122fbd` R1, `7e6b095` and `f1406c5` (fixes found by the first native CI runs). No AI attribution.
- CI: runs 50464305930 and 50465830575 failed on macOS (first R1 push: validator required the backup copy; second: 6 tests). Run **50467543936 on `f1406c5`: 4/4 PASS** (windows-x64, windows-packaging, macos-intel, macos-arm64). Native macOS tests that ran and passed on both architectures: `stale_crash_after_the_swap_restores_the_original_idempotently`, `one_scoped_old_caller_rolls_back_across_forward_and_reverse_swaps`, `scoped_interrupted_reverse_swap_resumes_to_rolled_back`, `homebrew_takeover_stops_rollback_without_mutating_live_data`, `a_corrupted_backup_is_broken_and_the_installed_bundle_is_left_alone`, `d1_abandoned_ditto_is_fenced_before_registered_root_clear`, the new legacy tests below. Counts per macOS job: core 328, UI 632 (+2 ignored), G1-G6 18 passed.
- Local Windows checks before the last two fixes: fmt, clippy, `cargo test --workspace` (core 326, UI 527), G1-G6; the last two commits only touch macOS-only code (cross-clippy for both macOS targets clean, Windows CI green).

## Transitional v0.5.0 mechanism (owner decision for D-A/D-C/D-G)
- Problem: before the exchange the app on disk is still v0.5.x, and its own recovery needs the copied backup and its digest; without them it would fail and could block AUM start.
- Mechanism: `legacy_copy_required(old_version)` (installed version below 0.6, unparsable counts as legacy) makes `create_backup` also write the verified ditto copy `<backup>.app` (signed-verified, digest-checked, ledger entry). v0.6 never restores from it; rollback always goes through the slot. The copy is removed with the transaction directory. One architecture, one extra branch (about +30 production lines). Remove it when 0.5.x is out of support.
- Tests (native CI, both macOS): `legacy_copy_is_required_only_for_versions_a_v0_5_app_can_recover`, `a_transaction_from_v0_6_keeps_no_second_copy_of_the_old_app`, `a_transaction_from_v0_5_also_holds_the_verified_copy_a_v0_5_recovery_needs`, `a_v0_5_transaction_interrupted_before_the_swap_is_recoverable_by_either_version` (points 1, 2), `a_v0_5_transaction_rolls_back_through_the_slot_and_cleanup_removes_the_copy` (crash points 4, 5, 6), `a_v0_5_transaction_that_becomes_healthy_removes_the_copy_with_the_slot`.
- **Cross-version compatibility is NOT finally confirmed.** These tests exercise the v0.6 code against artifacts shaped like v0.5; a real v0.5.0 binary recovering a transaction left by v0.6 (and the reverse) has not been run. That is an R2 item.
- Abandoned ditto: protection kept. Fence before registered-root clear and its test are unchanged; the `AbandonDittoChild` fault mode is restored; new E2E test `an_abandoned_ditto_in_the_legacy_backup_copy_is_fenced_before_the_root_is_cleared` passes on both architectures. The old restore.app end-to-end test was removed with its mechanism. Protection must not be removed before E4 confirmation or proof that the scenario is gone.

## D8 LOC (method: `loc.js WORKTREE`, code + comment non-blank)
| | PROD | Tests | QA | Slint | Total |
|---|---|---|---|---|---|
| v0.5.0 | 47 774 | 43 539 | 2 024 | 2 620 | 95 957 |
| after WP1 | 46 988 | 42 821 | 2 015 | 2 620 | 94 444 |
| after WP2 (`7de86b7`) | 46 988 | 42 748 | 2 015 | 2 620 | 94 371 |
| at `f1406c5` | 46 510 | 42 113 | 2 015 | 2 620 | **93 258** |
| delta vs v0.5.0 | -1 264 | -1 426 | -9 | 0 | -2 699 |
| delta vs `7de86b7` | -478 | -635 | 0 | 0 | -1 113 |
R1 alone removes about 3 percent of the total; the 40k hypothesis is not supported by R1 alone.

## Residual risks
- Not verified physically: E3 R1/R3, E4/E5, Gate X on a physical Intel Mac, visible banners, real clicks, logout/login, downloaded-app Gatekeeper behaviour, Apple Silicon GUI runtime, Windows installer and Store runtime. These are explicit limitations, not claims.
- Cross-version v0.5.0 <-> v0.6 recovery is untested with a real v0.5.0 binary (see above).
- The relaxed recorded-pair validation (above) is a security-relevant change that the R2 audit must review.
- The digest check (M4) is kept; replacing it with code signing alone was not attempted.
- The legacy branch is temporary and has no removal date yet.
- R1 is not activated for release: version stays 0.5.0, nothing merged, no tags, no production keys used.
- Known Codex test flake (`cancellation_kills_child_and_returns_cancelled_error`) unchanged.

## R2 acceptance criteria
1. E1-complete and E3 R1/R3 pass on native macOS (Intel and ARM64) and Gate X passes on a physical Intel Mac in one session.
2. E4 (abandoned/stalled ditto, crash at every journal phase and exchange point) and E5 pass, or the scenario is proven eliminated, before any fence/ledger code is removed.
3. A real v0.5.0 build recovers a v0.6-created transaction before the exchange, and v0.6 recovers after it; relaunch of v0.5.0 after a v0.6 rollback is clean. Only then may compatibility be called confirmed.
4. Codex audit of the slot restore path and of the relaxed validator finds no guarantee lost against the threat model.
5. Replaced code (legacy copy, dead restore helpers) is deleted only after 1-4; CI 4/4 and G1-G6 stay green after deletion. A disposable QA signer needs separate owner approval.

## R2 audit finalization (Codex audit: PASS WITH CONDITIONS)
- Condition 1 fixed in `2f8d542`: `legacy_copy_required` now uses the existing strict SemVer parser (`parse_release_version`, no new dependency). Legacy (copy kept) for: below 0.6, any 0.6.0 pre-release, and everything the parser rejects (`0.6`, `v0.6.0`, ` 0.6.0`, `0.6.0+build`, `00.6.0`, empty, garbage). Not legacy: `0.6.0`, `0.6.1`, `0.6.1-beta`, `0.10.0`, `1.0.0`. The rest of the rollback architecture is unchanged. Regression test: `legacy_copy_is_required_only_for_versions_a_v0_5_app_can_recover` (extended).
- Local checks: fmt, `git diff --check`, clippy `--workspace --all-targets` and cross-clippy for both macOS targets clean. The Windows test suite was not re-run (only macOS-only code changed).
- CI run 50470203504 on `2f8d542`: **4/4 PASS**. The extended test ran and passed natively on macos-intel and macos-arm64 (632 passed, 2 ignored per job).
- Physical Intel QA protocol prepared (not run): `docs/qa/r2-intel-physical-qa-protocol.md`. One session, merged E1-complete, E3 R1/R3, E4, E5 and Gate X (scenarios S1-S6).
- QA signer blocker, proposal awaiting owner approval (details in the protocol, section 2): disposable per-session seeds created outside the repository, signing with the existing `release_signer ... test` channel, disposable public key put into QA builds either by a new `macos-qa`-only `option_env!` seam (small code change, needs approval) or by per-session byte patching. Production B/P keys and existing seed files are not touched. Labels are strict: REL-0.5.0 (published, unmodified, production root only, cannot take a test feed) is never mixed up with QA-0.5.0 (exact tag `v0.5.0` plus one test-trust-root patch; must be described as "derived from v0.5.0 with a test trust root"). The QA hooks (`aum-qa-suppress-health`, `aum-qa-crash-helper-before-install`) are not in the tag but act in the new app's helper, so 0.5.0 to 0.6.0 transactions can still use them.
- D8 at `2f8d542` (prod 46 516, tests 42 128, QA 2 015, Slint 2 620): total **93 279**, -2 678 vs v0.5.0 (95 957), -1 092 vs WP2 `7de86b7`.
- Cross-version compatibility is still NOT confirmed (needs S3/S4/S6 with a v0.5.0-derived binary, and S6 with the published REL-0.5.0). The relaxed recorded-pair validator was part of the audit scope; no further finding beyond condition 1 was passed to me.

## QA trust seam and final Intel protocol (owner-approved)
- Implemented in `trust.rs` (core): under the `macos-qa` feature only, `option_env!("AUM_MACOS_QA_ROOT_PUBLIC_HEX")` (compile-time, 64 hex digits) replaces the fixed QA root; unset keeps the old key (existing fixtures unchanged). `from_qa_override` rejects, fail-closed (never an empty/shrunk set): wrong length, non-hex, malformed or weak key, and a value equal to the production root. No runtime override, no new dependency, production roots untouched; without the feature the variable is not read. Tests: `a_qa_root_override_is_one_valid_non_production_key_or_fails_closed` (always) and `without_the_qa_feature_the_test_channel_has_no_root_and_production_keeps_its_key` (default features). Checked locally with and without `--features macos-qa` (core tests 328, clippy clean).
- QA-0.5.0 = scratch copy (`git archive`, not a worktree) of the exact tag `v0.5.0` with a source-only replacement of the 32 QA-root bytes; documented as "derived from v0.5.0 with a test trust root", never as the unchanged release. REL-0.5.0 (published bytes) can only be used for observation (S7); updater scenarios are BLOCKED for it by design.
- Protocol `docs/qa/r2-intel-physical-qa-protocol.md` finalized: PASS/FAIL/NOT RUN/BLOCKED vocabulary, S0-S7 and Gate X, admin install added to E1-complete (S1a, BLOCKED if it cannot be reached without touching production AUM), disposable per-session seeds, backup of local `AGENTS.md`/`CLAUDE.md` before the first pull, results sheet defaulting to NOT RUN. All scenarios are currently NOT RUN; cross-version compatibility remains unconfirmed.

## Remaining blockers
1. The physical Intel session (a Mac and a person): S0-S7, Gate X. Until it passes R1 stays a candidate; no replaced code is deleted and no fence/ledger code is removed.
2. Limitations the session does not close: Apple Silicon GUI runtime, downloaded-app Gatekeeper/notarization, Windows installer and Store runtime, visible banners, logout/login.

## Next actions (current)
1. Run the Intel session per the protocol and fill the results sheet.
2. Codex re-check of the evidence; delete replaced code only if all scenarios pass.
3. R3 not started; version bump, merge and release only by separate approval.
