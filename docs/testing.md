# Testing

This page lists what is tested on each supported target, what has been confirmed, and what is deferred to runtime QA. Detailed history lives in `docs/state/` (for example `integration-macos-cross-platform.md` and `feat-macos.md`). Nothing below is claimed as verified unless it says so.

## Targets and gating

`.github/workflows/rust.yml` runs four jobs on every pull request into `main` and again on every push to `main`. All four are required status checks on `main` (strict, enforced for administrators). Each job runs natively on the architecture it names; nothing is cross-compiled. No signing credentials are used.

| Job | Runner | What it checks |
| --- | --- | --- |
| `windows-x64` | `windows-latest` | `cargo fmt --check`, Clippy with `-D warnings`, `cargo test --workspace --locked`, release build, staged runnable application |
| `windows-packaging` | `windows-latest` | MSIX manifest, identity and layout validation (static); pinned Inno Setup 6.7.4 (SHA-256 verified); portable ZIP and per-user installer; unsigned MSIX built from the same binaries |
| `macos-intel` | `macos-15-intel` (native x86_64) | `uname -m` assertion, `cargo fmt --check`, `cargo check --all-targets`, `cargo test --workspace --locked`, Python packaging tests, ad-hoc signed `.app` build and bundle validation |
| `macos-arm64` | `macos-15` (native arm64) | the same steps on Apple Silicon, with an `arm64` assertion |

Platform code is gated with `cfg(windows)` and `cfg(target_os = "macos")` so each platform's Clippy and tests stay clean. Native code lives in its own module (for example `tray`, `autostart`, `notifications` or `macos_*`), and the CI job of each platform checks it.

## Automated suites

- **Rust workspace:** 436 tests pass on macOS (57 Core, 3 Claude bridge, 376 UI; one macOS menu-bar lifecycle test is ignored by default). They cover provider parsing, alert logic, settings and migration, localization completeness (uk, en, pl, ru), tray and menu-bar rendering, window geometry, notification state handling and the macOS Codex discovery rules. Windows runs the same workspace command in CI.
- **Python packaging tests** (`tests/`, macOS jobs): architecture detection, QA profile isolation, DMG background and checksum checks.
- **Bundle validation** (`packaging/macos/validate-app.sh`): architecture, minimum system version 14.0, bundle ID `com.valenticus.agent-usage-monitor`, strict nested signature, no unexpected extended attributes.

## Confirmed results

| Area | Evidence |
| --- | --- |
| All four jobs | Green on the `pull_request` event and on the branch push for the integration head, then merged into `main` with PR #20 |
| macOS Intel | Native CI; local release build; isolated `--demo` smoke test of the integration build |
| macOS Apple Silicon | Native CI build, tests and bundle validation. The GUI was never launched on Apple Silicon hardware |
| macOS DMGs | Both DMGs built locally from final sources: layout, `hdiutil verify`, bundle validation and SHA-256 recorded in `docs/state/feat-macos.md` |
| macOS notifications | Delivery to Notification Center confirmed from system logs with a disposable signed bundle. Authorization failure and user denial are reported separately in the UI |
| macOS defaults | Fresh profile: notifications off, system language, System appearance (tested and checked in an isolated profile) |
| Windows EXE and installer | CI builds the portable ZIP and the per-user installer; checksums of the CI artifacts were recorded |
| Windows MSIX | CI builds an unsigned package; manifest, identity and layout validated statically |
| In-app update, Windows | Real update v0.5.2 → v0.6.1 through the public release channel |
| In-app update, macOS Intel | Physical QA of v0.6.2 (update, stuck transaction, further update, rollback): 4/4; then a real update v0.6.1 → v0.6.2 on production, after the old stuck journal had been moved aside by hand |

## Deferred runtime QA

CI cannot do the following, so it is not claimed as verified:

- **macOS:** visible notification banners (macOS suppressed them while the display was shared during remote QA, although delivery was confirmed); a physical click on the Notification Settings button; logout and login persistence of the login item and settings; Apple Silicon GUI runtime; first launch of a downloaded app through Gatekeeper; multi-display and mixed-DPI placement; fullscreen Spaces and menu-bar auto-hide.
- **Windows:** installer install, upgrade and uninstall on a clean machine; Microsoft Store runtime of the MSIX (Partner Center signs the package; CI cannot install an unsigned one); a combined Windows and macOS manual smoke test of the merged `main`.
- **Release signing:** Developer ID signing, notarization and Store signing are manual, owner-approved steps outside public CI.

## Running the checks locally

```bash
cd rust
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo test --workspace --locked
# Windows only: cargo clippy --workspace --all-targets --locked -- -D warnings
cd .. && python3 -m unittest discover -s tests -v   # macOS packaging tests
```

For GUI QA use an isolated profile and demo data: `HOME=/tmp/aum-home "<app>/Contents/MacOS/agent-usage-monitor" --demo` on macOS. Never use production settings, notification permissions or real provider accounts for QA.
