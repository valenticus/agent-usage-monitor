# v0.6.1 release order and offline signing (Windows, two USB sticks)

> Historical record of the v0.6.1 signing. The current layout and procedure are in [release-signing.md](release-signing.md).

Status: **draft for the owner's approval.** Nothing here authorises a merge, tag, signature or
publication; each is a separate owner decision. Nothing for v0.6.1 has been signed.
Keys: [update-key-management.md](update-key-management.md).

The signing scheme below is the one that signed v0.6.0 on 2026-12-25 (result: verified,
statement 4). It replaces the Mac/DMG steps of [release-v0.6.0.md](release-v0.6.0.md).

## Trust chain

| Release | `statement_id` | `sequence` | State |
| --- | ---: | ---: | --- |
| v0.5.0 | 1 | 1 | published on GitHub |
| v0.5.2 | 3 | 3 | published on GitHub, still `latest` |
| v0.6.0 | 4 | 4 | signed; GitHub release is an unpublished draft; Store package released |
| **v0.6.1** | **5** | **5** | to be signed, previous statement **4** |

Root `B` (`750c0e542ff0ff4a`) and release key `P` (`ec4f35f41ed14031`, public
`41dd9787e8d1f0a72bf90e06a22cda80227f06b34500268607127e1f40d7abbd`) do not change.

