# State: refactor/ff1-windows-registry

_Handoff file for this branch. Only this branch's agent edits it._

## Goal and constraints

FF-1 from the Fastframe audit backlog (table in [refactor state](refactor-test-suite-cleanup.md)):
one module for the Windows registry calls. No new dependency, no behaviour change, net production
LOC reduction. No FF-2-FF-4, merge or release. FF-5 is MEASURED / COMPLETED (see
[feat state](feat-v0.6.3-optimization.md)).

## Done (2026-12-27) - ACCEPTED

Commit `3a2110b`. Independent audit: PASS (reported by the owner). Rust CI
[52170493260](https://github.com/valenticus/agent-usage-monitor/actions/runs/52170493260) 4/4 PASS
on the first attempt; both new tests ran on `windows-x64`.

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

- Branch from `68ccccef1d`; code commit `3a2110b`, pushed. The branch is kept.
- On the owner's command `feat/v0.6.3-optimization` is fast-forwarded to the commit with this record
  (it changes only this document after `3a2110b`).

## Checks (Windows, Rust 1.101.0)

- fmt, `git diff --check`: PASS.
- Clippy `-D warnings`: workspace and core `offline-signer` on Windows and both Apple targets,
  ui `macos-qa` on both Apple targets: PASS.
- `cargo test --workspace --locked`: core 306, UI 348 (+2 ignored), others 22; `--release`: UI 346
  (+2 ignored): PASS.
- Production keys (`Run`, toast AUMID, `Software\Valenticus`, Inno uninstall) identical before and
  after the tests. Tests use only per-process `Software\Valenticus\AUMTest-*` keys.
- An `AUMTest-Untrusted-16580` key was already present before this work and was left alone.

## Physical Windows QA (2026-12-27, Windows 11): PASS

Portable EXE from CI run 52170493260, `--demo`, its own `APPDATA`, providers off, owner-approved
closing of production AUM.

| # | Check | Result |
|---|---|---|
| 1 | `DisplayName` and `IconUri` created (both removed beforehand) | PASS |
| 2 | Test toast: banner with AUM name, icon, title and text | PASS |
| 3 | Autostart on: `Run` holds the quoted test EXE, no arguments | PASS |
| 4 | State kept after restart (value, setting, switch) | PASS |
| 5 | Autostart off: `Run` value removed | PASS |
| 6 | Disable with the value already absent: stays absent, no error | PASS |

- Check 6 ran through the startup reconciliation; the switch cannot express it (with no value it
  would enable).
- Production restored: the four registry values equal the saved ones, data file hashes unchanged, no
  provider requests. Evidence: `C:\project\aum-profile-exp\ff1-qa`.

## Limitations

- **Deferred to the final v0.6.3 installation:** detection of the Installer channel on a real install.
- Not run: sign-in launch after logout, installer migration, installer update and rollback, MSIX,
  macOS GUI. Apple targets were built and tested by CI only.

## Next actions

- At the final v0.6.3 installation: check Installer channel detection.
- FF-2-FF-4 only on the owner's command. No merge or release without the owner.
