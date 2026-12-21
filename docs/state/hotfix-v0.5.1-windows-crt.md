# State: hotfix/v0.5.1-windows-crt

## Goal and constraints
- v0.5.1 hotfix from tag v0.5.0: Windows EXEs link the C runtime statically (`.cargo/config.toml`, `+crt-static`) so they start without the VC++ Redistributable (WinGet PR #513214, `0xC0000135`).
- No functional/design change. macOS: version bump only, release note "Minor improvements and maintenance updates". VCLibs dependency of the MSIX kept. Production keys B/P are never used by the agent; v0.6.0 branch untouched.

## Done
- Root cause: v0.5.0 EXEs import `VCRUNTIME140.dll` + `api-ms-win-crt-*`; Microsoft's validation exit codes `-1073741515`.
- Config taken from `qa/v0.5.1-crt-static-docker` (Docker workflow NOT included). Accepted Server Core comparison (run 50844113830): old EXEs `0xC0000135`, fixed EXEs exit `2`, no direct VC++ CRT imports.
- Version 0.5.1 (Cargo.toml x2, Cargo.lock, Inno, portable example); stale CRT comments/docs updated (AppxManifest, build-msix.ps1, docs/msix.md); release notes `docs/release-notes/v0.5.1.md` (en/uk/pl/ru).
- Packages built by CI on PR #37 (run 50848288305 / 50848288166, source commit `823abc85`): installer, portable ZIP, two DMGs (ad-hoc signed), MSIX (Store only, not in the Release). No CRT imports in the Windows EXEs.
- Windows lab QA (isolated test identity, production AUM untouched): installer update 0.5.0 to 0.5.1 PASS; portable update PASS.
- Signed metadata created offline by the owner (statement_id 2, sequence 2); verified with the production verifier and the built-in B anchor. SHA-256 and sizes of all four packages match the signed manifest.
- PR #37 merged by merge commit `d4a1847` (branch was updated from main first; the update changed only docs, Homebrew and agent instruction files, CI green again on `a5476f9`).
- Tag `v0.5.1` on `823abc85` (the commit the signed packages were built from). GitHub Release v0.5.1 published as Latest with 9 files (4 packages, 4 signed metadata files, `SHA256SUMS.txt`). Public files re-downloaded: SHA-256, production verifier and manifest URLs all PASS.
- WinGet: PR #513631 for 0.5.1 opened; #513214 (0.5.0) closed with a link to it.
- Homebrew: cask updated to 0.5.1 in this repository and in `valenticus/homebrew-tap`.

## Limitations (not verified)
- Truly clean Windows (no Redistributable) and GUI launch are not verified; the container test only proves the loader error is gone.
- Installer payload imports were not inspected inside the Inno setup (no extractor); it packs the same staged EXEs.
- Microsoft Store runtime and MSIX sideload not run here. macOS physical QA was not repeated for 0.5.1.
- `brew install --cask` of the 0.5.1 cask and `winget install --manifest` were not run locally.

## Next actions
- Follow the WinGet validation of #513631. Update the Microsoft Store listing separately.
