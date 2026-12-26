# Branch state: fix/claude-reset-year (release preparation for v0.6.1)

Base: `09ee032f43064b1b1256460dec4a0a136b20c7bb` (merge of v0.6.0). Updated 2026-12-25.

## Context

- v0.6.0 is published in the Microsoft Store. Its GitHub release is an unpublished draft with tag
  `v0.6.0`; signed documents carry statement 4, sequence 4. None of these are changed by this branch.
- `latest` on GitHub is still v0.5.2.

## Done

- Fix `aa53eaf`: `claude_usage.rs` parses reset dates with an explicit year. Independent audit of the
  patch: PASS (reported by the owner).
- Version 0.6.1 (both crates and `Cargo.lock`, Inno default, lab build patch; MSIX `0.6.1.0` and the
  DMG names derive from Cargo).
- CHANGELOG, `docs/release-notes/v0.6.1.md`, `docs/store-listing-v0.6.1.md`,
  `docs/release-v0.6.1.md` (Windows two-USB signing: statement 5, sequence 5, previous 4).

## Signing scripts (2026-12-25, outside the repository)

- `C:\project\aum-release-v0.6.1\signing\` is prepared (from the v0.6.0 scripts, which are unchanged):
  one run of `sign-release.ps1`, both key sticks on one USB hub connected after going offline, both
  keys checked before the first signature.
- Fill `release-inputs.ps1` (merge SHA, tree, four hashes) once the final CI artifacts exist; then put
  the packages and `SHA256SUMS.txt` into `..\assets\`.
- 19 scenarios passed with the approved signer, throw-away test keys, the `test` channel, and stand-ins
  for the network, volumes, `gh` and the verifier. The real verifier, history and hashes were checked
  read-only. Not run: the full ceremony with the real sticks, hub and a hand-typed passphrase.
- `docs/release-v0.6.1.md` still describes the old procedure (one stick at a time): update before merge
  or after signing.

## Next actions

- PR into `main`; wait for Windows x64, Windows packaging, macOS Intel, macOS ARM64 and macOS DMGs.
- No merge, tag, signature or publication without the owner's request.
- After publication: READMEs, `docs/update-checker.md`, Homebrew, CHANGELOG date.

## Decisions

- No repeat of the v0.6.0 physical QA (owner's decision): v0.6.1 adds only the date parsing fix.

## Open

- The Windows signing tool is on `feat/offline-signer-age` (`9b0bddf`), not in `main`.
- Ceremony scripts are outside the repository and need the v0.6.1 values (table in the release doc).
- Not verified: live app run with the fix, physical Apple Silicon, MSIX runtime.
- Do not publish the v0.6.0 draft after v0.6.1.
