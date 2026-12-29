# State: docs/v0.6.3-postrelease

Post-release documentation for v0.6.3. Base: `origin/main` at `343f77d` (merge of PR #47).
Updated 2026-12-29. Documentation and the repository Homebrew cask only: no application code changes,
tests and QA are not repeated.

## Done

- Post-release macOS Intel QA and Windows Installer / Portable QA of the published v0.6.3: PASS, accepted
  by the owner. Results and limits: [v0.6.3 state](feat-v0.6.3-optimization.md), the two "Post-release"
  sections. Production AUM on both machines stays on v0.6.3.
- Microsoft Store publication confirmed by the owner; the public Store catalog listed 0.6.3.0 x64.
- READMEs (four), `CHANGELOG.md` (no date, by the owner's choice), release notes, Store text, update
  behaviour and the [release record](../release-v0.6.3.md) describe v0.6.3 as released, with the final
  sizes. The release notes equal the published release text.
- Homebrew cask in the repository prepared for 0.6.3 with the published DMG hashes. Not built or run:
  there is no Homebrew on the Windows PC, the cask workflow checks it on the pull request.

## Next actions

- The owner accepted the documentation. Open the pull request into `main` and wait for the required
  checks; merge is the owner's decision.
- After the merge: copy the cask to `valenticus/homebrew-tap` (still 0.6.2), then a real `brew upgrade`.
- Winget: after PR #513631 is merged. Signing archive: owner's approval.
- `docs/state/main.md` was brought up to date from this branch at the owner's request.

## Limits carried over

- macOS: Apple Silicon GUI not verified; no start of the downloaded copy after "Open Anyway";
  logout/login not run.
- Windows: Windows 10 1809 and the Store-signed package unverified.
