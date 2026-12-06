# State: feat/v0.5.0-updater

## Goal and constraints
- F-9 Phase 2 one-click updater, target v0.5.0. Owner decisions D1–D8 and Q1 are final (see `docs/f9-updater-architecture.md` section 7).
- F9.2 is a **foundation only**: no network, no cryptography, no new dependencies, no UI or installer change, no version change (0.4.1), `APP_UPDATES_ENABLED = false`, no production keys. No merge, no release.

## Done
- F9.1 audit and architecture committed separately (`docs: finalize F9 updater architecture`): `docs/f9-updater-architecture.md`, `docs/update-key-management.md`, this file, `docs/update-checker.md` pointer.
- F9.2 foundation (first sub-step):
  - Core `agent-monitor-core/src/update/`: `channel` (pure fail-closed classification from injected evidence: `Channel`, `Fact`, `WindowsFacts`, `MacFacts`, `classify`), `consent` (`update_consent`), `policy` (`automatic_check_due` moved verbatim with its test, `version_retry_blocked`), `state` (pure `transition` state machine), `journal` (typed transaction journal, forward-only phases, atomic write, size/schema/invariant validation), `recovery` (pure `recover` returning a `RecoveryAction`).
  - UI `update_channel.rs`: native probes (Windows: Inno uninstall key + `unins000.exe` + exe name + protected path + write probe; macOS: bundle layout, `CFBundleIdentifier`, Caskroom, translocation, `/Volumes`, write probe), all path/plist/Caskroom logic injectable and tested on every OS; `detect()` is not called anywhere yet; debug builds, `--demo` and QA isolation classify as `Unmanaged`.
  - Settings: `update_checks_choice: Option<bool>` (additive, `schema_version` stays 1, `skip_serializing_if` none), mirrored into the legacy bool; new profile (`factory_defaults`) = `Some(true)` on all platforms; existing files fall back to `None` via `Default`; legacy `true` without a choice migrates to `Some(true)` at load; legacy `false` stays unset; Store import resets it. `update_checker::automatic_check_due` is now a re-export of the core function; the About toggle and the QA guards use `update_checks_requested()` / `set_update_checks_choice()` (hidden UI, behaviour unchanged).
- Local verification (Windows): `cargo fmt --all --check` ok; `cargo clippy --workspace --all-targets --locked -- -D warnings` clean; `cargo test --workspace --locked` all pass (core 101, ui 256, bridge 3+1). `cargo check --workspace --all-targets --locked --target x86_64-apple-darwin` (cross, std only) compiles with only warnings that already existed for that target; macOS tests were **not run** locally.

## Remediation of the independent audit (FAIL on 9b97def; see architecture section 16)
- P1 Homebrew custom prefix: a direct DMG install now needs positive evidence (provenance marker `install-channel`); a missing Caskroom proves nothing. Until F9.6 writes the marker every macOS install is `Unmanaged` (notice only).
- P1 Storage gate: shared core policy blocks automatic checks unless consent is enabled, the schedule is due and the store is writable; the timestamp is persisted before the request, a failed write means no request.
- P2 Mirror: explicit `update_checks_choice` beats the legacy bool; normalized on load and save; v0.4.1 reader compatibility tested; `schema_version` unchanged.
- P2 Journal paths: typed `TxName` + `TransactionRoot::resolve_checked` (symlink/reparse re-check, mandatory for future adapters); hostile-journal fixtures.
- P2 State machine: one permitted failure kind per phase, mismatches rejected, retry policy and recovery aligned.
- Local checks after remediation (Windows): fmt, clippy `-D warnings`, `cargo test --workspace --locked`, `git diff --check` green. macOS tests are CI-only.

