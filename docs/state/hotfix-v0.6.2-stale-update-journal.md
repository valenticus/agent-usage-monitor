# State: hotfix/v0.6.2-stale-update-journal

Hotfix for v0.6.2. Base: tag v0.6.1 (96f959c). **Release preparation: version 0.6.2, pull request into `main`. No tag, signature or publication.**

## Problem (production, macOS Intel, 2026-12-26)
v0.5.2 failed to install v0.6.1 into `/Applications` (`open_private_root` demands a parent owned by the
user and not group-writable) and left the journal `verified`. v0.5.2 then answers "busy" forever.
v0.6.x no longer has that parent check, but its macOS startup gate kept `verified`/`downloading`, so the
same journal would block every later update. Windows already closes these phases at startup.

## Done
- macOS startup gate closes `downloading`, `verified`, `prepared` through `tx::abandon`.
- `tx::abandon` accepts `downloading` (failure `Download`); later phases are still refused.
- macOS cleanup reads the consent from `settings.json` beside the update folder being cleaned (the same
  file in production; keeps tests away from the real profile).
- Tests: the real v0.5.2 journal, abandoned download, held lock, `abandon` refusing replacement phases.
  The first two failed on the unfixed code.
- Settings: 8 px gap between the automatic-check card and the update-management card (was 0), with a
  layout test.
- Settings → Updates (macOS): update management is a `ToggleRow` switch instead of a button; consent
  logic unchanged. Targeted UI tests (48), fmt, clippy (also `macos-qa`) pass; no full test run after it.
  Patch SHA-256 `ef465d7f…` in the QA folder. Final audit by Antigravity (from the owner): PASS.
- Physical QA in `/Applications` (Intel, 2026-12-26): S3 (0.6.1 to 0.6.2), S0 (stuck journal), S1
  (to 0.6.3), S2 (rollback) all PASS; no App Management prompt seen; production untouched. Details in
  `REPORT.md` section 7. The switch was confirmed on screen; on and off are persisted, and the
  blocked retry of the rolled-back version was shown.
- Audit by Antigravity (from the owner): production code passed checks 1-6; two blockers closed: the
  fixture uses a synthetic install ID, and the QA kit has a clean 0.6.1 (96f959c, unpatched) to 0.6.2
  scenario (S3). Re-audit passed.
- Intel Mac, before the audit fixes: full `cargo test --workspace` (758 passed) and `macos-qa` UI tests
  (404 passed). After them only affected tests, fmt, `git diff --check`, clippy (also `macos-qa`): pass.
- Evidence and physical QA kit (outside the repository): `~/Documents/AUM-QA/v0.6.2/`.

## Decisions
- An abandoned `verified` transaction is a `Prepare` failure (the only kind the journal permits there),
  so the same version is retried after 24 h; a newer one at once. Same as Windows.

## Not verified
- Windows and Apple Silicon builds/tests (no toolchain here; CI only).
- App Management behaviour was only observed for ad-hoc QA packages on this Intel Mac.

## Release preparation

- Physical QA S0 to S3: 4/4 PASS. The audited code patch is SHA-256
  `ef465d7fc3e19d6ded8c174055f982633db1177aee8d35358062c791251dfabe` (`git diff v0.6.1 -- rust` before
  the version bump). The private QA kit and production evidence stay outside the repository.
- Version 0.6.2 (both crates and `Cargo.lock`, Inno default, lab build patch; MSIX `0.6.2.0` and the
  DMG names derive from Cargo). CHANGELOG, `docs/release-notes/v0.6.2.md`,
  `docs/store-listing-v0.6.2.md`. No local build or full test run after the bump: CI does it.
- The published clean v0.6.1 binary updating to v0.6.2 is not verified; S3 used a QA build of the
  v0.6.1 source.

## Next actions

- Wait for green CI on the pull request. Merge only on the owner's request.
- Before signing: a v0.6.2 release order (statement 6, sequence 6, previous 5), based on
  `docs/release-v0.6.1.md`; the ceremony scripts need the new values.
- No tag, signature or publication without the owner's request.
- After publication: READMEs, `docs/update-checker.md`, Homebrew, CHANGELOG date, Store submission.
- Production AUM is unchanged; its stale journal is still in place.
