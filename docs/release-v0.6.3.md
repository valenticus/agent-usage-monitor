# v0.6.3 release readiness and final actions

Status: **draft for the owner's approval.** Nothing here authorises a merge, tag, signature or
publication; each is a separate owner decision. Nothing for v0.6.3 has been signed or published.

Texts: [release notes](release-notes/v0.6.3.md), [Store "What's new"](store-listing-v0.6.3.md).

## Readiness (checked 2026-12-28 at `2748191`; no build or test was run for this check)

- Versions are 0.6.3 in both crates and in the Inno default.
- `main` is an ancestor of `feat/v0.6.3-optimization`. There is no open pull request.
- Windows and macOS Intel QA are accepted; see the [state document](state/feat-v0.6.3-optimization.md).
- `2748191`: GitHub reports the signature as verified (`valid`). Its signing key differs from the one
  on the Windows PC, so local `git verify-commit` there says "No principal matched".
- **The release packages do not exist yet.** The `0fec48b` packages lack `e0502c5`.

### CHANGELOG: aligned

All four languages list FF-3, FF-4 and the startup state refresh, and mark the divider fix as
macOS. The version stays "not released yet" until the release is approved; the date is filled in
after publication, as for v0.6.1. The size line is marked preliminary: confirm it on the final
packages and remove the mark before the release commit.

### README: correct for now, to be updated after publication

`README.md`, `README.uk.md`, `README.pl.md` and `README.ru.md` consistently describe v0.6.2 as the
published release. Changing them before publication would break the download links. After publication:

- version badge, "Latest release" line and download links;
- "What the v0.6 series brings": add v0.6.3 and its release notes link;
- "What has been verified": only the update paths actually run with the published release;
- "Install v0.6.2 by hand" heading and text, asset names in the install sections;
- `docs/update-checker.md`: "Current behavior (v0.6.2)".

### Preliminary size claims: re-check on the final packages

| Claim | Measured | Source |
| --- | --- | --- |
| Windows installed about 12% smaller | -11.9% | `0fec48b` Setup |
| Windows downloads 6–8% smaller | -6.4% to -7.8% | `0fec48b` Setup, ZIP, MSIX |
| DMGs about a quarter smaller | -24.9% and -26.5% | `0fec48b` DMGs |
| macOS Intel installed about 43% smaller | -42.6% | `cf2a233` app bundle |

No speed, CPU or memory claim is made: none was accepted as measured.

## GitHub

1. Before the pull request, add a head commit **without `[skip ci]`** (the documentation commits
   carry it, and a pull request with such a head runs no checks).
2. Pull request into `main`; Windows x64, Windows packaging, macOS Intel, macOS ARM64 and macOS DMGs
   green. The owner merges.
3. Record the merge SHA. Rust CI is the push run of that commit; start the DMG workflow on `main`
   while `main` is still there (`gh workflow run macos-dmg.yml --ref main`).
4. Download installer, portable ZIP and both DMGs into `C:\project\aum-signing\work\v0.6.3\assets` with
   `SHA256SUMS.txt`; keep the MSIX for the Store only. Record run ids and hashes. Never rebuild a
   package after this step.
5. Check the Windows packages on a real machine (replaces the installed AUM: owner's approval).
6. Sign as in [release-signing.md](release-signing.md): set `release-inputs.ps1`, run
   `check-setup.ps1`, then the owner runs `sign-release.ps1`. Published v0.6.2 is statement 6,
   sequence 6, so v0.6.3 is expected to be 7 and 7.
7. Tag the merge SHA `v0.6.3`; draft release with the release notes and nine files; download them back
   and compare SHA-256.
8. Download both DMGs from the draft with a browser; check quarantine and Gatekeeper on a Mac.
9. Publish (owner's approval); check the files under `releases/latest/download/`.
10. Update from the published v0.6.2 in the app: Windows Installer, Windows Portable, macOS. None of
    these has been run against a published v0.6.3.
11. READMEs, `docs/update-checker.md`, release date in `CHANGELOG.md`, archive the signed documents.

Microsoft Store: submit MSIX 0.6.3.0 with [store-listing-v0.6.3.md](store-listing-v0.6.3.md), then
confirm certification and publication. A Store-signed package has not been tested.

## Homebrew (after the GitHub release is published)

1. In `packaging/homebrew/Casks/agent-usage-monitor.rb` set `version "0.6.3"` and both `sha256` values
   from the published `SHA256SUMS.txt`.
2. Pull request; the Homebrew cask workflow must pass on Intel and ARM.
3. Copy the cask unchanged to `valenticus/homebrew-tap` `main` (owner's approval) and compare.
4. `brew upgrade --cask valenticus/tap/agent-usage-monitor` on a real Mac (owner's approval).

## Winget

State on 2026-12-28: the package is not in `microsoft/winget-pkgs` yet. PR
[#513631](https://github.com/microsoft/winget-pkgs/pull/513631) (new version 0.5.1) is open,
`Validation-Completed`, waiting for a moderator; the owner asked for review that day.

1. Do not push to #513631 while it waits: a change restarts validation.
2. Once it is merged, submit 0.6.3 from the published installer URL and SHA-256
   (`wingetcreate update ValentynFetisov.AgentUsageMonitor --version 0.6.3 --urls <setup.exe URL>`),
   review the manifest, run `winget validate`, then open the PR (owner's approval).
3. Submit promptly: 0.5.1 cannot update itself in the app, so a fresh `winget install` of it needs
   `winget upgrade` or a manual install to move on.
4. Do not run `winget install --manifest` on a machine with a production AUM without approval.

## Not verified

- Apple Silicon on physical hardware; Developer ID signing and notarization.
- Windows 10 1809; a Store-signed package.
- Update from the published v0.6.2 to the signed v0.6.3.
