# State: integration/v0.3.0-production

## Goal and constraints
- Production-only integration of AUM v0.3.0 from `feat/v0.3.0-compact-installer` (source HEAD `335c0c9`) onto `origin/main` `318f9a0`, without the isolated QA build infrastructure (Codex High finding).
- Local branch only: no push, no merge into `main`, no tag, no release, no Store submission. Production AppId, package identity and version 0.3.0 unchanged.

## Method
- Branch created from `origin/main` (`318f9a0`, unchanged since the last known main). Not a merge of the feature branch.
- Taken whole from `335c0c9`: `tray_menu.rs`, `update_checker.rs`, `localization.rs`, `ui/main.slint`, `docs/smart-installer-phase-b.md`.
- `main.rs` and `tray.rs`: only the patches of `aefdaf0`, `a20b91e`, `c61a885`, `335c0c9` (3-way, applied cleanly). The QA parts of `58b677d` are not included.
- `AgentUsageMonitor.iss`: taken from `335c0c9` with every `AumQaBuild` block removed (QA kept nothing, production branch kept). Preprocessed production output (ISPP `SaveToFile`) is identical line for line to the `335c0c9` production output (1331 lines; only `OutputDir` differs).
- `build-installer.ps1`: kept the expected-Setup-name/unexpected-EXE check; dropped the QA Cargo-target marker guard.
- `installer_migration.rs`: production tests kept; QA-only assertions removed (QA message counts, QA identity filename, QA registry cleanup); new `production_script_carries_no_isolated_qa_identity`.

## Excluded (QA-only)
- `packaging/windows/qa/` (build-isolated-qa.ps1, QaBuildSupport.ps1, Test-QaBuilder.ps1, identity.json), `docs/installer-qa-isolation.md`, `docs/state/feat-v0.3.0-compact-installer.md`.
- Cargo feature `qa-isolated-build` and its build-dependencies, `agent-monitor-core/build.rs`, QA parts of `agent-monitor-ui/build.rs`, `src/qa_identity.rs`, QA cfgs in `claude_pipe.rs`, `autostart.rs`, `notifications.rs`, `settings.rs` (incl. `--qa-data-dir`), `main.rs`, `tray.rs`.
- Also not taken: `58b677d` hardening of main's existing debug-only `--qa-isolated` mode (bridge/status-line suppression). Release builds force `qa_isolated = false`, so production behaviour is unaffected.

## Validation (local)
- `cargo fmt --all --check`; `cargo test --workspace` (core 45, UI 205, bridge 3+1; `codex::cancellation_kills_child_and_returns_cancelled_error` failed once under load, passes alone and in a full rerun; core is identical to main); `cargo clippy --workspace --all-targets -D warnings`; PowerShell parser for packaging scripts; `git diff --check`.
- `build-installer.ps1 -OutputDirectory <scratchpad>` (production target `rust\target`): release build, ISCC 6.7.3, `AgentUsageMonitor-0.3.0-win-x64-setup.exe` (SHA256 `63D78114…C827E`) and portable ZIP (`A832E0F3…B983`). Local validation build only, not a release artifact.
- Release EXEs contain no `AumInstallerQA` / `AUM Installer QA` / `AUM-Installer-QA` / `--qa-data-dir`; production pipe and mutex present. MSIX manifest/script and core crate unchanged versus main.

## Release risks (classification)
1. REG_EXPAND_SZ restored as REG_SZ — accepted documented risk: AUM writes its Run value as REG_SZ with an absolute path; only a hand-edited value is affected.
2. Forced termination between the uninstall log and the restore — accepted documented risk: the other copy re-creates its Run value from its own setting when it starts.
3. Restore check/write race — accepted documented risk (narrow window, never overwrites an existing value).
4. Unsigned direct-download EXE — accepted documented risk, as for v0.2.0 (README SmartScreen note); must stay in release notes.
5. Real MSIX validation — blocker for the Store channel only (runtime UI changed; build and sideload-test the MSIX from the merged main before any submission); not a blocker for the GitHub EXE release.
6. Checksum manifest — deferred improvement: the build prints SHA256; SHA256SUMS must be produced at release time, as for v0.2.0.

## Next actions
1. Independent Codex review of this branch versus `origin/main`.
2. After approval: PR to `main` (user decision), then release artifacts from a clean build of merged `main`.
