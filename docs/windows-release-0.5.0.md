<!-- HISTORICAL — completed for v0.5.0, published 2026-12-18 (see docs/release-notes/v0.5.0.md and docs/state/docs-v0.5.0-finalization.md). Kept as the record of the Windows release gate; not current instructions. -->

# v0.5.0: what remains on Windows

Owner decision: Windows Installer and Portable support full self-update in v0.5.0. Code state at the final commit: production root `B` installed, version 0.5.0, `APP_UPDATES_ENABLED`, `WINDOWS_ADAPTER_READY`, `PORTABLE_ADAPTER_READY`, `NATIVE_MACOS_SELF_UPDATE` all `true`. Microsoft Store (MSIX), Homebrew, Unmanaged and Unknown never self-replace (channel classified at run time; MSIX and Unknown never contact the server). **Do not publish before the physical Windows QA below passes.** Keys stay on the Mac; do not copy `B`/`P` seeds to Windows.

1. `git fetch && git checkout feat/v0.5.0-updater && git merge --ff-only @{u}`; confirm HEAD is the final commit recorded in `docs/state/feat-v0.5.0-updater.md` and `git status` is clean.
2. Checks: `cd rust; cargo test --locked; cargo clippy --locked --workspace --all-targets -- -D warnings`.
3. Packages: the final Windows packages come from the CI **push** run of that exact commit (artifact `agent-usage-monitor-windows-packages-<commit>`: `AgentUsageMonitor-0.5.0-win-x64-setup.exe`, `AgentUsageMonitor-0.5.0-win-x64-portable.zip`; `agent-usage-monitor-msix-unsigned-<commit>` is for the Store only, not for GitHub Release). Do not rebuild locally for the release; if you must, hashes will differ and the manifest must be signed over the files you ship.
4. Physical QA of the final commit (open gate): the lab suite `packaging\windows\tests\native-qa\` (its `New-LabBuild.ps1` was adapted to the 0.5.0 source: it only asserts the switches are on and swaps `B` for a throw-away root in its copy). Cover installer and Portable update 0.5.0 to a lab 0.5.1, rollback, refusal on a revoked key, and Store/MSIX smoke (no update UI action, no network).
5. Copy the two release files and their SHA-256 to the MacBook (public data) and tell the owner; the owner signs offline there (`docs/release-signing-v0.5.0.md`). The manifest is signed once, after all final assets exist.
6. Publishing the GitHub Release stays an owner decision after step 4.
