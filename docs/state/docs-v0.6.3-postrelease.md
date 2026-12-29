# State: docs/v0.6.3-postrelease

Post-release documentation for v0.6.3. Base: `origin/main` at `343f77d` (merge of PR #47).
Updated 2026-12-29. Documentation only: no code changes, tests are not repeated.

## Done

- Final post-release macOS Intel QA of the published v0.6.3: PASS, accepted by the owner. Results,
  observations and limits: [v0.6.3 state](feat-v0.6.3-optimization.md), section "Post-release macOS
  Intel QA". Production AUM on the Mac stays on v0.6.3.

## Next actions (on Windows)

v0.6.3 is published (2026-12-29), but these files still describe it as unreleased or give
preliminary sizes (found by text search, not reviewed in full):

- `CHANGELOG.md`: "not released yet" headings (all languages) and the preliminary size line.
- `docs/release-notes/v0.6.3.md`: draft notice and preliminary sizes.
- `docs/release-v0.6.3.md`: readiness document; size claims to re-check on the published assets.
- `docs/store-listing-v0.6.3.md`: "Not released yet" and the preliminary download size. Whether the
  Store submission is done is not recorded here: ask the owner.

## Limits carried over

- macOS: Apple Silicon GUI not verified; no start of the downloaded copy after "Open Anyway";
  logout/login not run.
- Windows: see the v0.6.3 state document (Windows 10 1809 unverified, among others).

## Notes

- A pull request needs a head commit without `[skip ci]`.
