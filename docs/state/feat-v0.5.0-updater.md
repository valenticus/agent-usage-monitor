# Updater branch state

## Goal and constraints

- Branch: `feat/v0.5.0-updater`; work package: updater efficiency and cleanup from `docs/audit/updater-complexity-audit.md` and `docs/audit/updater-production-code-audit.md`.
- Preserve the accepted F0–F8 design and recovery guarantees. Do not reopen F0–F4 audits, broaden the release, or change version metadata, publisher policy, or release flags. No merge or release.
- Production activation remains off (`APP_UPDATES_ENABLED=false`); production trust anchors remain empty. Commit with the configured human Git identity and no AI attribution.

## Windows to macOS Intel QA handoff (2026-12-15)

- Request: verify final CI for `b1892e6`, run available physical Windows installer and Store checks, prepare and save a controlled Intel Mac QA procedure, update this state and hand off by commit/push. No production updater activation, trust-anchor/publisher/version changes, merge, or release.
- Final PR CI for branch HEAD `b1892e641be4371f3ecdab9ffb103bdbc9237319`: all required jobs passed. Windows x64, Windows packaging, native macOS Intel and ARM64 passed in run `49541811860`; Intel/ARM64 DMG bundles and DMGs passed in `49541811878`; both Homebrew architectures passed in `49541811850`. The earlier push run `49541799329` passed Intel but cancelled ARM64, so the complete PR run is the final cross-platform gate.
- The pushed follow-up `bfe43adae6d9d3f23fd4bc2499f09add9ea64780` changes documentation only. Its automatic workflows were queued/running at handoff; the fully green CI evidence above is for the requested source commit `b1892e6`.
- Physical Windows installer QA: `Run-NativeQa.ps1 -Scenarios n1,b1` completed in the isolated `C:\aumlab` harness. N1 PASS: real isolated Inno Setup update `0.5.0` to `0.5.1`, health accepted, test settings preserved, no UAC. B1 PASS: simulated missing new-version health report rolled back to byte-identical `0.5.0`, old process relaunched. Results are in `C:\aumlab\qa-results.json` and `trace.log`; private test keys stayed outside the repository.
- Physical Store runtime: package identity `ValentynFetisov.AgentUsageMonitor_sfbqfhxtgjc58` is installed. CUA launch attempts did not expose a targetable window. User has been asked to launch `AgentUsageMonitor` from Start and report whether the tray/Settings open; record their reply before handoff. No package install, removal, or setting change was attempted.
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

- Physical QA limitations after the 2026-12-15 Windows run: Microsoft Store runtime launch is awaiting user verification from Start because the UI bridge could not expose a window; installed DMG launch and successful downloaded-app Gatekeeper cannot be validated with CI's ad-hoc artifacts; production-style banner/click, macOS logout/login, and full updater install/restart/health/rollback/recovery are blocked by missing test-only transaction fixtures and stay off production path.
- Physical Apple Silicon QA remains outstanding: native ARM64 GUI/runtime, banner/click, update lifecycle and logout/login; native Homebrew custom-prefix behavior. Intel results and CI do not establish these.
- Production signing/notarization and production activation remain out of scope. The four ignored UI tests require live external transport or interactive WindowServer and were not enabled.
- No source blocker known. A failed platform CI check must be diagnosed and fixed; do not weaken safety checks or skip a required job.

## Next actions

1. Record the user's manual Microsoft Store launch result; do not mark it as passed until observed.
2. On the Intel MacBook, follow `docs/qa/macos-intel-physical-qa.md`; leave blocked scenarios marked `NOT RUN` until a test-only signed-feed/app transaction harness is supplied.
3. Perform the physical Apple Silicon checks listed above when that hardware is available.
4. Any production activation or signing decision is a separate owner-approved scope. Do not merge or release.

## Git handoff capture

- `HEAD before handoff commit: bfe43adae6d9d3f23fd4bc2499f09add9ea64780`
- Branch: `feat/v0.5.0-updater`; upstream: `origin/feat/v0.5.0-updater`.
- Handoff commit `bfe43ad` contains only this state update and `docs/qa/macos-intel-physical-qa.md`.
- Store runtime manual result: pending user Start-menu launch; do not mark as passed until observed.
