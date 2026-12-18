# v0.5.0 finalization state

Branch `docs/v0.5.0-finalization` (from `origin/main` `3d4e380`). Documentation, release notes and the Homebrew cask only; no application code, package, tag, signature or published asset was changed.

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
- External tap `valenticus/homebrew-tap` is a separate repository; see "Next actions".

## Next actions

- After this PR's CI (including the Homebrew Cask job) is green and merged, copy the merged cask to `valenticus/homebrew-tap` (its cask is still 0.4.0) and verify `brew audit`/install.
- Re-check the installed Windows app after 2026-12-19 07:11Z or with a manual check.
- Physical macOS QA on Apple Silicon and a Gatekeeper first-launch pass; Store/MSIX release is out of scope.
- Do not start v0.6.0 work from this branch.
