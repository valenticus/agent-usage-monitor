# v0.5.0: what remains on Windows

Commit to build from: the pushed head of `feat/v0.5.0-updater` that the macOS artifacts were built from (see `docs/state/feat-v0.5.0-updater.md`). Do not change versions or trust anchors on Windows.

State of the code: production root `B` installed, version 0.5.0, `APP_UPDATES_ENABLED = true`, `NATIVE_MACOS_SELF_UPDATE = true`. **Windows adapters are still OFF** (`WINDOWS_ADAPTER_READY`, `PORTABLE_ADAPTER_READY` in `rust/agent-monitor-ui/src/update_helper/{adapter,portable_adapter}.rs`), so Windows Installer and Portable check and notify but do not self-replace. Microsoft Store (MSIX) never contacts the release server.

1. `git fetch && git checkout feat/v0.5.0-updater && git merge --ff-only @{u}`; confirm `git status` is clean.
2. Checks: `cd rust; cargo test --locked; cargo clippy --locked --workspace --all-targets -- -D warnings`.
3. Build: `packaging\windows\build-installer.ps1` (installer and Portable ZIP: `AgentUsageMonitor-0.5.0-win-x64-setup.exe`, `AgentUsageMonitor-0.5.0-win-x64-portable.zip`) and `packaging\msix\build-msix.ps1` (Store package; not for GitHub Release).
4. Regression QA of the final commit (open gate): install/upgrade over 0.4.1, Portable, MSIX smoke; confirm the update UI shows checks only after the consent invitation, and Store build shows the Store notice.
5. Decide Windows self-update separately: flipping `WINDOWS_ADAPTER_READY` and `PORTABLE_ADAPTER_READY` to `true` requires updating the three tests that pin them (`integration.rs`, `portable_adapter/tests.rs`, `adapter.rs`) and a native update QA with the new build. Not part of this prepared commit.
6. Hand the two release files (setup.exe, portable.zip) and their SHA-256 to the owner. The owner signs offline (`docs/release-signing-v0.5.0.md`); the manifest must be signed AFTER all final assets exist.
