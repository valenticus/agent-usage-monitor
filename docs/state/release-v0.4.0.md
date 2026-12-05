# State: v0.4.0 release preparation

## Source and CI
- Version bump PR [#22](https://github.com/valenticus/agent-usage-monitor/pull/22) (signed commit `d0e3388`, merge commit only) changed both crate versions, `Cargo.lock` and the Inno Setup default `AppVersion` to 0.4.0. MSIX (0.4.0.0) and the macOS bundle version derive from the UI crate version. `LegacyMigrationCutoff` stays 0.3.0 on purpose. No application code changed.
- Accepted source: `main` at `dcf3b5f446605d5368eeb8ccaa038dc33c4005a5`. All four required checks passed on the PR (push and `pull_request` runs) and on the post-merge push run [47565402009](https://github.com/valenticus/agent-usage-monitor/actions/runs/47565402009).
- No tag and no release have been created. Latest published release is still v0.3.0.

## Artifacts (`~/Desktop/AUM-v0.4.0-Release/`, local only; SHA-256)
| File | SHA-256 | Origin |
| --- | --- | --- |
| `AgentUsageMonitor-0.4.0-win-x64-setup.exe` | `6af0e0646e9212bc71561c16a7a5ea98843ef60ecd2f7ce3d003a44b5f9a9324` | CI `windows-packaging` on `dcf3b5f` |
| `AgentUsageMonitor-0.4.0-win-x64-portable.zip` | `c54bdc5cb699839c5dd8a7cd8608e41043ea3a7957dd566ef1fcf4e174f7e008` | same job |
| `AgentUsageMonitor-0.4.0-win-x64.exe` | `c7121aa7a89b644ef15d8c8c4651ddfe3c838843072f0e7a8e60b0fa513b5dac` | extracted from the ZIP (byte-identical to the one in the installer build and the MSIX); the separate `windows-x64` job EXE is a different build and is not shipped |
| `AgentUsageMonitor_0.4.0.0_x64.msix` | `5aa679bebdcec1701a19ac5551578b8152377e3c34fe83318fd6518e6ddfb8f1` | same job, unsigned (Partner Center signs) |
| `Agent-Usage-Monitor-0.4.0-macOS-Intel.dmg` | `68a4dd63cdf392cfc15f04557ebccce00a51438230649de089a1f75a721c4d9e` | built locally from `dcf3b5f`, Apple Development signed (Team `K9XMA8AGM9`) |
| `Agent-Usage-Monitor-0.4.0-macOS-Apple-Silicon.dmg` | `0b6a2efae703da70fcd122ce0c67f1b419350cde68ed36bd9cd4d1be6ffe9543` | native arm64 CI bundle from `dcf3b5f`, ad-hoc signed, packaged locally |

DMGs use the unchanged, accepted layout scripts (`git diff 6b95500 dcf3b5f -- packaging/macos` is empty).

## Verified (static inspection of the real artifacts)
- Compiled app binaries (Windows EXE, ZIP, MSIX, both macOS slices) contain the string `0.4.0` and no `0.3.0`. The Windows app EXE has no VERSIONINFO resource; the About text is built from `CARGO_PKG_VERSION`.
- Setup EXE version resource: FileVersion 0.4.0.0, ProductVersion 0.4.0. MSIX `AppxManifest.xml`: `Version="0.4.0.0"`, `ProcessorArchitecture="x64"`, no signature (unsigned). ZIP contents: app EXE and bridge EXE, LICENSE, README. Machine type of the Windows EXEs: AMD64.
- macOS DMGs: checksums match, `hdiutil verify` passes, volume labels `AUM Intel 0.4.0` / `AUM Apple-Silicon 0.4.0`, bundle ID `com.valenticus.agent-usage-monitor`, version 0.4.0, minimum macOS 14.0, Intel x86_64 and Apple Silicon arm64 (main and helper), strict nested signature valid.

## Verified at runtime (Intel macOS 15.8.1, installed app, `--demo`, no provider contact)
- Installed from the delivered Intel DMG into `/Applications/Agent Usage Monitor.app` (no earlier version was installed there); binary identical to the build.
- Menu Bar status item present; no Dock icon (`background only`); hover preview appears and hides; Main Usage and Settings windows open; graceful SIGTERM exit and clean relaunch.
- Launch at login enabled through the Settings switch: app log `Set(true) -> enabled: true`, `sfltool dumpbtm` lists `com.valenticus.agent-usage-monitor` at `/Applications` as enabled, and a relaunch reads `enabled: true`. Owner data: only `launch_at_startup` changed (false to true); `alert-state.json` unchanged; notification permission untouched.

## Not verified
- Reading the About version and the System appearance on screen: no screenshots were taken and accessibility does not expose Slint text. The About text is verified statically only.
- Windows installer displayed version, install/upgrade/uninstall, Windows runtime and Microsoft Store runtime; Apple Silicon GUI runtime; Gatekeeper first launch of a downloaded DMG; actual login after logout/restart (planned owner QA); visible notification banners. Developer ID signing and notarization remain deferred.