## Remediation round 2 (repeat audit of 8f65381; architecture section 17)
- P1 macOS: `NATIVE_MACOS_SELF_UPDATE = false`; production `classify()` never returns a DMG channel; Homebrew evidence wins; strict marker parser (duplicates, conflicts, unknown keys and garbage are `Unreadable`). F9.6 must add real provenance detection (not a marker alone), channel-change verification and the Homebrew postflight before enabling it.
- P2 root ancestors: `resolve_checked` checks every component; `from_canonical` resolves OS aliases once; link/junction/missing/unreadable ancestors fail closed.
- TOCTOU: `resolve_checked` returns `PathSnapshot` (a snapshot, not a guarantee); acceptance gate for F9.4-F9.6 requires handle-relative no-follow operations.
- Unique transactions: `TxId` in every staging/backup name and in the journal; reuse refused; foreign leftovers are never adopted (`Journal::owns`, `leftover_action`).
- Final API remediation: `classify_with` is private (not exported); `classify()` is the only public classifier; two `compile_fail` doctests prove the override is unreachable from outside the module. Local checks green: core 134, ui 272, bridge 3 + 1 integration, doctests 2. macOS target `cargo check` clean; macOS tests are CI-only.

## Signed manifest and trust verification (F9.2.2-F9.2.4, F9.2.6, part of F9.2.7; architecture section 18)
- Dependencies: `ed25519-dalek 2.2.0` and `sha2 0.10.9` (verify-only, minimal features), plus `semver` declared in Core (already in the lockfile via the UI). OSV audit: one advisory (RUSTSEC-2026-0620, AVX-512 backend, nightly only) not applicable to stable builds.
- New Core modules: `manifest` (typed strict schema 1), `trust` (Ed25519 verification, key-status, domain separation, replay), `artifact` (channel to artifact, MSIX/Homebrew/Unmanaged/Unknown never select, macOS refused before F9.6), `package` (streaming size/SHA-256), `rollback` (pure anti-downgrade and `TrustState`).
- Production trust anchors are empty (no production key exists); test keys exist only under `cfg(test)`.
- Open for the owner: confirm that only `B` is embedded and `P` is delivered through the `B`-signed key status (documented deviation, section 18.2).
- Not implemented (unchanged roadmap): transport, persistence of `TrustState`, file adapters, UI, signing tool, key ceremony.

## Decisions taken in F9.2 (for review)
- `factory_defaults()` now sets the update choice on Windows as well; the old test "non-macOS factory defaults == default" became "differ only in the update choice". Other defaults are unchanged.
- Notice-only channels (Homebrew, Unmanaged) with an unset choice get `Disabled` (no invitation, no network); only self-updating channels get `NeedsInvitation`. Closing the invitation without an answer will be stored as `Some(false)` (F9.7).
- Recovery treats a clock that moved backwards past the journal time as "health deadline missed" (restores) rather than extending trust.

## Limitations / risks (not verified)
- macOS code paths (`detect()` on macOS, the macOS tests of `update_channel.rs`) are verified only by CI; Intel/ARM runtime, Gatekeeper, Caskroom layout, permission continuity stay F9.6 QA items. Homebrew layout can be observed in a dispatch-only CI job later.
- `detect()` and `update_consent` are unused until F9.7 (module-level `allow(dead_code)`); a corrupt or unreadable macOS settings file falls back to `factory_defaults()` (choice `Some(true)`) with storage disabled — the storage gate now blocks automatic checks in that state (remediation).
- Windows real-registry and installed-folder detection is tested through injected facts only; a run on a real installation belongs to F9.4.

## Remaining in F9.2 / next
1. Review of this branch, CI results of the four jobs.
2. F9.2 follow-up if wanted: wiring `detect()` into About text without enabling checks (needs UI scope).
3. F9.3 manifest/signature/transport (D1 crates), then F9.4–F9.8 per the architecture plan.

## Git state
- Base `origin/main` 6cf697d; branch `feat/v0.5.0-updater`. Commits: docs finalize (8ccdaba), F9.2 foundation (9b97def), audit remediation (8f65381), remediation round 2 (9ac5e5f, test fixes 206e879 and 77f132b), classifier override made private (final API remediation). Draft PR, not merged.
