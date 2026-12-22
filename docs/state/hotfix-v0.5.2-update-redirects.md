# State: hotfix/v0.5.2-update-redirects

## Goal and constraints
- Prepare v0.5.2 with the updater redirect recording fix.
- User authorized commit, push, Draft PR, and native macOS DMG workflow for this branch. Do not merge, tag, publish a Release, or use production signing/keys. Keep v0.6.0 and working AUM/settings untouched.
- Do not include temporary sleep/resume diagnostics or make unsupported Claude parser/cooldown changes.

## Done
- Branch `hotfix/v0.5.2-update-redirects` based on `origin/main` at `512c57c1da9f9dcaa984d174305802b460e488e8`.
- Applied `C:\project\aum-v0.5.1-diag\fix-recording-redirects.patch` to `rust/agent-monitor-ui/src/update_service.rs`; captures announced redirects for four signed metadata documents and includes positive/negative redirect regression tests.
- Updated both Rust package versions, Cargo.lock, and Windows Inno/Portable examples to 0.5.2. Scoped `UpdateConsent` import to debug/test builds where preview code uses it.
- Built Windows x64 release binaries, Portable ZIP, and Inno installer into separate `C:\project\aum-v0.5.2-target` and `C:\project\aum-v0.5.2-build` directories. Portable ZIP strict validation and Inno Setup 6.7.3 compilation passed.
- Prepared a disposable AUMLab identity with a distinct AppId, test-channel trust root, local signed feed and provider retrieval disabled. The production installer/AppId was never run.
- Scenario A PASS: real AUMLab Inno installer 0.5.1 installed, followed manually by real AUMLab Inno 0.5.2. Installed version and EXE hash matched; app launched; saved settings survived.
- Scenario B PASS: updater 0.5.2 → test 0.5.3 through the real helper and Inno installer; signed test metadata authorized; redirected metadata fetched; process restarted and reached Healthy. Follow-up check reported up to date.
- Scenario B rollback PASS: controlled pre-health failure returned installed version to 0.5.2, with old EXE/tree byte-identical and settings preserved.
- Removed the disposable AUMLab install and its registry entry after QA. Restored the prior AUMLab `%APPDATA%` tree byte-identically (14 files); no lab process remains.
- Release EXE `--apply-update` without a transaction returned BAD_ARGUMENTS exit 2 (`0x00000002`), with empty stdout/stderr.

## Git state
- Branch: `hotfix/v0.5.2-update-redirects`; base HEAD `512c57c1da9f9dcaa984d174305802b460e488e8`.
- Prepared change set: redirect fix, v0.5.2 metadata, scoped import, and this state file. Commit/push/PR authorization is active; no commit existed before this continuation.

## Changed files
- `rust/agent-monitor-ui/src/update_service.rs`: bounded redirect-hop capture and redirect/unknown-URL regression tests.
- `rust/agent-monitor-core/Cargo.toml`, `rust/agent-monitor-ui/Cargo.toml`, `rust/Cargo.lock`: package version 0.5.2.
- `packaging/windows/AgentUsageMonitor.iss`, `packaging/windows/New-PortableZip.ps1`: current-version build examples/default.
- `rust/agent-monitor-ui/src/main.rs`: release warning removed; test/debug preview retains `UpdateConsent`.
- `docs/state/hotfix-v0.5.2-update-redirects.md`: QA status/evidence summary.

