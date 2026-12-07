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

## Signed manifest and trust verification (F9.2; architecture section 18)
- Dependencies: `ed25519-dalek 2.2.0` and `sha2 0.10.9` (verify-only, minimal features), plus `semver` declared in Core (already in the lockfile via the UI). OSV audit: one advisory (RUSTSEC-2026-0620, AVX-512 backend, nightly only) not applicable to stable builds.
- New Core modules: `manifest` (typed strict schema 1), `trust` (Ed25519 verification, key-status, domain separation, replay), `artifact` (channel to artifact, MSIX/Homebrew/Unmanaged/Unknown never select, macOS refused before F9.6), `package` (streaming size/SHA-256), `rollback` (pure anti-downgrade and `TrustState`).
- Production trust anchors are empty (no production key exists); test keys exist only under `cfg(test)`.
- Final owner decision: only public root `B` is embedded; `P` is delivered through the `B`-signed key status (section 18.2).
- Not implemented (unchanged roadmap): transport, persistence of `TrustState`, file adapters, UI, signing tool, key ceremony.

## Security remediation of the signed-manifest work (audit: 3 x P1, 1 x P2; architecture section 19)
- Key-status TTL is 365 days (final owner decision): exact 365 days accepted, +1 s rejected; every release creates a new key-status (new monotonic `statement_id`); expired statements block updating only. The release tooling is not implemented, its requirements are in `docs/update-key-management.md` section 5.
- `evaluate_offer` re-checks the key-status against the current `TrustState` and clock (`accept_status`); replays, older/conflicting statements, revoked-key revival and stale statements are rejected; state never goes down on failures.
- `PackageVerifier` failure is terminal; `finish` after any error cannot succeed.
- Trust model: only public root `B` embedded; `P` via the `B`-signed key-status; production anchors empty. Numbering: see the approved F9.1-F9.8 list below.

## Trust remediation round 2 (audit of e8ab881: P1 replay, P2 recovery; architecture section 20)
- P1: `verify_manifest` requires `manifest.key_status_id == statement_id` (exact); `evaluate_offer` also checks the manifest's status digest and id against the supplied statement and re-checks the statement against the persisted `TrustState`; an old manifest cannot be reused after the state moved on or after recovery. Release tooling contract: each release = new key-status + manifest with that exact id (`docs/update-key-management.md` section 5).
- P2: high-water marks are lowered only when accepting a strictly newer `statement_id` (signed by root B); same id + same digest is idempotent and resets nothing; lower id or same id with another digest is `StatusReplay`; revoked keys/versions are never forgotten; no downgrade is enabled.
- Tests: new `update/binding_tests.rs` (11 tests); two older tests adjusted to the stricter rules. Roadmap fixed to the approved list (below).

## F9.2 ACCEPTED (HEAD 9e89e66)
Independent audit PASS; P1 and P2 closed; 612 passed, 0 failed, 2 ignored (test-threads=4); all four CI gates green. The F9.2 core is frozen (architecture section 27). Next stage: F9.3 (plan approved with refinements, implemented in the F9.3 commit; no production behaviour change, `APP_UPDATES_ENABLED=false`, version 0.4.1).

## Roadmap (approved, final)
F9.1 Аудит наявного механізму; F9.2 Спільне ядро оновлень та безпека; F9.3 Інтерфейс та сповіщення; F9.4 Windows Installer; F9.5 Windows Portable; F9.6 macOS Intel та ARM64; F9.7 Microsoft Store та Homebrew; F9.8 Інтеграційне тестування та реліз.
## Trust remediation round 3 (audit of bf3df23: P1 replay bypass via artifact/package API; architecture section 21)
- New typed chain: `evaluate_offer` -> `AuthorizedOffer` -> `authorize_artifact` -> `AuthorizedArtifact` -> `PackageVerifier`/`verify_reader` -> `VerifiedPackage`. Private fields, no serde, constructors invisible outside `update`; `Offer`, `SelectedArtifact`, `select_artifact` are no longer public; `OfferInputs` gained `channel`.
- Every authorization is bound to manifest digest, key-status digest/id, expiry, key, target, sequence and channel and re-checked against `Current { state, now_unix, channel }` at every use (also in `PackageVerifier::finish`). F9.4-F9.6 must call `VerifiedPackage::ensure_current` right before replacing files (acceptance gate).
- Tests: new `update/authorization_tests.rs` (11 tests) + 10 `compile_fail` doctests; existing package/offer tests moved to the chain. Core `update::` tests 149.
- Flaky `codex::tests::cancellation_kills_child_and_returns_cancelled_error` investigated, not changed: panic at `codex.rs:707` ("descendant did not start", 40 s budget for the PowerShell descendant under full parallel load). Runs on this machine: full default failed 2 times on bf3df23 (before this round), then 3 full default runs: pass, pass, FAIL (same panic); alone 5/5 pass; full `--test-threads=4` pass (2/2 recorded this round, 1/1 before). CI has not shown it.
## Acceptance of the verify-only core
- Verify-only core at HEAD `d040889` accepted by the owner after an independent audit (491 tests passed). Record kept here; the accepted components (TTL 365 days, B/P model, authorization chain, TrustState rules, PackageVerifier terminal failure, manifest/status binding) are not rewritten.

