# State: integration/macos-cross-platform

## Goal and constraints
- Bring the accepted macOS line (`feat/macos`, M1–M7.5) together with the Windows EXE and MSIX line on `main`, keep both platforms' behaviour, and gate future pull requests on all four targets.
- Do not merge into `main`, publish a release, change screenshots or add product functionality. Original signed commits are preserved (no squash, rebase or rewrite).
- Commit and push only on explicit request; never force-push.

## Histories inspected (fetched 2026-12-05)
- `origin/main` = `3e8545f` (README/docs only after the branch point). `feat/macos` = `6b95500`. Merge base = `ddf8874` (merge of PR 17, the v0.3.0 production integration), so all Windows installer (Inno Setup, smart installer phases A/B), MSIX, provider, settings and UI work of v0.3.0 was already in `feat/macos`' base.
- Divergence: `main` moved 5 commits since the base and changed **only `README.md`** (v0.3.0 release details, Claude bridge guidance, native macOS note). `feat/macos` added 28 commits (54 files, +20,554/−748: macOS modules, packaging, tests, docs, workflow). The two sides touch no common file.

## Integration
- Branch `integration/macos-cross-platform` created from `origin/main`; `feat/macos` merged with a signed `--no-ff` merge commit (`a19816a`). No conflicts, nothing resolved by hand; `README.md` is byte-identical to `main`; `feat/macos` and `origin/main` are both ancestors of the branch. Original signed commits `5368a87 … 6b95500` are untouched.
- Windows-visible code is unchanged by the merge; Windows EXE/MSIX behaviour is guarded by the unchanged Windows CI (Clippy `-D warnings`, tests, MSIX static validation) plus the new EXE packaging job below.

## Commits on the branch (all signed)
| Commit | Purpose |
| --- | --- |
| `a19816a` | Merge `feat/macos` into `main`'s line |
| `8d04aae` | Cross-platform CI, AGENTS.md and CLAUDE.md rules |
| `c6e3e30` | Test fix found by the first native Apple Silicon run (see below) |
| `f296d0c` | Pin Inno Setup 6.7.4 for the installer job |
| `4e61321` | Clear restored macOS bundle output before packaging |

## CI (`.github/workflows/rust.yml`)
Triggers: push to `feat/**`, `feature/**`, `integration/**`; **`pull_request` into `main`**; manual dispatch. Concurrency is per event kind and ref, so a manual dispatch no longer cancels the push/PR run. All jobs run on pull requests; none is dispatch-only. No signing credentials are used.

| Job (required-check candidate) | Runner | Executes |
| --- | --- | --- |
| `windows-x64` | `windows-latest`, x64 native | fmt, Clippy `-D warnings`, tests, **release** build, staged artifact |
| `windows-packaging` | `windows-latest`, x64 native | MSIX manifest/identity static validation (placeholder EXEs; says nothing about runtime); release build + portable ZIP + Inno Setup installer via `build-installer.ps1` with the pinned Inno Setup 6.7.4 (SHA-256 `a5499293…eb30e8c`, equal to the publisher's `.issig`); unsigned artifacts |
| `macos-intel` | `macos-15-intel`, **native x86_64** (asserted with `uname -m`) | fmt, `check --all-targets`, tests, Python packaging tests, ad-hoc-signed release app built and validated by `build-app.sh` |
| `macos-arm64` | `macos-15`, **native arm64** (asserted) | same as Intel |

Nothing is cross-compiled in CI. Windows ARM64 is not covered. macOS Clippy with `-D warnings` is not enforced (the macOS build has pre-existing platform dead-code and lint warnings; Windows Clippy gates the shared code). DMG creation and Developer ID signing/notarization are not part of public CI. Branch-protection "required checks" are a repository setting that the owner must configure: `windows-x64`, `windows-packaging`, `macos-intel`, `macos-arm64`.

### Regressions and fixes found by the new native jobs
1. **Apple Silicon test** `macos_codex::…revalidates_replacement` wrote an x86_64 Mach-O header, which a native arm64 host correctly rejects. Test-only defect, hidden because the suite had never run natively on Apple Silicon; fixed by using the host CPU type (`c6e3e30`). No product code changed.
2. **Windows installer job:** the runner image and Chocolatey ship Inno Setup 6.7.1, the installer needs 6.7.3+; fixed with the hash-verified 6.7.4 download (`f296d0c`).
3. **macOS packaging job:** `rust-cache` restored a previous run's bundle and `build-app.sh` refused to replace it; fixed by clearing the CI output directory first (`4e61321`).

### Results
| Run | Commit | Result |
| --- | --- | --- |
| [47548399330](https://github.com/valenticus/agent-usage-monitor/actions/runs/47548399330) | `8d04aae` | windows-x64 ✓, macos-intel ✓, macos-arm64 ✗ (finding 1), windows-packaging ✗ (finding 2) |
| [47550143042](https://github.com/valenticus/agent-usage-monitor/actions/runs/47550143042) | `f296d0c` | windows-x64 ✓, windows-packaging ✓, macos-arm64 ✓, macos-intel ✗ (finding 3) |
| [47551036760](https://github.com/valenticus/agent-usage-monitor/actions/runs/47551036760) | `4e61321` | **all four jobs ✓** |

The `pull_request` event itself has not been exercised (no pull request was opened); the jobs are identical for push and pull-request runs.

## Local validation on the merged tree (Intel macOS 15.8.1)
`cargo fmt --all -- --check` clean; `cargo test --workspace --locked --offline`: **436 passed, 0 failed** (57 Core + 3 bridge + 376 UI; one interactive lifecycle test ignored by default); Python packaging tests 6/6. The earlier macOS release-candidate DMGs and checksums were not touched or overwritten (CI artifacts use new names; DMGs live only under `rust/target`).

## Remaining platform runtime QA limitations
- macOS: visible notification banners without screen sharing; a physical click on the Notification Settings button; actual logout/login persistence; Apple Silicon GUI runtime (built, tested and bundle-validated on native runners, never launched on hardware); downloaded-app first-launch Gatekeeper behaviour; Developer ID signing and notarization (deferred).
- Windows: the MSIX job is static validation only (no signing, install or runtime); installer install/upgrade/uninstall and Store runtime are not exercised by CI; the Windows runtime was not re-QA'd on this integration branch beyond the unchanged Windows CI.
- Cross-platform: no combined Windows+macOS manual smoke test of the merged branch.

## Next actions
- Owner review of this branch; decide pull-request/merge into `main` and set required checks.
- Re-sign/rebuild release artifacts only after that decision; no release has been published.