## Checks
- PASS: UI redirect regression 1/1 for 302 → 302 → 200; unknown/package URL negative test 1/1.
- PASS: signed metadata document bytes recorded test 1/1; core authorization tests 12/12 with test-only keys; transport tests 14/14.
- PASS: updater-helper integration 23/23; update event ordering 1/1; fmt and diff checks.
- PASS: isolated `packaging/windows/build-installer.ps1` release build; Portable ZIP strict validation; Inno Setup 6.7.3 compile.
- PASS: AUMLab scenario A manual 0.5.1 → 0.5.2 install, settings preservation and launch. Evidence: `C:\aumlab\qa-v052\evidence\scenario-a-manual\results.json`.
- PASS: AUMLab N1 0.5.2 → 0.5.3 signed updater/install/restart/health and B1 controlled rollback. Evidence: `C:\aumlab\qa-v052\evidence\scenario-b-redirects\qa-results.json` and screenshots.
- An earlier non-redirected harness run was marked FAIL by a stale 0.5.1 expectation and a transient immediate post-restart Settings check. The expected version was corrected; the final redirect-enabled N1 run and a delayed post-restart Settings/up-to-date check passed.
- PASS: test transport trace shows 36 metadata responses: for each of four signed documents and each of three transaction/check cycles, 302 latest→tag, 302 tag→CDN, then 200. Helper authorization trace has four authorized checks on the WindowsInstaller channel with the test root.
- PASS: post-update 0.5.3 process opened Settings and its signed test feed reported “You're up to date”.
- PASS: lab cleanup removed its installed app/registry and restored the previous AUM-Lab data byte-identically. Evidence: `C:\aumlab\qa-v052\evidence\cleanup-results.json`.
- PASS: release EXE safe argument check exit 2 / `0x00000002`, empty stdout and stderr.
- SHA-256 production release artifacts: app EXE `450D56A76C105B62C1D3D5BB0BBCF3C3E967060C9BA8F5F7DA16CA83189AFF35`; Claude bridge `74BBB0A8874F23F6F9AB947F8823455B08C7573AC27D37E1ACCC6D457DF1F216`; setup `ED06AF001ABF5C15455631EEE0B379E109CB73D40C1F9415BD06B8F52B58CD96`; Portable ZIP `E76164C1527A6C4596844338345663462B4C0C6A22FA6746C4279FB367516CF4`.
- SHA-256 AUMLab test installers in final redirect run: 0.5.2 `AF9B7610DB3447C70965C7B561C583D81DFAA8115F775DC222EB52DCB03C317B`; 0.5.3 `8EC96658A3AB40E7C11369AA331D8A19A027B408A107907EBDB373911E051905`.
- The 302 responses in AUMLab were injected at its test transport boundary; the signed bodies and packages came from a local test-key feed. No live GitHub/CDN TCP retrieval was performed. Core Fetcher/redirect tests independently passed.
- Not run: full platform CI, installer against the production AppId, signing, production-key operations, publication, or tags.
- macOS continuation is BLOCKED: Windows QA used this uncommitted worktree, so no hotfix commit exists to identify as the shared Windows/macOS source. The hotfix ref is absent from `origin`; only `github.com` is in SSH known-hosts and no native Mac/SSH builder is configured here.
- No macOS DMGs or macOS update/rollback QA were produced. The repository workflow needs native Intel and Apple Silicon GitHub runners; the Intel physical updater fixture and test keys described in `docs/qa/macos-update-health-timeout-qa.md` are on an unavailable Mac and cannot be inferred from this Windows checkout.

## Blockers
- The requested install/update/rollback QA is no longer blocked: AUMLab safely substituted for VM/Sandbox with a distinct test AppId and test-only trust.
- Residual limitation: no live GitHub/CDN network redirect was exercised; the exact 302 → 302 → 200 sequence was exercised through the AUMLab transport boundary and updater Fetcher. Full platform CI remains unrun by request.
- The `macos-dmg.yml` workflow is dispatchable on this pushed branch; it uses native Intel and Apple Silicon runners and ad-hoc signing only. The physical macOS updater transaction still needs the unavailable Intel Mac and its isolated test-feed fixture.

## Next actions
1. Build both native DMGs and run available macOS package/update tests on CI.
2. Record DMG paths, hashes, version, architecture, signature and launch evidence.
3. Keep the physical test-key updater success/rollback scenario marked unverified unless the Intel Mac fixture is available.