## F9.2 third sub-step: persistent TrustState, transport, package download (architecture section 22)
- Added without new dependencies: `update::{clock, store, transport, download}` in Core; `transport_winhttp.rs` (Windows) and `transport_macos.rs` (system curl; compiles and tests on every OS) in the UI crate, unused until F9.3.
- `TrustStore`: atomic, CAS generation, OS file lock (section 26), anti-rollback (`ensure_not_older`), fail-closed on damage, authoritative `Current` (owned, no public constructor).
- `Fetcher`/`UpdateUrl`: https-only allow-list, redirect validation (max 5), size/length/budget/stall limits with an injected clock, cancel; GitHub API never used.
- `check_for_update` (needs `CheckPermit`) and `download_package` (needs `AuthorizedArtifact`, `.part` file, on-the-fly SHA-256, re-authorization at start and end, cleanup on every error). No extraction, launch or install.
- Tests: core `update::` now 247 in the full run (new: clock/store/transport/download), UI 277 (+2 `#[ignore]` live smoke tests run once by hand: WinHTTP and `curl.exe` against the public v0.4.1 `SHA256SUMS.txt`), doctests 12. macOS target `cargo check` clean (existing warnings only).
- Limits / not verified: real macOS curl runtime and real-network conditions (proxy, captive portal, VPN, rate limits) are CI/manual QA items; deleting the state file resets that installation's protection (documented); `TrustStore` location and wiring belong to F9.3.
## Final F9.2 remediation (audit of a7a6034; architecture section 23)
- Closed: P1 CheckPermit (channel-bound, single-use, TTL, live condition re-check), P1 downloader TOCTOU (`secure_fs`, held handles, second hash through the same handle, no-replace publish, own-object cleanup), P2 TrustStore typed writers only, P2 curl `--max-time` + watchdog + cancel, P2 WinHTTP TLS check, P2 lost-state witness and `recover`.
- New: windows-sys feature `Win32_Storage_FileSystem` (approved); no other dependency, Cargo.lock unchanged.
- Tests: core 272, UI 287 (+2 ignored live smoke kept), doctests 18 incl. compile_fail; the known flaky Codex test failed once in a full default run and passed alone and with `--test-threads=4` (untouched).
- Limits not verified by CI: macOS `secure_fs` runtime (compiled via `cargo check --target x86_64-apple-darwin`; its macOS-only tests run on the macOS jobs), real curl runtime and real network conditions, Windows junction behaviour only on the runner, local same-user attacker with full write access (documented), stale `.part` cleanup deferred to F9.4.

## Final F9.2 remediation round 2 (audit of ee33941; architecture sections 24 and 25)
- P1 trust state: crash-consistent protocol (full ahead-written floor copy + state, resolution table, roll-forward, repair, `Lost` only when the state file is really lost, recovery from the floor with revocations kept, strictly newer statement only). P2 permit: `AttemptLedger` atomic cross-process reservation, timestamp persisted before any request, live consent/storage/channel re-check before every request including redirect hops (`GuardedTransport`), no `due` in the permit, TTL 60 s and single use kept.
- Acceptance gate F9.4-F9.6 recorded as architecture section 25.
- No new dependencies; Cargo.lock unchanged; APP_UPDATES_ENABLED=false, version 0.4.1.

