# Archiving the diagnostic symbols of a release

Applies to every release from v0.6.3. Symbols are kept for crash analysis only. They are never
part of a package and never a GitHub release asset.

## Where

`C:\project\_archive\aum\releases\vX\symbols\`, where `vX` is the release tag.

CI artifacts are not the archive: they expire after 90 days (the maximum for this repository), and
any signed-in GitHub user can download them while they exist.

## What

| Source run | Artifact | Holds |
|---|---|---|
| Rust CI, push run on `main` | `agent-usage-monitor-windows-symbols-<sha>` | PDBs of the app and the Claude bridge (installer, portable ZIP, MSIX) |
| macOS DMGs, run on `main` | `aum-macos-symbols-intel-<sha>` | ZIP with the unstripped binaries and dSYMs, Intel |
| macOS DMGs, run on `main` | `aum-macos-symbols-arm64-<sha>` | the same for Apple Silicon |

## Rule

The symbols must belong to the exact release commit **and** to the binaries that are actually
published. A rebuild of the same commit does not qualify.

- Download the symbols from the same two runs that the published packages come from, together with
  the packages, and record the commit SHA, run ids and SHA-256 in the release provenance.
- `<sha>` in each artifact name is the tagged release commit.
- If a published binary was built elsewhere (for example a locally signed Mac bundle), archive the
  `symbols/` directory of that build instead of the CI artifact.
- macOS: `dwarfdump --uuid` of each published executable equals that of its unstripped copy and
  dSYM.
- Windows: a PDB matches only the EXE of its own build; keep the run that produced the published
  EXE.

Keep a release's symbols for as long as the release is supported.
