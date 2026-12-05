<div align="center">

<img src="assets/icon.png" width="112" alt="Agent Usage Monitor app icon">

# Agent Usage Monitor

**Codex and Claude Code usage limits, always in sight.**

A small Windows tray and macOS menu bar app that shows remaining quota, reset countdowns and low-limit alerts for your AI coding assistants.

[![Latest release: v0.3.0](https://img.shields.io/badge/Release-v0.3.0-15243D?style=flat-square)](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.3.0)
[![License: MIT](https://img.shields.io/badge/License-MIT-15243D?style=flat-square)](LICENSE)
![Platform: Windows and macOS](https://img.shields.io/badge/Platform-Windows%2010%2B%20x64%20%C2%B7%20macOS%2014%2B-15243D?style=flat-square)
![Rust](https://img.shields.io/badge/Rust-Slint-15243D?style=flat-square)
![Languages](https://img.shields.io/badge/UI-UA%20·%20EN%20·%20PL%20·%20RU-15243D?style=flat-square)

**[Latest release: v0.3.0](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.3.0)** · [All releases](https://github.com/valenticus/agent-usage-monitor/releases) · [Microsoft Store](https://apps.microsoft.com/detail/9N20DHG8SSS1) · [Report an issue](https://github.com/valenticus/agent-usage-monitor/issues)

<a href="https://get.microsoft.com/installer/download/9N20DHG8SSS1?referrer=appbadge">
  <img src="https://get.microsoft.com/images/en-us%20dark.svg" alt="Download Agent Usage Monitor from Microsoft Store" width="200">
</a>

<img src="assets/hero.png" alt="Agent Usage Monitor: Settings in Light and Bluish Dark themes with the tray window">

</div>

## Overview

Agent Usage Monitor (AUM) sits in the Windows notification area, or in the macOS menu bar, and keeps the 5-hour and weekly usage windows of **Codex** and **Claude Code** one glance away. It reads only what the tools expose locally, shows remaining percentages with reset countdowns, and warns you with system notifications before a limit runs out.

AUM is built with **Rust** and **Slint**. It is an independent community project.

**Platforms:** Windows 10+ x64 (Microsoft Store, installer, portable ZIP) is released as v0.3.0. macOS 14+ on Intel and Apple Silicon is in the repository and gated by CI, but **no macOS release has been published yet**. See [macOS](#macos) and [testing](docs/testing.md).

## Features

- **Codex monitoring:** 5-hour and weekly quota through the local `codex app-server`, with manual refresh and automatic background refresh.
- **Claude Code monitoring:** session data through an optional local status-line bridge, plus an optional Claude CLI background refresh that you enable explicitly.
- **Clear overview:** remaining percentages, green / amber / red status colours, reset countdowns and explicit unavailable or stale states for each provider.
- **Tray icon quotas:** with both providers enabled, the two columns show Codex 5-hour and Claude 5-hour remaining quotas. With just one provider enabled, they show that provider's 5-hour and weekly quotas.
- **Tray window:** rest the pointer on the tray icon for a compact preview; double-click the icon or choose **Open** in the tray menu for the full window with refresh and settings. The tray menu also offers **Refresh**, **Settings** and **Exit**.
- **Windows notifications:** configurable warning and critical thresholds, exhausted-limit alerts, weekly-limit alerts and a test notification.
- **Themes:** Graphite, Bluish Dark and Light.
- **Languages:** Ukrainian, English, Polish and Russian.
- **Launch at sign-in:** optional start in the tray when you sign in to Windows.
- **macOS menu bar:** a native status item with the same two-column quota icon, hover preview, full window and an Open / Refresh / Settings / Exit menu. Light and Dark follow the system (or can be pinned), and notifications start off on a fresh macOS profile.
- **App updates:** Microsoft Store manages updates to the MSIX edition. For installer and portable editions, download newer releases from [GitHub Releases](https://github.com/valenticus/agent-usage-monitor/releases). The in-app GitHub release checker is **not available in v0.3.0**: its controls and all automatic application-update checks are disabled. This does not affect automatic refresh of Codex and Claude usage limits.
- **Local-first:** settings and alert state stay in your user profile. AUM does not store provider credentials and does not change your agent settings.

## Screenshots

### Tray window

The compact preview appears on hover; the full window opens on double-click or from the tray menu.

<img src="assets/tray.png" alt="Compact hover preview and full tray window in dark and light themes">

<table>
<tr>
<td width="50%"><img src="assets/main-dark.png" alt="Full tray window, Bluish Dark theme"></td>
<td width="50%"><img src="assets/main-light.png" alt="Full tray window, Light theme"></td>
</tr>
<tr>
<td align="center">Bluish Dark</td>
<td align="center">Light</td>
</tr>
</table>

### Themes

<img src="assets/themes.png" alt="Settings in Bluish Dark, Graphite and Light themes">

### Settings

<table>
<tr>
<td width="50%"><img src="assets/settings-dark.png" alt="General settings, Bluish Dark theme"></td>
<td width="50%"><img src="assets/settings-light.png" alt="General settings, Light theme"></td>
</tr>
<tr>
<td align="center">General · Bluish Dark</td>
<td align="center">General · Light</td>
</tr>
<tr>
<td width="50%"><img src="assets/notifications.png" alt="Notification settings with a Windows test notification"></td>
<td width="50%"><img src="assets/about.png" alt="About page with connection status"></td>
</tr>
<tr>
<td align="center">Notifications</td>
<td align="center">About</td>
</tr>
</table>

### Languages

<img src="assets/languages.png" alt="Settings and tray window in Ukrainian, English, Polish and Russian">

## macOS

A native macOS build (macOS 14 or later; Intel and Apple Silicon) shares the Rust core, Slint interface, settings schema and localization with Windows. Native integration (menu bar, appearance, notifications, Codex discovery for Finder-launched apps) lives in separate macOS-only modules.

- **Status:** no macOS release is published yet. CI builds an ad-hoc signed bundle on a native Intel runner and a native Apple Silicon runner for every pull request. Developer ID signing and notarization are not done, so a downloaded build would show Gatekeeper warnings.
- **Build from source:** see [Build from source](#build-from-source). `packaging/macos/build-app.sh` creates the `.app` bundle and `packaging/macos/build-dmgs.sh` the DMGs.
- **Privacy and opt-in:** Claude integration stays off until you enable it in Settings; AUM never reads Claude credentials or transcripts.
- **Verification:** what CI covers, what was checked by hand and what is still unverified is listed in [docs/testing.md](docs/testing.md).

## Download and install

Install via the **[Microsoft Store](https://apps.microsoft.com/detail/9N20DHG8SSS1)** or download the installer and portable ZIP from **[GitHub Releases](https://github.com/valenticus/agent-usage-monitor/releases)**. Each GitHub release lists SHA-256 checksums for its files. Requirements: Windows 10 version 1809 or later, x64. macOS builds are not published yet (see [macOS](#macos)).

### Windows installer (recommended)

For the v0.3.0 release, the installer is named `AgentUsageMonitor-0.3.0-win-x64-setup.exe`. Run the setup wizard and launch **Agent Usage Monitor**. Installation is per-user; administrator access is not normally required. Installing over an earlier version upgrades it in place and keeps your settings.

The installer can create Start Menu and optional desktop shortcuts. AUM can optionally start when you sign in to Windows. Uninstalling the application can preserve your settings for a future reinstall.

The installer and the executables are not code-signed yet. Windows SmartScreen may therefore show "Windows protected your PC" for a newly downloaded file. Before running it, compare the file's SHA-256 checksum with the one on the release page (for example `Get-FileHash .\AgentUsageMonitor-0.3.0-win-x64-setup.exe` in PowerShell). If it matches, **More info → Run anyway** runs this one file; SmartScreen stays on for everything else.

### Portable ZIP

For the v0.3.0 release, the archive is named `AgentUsageMonitor-0.3.0-win-x64-portable.zip`. Extract the archive and run `agent-usage-monitor.exe`.

The archive contains the main executable, the optional `agent-usage-monitor-claude-bridge.exe`, LICENSE, and documentation. The bridge executable does not need to be launched manually just to open AUM.

**Portable does not mean self-contained settings:** both distributions use `%APPDATA%\Agent Usage Monitor` for per-user preferences and alert state. Windows notification behavior may differ without an installed Start Menu shortcut.

### Integrations

**Codex:** install and sign in to the Codex CLI. AUM reads rate-limit information through the local Codex app-server.

**Claude Code:** install and authenticate Claude Code separately. Optional background refresh checks usage through the installed Claude CLI every five minutes without requiring an active session. A separate **Live updates from Claude Code** integration receives data from active sessions only after you manually configure the Claude Code `statusLine` command. Switching it on in AUM does **not** configure Claude Code. AUM reads the existing status-line setting but never overwrites it; if another command uses that setting, background refresh can still operate independently.

For manual bridge setup, see [Claude status-line documentation](docs/claude-status-line.md). Feature availability depends on the provider's local interfaces and your configuration.

## Notes and limitations

- Usage information depends on what Codex and Claude Code expose locally. Providers may be unavailable or return incomplete or stale data.
- Live updates through Claude Code's status line are optional and require one-time manual setup. Enabling Claude monitoring alone does not configure this integration. Both the MSIX and EXE editions have a saved **Live updates from Claude Code** toggle in Settings (off by default); the EXE also accepts `--enable-claude-bridge` as a command-line override.
- Notifications follow Windows notification settings and focus policies. The installed version integrates with Windows more completely than a portable launch.
- In-app application-update checking is disabled in v0.3.0, including startup and automatic requests. This is separate from background refresh of agent usage limits. Microsoft Store updates MSIX packages; GitHub installer and portable users can check [Releases](https://github.com/valenticus/agent-usage-monitor/releases) manually. The retained, currently inactive checker is described in [update checker privacy and limitations](docs/update-checker.md).
- This is an independent community project, not an official product of OpenAI or Anthropic.
- Claude and Codex are trademarks of their respective owners. The provider marks shown in the app identify each provider only; they are not covered by the MIT license (see [brand asset notes](docs/design/brand-assets.md)).

## Build from source

Windows requirements: a stable Rust toolchain with `x86_64-pc-windows-msvc`, Visual Studio C++ Build Tools, and the Windows SDK.

```powershell
git clone https://github.com/valenticus/agent-usage-monitor.git
cd agent-usage-monitor/rust
rustup target add x86_64-pc-windows-msvc
cargo build --workspace --release
```

The application executable is `target\release\agent-usage-monitor.exe`. For development, run the demo mode with:

```powershell
cargo run -p agent-usage-monitor-ui --bin agent-usage-monitor -- --demo
```

macOS (14 or later, Xcode command-line tools, stable Rust):

```bash
git clone https://github.com/valenticus/agent-usage-monitor.git
cd agent-usage-monitor
(cd rust && cargo run -p agent-usage-monitor-ui --bin agent-usage-monitor -- --demo)
# ad-hoc signed application bundle for this Mac's architecture (arm64 or x86_64)
packaging/macos/build-app.sh --arch "$(uname -m)" --output-dir rust/target/macos --sign-identity -
```

## Project structure

- `rust/agent-monitor-core/` — provider models, Codex access, Claude integration, and alerts.
- `rust/agent-monitor-ui/` — Slint interface, settings, themes, localization, notifications, Windows tray integration and macOS menu bar integration.
- `packaging/` — Windows installer and MSIX, macOS bundle and DMG scripts.
- `docs/` — provider integration notes, design specification, testing matrix, and project research.

## License

Agent Usage Monitor is licensed under the [MIT License](LICENSE). Copyright © 2026 Valentyn Fetisov. You may use, modify, distribute, and sell copies under the license terms; copies or substantial portions must retain the copyright and permission notices. The software is provided “AS IS,” without warranty. Third-party dependencies, names, and marks may have separate terms.

## Links

- [Download releases](https://github.com/valenticus/agent-usage-monitor/releases)
- [Report an issue](https://github.com/valenticus/agent-usage-monitor/issues)
- [Source repository](https://github.com/valenticus/agent-usage-monitor)
- [Claude Code status-line setup](docs/claude-status-line.md)
- [Testing matrix](docs/testing.md)
- [Provider icons](docs/provider-icons.md)
- [MIT License](LICENSE)