## Final F9.2 remediation round 3 (audit of 3262f85: FileLock; architecture section 26)
- `FileLock` rewritten: Windows `LockFileEx`, macOS `flock`, bound to an open handle; no takeover by age; lock file never deleted; crash releases, suspension keeps; bounded wait then `Busy` (fail closed); lock-file replacement detected by identity check; link/directory refused. TrustStore, floor-first, AttemptLedger and GuardedTransport untouched.
- New windows-sys feature `Win32_System_IO` (approved); no new crate, Cargo.lock unchanged.
- Tests: core 303 (new real-process tests: held >60 s, second process refused, suspend/resume, crash then re-acquire, 4x12 concurrent TrustStore writes, concurrent recovery, 8 processes one permit), UI 287 (+2 ignored), doctests 18. fmt, clippy -D warnings, macOS `cargo check` and `git diff --check` clean.
- Limits not verified by CI: macOS runtime of `flock` and the suspend test (only on the macOS jobs), network/exotic file systems, same-user attacker with write access.
- APP_UPDATES_ENABLED=false, version 0.4.1, TTL 365 days, B/P model unchanged.

## F9.3 Interface and notifications (architecture section 28)
Owner approved the plan with refinements (recorded in section 28): no COM activator, existing toast once per version, tray item to Settings, About that disappears after install; progress embedded in About, one "Update" button for the whole cycle once adapters are ready, no real install in F9.3; mandatory no-scroll gate for every tab and state; production stays off (`APP_UPDATES_ENABLED=false`, empty anchors); policy, schedule, channels, B/P, TTL 365 d and the roadmap unchanged.
- Done: `update_service.rs` (engine/installer traits, controller, notified store, `CoreEngine`), `update_ui.rs` (4-language view model), reworked About update block in `main.slint`, tray item (Windows `TrayMenu`, macOS menu bar), Windows height refit, invitation save and close rule, rewritten About geometry tests; core only re-exports `CheckMode, ConditionSource, Conditions, GuardedTransport`.
- Found and fixed: cards behind `if` were absent from the measured page height until a layout pass, which would have hidden real overflow; the invitation and toggle cards are now always instantiated with a content height.
- Checks: fmt clean; `clippy --workspace --all-targets --locked -D warnings` clean; `cargo check --workspace --all-targets --locked --target x86_64-apple-darwin` passes; full `cargo test --workspace --locked --no-fail-fast` at `--test-threads=4`: core 303, UI 304 (+2 ignored live-network tests), bridge 3+1, doc-tests 18, 0 failed; `git diff --check` clean; `Cargo.lock` unchanged. A real Windows debug window rendered 51 states (19 states x EN, UA/PL/RU subsets, Light and Bluish Dark, Portable, Store): scroll extent 0 in all, window height 742 to 808 px following the content.
- Explicit limitations (not claimed verified): real toast delivery and click; macOS AppKit item and runtime; native DPI and multi-monitor geometry; real GitHub transport (production anchors are empty); installer adapters and Inno Setup progress (F9.4 to F9.6); Store and Homebrew (F9.7); screen-reader behaviour of the progress bar; manual UI QA of the screenshots.
- Next: owner review of the screenshots and CI; then F9.4 Windows Installer.
## F9.3 targeted UI QA (audit of 3613d53: PASS WITH CONDITIONS; architecture section 29)
No code findings P0 to P3; the conditions were the targeted UI QA below.
- Geometry (real element bounds, 20 states x 3 tabs x 4 languages x 3 channels x 3 themes, forward and backward transitions): vertical scroll extent 0, no element outside the window, no squeezed button caption. 120 real Windows windows at 100 % (final build; 4 languages, three themes, 20 states, installer channel) reported `scroll_extent=0`.
- Windows work area: window always inside the work area (matrix test). Owner chose option 1 (adaptive About, approved after commit 03614ad): the informational features card (138 px with its gap) collapses only when the expanded About page is taller than the logical work area (`settings_available_height`, DPI and work-area based, not the raw resolution); large work areas keep today's design (test asserts it); fonts, buttons, switches and base spacing untouched; no scroll used as the fix. Result (`QA_ADAPT` matrix, 20 states x 4 languages): 1920x1080 at 125 % now fits; **still too tall** (General page up to 732 px, functional controls, cannot be collapsed): 1366x768 at 100 % (76 px), 125 % (230), 150 % (332); 1920x1080 at 150 % (124) and 200 % (304); 2560x1440 at 200 % (124). There the window stays inside the work area and the page scrolls (not hidden). Owner then approved option (a): adaptive two-column Settings (Windows only; macOS keeps the single column plus the collapsed card), implemented in the commit after e998c11 (section 29.2): `choose_layout_mode` single, collapsed, two columns, two columns collapsed, decided from measured content and the logical work area; window 1040 to 1100 logical px wide; General/Notifications/About 555/431/562 px in the test backend; real windows at 1366x720 and 1280x672 work areas have scroll extent 0; large work areas are unchanged (tested). **Still hidden after two columns:** 1366x768 at 125 % (53 to 95 px), 1366x768 at 150 % and 1920x1080 at 200 % (332 and 304 px, window below 1040 px wide). Proposal for those (balance the General columns; inner pages with a pager, no new tabs, no scroll) is in section 29.3, **awaiting owner approval, not implemented**. Real fonts are wider than the test backend (General 565 to 597 px at 1061 px): the live decision uses real metrics. Native Windows at 125/150/200 %, real 1366x768 and all macOS runtime stay unverified (pure-function matrix and test backend only).
- Fixed: "Update" is a filled primary button; the revoked version has its own warning line; the install failure text states "unchanged" only when the adapter confirms the previous version (`Reverted`), otherwise asks to restart and check (`Unconfirmed`); the once-per-version memory was not written when its folder was missing (re-announced at each launch).
- Runtime (Windows, debug QA hook, isolated profile): real toast delivered once (`NOTIFY: toast delivered`, Notification Center count 1, same tag replaces); second and manual checks and a restart produce no second toast; a newer version (0.5.1) announces again; with the notification master switch off no toast but the tray item and About status remain; the tray action opens Settings on About (`selected_tab=2`, visible); production flags: `APP_UPDATES_ENABLED=false`, service disabled for every channel. The AUM toast identity key this created in the user's registry was removed afterwards.
- macOS: native runtime not run (no Mac). Commands and pass criteria for a MacBook are in `docs/f9-3-macos-qa.md`; CI compiles and unit-tests only.
- Explicit limitations (not claimed verified): native Windows at 125 %, 150 % and 200 % (the display scale was not changed; covered by the geometry function matrix only), 1366x768 and other real resolutions; physical click on the real tray menu row (the action behind it was run, the click was not); toast banner appearance and Focus Assist behaviour (the Notification Center entry was confirmed, the banner was not seen); every macOS item; screen-reader announcements.
## Decisions taken in F9.2 (for review)
- `factory_defaults()` now sets the update choice on Windows as well; the old test "non-macOS factory defaults == default" became "differ only in the update choice". Other defaults are unchanged.
- Notice-only channels (Homebrew, Unmanaged) with an unset choice get `Disabled` (no invitation, no network); only self-updating channels get `NeedsInvitation`. Closing the invitation without an answer will be stored as `Some(false)` (F9.7).
- Recovery treats a clock that moved backwards past the journal time as "health deadline missed" (restores) rather than extending trust.

