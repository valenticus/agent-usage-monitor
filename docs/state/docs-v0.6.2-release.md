# State: docs/v0.6.2-release

Release documentation for v0.6.2. Base: `main` at `bcbbd7a` (tag `v0.6.2`). Updated 2026-12-26.
No application code, tag, signature or release asset is changed by this branch.

## Release

- [v0.6.2](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.6.2) published as latest
  on 2026-12-26 07:08 UTC from tag `v0.6.2` (lightweight) at
  `bcbbd7a6a62817ff9dc25cb0d225f5c114e0a20c`, tree `4da66a2b672efadd9f50d33929bb315d32cd5924`.
- Signed by the owner: key status statement 6, manifest sequence 6. Manifest SHA-256
  `e3936bfd3c216cd9b5c32c99a3fb47fdc675723f517da7e5f48ed03c6298d8b5`. Signed documents are archived
  outside the repository.
- All nine public files were downloaded without authorization from `releases/latest/download/` and
  `releases/download/v0.6.2/`, compared with the signed set and verified (hashes and signatures).
- The GitHub v0.6.0 release is still an unpublished draft and stays one.

## Final QA

Verified in this preparation:

- Final CI on the merge commit: 7/7 jobs PASS (Rust CI 4, macOS DMGs 3).
- Package provenance, versions and SHA-256.

Reported by the owner:

- Independent audit: PASS.
- Physical macOS QA S0 to S3 (Intel): 4/4 PASS.
- Signing ceremony completed: statement 6, sequence 6.
- Real production update 0.6.1 to 0.6.2 on an Intel Mac, after the old stuck journal had been moved
  aside once by hand: journal healthy; trust state statement 6, sequence 6; settings kept; the new
  transaction left no temporary files; the new interface with the two switches checked.
- Windows 0.5.2 to 0.6.1 already verified on the real production channel.

**Not verified**

- The automatic notification about v0.6.2 on Windows is still awaited: **not** PASS. The owner's
  installed Windows AUM must not be updated by hand before it appears.
- Apple Silicon: CI only, no physical QA.
- MSIX 0.6.2.0 is ready; publication in the Microsoft Store is not confirmed.

## Documentation and Homebrew

- READMEs (en, uk, pl, ru), CHANGELOG date, `docs/update-checker.md`, `docs/testing.md`: pull request
  [#43](https://github.com/valenticus/agent-usage-monitor/pull/43).
- All download links in the READMEs answer 200 without authorization.
- Cask 0.6.2: in this branch, and pushed to `valenticus/homebrew-tap` `main` as
  `7cc929391db4097cec2d1f45263df9026f243c2d` (signed, verified by GitHub). The published file is
  identical to the repository one.
- Cask validation on the pull request passed on macOS Intel and Apple Silicon (`brew style`,
  `brew audit --strict --online`, install, upgrade from 0.4.0, uninstall). The app was not launched.

## Next actions

- Merge pull request #43 on the owner's request, after its checks are green. Until then `main` shows
  the old READMEs.
- Windows: wait for the automatic notification about v0.6.2 and record the result.
- Submit MSIX 0.6.2.0 to the Microsoft Store (`docs/store-listing-v0.6.2.md`) and record publication.
