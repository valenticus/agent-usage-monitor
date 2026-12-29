# v0.6.3 release record

Status: **released; the release cycle is complete** (2026-12-29). GitHub Release [v0.6.3](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.6.3)
was published on 2026-12-29 (stable, latest) and Microsoft Store offers 0.6.3.0. The Homebrew tap offers
0.6.3 (accepted conditionally) and the signing archive is verified. Winget waits for a moderator.

Texts: [release notes](release-notes/v0.6.3.md), [Store "What's new"](store-listing-v0.6.3.md).

## Release

| Item | Value |
| --- | --- |
| Commit | `343f77db5047112dd537f0a2bda43a6f20374458` (merge of PR #47) |
| Tag | `v0.6.3` (lightweight) |
| Rust CI (push) | run 52542325860, 4/4 |
| macOS DMGs (`main`) | run 52542420290, 3/3 |
| Signed documents | statement 7, sequence 7 |
| Assets | nine files; the public download equals the signed stage byte for byte |

Symbols and hashes are kept outside the repository (`_archive\aum\releases\v0.6.3`).

## Final sizes (bytes)

| Item | v0.6.2 | v0.6.3 | Change |
| --- | --- | --- | --- |
| Windows Setup EXE | 7,763,621 | 7,263,773 | -6.4% |
| Windows Portable ZIP | 7,306,851 | 6,736,447 | -7.8% |
| MSIX (submitted) | 7,281,816 | 6,725,955 | -7.6% |
| macOS Intel DMG | 9,265,136 | 6,958,945 | -24.9% |
| macOS Apple Silicon DMG | 8,983,690 | 6,601,840 | -26.5% |
| Windows installed folder (Setup) | 22,778,379 | 20,076,819 | -11.9% |
| macOS Intel installed app | 22,741,609 | 13,053,721 | -42.6% |

The installed macOS size is the bundle of the final CI run; the DMG carries the same files. No speed, CPU
or memory claim is made: none was accepted as measured.

## Verification of the published release

- Windows Installer: the in-app update 0.6.2 -> 0.6.3 reached `healthy`; version, Installer channel and
  settings (19 of 19 fields) confirmed afterwards. The update had been started before the checks began,
  so the click and restart were not observed.
- Windows Portable (isolated copy of the published 0.6.2): in-app update to 0.6.3 observed, `healthy`,
  both executables equal to the release, settings unchanged, "up to date"; helper and download removed
  at the next start.
- macOS Intel: PASS, see the [v0.6.3 state](state/feat-v0.6.3-optimization.md), "Post-release macOS
  Intel QA" (update, settings, restart, DMG from Safari, expected Gatekeeper block).

The Gatekeeper check of the DMG was planned on the draft release and was done after publication.

## Closeout

### Homebrew: conditionally accepted

- The cask was copied unchanged to `valenticus/homebrew-tap` `main` (commit `7ddf247`); it equals
  `packaging/homebrew/Casks/agent-usage-monitor.rb`. Both DMG URLs answer and the hashes match.
- Open condition: `brew update && brew upgrade --cask valenticus/tap/agent-usage-monitor` on a real
  Mac has not been run (owner's approval).

### Signing archive: verified

- `_archive\aum\releases\v0.6.3` holds the signed documents, `SHA256SUMS.txt`, signing scripts, DMGs,
  MSIX, symbols and provenance. Windows Setup and Portable are kept in the GitHub release.
- The archived documents and DMGs equal the published files, the signatures verify (statement 7),
  the four published packages match the signed manifest and the provenance hashes match.
- The "previous release" values are v0.6.3, statement 7, sequence 7; `check-setup.ps1` reports
  `SETUP OK` with 8 / 8 next.
- `work\v0.6.3` and local build caches were removed with the owner's approval.

## Waiting and follow-ups

### Winget

Waiting for a moderator. State on 2026-12-29: the package is not in `microsoft/winget-pkgs` yet. PR
[#513631](https://github.com/microsoft/winget-pkgs/pull/513631) (new version 0.5.1) is open,
`Validation-Completed`, review required.

1. Do not push to #513631 while it waits: a change restarts validation.
2. Once it is merged, submit 0.6.3 from the published installer URL and SHA-256
   (`wingetcreate update ValentynFetisov.AgentUsageMonitor --version 0.6.3 --urls <setup.exe URL>`),
   review the manifest, run `winget validate`, then open the PR (owner's approval).
3. Submit promptly: 0.5.1 cannot update itself in the app, so a fresh `winget install` of it needs
   `winget upgrade` or a manual install to move on.
4. Do not run `winget install --manifest` on a machine with a production AUM without approval.

### Other

- The release date is deliberately not added to `CHANGELOG.md`.

## Not verified

- Apple Silicon GUI on physical hardware; Developer ID signing and notarization.
- Windows 10 1809; the Store-signed package.
- macOS: starting the downloaded copy after "Open Anyway"; logout/login.
