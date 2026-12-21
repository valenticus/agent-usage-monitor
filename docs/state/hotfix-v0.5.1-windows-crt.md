# State: hotfix/v0.5.1-windows-crt

## Goal and constraints
- v0.5.1 hotfix from tag v0.5.0: Windows EXEs link the C runtime statically (`.cargo/config.toml`, `+crt-static`) so they start without the VC++ Redistributable (WinGet PR #513214, `0xC0000135`).
- No functional/design change. macOS: version bump only, release note "Minor improvements and maintenance updates". VCLibs dependency of the MSIX kept. No B/P keys, no release publishing, no merge, no WinGet PR changes, v0.6.0 branch untouched.

## Done
- Root cause: v0.5.0 EXEs import `VCRUNTIME140.dll` + `api-ms-win-crt-*`; Microsoft's validation exit codes `-1073741515`.
- Config taken from `qa/v0.5.1-crt-static-docker` (Docker workflow NOT included). Accepted Server Core comparison (run 50844113830): old EXEs `0xC0000135`, fixed EXEs exit `2`, no direct VC++ CRT imports.
- Version 0.5.1 (Cargo.toml x2, Cargo.lock, Inno, portable example); stale CRT comments/docs updated (AppxManifest, build-msix.ps1, docs/msix.md); release notes `docs/release-notes/v0.5.1.md` (en/uk/pl/ru).
- Local packages (out of repo, `C:\project\aum-v0.5.1-out`): installer, portable ZIP, MSIX; EXEs in ZIP and MSIX are byte-identical to the staged EXEs and have no VC++ CRT imports.

## Limitations (not verified)
- Truly clean Windows (no Redistributable) and GUI launch are not verified; the container test only proves the loader error is gone.
- Installer payload imports were not inspected inside the Inno setup (no extractor); it packs the same staged EXEs.
- Microsoft Store runtime, MSIX sideload, signed metadata (owner-offline) and macOS physical QA not run.

## Next actions
- CI (PR), macOS DMGs from Actions, owner signs manifest offline, then owner decides on release/tag/WinGet.
