# State: refactor/ff1-windows-registry

_Handoff file for this branch. Only this branch's agent edits it._

## Goal and constraints

FF-1 from the Fastframe audit backlog (table in [refactor state](refactor-test-suite-cleanup.md)):
one module for the Windows registry calls. No new dependency, no behaviour change, net production
LOC reduction. No FF-2-FF-4, merge or release. FF-5 is MEASURED / COMPLETED (see
[feat state](feat-v0.6.3-optimization.md)).

## Done (2026-12-27, not yet accepted)

- New `rust/agent-monitor-ui/src/registry.rs`: `Key` (`open`, `create`, `probe`, `read`, `set`,
  `delete_value`, close on drop), `wide`, `text`, `set_string`, `query_string` and the existing
  `classify_registry_probe`.
- Users: `notifications.rs`, `autostart.rs`, `installer_migration.rs` (a fifth user the audit did
  not list), `update_channel.rs`, `update_helper/windows_installer.rs`; one `wide` call in `main.rs`.
- Kept per caller: access rights (`KEY_QUERY_VALUE`, `KEY_SET_VALUE`, `KEY_READ`, `KEY_WRITE`),
  error texts, missing key / missing value / unreadable, lenient or strict malformed values, the
  32 KiB cap before allocation for `InstallLocation`, exact bytes for rollback snapshots
  (`RegQueryValueExW`), and autostart disable still creating the `Run` key if absent.
- Package-identity guards (EXE vs MSIX) are unchanged.
- `RegDeleteKeyW`, `RegQueryInfoKeyW` and `RegEnumValueW` stay in `windows_installer.rs` (one user).
- LOC: production code 31 553 -> 31 439 (-114), raw 37 233 -> 37 138 (-95). Test code +49
  (two tests, `#[test]` 850 -> 852).
- `inno_install_location` got a path parameter (`inno_install_location_at`) so its states are
  testable; they had no test before.

## Git state

- Branch from `68ccccef1d`. `HEAD before handoff commit: 68ccccef1d`: FF-1 is committed and pushed on top of
  it; CI is in GitHub Actions for that commit (`rust.yml`, started by hand).

## Checks (Windows, Rust 1.101.0)

- fmt, `git diff --check`: PASS.
- Clippy `-D warnings`: workspace and core `offline-signer` on Windows and both Apple targets,
  ui `macos-qa` on both Apple targets: PASS.
- `cargo test --workspace --locked`: core 306, UI 348 (+2 ignored), others 22; `--release`: UI 346
  (+2 ignored): PASS.
- Production keys (`Run`, toast AUMID, `Software\Valenticus`, Inno uninstall) identical before and
  after the tests. Tests use only per-process `Software\Valenticus\AUMTest-*` keys.
- An `AUMTest-Untrusted-16580` key was already present before this work and was left alone.

## Limitations

- Not run against real registrations: autostart toggle, toast registration, installer migration,
  channel detection of an installed copy, installer update and rollback; MSIX not run.
- Apple targets compiled only. Offline-signer tests not rerun (core unchanged).

## Next actions

- Wait for CI 4/4, then owner review and audit.
- No merge or release without the owner.
