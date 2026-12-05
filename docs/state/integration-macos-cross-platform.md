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

## Pull request and branch protection
- PR [#20](https://github.com/valenticus/agent-usage-monitor/pull/20) `integration/macos-cross-platform` → `main`, open, **not merged** (awaits coordinator approval). It uses a merge commit; do not squash or rebase, which would rewrite the signed history.
- First `pull_request`-event run [47554393282](https://github.com/valenticus/agent-usage-monitor/actions/runs/47554393282) at `b181259`: `windows-x64` ✓, `windows-packaging` ✓, `macos-intel` ✓, `macos-arm64` ✓ (the same four also passed in the push run 47554364010). The `pull_request` trigger is therefore verified, not just the push trigger.
- `main` branch protection (none existed before; no rulesets) now requires the status checks `windows-x64`, `windows-packaging`, `macos-intel` and `macos-arm64` (GitHub Actions app), and blocks force pushes and branch deletion. Not added because they were not requested: required reviews, "up to date" strictness (`strict: false`) and admin enforcement (`enforce_admins: false`, so the owner can still merge or fix in an emergency; enable it with `gh api -X POST repos/valenticus/agent-usage-monitor/branches/main/protection/enforce_admins`).

## Independent audit (Codex, audited commit `ffa5849`)
Verdict: **PASS WITH CONDITIONS, no confirmed integration defects.** The conditions were not itemized in the message that recorded the verdict; they are read here as the runtime QA limitations listed below, which remain open and are not claimed as verified. Changes after the audited commit: `930dda0` (CI only: builds and uploads the unsigned MSIX from the packaging job's binaries) and state/documentation edits; no production code changed.

## Freshness against `main` (checked 2026-12-05)
`origin/main` is still `3e8545f` and is an ancestor of the branch (0 commits behind, 34 ahead); no re-merge was needed. `main` has no branch protection and no rulesets before this work.

## Native Intel macOS smoke test (prepared and run from the integration branch)
Build: `packaging/macos/build-app.sh --arch x86_64 --output-dir rust/target/integration-smoke --sign-identity <Apple Development>` at `930dda0` (source identical to the audited commit apart from CI). `rust/target/integration-smoke/Agent Usage Monitor.app`: x86_64, minimum 14.0, `com.valenticus.agent-usage-monitor`, Team `K9XMA8AGM9`, strict `validate-app.sh` and deep signature pass; it is not installed anywhere. Automated smoke (isolated empty `HOME`, `--demo`, no provider access): launches, resolves the system appearance (Dark) before any window, logs login item `enabled: false`, **writes no file in the fresh profile, makes no notification-authorization request**, and exits cleanly on SIGTERM.

Owner runtime QA of this build (isolated profile; production settings and the installed app are untouched; quit any other AUM first because the single-instance lock is per user session):
`HOME=/tmp/aum-int-home "…/rust/target/integration-smoke/Agent Usage Monitor.app/Contents/MacOS/agent-usage-monitor" --demo`
Check: defaults (Appearance System, system language, Codex/Claude on, Claude refresh and bridge off, Notifications off, Launch at login off); menu bar icon, hover preview, Main Usage and Settings; Notifications switch asks for permission only when turned on; Show test and the Notification Settings button; clean quit.

## Windows runtime QA artifacts (same integration line; CI run [47553716948](https://github.com/valenticus/agent-usage-monitor/actions/runs/47553716948) at `930dda0`, all four jobs green)
Downloaded copies, unsigned, under `rust/target/integration-qa-artifacts/` (git-ignored; CI copies expire 2026-12-19):
| Artifact | SHA-256 | Size |
| --- | --- | --- |
| `agent-usage-monitor-windows/agent-usage-monitor.exe` (release EXE) | `0200e0e39c698e5372c8fcf5a3c6a78c4c47b47e39b326884e8f268658f53b48` | 15,823,872 B |
| `agent-usage-monitor-windows-packages/AgentUsageMonitor-0.3.0-win-x64-portable.zip` | `fd9280503a2f3d259d3cbe825b5c887b244145ff82e365d3ac3ff75e654af840` | 6,973,439 B |
| `agent-usage-monitor-windows-packages/AgentUsageMonitor-0.3.0-win-x64-setup.exe` (Inno Setup 6.7.4) | `f8c8f6866520af71f81ce6e4081a7b166b8a6d0190660e61aebd2133966bdc8c` | 7,528,535 B |
| `agent-usage-monitor-msix-unsigned/AgentUsageMonitor_0.3.0.0_x64.msix` | `e39d35476c7d6db7301e348b53a33f3da8dc191982b3f1b63d1b3405935d44f6` | 6,946,402 B |
The MSIX is the real Store upload package (identity checked against Partner Center) but is **unsigned**: Partner Center signs submissions, and it cannot be installed on a normal PC without a locally trusted test certificate, which CI never holds; MSIX runtime QA therefore needs the owner's own test signing or the Store pipeline. None of these Windows artifacts has been run by an agent.

## Remaining platform runtime QA limitations (accepted by the coordinator before merge, 2026-12-05)
These are explicit, accepted limitations of the merge; none is claimed as verified.
- macOS: visible notification banners without screen sharing; a physical click on the Notification Settings button; actual logout/login persistence; Apple Silicon GUI runtime (built, tested and bundle-validated on native runners, never launched on hardware); downloaded-app first-launch Gatekeeper behaviour; Developer ID signing and notarization (deferred).
- Windows: the MSIX job is static validation only (no signing, install or runtime); installer install/upgrade/uninstall and Store runtime are not exercised by CI; the Windows runtime was not re-QA'd on this integration branch beyond the unchanged Windows CI.
- Cross-platform: no combined Windows+macOS manual smoke test of the merged branch.

## Merge into `main` (2026-12-05)
- PR [#20](https://github.com/valenticus/agent-usage-monitor/pull/20) merged with a **merge commit only** (no squash, no rebase), guarded by `--match-head-commit 8e08c735af56e410d524fb5b556f0aae32e29399`. Final `main` = `eb1b8cd04f461ba8eed82f5ac32cfab0bc246a6c`, parents `3e8545f` (previous `main`) and `8e08c73` (PR head); GitHub reports the merge commit as verified. Its tree (`e5dedd9`) is identical to the PR head's tree.
- Original signed history preserved: `5368a87` (first macOS commit), `6b95500` (`feat/macos` head) and `8e08c73` are all ancestors of `main`. Source branches `integration/macos-cross-platform` and `feat/macos` are intentionally kept (not deleted). Screenshots untouched; no release published.
- Pre-merge verification: PR head `8e08c73`, 0 behind `main`, `MERGEABLE`/`CLEAN`; all four required checks green on both the push run and the `pull_request` run for that head (previous head `efdcffa` was also green on both).
- CI after the merge: none runs on `main` itself (the workflow triggers on `feat/**`, `feature/**`, `integration/**` pushes, pull requests into `main` and manual dispatch), so there is no separate post-merge run. Coverage is the PR runs on a tree identical to `main`. Future changes to `main` are gated by the four required checks.

## Branch protection on `main` (final)
- Required status checks (`app_id` 15368 = GitHub Actions): `windows-x64`, `windows-packaging`, `macos-intel`, `macos-arm64`; **strict (branch must be up to date): on**.
- **`enforce_admins`: on** (administrators are bound by the rules).
- Force pushes: blocked. Deletion: blocked. Required pull-request reviews: none (unchanged). Push restrictions: none (unchanged).
- Consequence: documentation-only changes also need a pull request with the four checks green; this document was updated through such a PR.

## Next actions
- Owner runtime QA of the accepted limitations above (visible banners, Notification Settings click, logout/login, Apple Silicon GUI, Gatekeeper, Windows installer/Store runtime, combined smoke).
- Delete `integration/macos-cross-platform` and `feat/macos` only when the coordinator says so.
- Release signing, notarization and Store submission remain separate, owner-approved steps. No release has been published.
