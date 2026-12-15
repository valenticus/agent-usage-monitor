# Updater branch state

## Stage status (2026-12-15; current)

- **P1 cross-version compatibility ACCEPTED after Claude Opus supervisor review (PASS WITH CONDITIONS).** Preserve the strict signed `release-manifest.json` v1 parser and contract; defer manifest v2 to v0.6.0 with separate signature context `AUM-UPDATE-MANIFEST-v2` using existing trust verification. Added fixed schema-1 journal and legacy HealthReport JSON compatibility checks; unknown HealthReport fields remain rejected. Existing signed-manifest tests cover all four supported artifact combinations, unknown fields, unsupported combinations, and exact-byte signature verification. P1 commit: `test(updater): lock cross-version compatibility contracts`. Production LOC delta: 0; tests: +26 LOC; documentation: +6 LOC total (release checklist +4, branch state +2). No parser, verification behavior, flags, trust anchors, publisher, defaults or application version changed.

- **F9.6 CLOSED / ACCEPTED** at `119254ab00c792888662b0ac627414ff41353d03`. Follow-up Rust CI [49615042857](https://github.com/valenticus/agent-usage-monitor/actions/runs/49615042857) at `c63e61984fa733f4861dbe198ec96932ea6631e` passed all required jobs: macOS Intel, macOS ARM64, Windows x64 and Windows packaging. Both native macOS jobs ran `f9_6_isolated_full_transaction_harness` (1 PASS each) and the full workspace tests; harness reused the test-only DMG, `MacChannelOps`, helper and shared Engine through prepare/handoff, install, health acceptance, terminal cleanup, recovery and profile preservation. No parallel updater was implemented.
- **F9.7 CLOSED for automated and Store-runtime criteria.** Existing tests cover Store/Homebrew notice-only behavior and block self-install; Homebrew messaging is present in UA/EN/PL/RU. Homebrew native validation passed both architectures in [run 49584760382](https://github.com/valenticus/agent-usage-monitor/actions/runs/49584760382). Windows Store smoke is recorded PASS below. Physical Homebrew installed-app takeover/uninstall behavior remains **NOT RUN**.
- **F9.8 preparation deliverables complete; aggregate DMG validation NOT RUN due runner unavailability; release remains OWNER-GATED.** Windows installer installs standalone notices; MSIX builder unpacks and hashes actual payload; macOS app bundle validators compare notice bytes against source; Portable ZIP embeds exact notices text in the managed README to preserve its five-entry package contract. Four-language privacy, draft release notes and bootstrap/install instructions are present. Offline test-channel rehearsal passed 10/10 using existing Core fixtures, deterministic test-only keys and synthetic DMGs; production verifier rejects these with no production root. At `cbde2c6bc80e8472f7618ab5bae42b9b04d516d1`, Rust CI [49636261049](https://github.com/valenticus/agent-usage-monitor/actions/runs/49636261049) passed all four gates, including native Intel and ARM64 transaction harnesses, packaging tests and app bundles. Homebrew [49636276522](https://github.com/valenticus/agent-usage-monitor/actions/runs/49636276522) passed Intel and ARM64. DMG [49636276747](https://github.com/valenticus/agent-usage-monitor/actions/runs/49636276747) passed Intel and ARM64 bundle validation and uploaded both artifacts; aggregate `dmg` remains queued for over 24 minutes with `runner_name` null. Earlier aggregate attempts were cancelled before start. DMG assembly and mounted-image notices comparison are explicitly **NOT RUN** (infrastructure limitation, not code failure); rerun the aggregate job when a macOS runner is available. The duplicate Rust workflow rerun with ARM64 canceled before start; the separate required Rust run [49636261049](https://github.com/valenticus/agent-usage-monitor/actions/runs/49636261049) is fully green on the same HEAD. Release still requires owner decisions/work for production key custody/signing tooling, production trust anchors and updater activation; app version remains 0.4.1. No merge or release.
- **Explicit NOT RUN:** physical Apple Silicon GUI/runtime and updater lifecycle; downloaded-app Gatekeeper/Quarantine launch; owner-signed/notarized artifact install; visible banners/clicks; logout/login persistence; physical Homebrew installed-app takeover/uninstall; live Claude CLI statistics/reset comparison. No Apple Silicon physical device, paid Apple Developer account or notarization is available. Intel and Windows physical QA are complete; do not repeat.
- No production flags, trust anchors, publisher policy or version changed. No merge or release performed. F1–F8 implementation and audits remain closed; use the statuses here and at the top of `docs/f9-6-macos-plan.md` instead of reopening historic status entries below.
- The dated Intel/Windows handoff entries below remain evidence of what was physically checked then. Their earlier note that a test-only transaction fixture was missing is superseded by the F9.6 harness and native CI result above; the physical NOT RUN items remain unchanged.

## F9.6 harness implementation evidence

- The existing isolated native integration test exercises the test-only ad-hoc signed DMG through real `MacChannelOps`/macOS staging and the shared Engine: prepare/handoff, helper install, health acceptance, terminal cleanup, idempotent recovery, and profile preservation. Renamed it `f9_6_isolated_full_transaction_harness`; no updater implementation or production path was added.
- Added a named focused test step to both native macOS jobs in `.github/workflows/rust.yml`; the run above confirms actual execution and PASS on both architectures. Windows x64 and packaging remained green in the same full CI run.

## Mac pre-handoff cleanup (2026-12-15)

- On `feat/v0.5.0-updater`, HEAD `db133f9f71d63a47bf4d90b81029edece29aac77` matched `origin/feat/v0.5.0-updater` after fetch; the working tree was clean before this state update.
- The Intel QA DMG volume `/Volumes/AUM Intel 0.4.1` was detached. No test app process or Claude usage request was running. The only AUM process observed was the installed `/Applications/Agent Usage Monitor.app`; it was left running and unchanged.
- Removed the temporary `rust/target/macos-intel-physical-qa/` tree (2.9 GB), including the copied test app, DMG, isolated profile, logs, and local build/test outputs. The verification summary and DMG SHA-256 remain recorded below. Removed Finder's incidental `rust/.DS_Store` created during the manual QA navigation.
- Live Claude CLI statistics and a reset-time comparison against live CLI output: **NOT RUN**. `claude` was absent from PATH and the standard `~/.local/bin`, `~/.claude/local`, `/usr/local/bin`, and `/opt/homebrew/bin` locations. To avoid accessing installed AUM settings to discover a possible override, no other executable path was selected. No `claude` command, credentials, transcripts, or Claude configuration were accessed. Current parser correctness against real CLI output therefore remains unverified on this Mac; no tests/builds were started for this closeout.
- No production AUM files/settings, version, release flags, publisher, or trust anchors were changed. No source changes, merge, or release.

## Intel MacBook physical QA (2026-12-15, branch HEAD d66f636)

- Resumed `feat/v0.5.0-updater` from clean `fd63dde`; fast-forwarded only to the expected `d66f636e87d514bebe16ff01d1ae44383ac417cb`.
- Host: MacBook Pro `MacBookPro12,1`, Dual-Core Intel Core i5, `x86_64`, macOS 15.8.1 (24H32); built-in Retina display reports 2560×1600. UI scaling was not captured. All QA outputs were isolated under `rust/target/macos-intel-physical-qa/`; no production profile, provider accounts, credentials, login items, or notification settings were used.
- Intel release bundle build: **PASS**. `packaging/macos/build-app.sh --arch x86_64 --sign-identity -` completed; bundle validation confirmed x86_64, valid ad-hoc code signature and bundle ID `com.valenticus.agent-usage-monitor`.
- Intel DMG build/layout/checksum/`hdiutil verify`: **PASS**. DMG is 9.2 MB; SHA-256 `cf39272c1930eee28dbb91c56c49e818310653b1a17e3979becbae3255dcd614`. Physical user check: image opened, layout looked correct, and app was copied into the disposable QA folder (not `/Applications`). DMG and app were not downloaded from a browser, so browser quarantine preservation: **NOT RUN**.
- `spctl --assess --type execute` rejected the ad-hoc bundle (exit 3), as expected for an ad-hoc signed, non-notarized QA artifact. No quarantine bypass was used. Successful downloaded-app Gatekeeper launch: **NOT RUN**.
- Debug build for the documented QA offer fixture: **PASS**. First attempt to use the release bundle for `--qa-update-offer` exited without a window because this fixture is debug-only (confirmed in `main.rs`); this was a harness-mode mismatch, not an application defect. The documented debug binary was then built and launched with isolated `HOME`/`TMPDIR`. User reports all requested physical menu/update-offer interactions **PASS**. No update was installed.
- Demo UI: **PASS**. Visible Claude sample showed 16% five-hour usage, 0% weekly usage, Demo labels, and reset countdowns. The five-hour countdown moved from `1h 59m` to `1h 58m` after 65 seconds. No Claude CLI refresh, bridge, `/usage` request, or provider account was used.
- Homebrew: `brew --version`, `brew style`, and strict online audit: **NOT RUN** because `brew` was not present in PATH (`command not found`). CI Homebrew evidence remains recorded in prior state.
- The two test commands printed in the QA guide use stale filter paths (`update_helper::macos_recovery` and `update_helper::macos_handoff`) and each selected 0 tests. Current names were confirmed with `cargo test -- --list`; corrected focused Intel runs passed: `macos_recovery::tests` 15/15 and `macos_update_handoff::tests` 27/27. No full suite was rerun.
- Full updater install/restart/health/rollback, production banner, notification authorization, and logout/login remain **NOT RUN** per the missing test-only transaction fixture. Version/package metadata remains 0.4.1 as before; user explicitly said not to change it. No source changes, audits, or optimization were undertaken.

## Goal and constraints

- Branch: `feat/v0.5.0-updater`; work package: updater efficiency and cleanup from `docs/audit/updater-complexity-audit.md` and `docs/audit/updater-production-code-audit.md`.
- Preserve the accepted F0–F8 design and recovery guarantees. Do not reopen F0–F4 audits, broaden the release, or change version metadata, publisher policy, or release flags. No merge or release.
- Production activation remains off (`APP_UPDATES_ENABLED=false`); production trust anchors remain empty. Commit with the configured human Git identity and no AI attribution.

## Windows to macOS Intel QA handoff (2026-12-15)

- Request: verify final CI for `b1892e6`, run available physical Windows installer and Store checks, prepare and save a controlled Intel Mac QA procedure, update this state and hand off by commit/push. No production updater activation, trust-anchor/publisher/version changes, merge, or release.
- Final PR CI for branch HEAD `b1892e641be4371f3ecdab9ffb103bdbc9237319`: all required jobs passed. Windows x64, Windows packaging, native macOS Intel and ARM64 passed in run `49541811860`; Intel/ARM64 DMG bundles and DMGs passed in `49541811878`; both Homebrew architectures passed in `49541811850`. The earlier push run `49541799329` passed Intel but cancelled ARM64, so the complete PR run is the final cross-platform gate.
- The pushed follow-up `bfe43adae6d9d3f23fd4bc2499f09add9ea64780` changes documentation only. Its automatic workflows were queued/running at handoff; the fully green CI evidence above is for the requested source commit `b1892e6`.
- Physical Windows installer QA: `Run-NativeQa.ps1 -Scenarios n1,b1` completed in the isolated `C:\aumlab` harness. N1 PASS: real isolated Inno Setup update `0.5.0` to `0.5.1`, health accepted, test settings preserved, no UAC. B1 PASS: simulated missing new-version health report rolled back to byte-identical `0.5.0`, old process relaunched. Results are in `C:\aumlab\qa-results.json` and `trace.log`; private test keys stayed outside the repository.
- Physical Store runtime launch/UI smoke: **PASS**. User launched `AgentUsageMonitor` from Start; Settings and the statistics window open. The running process was independently verified as MSIX by Windows `GetPackageFamilyName`: PID `14404`, executable under `C:\Program Files\WindowsApps\ValentynFetisov.AgentUsageMonitor_0.4.1.0_x64__sfbqfhxtgjc58`, package family `ValentynFetisov.AgentUsageMonitor_sfbqfhxtgjc58`. No package install, removal, or setting change was attempted.
- Added `docs/qa/macos-intel-physical-qa.md` with the Intel build/DMG, Gatekeeper, QA UI, Demo Claude/countdown, recovery-test and Homebrew commands. It explicitly marks physical update/install/health/rollback, production banner, notification authorization and logout/login as blocked by the lack of a test-only signed-feed/app transaction harness. Production updater is disabled and anchors remain empty.
- Apple Silicon physical runtime, ARM64 GUI/banner/click, ARM64 updater lifecycle, and native ARM Homebrew custom-prefix behavior remain outstanding and are explicitly listed in the QA guide and limitations below.

## Done

- F0–F8 are implemented and accepted. The last source implementation was validated by the four required CI platforms at `ef5fba8`; the accepted F5–F8 results and six formerly failing handoff cases are recorded in prior branch history and CI artifacts. This work does not repeat those audits.
- **D1:** automatic update scheduling now seeds one monotonic deadline from the persistent attempt ledger. The repeated 60-second timer checks only its in-memory deadline, explicit user request, and busy state until due; it does not read settings, probe files, or create a worker each minute. At due time, settings and conditions are checked, and the ledger's locked reservation remains authoritative. Failures use a bounded retry delay. User enable/invitation explicitly wakes the check.
- **D2:** current `validate_swap_slots` computes the backup bundle digest once and reuses it. Recovery identity and bundle-pair checks remain at destructive operation boundaries: authorization does not pin a descriptor snapshot, and the rechecks protect against same-user path replacement and preserve recovery correctness.
- **Complexity findings rechecked:** stale comments in channel/helper/ZIP modules corrected; confirmed unused helper methods and `Outcome::Installed` removed; identical health report serialization factored; duplicate Windows exit callback factored. Core trust-store and release hex encoding now share the existing `trust::hex_encode`. Windows/macOS adapter factories are not identical and remain separate.
- **Evidence/repository cleanup:** three duplicate N1 traces were removed only after line-subset comparison to retained `k1-current-trace.log`; original SHA-256 values remain in `evidence-sha256.json`, with the comparison and metadata in `trace-deduplication.md`. Four inert `portable-spikes` source/reference files were removed after checking dependencies; experimental results remain in `docs/f9-5a-spike-results.md`, and oracle instructions now disclose that the scratch source is gone. No tests were removed.
- **Audit dispositions:** S1 retained because its generic handoff boundary tests the stop-on-unexpected-outcome lifecycle invariant. S2: only byte-to-hex duplicates were consolidated; streaming loops have distinct descriptor binding, bounds, copy/hash, and error semantics. S3's three DMG validations cover distinct source, private-copy-before-attach, and post-handoff trust boundaries. S4's identical exit callback is shared; factory behavior stays distinct. S5's behavior-neutral dead code and duplicate reporting/cleanup were simplified. S6 test seams are deferred because moving them crosses many production/test type boundaries without a demonstrated behavior gain. S7's duplicate backup digest is wire/recovery-format data; dropping either field would change crash-recovery semantics, so both remain cross-checked.
- **Q1–Q3:** keep the per-entry ownership ledger (Q1), orphaned `ditto` process fence (Q2), and platform-specific gate protocols (Q3). Root-only identity does not prove safe same-user cleanup; a copier can outlive a killed helper and race cleanup; Windows short gate/helper lock and macOS lifetime gate have distinct contracts. Simplifying them requires separate threat/recovery evidence and targeted macOS QA; none is needed for this package.

## Git state

- Starting HEAD for this package: `dfcaf31860abbdbd77528bcaa52082bf6d835e31`.
- Current branch: `feat/v0.5.0-updater`, upstream: `origin/feat/v0.5.0-updater`.
- Implementation commit `5a37029` is pushed; state-only CI handoff follows.
- `HEAD before handoff commit: 5a3702916c8be431fdf9884153db9cc6aaf84d4b`.
- No merge or release performed.

## Changed files

- D1 scheduler: `rust/agent-monitor-core/src/update/{attempt,mod,policy}.rs`, `rust/agent-monitor-ui/src/{main,update_service}.rs`.
- Simplification/comment cleanup: `rust/agent-monitor-core/src/update/{macos_release,store}.rs`; `rust/agent-monitor-ui/src/{portable_zip,update_channel}.rs` and `rust/agent-monitor-ui/src/update_helper/*.rs`.
- Evidence/docs: this state file, the two supplied updater audit records, `docs/f9-5a-spike-results.md`, `docs/qa/f9-5f-native-qa.md`, N1 trace dedup record, portable ZIP oracle instructions; duplicate trace and spike files removed.
- `Cargo.lock`, package versions, publisher configuration, and release flags are unchanged.

## Checks

- Windows local full workspace: Core 339 passed; UI 525 passed / 4 ignored; bridge 3 passed; release verifier 4 passed; bridge process integration 1 passed; doctests 18 passed. No failures.
- `cargo fmt --manifest-path rust/Cargo.toml --all -- --check`: pass.
- `cargo clippy --manifest-path rust/Cargo.toml --workspace --all-targets --locked -- -D warnings`: pass.
- `git diff --check`: pass for implementation and final state update.
- **This package CI is green:** push Rust run `49534796331` and PR Rust run `49534803270` passed Windows x64, Windows packaging, native macOS Intel and native macOS ARM64. macOS Intel: Core 341, UI 642 passed / 2 ignored, bridge 3, verifier 4, doctests 18; ARM64 has the same counts. Both architectures passed the six previously failing handoff cases and `scoped_reverse_swap_crash_resume_is_idempotent_for_the_same_old_caller`.
- macOS DMGs run `49534803371`: Intel bundle, ARM64 bundle and DMG all passed. Homebrew validation run `49534803168`: Intel and ARM64 passed. No failed or cancelled checks in this package's CI.

## Blockers and limitations

- Physical QA limitations after the 2026-12-15 Windows run: Microsoft Store launch/UI smoke is verified PASS as recorded above. The full isolated updater transaction is now verified by native Intel/ARM64 CI; physical Apple Silicon GUI/runtime, installed DMG launch with production trust, downloaded-app Gatekeeper, production-style banner/click, and macOS logout/login remain **NOT RUN**.
- Physical Apple Silicon QA remains outstanding: native ARM64 GUI/runtime, banner/click, update lifecycle and logout/login; native Homebrew custom-prefix behavior. Intel results and CI do not establish these.
- Production signing/notarization and production activation remain out of scope. The four ignored UI tests require live external transport or interactive WindowServer and were not enabled.
- No source blocker known. A failed platform CI check must be diagnosed and fixed; do not weaken safety checks or skip a required job.

## Next actions

1. Complete CI for the notice-packaging changes: require green Windows x64, Windows packaging, native Intel and ARM64 macOS Rust jobs; macOS DMG builds must verify notices in both mounted images. Homebrew validation at old HEAD `5bef8a7` had an ARM job cancelled before start; this is runner availability, not a code failure. Re-dispatch/rerun cancelled jobs only as needed.
2. Keep F9.6 and F9.7 CLOSED; do not repeat their physical QA or audits. Physical Apple Silicon GUI/updater, Gatekeeper/quarantine, signed/notarized artifact and Homebrew installed-app runtime remain **NOT RUN**. Windows and Intel physical QA remain complete. Live Claude CLI check remains **NOT RUN**.
3. Before any v0.5.0 release, owner decisions are needed on whether/when production updater activation is allowed, production key custody and offline signer/tooling, trust-anchor provisioning, Developer ID signing/notarization, and release version/publication. No production key ceremony, version bump, production activation, merge or release occurred in this scope.

## Git handoff capture

- `HEAD before handoff commit: b9462c6429b4c3fa6b44da6dd8e882e4fa456684`
- Branch: `feat/v0.5.0-updater`; upstream: `origin/feat/v0.5.0-updater`.
- This handoff records the Store runtime launch/UI smoke PASS and the active process package identity above.

## Intel QA handoff capture (2026-12-15)

- `HEAD before handoff commit: d66f636e87d514bebe16ff01d1ae44383ac417cb`
- Branch: `feat/v0.5.0-updater`; upstream: `origin/feat/v0.5.0-updater`.
- Only this state file is intended for the Intel QA handoff commit. No source, version, publisher, release flag, or trust-anchor changes; no merge or release.
