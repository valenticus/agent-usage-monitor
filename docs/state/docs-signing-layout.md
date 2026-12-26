# State: docs/signing-layout

## Done (2026-12-26)
- PR #45 (offline signer with age-encrypted seeds) merged: `8ec6faf`. Branch `feat/offline-signer-age` and both signer worktrees removed.
- Microsoft Store: MSIX 0.6.2.0 (Submission 12) is published, as confirmed by the owner.
- Signing material centralised in `C:\project\aum-signing` (see `docs/release-signing.md`); the approved EXEs were moved, not rebuilt, and their SHA-256 are unchanged.
- The scripts no longer depend on a Python from another project.
- Doc fix: Unix mode and owner rules apply to raw seeds only, not to age files.

## Not verified
- No signing ceremony was run with the new scripts; no production key was opened.
- Windows automatic notification about v0.6.2 is still recorded as pending in `docs/state/docs-v0.6.2-release.md`.

## Next actions
- Review and merge this PR.
- Local, outside the repository: confirm that `_archive\aum\releases\v0.6.2` holds `packages` and `msix`, that `C:\project\aum-release-v0.6.2` is gone and that `check-setup.ps1` passes.
