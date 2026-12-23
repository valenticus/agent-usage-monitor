# State: hotfix/v0.5.2-update-redirects

## Goal and constraints
- v0.5.2 is published; bring release documentation and package-manager metadata current.
- Keep the published v0.5.2 tag and signed assets unchanged. Do not touch the v0.6.0 branch. PR #39 remains open until the agreed production Windows and Intel Mac updater smoke tests pass.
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
- Prepared change set: redirect fix, v0.5.2 metadata, scoped import, release documentation, Homebrew Cask update, and this state file.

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
- PASS: Rust CI and native macOS DMG CI on source commit a087716163703087a47e6210ca7ed0996f77012e.
- PASS: production verifier v0.5.1 (`statement_id=2`) and v0.5.2 (`statement_id=3`, `sequence=3`, version 0.5.2); both detached signatures and trust chain verified.
- PASS: public v0.5.2 Release is Latest, tagged to a087716163703087a47e6210ca7ed0996f77012e; all nine published files were re-downloaded and matched local size/SHA-256.
- PASS: v0.5.2 release notes, README links and package checksums are current in the release view. Local docs include four-language CHANGELOG, release notes and Store listing draft.
- PASS: MSIX 0.5.2.0 from CI run 51100329050; Identity Name and Publisher match the previous Store manifest; package content and SHA-256 checked. No signing or Partner Center submission performed.
- Not run: production update smoke test on the installed Windows AUM. The Windows Computer Use native pipe failed to connect twice, so the app and user settings were not touched. Production updater smoke test on Intel Mac remains pending.

## Blockers
- Keep PR #39 open until the production Windows update, restart, settings-preservation and updater-error checks pass, then complete the planned Intel Mac production update check. User-visible Windows testing is still blocked by the unavailable Computer Use native pipe.
- The public Microsoft Store listing still shows v0.5.1 in its latest “What’s new” text; the public storefront API does not expose a package Version value. The v0.5.2 MSIX is ready for Partner Center upload.
- Homebrew tap published with the 0.5.2 Cask (valenticus/homebrew-tap 40f4b08); both sha256 values match the Release assets. No WinGet manifest was found for this product ID, so no WinGet update was prepared.
- No production keys were used. No published GitHub assets or tag were changed; only the Release notes text gained the one-time manual update note for v0.5.1 users (also in the four READMEs and docs/release-notes/v0.5.2.md). No v0.6.0 files were touched.

## Next actions
1. Run the production Windows update smoke test on the installed AUM; confirm version after restart, settings preservation and no updater errors.
2. Run the planned production updater smoke test on Intel Mac.
3. Close PR #39 after those agreed production QA checks pass.