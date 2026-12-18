# v0.5.0 finalization state

Branch `docs/v0.5.0-finalization` (from `origin/main` `3d4e380`), merged as PR #34 (`beb547b`); final state recorded below. Documentation, release notes and the Homebrew cask only; no application code, package, tag, signature or published asset was changed.

## Release facts (verified 2026-12-18)

- **Release:** <https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.5.0>, published 2026-12-18T07:42:27Z, not draft/prerelease, marked Latest. Tag `v0.5.0` → `6c9d58602617a13c2a40d4b4189263a16f203771`; merge commit on `main` `3d4e380fd5d6a195a407d7c01c3a18a3a2429178` (PR #33).
- **Assets (9):** `AgentUsageMonitor-0.5.0-win-x64-setup.exe` (7,842,912 B, `ead5146e5a94362e6d5d3fbf58fe723f6d9e587b0f219fdc51b560b8f1c9e270`), `…-win-x64-portable.zip` (7,399,135 B, `a00691f2e84e4a677088760fcd03c4831d9c7a5a060879f73f591cbf8f61e477`), `Agent-Usage-Monitor-0.5.0-macOS-Intel.dmg` (9,757,430 B, `a4ee80b73622c88a135770118a00e670f51f98c8ca9ae61e6985cbe94894c8ed`), `…-macOS-Apple-Silicon.dmg` (9,448,437 B, `d93406ab610a40b376024d597f14488f8d794c3fc46c534a79a4a28c7356e9bc`), `SHA256SUMS.txt`, `release-manifest.json(.sig)`, `key-status.json(.sig)`.
- **Release notes:** the GitHub Release description was replaced with the English notes in `docs/release-notes/v0.5.0.md` (same text). Assets, tag and signed documents untouched.

## Post-release production QA (independent, 2026-12-18)

Verdict: **PASS WITH CONDITIONS** (no production defect found).

- **PASS** release status, tag, 9 assets; `/releases/latest/download/` serves the five documents with HTTP 200 and the expected SHA-256; the four packages download from public URLs with matching names, sizes and SHA-256 (GitHub digest, `SHA256SUMS.txt`, signed manifest agree).
- **PASS** production verifier (`verify_macos_release`, release profile built from the tag, compiled production root only): accepted `key-status` and manifest signatures, version 0.5.0, both DMGs (`statement_id=1`, manifest SHA-256 `8fcc6c9b…b57d`). Negative control (manifest changed) → `BadSignature`.
- **PASS** installed Windows 0.5.0: Inno-installed, same `agent-usage-monitor.exe` SHA-256 as the Portable ZIP (`403cf133…815c`), automatic checks on. A scratch harness using the production anchors and the real `evaluate_offer` verified the served documents for `WindowsInstaller` and `WindowsPortable`: current 0.5.0 → `AlreadyCurrent` (no offer), current 0.4.1 → offer 0.5.0, test anchor → `NoTrustedRoot`.
- **PASS** channel policy: MSIX/Homebrew/Unmanaged/Unknown never select an artifact (`NotSelfUpdating`); 279 `update::` tests green.
- **Conditions:** (1) live in-app confirmation on the installed Windows app is **NOT RUN**: its only automatic attempt (07:11:17Z) preceded publication (07:42:27Z) and the 24 h throttle blocks the next automatic one until 2026-12-19 07:11Z; confirm with **Settings → Updates → Check** (expect "up to date", no offer). (2) physical macOS verification of the published DMGs is **NOT RUN**; CI is not physical QA.
- Observation (not a defect): a failed pre-publication check defers the next automatic check by 24 h (throttle is from the last attempt).

## Finalization work (this branch)

- Committed the previously uncommitted Windows QA entries in `docs/state/feat-v0.5.0-updater.md` (written by the earlier QA session) without changing their content.
- README.md and README.uk/pl/ru.md: v0.5.0 links, downloads and install commands; new **Updates** section; privacy and limitation text rewritten for the active updater; draft-release language removed.
- `docs/privacy.md` (EN/UK/PL/RU), `docs/update-checker.md` rewritten for the shipped behavior; `docs/release-notes/v0.5.0.md` replaced with the final notes (EN plus UK/PL/RU summaries); `docs/release-bootstrap-v0.5.0.md` and `docs/windows-release-0.5.0.md` marked historical.
- Homebrew cask `packaging/homebrew/Casks/agent-usage-monitor.rb` → 0.5.0 with the published SHA-256 values; `packaging/homebrew/test-cask.sh` now derives the candidate version from the cask instead of hard-coding 0.4.1 (CI tooling, not application code).

## Explicit limitations (not claimed as verified)

- Windows packages unsigned (SmartScreen unknown-publisher warning observed); macOS DMGs ad-hoc signed, not notarized; Developer ID signing/notarization is an owner step.
- NOT RUN: physical Apple Silicon runtime, downloaded-app Gatekeeper first launch on every configuration, Microsoft Store/MSIX runtime, physical Homebrew takeover/uninstall.

## Final state of v0.5.0 (2026-12-18)

- **Merged:** PR #34 → `main` `beb547b`; application code, packaging scripts, tag and assets are identical to `v0.5.0` (`6c9d586`) apart from the documentation and cask changes of that PR. CI green on the PR: windows-x64, windows-packaging, macos-intel, macos-arm64, homebrew-cask-intel and -arm64.
- **Homebrew tap:** `valenticus/homebrew-tap` `main` `bfae905` carries the v0.5.0 cask, byte-identical to `packaging/homebrew/Casks/agent-usage-monitor.rb` (version 0.5.0; SHA-256 (checked against `SHA256SUMS.txt`): Apple Silicon `d93406ab610a40b376024d597f14488f8d794c3fc46c534a79a4a28c7356e9bc`, Intel `a4ee80b73622c88a135770118a00e670f51f98c8ca9ae61e6985cbe94894c8ed`). Both DMG URLs return HTTP 200 and their downloaded SHA-256 matches. The tap previously lacked the `install-channel` marker hooks; they are now present. `brew` itself was not run locally (not available on Windows); the same cask passed strict audit and install/upgrade/uninstall in CI.
- **Branches:** deleted (fully in `main`): `docs/readme-assets-v0.5.2`, `docs/readme-image-alignment`, `feat/v0.5.0-updater`, `docs/v0.5.0-finalization` (local and remote) and remote `fix/claude-reset-countdown`. Kept for the general cleanup: `feat/tray-icon-refresh` (active worktree; content already in `main`), `fix/v0.3.0-about-native-fit` (active worktree), `feat/v0.3.0-compact-installer`, `fix/v0.3.0-about-layout`, `test/v0.3.0-installer-isolation`, `feat/v0.3.0-smart-installer-phase-a` and `-b` (unmerged commits).
- **Live Windows confirmation (owner-reported, 2026-12-18): PASS.** The installed v0.5.0 shows "up to date" ("Використовується остання версія"), the channel is correctly classified as GitHub Installer, and automatic checks are on. This closes condition 1 of the post-release QA; no retest needed.
- **Status:** v0.5.0 is published and complete. Production QA PASS (the live Windows condition is closed; physical macOS verification stays an accepted limitation); accepted limitations (Developer ID/notarization, physical Apple Silicon QA, Store/MSIX) are owner-approved and out of scope.

- **GitHub presentation (2026-12-18):** release body replaced with the full four-language notes (English, Українська, Polski, Русский; identical structure, same text as `docs/release-notes/v0.5.0.md`), including the macOS "Allow update installation" opt-in; repository About description, homepage (latest release) and topics updated; README/translations and `docs/update-checker.md` aligned. Tag, assets and signed metadata untouched.

## Next actions

- (done) Live Windows check confirmed by the owner, see "Live Windows confirmation".

- General branch/worktree cleanup, Store/MSIX and v0.6.0 each need a separate task.