- The **previous signed pair is v0.6.0's**, from the signing history
  (`C:\project\_archive\aum\releases\v0.6.0\signed\`), **not** the pair served by `latest`.
  Signing from v0.5.2's pair would reuse number 4 for different content.
- v0.5.2 clients go from 3 straight to 5; clients accept a higher number and reject a lower one.
- **Do not publish the v0.6.0 draft** after v0.6.1: it would move `latest` to documents that clients
  holding statement 5 reject.

## Signing environment

- Windows PC, network adapters off while a key stick is inserted.
- Volume `AUM-B-USB` holds `B.seed.age`; volume `AUM-P-USB` holds `P.seed.age`. Never both at once.
  The signer asks for the passphrase hidden in the console; it is not stored or logged.
- Tools: `C:\project\aum-signer-approved` at commit `9b0bddf` (branch `feat/offline-signer-age`,
  **not merged into `main`**; the `release_signer` in `main` loads private keys on Unix only).

  | File in `rust\target\release\` | SHA-256 |
  | --- | --- |
  | `release_signer.exe` | `92a8a6530581688deaccd1c7d7c4e50a83025975b599f0b23af6911ee1456338` |
  | `verify_macos_release.exe` | `9e3c13f2561776cb18800f605123bc2517f4c0f7e06d2072c1484968a9f630b6` |

  Do not rebuild them for a release. A different hash stops the ceremony.
- The ceremony scripts live outside the repository, in
  `C:\project\aum-release-v0.6.0\signing\` (`common.ps1`, `1-prepare.ps1` to `4-verify.ps1`,
  `sign-release.ps1`). Python for the generator: a real interpreter run with `-I`, not the Store stub.

## Preparing the v0.6.1 scripts (after the release commit exists, before signing)

Copy the seven scripts to `C:\project\aum-release-v0.6.1\signing\` (no `docs-*`, `history`, `prev-*`
or `current.txt`) and change exactly the values below. Never edit the v0.6.0 folder. Review the diff
against the v0.6.0 scripts before going offline.

| Where | v0.6.0 value | v0.6.1 value |
| --- | --- | --- |
| `common.ps1`: `$Root` | `...\aum-release-v0.6.0` | `...\aum-release-v0.6.1` |
| `common.ps1`: `$Prev` | `$Signing\prev-v0.5.2` | `$Signing\prev-v0.6.0` |
| `common.ps1`: `$ReleaseSha`, `$ReleaseTree` | v0.6.0 commit and tree | v0.6.1 merge commit and tree |
| `common.ps1`: `$Packages` | four 0.6.0 names and hashes | four 0.6.1 names and hashes |
| `common.ps1`: `Check-Documents` | statement 3→4, sequence 3→4, `key_status_id` 4, ceiling 0.5.2→0.6.0, URL `v0.6.0` | 4→5, 4→5, 5, 0.6.0→0.6.1, `v0.6.1` |
| `common.ps1`: `Check-History` | maximum 3 and 3 | maximum 4 and 4 |
| `1-prepare.ps1`: `$Repo` | v0.6.0 worktree | clean checkout of the v0.6.1 merge commit |
| `1-prepare.ps1`: previous pair | downloaded from the v0.5.2 release | the four documents copied from the v0.6.0 archive into `$Prev`; verify with version `0.6.0` and the two DMGs in `...\aum-release-v0.6.0\stage\` |
| `1-prepare.ps1`: `latest` check | `v0.5.2` | `v0.5.2` (unchanged) |
| `1-prepare.ps1`: generator | `--version 0.6.0 --status-id 4 --sequence 4` | `--version 0.6.1 --status-id 5 --sequence 5` |
| `2-sign-B.ps1`: trusted minimum of `key-status rotate` | `3` | `4` |
| `3-sign-P.ps1`: status id and minimum of `manifest` | `4 4` | `5 5` |
| `4-verify.ps1` | version `0.6.0`, `history\v0.6.0` | `0.6.1`, `history\v0.6.1` |
| `sign-release.ps1` | review text and `history\v0.6.0` | statement 5, sequence 5, version 0.6.1, `history\v0.6.1` |

## Order

1. Pull request into `main`, all five checks green (Windows x64, Windows packaging, macOS Intel,
   macOS ARM64, macOS DMGs). The owner merges.
2. Record the full merge SHA. Rust CI is the push run of that commit. Start the DMG workflow by hand
   (`gh workflow run macos-dmg.yml --ref main`) while `main` is still at that commit.
3. Download from those two runs into `C:\project\aum-release-v0.6.1\`: installer, portable ZIP and
   both DMGs into `assets\`, write `SHA256SUMS.txt` (four lines, `<sha256>  <name>`), record run ids
   and hashes in `provenance.txt`. The MSIX `0.6.1.0` from the same run goes to the Store only, never
   into the GitHub release. Never rebuild a package after this step.
4. Check the Windows packages on a real machine (replaces the installed AUM: owner's approval).
5. Prepare the scripts (table above), then in an interactive PowerShell 7 window:
   ```powershell
   pwsh -NoProfile -File C:\project\aum-release-v0.6.1\signing\sign-release.ps1
   ```
   It prepares the unsigned documents online, shows both for review, then asks in turn to disconnect
   the network and insert `AUM-B-USB`, to swap to `AUM-P-USB`, and to remove it, and verifies the
   signatures and all four packages into `stage\` (nine files). Sign within one hour of preparing.
   **If any signature already exists, do not run it again**; report the output without passphrases.
6. Copy the four signed documents and `SHA256SUMS.txt` to
   `C:\project\_archive\aum\releases\v0.6.1\signed\` and compare hashes.
7. Tag exactly the merge SHA (`v0.6.1`), create a **draft** release with
   `docs/release-notes/v0.6.1.md` and the nine files, download them back and compare all SHA-256.
8. Download both DMGs from the draft with a browser and check quarantine and Gatekeeper on a Mac.
9. Publish (owner's approval), then check the nine files under `releases/latest/download/`.
10. Update from the published v0.5.2 in the app: Windows installer, Windows portable, macOS.
11. After that: READMEs, `docs/update-checker.md`, Homebrew cask and tap, release date in
    `CHANGELOG.md`, Store submission with [store-listing-v0.6.1.md](store-listing-v0.6.1.md).

## If the published release is broken

- Turning v0.6.1 back into a draft returns `latest` to v0.5.2 (owner's approval). It only stops new
  offers; update transactions already started continue from their local copies.
- Clients that accepted statement 5 reject lower numbers, so fix forward with statement 6,
  sequence 6. `prepare-release-docs.py` always writes empty revocation lists: revoking a version
  needs a reviewed change first. Never re-sign or replace files under a published tag.

## Open risks (none is accepted)

- macOS v0.5.x in-app update may give up before the update is ready (manual DMG install is described
  in the release notes).
- Not verified: physical Apple Silicon, Developer ID and notarization, clean Windows without the
  Visual C++ Redistributable, MSIX runtime.
- The Windows signing tool is on an unmerged branch.
