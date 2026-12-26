# Release signing on Windows: layout and procedure

The signing material lives outside the repository and contains no private keys.

```
C:\project\
  agent-usage-monitor\        this repository
  aum-signing\
    tools\9b0bddf\            approved release_signer.exe, verify_macos_release.exe, SHA256SUMS.txt
    scripts\                  ceremony scripts
    work\vX.Y.Z\              one release in preparation: assets, signing, stage
  _archive\aum\
    releases\vX.Y.Z\          signed, signing (scripts as used), packages (DMGs), msix, provenance.txt
    audit\
```

## Approved tools

Built from commit `9b0bddf` (in `main` since PR #45).

| File | SHA-256 |
| --- | --- |
| `release_signer.exe` | `92a8a6530581688deaccd1c7d7c4e50a83025975b599f0b23af6911ee1456338` |
| `verify_macos_release.exe` | `9e3c13f2561776cb18800f605123bc2517f4c0f7e06d2072c1484968a9f630b6` |

The scripts refuse any other file. A rebuild from newer code is a new binary: it needs its own approval and new
pinned hashes.

## Next release

1. Edit only `scripts\release-inputs.ps1`: version, release commit and tree, the four package hashes. The
   "previous release" values already describe the latest signed one.
2. Put the four packages and `SHA256SUMS.txt` into `work\vX.Y.Z\assets`.
3. `pwsh -NoProfile -File C:\project\aum-signing\scripts\check-setup.ps1` checks paths, tool hashes, the last
   signed documents and the statement/sequence history. It uses no keys and signs nothing.
4. The owner runs `pwsh -NoProfile -File C:\project\aum-signing\scripts\sign-release.ps1`
   (see [offline-signer-age-seeds.md](offline-signer-age-seeds.md) for the encrypted seeds).
5. After publication, archive the signed documents and `SHA256SUMS.txt` to `releases\vX.Y.Z\signed`, the scripts,
   DMGs and provenance beside them, delete `work\vX.Y.Z`, and move the "previous release" values forward.

The history check reads every `key-status.json` and `release-manifest.json` under `_archive\aum`. Never put lab
or draft documents there under those names.

## Unsigned documents

The scripts generate them with `scripts\New-ReleaseDocs.ps1`, a PowerShell port of
`packaging/release-keys/prepare-release-docs.py`, so no Python installation is needed. On 2026-12-26 it
reproduced the signed v0.6.2 `key-status.json` and `release-manifest.json` byte for byte from the same packages
and timestamps. If the Python script changes, change the port and repeat that comparison.