## Limitations / risks (not verified)
- macOS code paths (`detect()` on macOS, the macOS tests of `update_channel.rs`) are verified only by CI; Intel/ARM runtime, Gatekeeper, Caskroom layout, permission continuity stay F9.6 QA items. Homebrew layout can be observed in a dispatch-only CI job later.
- `detect()` and `update_consent` are unused until F9.3 (module-level `allow(dead_code)`); a corrupt or unreadable macOS settings file falls back to `factory_defaults()` (choice `Some(true)`) with storage disabled — the storage gate now blocks automatic checks in that state (remediation).
- Windows real-registry and installed-folder detection is tested through injected facts only; a run on a real installation belongs to F9.4.

## Remaining in F9.2 / next
1. Review of this branch, CI results of the four jobs.
2. F9.2 follow-up if wanted: wiring `detect()` into About text without enabling checks (needs UI scope).
3. Remaining in F9.2: release tooling (manifest generator, offline signing tool) and key ceremony; wiring of the store and transport belongs to F9.3; then F9.3 interface and notifications, F9.4 Windows Installer, F9.5 Windows Portable, F9.6 macOS, F9.7 Store and Homebrew notices, F9.8 integration and release.

## Git state
- Base `origin/main` 6cf697d; branch `feat/v0.5.0-updater`. Commits: docs finalize (8ccdaba), F9.2 foundation (9b97def), audit remediation (8f65381), remediation round 2 (9ac5e5f, test fixes 206e879 and 77f132b), classifier override made private (final API remediation), signed manifest and trust (5ab59a0), trust hardening (e8ab881), manifest binding (bf3df23), authorized artifact verification (d040889), persistent trust state, transport and package download (next commit). Draft PR, not merged. OS file lock remediation (9e89e66, accepted). F9.3 interface and notifications: separate commit on top of 9e89e66 (this branch HEAD after push).
