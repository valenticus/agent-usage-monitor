<div align="center">

<img src="assets/icon.png" width="112" alt="Agent Usage Monitor app icon">

# Agent Usage Monitor

English · [Українська](README.uk.md) · [Polski](README.pl.md) · [Русский](README.ru.md)

**Codex and Claude Code usage limits, always in sight.**

A small Windows tray and macOS menu bar app that shows remaining quota, reset countdowns and low-limit alerts for your AI coding assistants.

[![Latest release: v0.5.2](https://img.shields.io/badge/Release-v0.5.2-15243D?style=flat-square)](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.5.2)
[![License: MIT](https://img.shields.io/badge/License-MIT-15243D?style=flat-square)](LICENSE)
![Platform: Windows and macOS](https://img.shields.io/badge/Platform-Windows%2010%2B%20x64%20%C2%B7%20macOS%2014%2B-15243D?style=flat-square)
![Rust](https://img.shields.io/badge/Rust-Slint-15243D?style=flat-square)
![Languages](https://img.shields.io/badge/UI-UA%20·%20EN%20·%20PL%20·%20RU-15243D?style=flat-square)

**[Latest release: v0.5.2](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.5.2)** · [All releases](https://github.com/valenticus/agent-usage-monitor/releases) · [Microsoft Store](https://apps.microsoft.com/detail/9N20DHG8SSS1) · [Report an issue](https://github.com/valenticus/agent-usage-monitor/issues)

<a href="https://get.microsoft.com/installer/download/9N20DHG8SSS1?referrer=appbadge">
  <img src="https://get.microsoft.com/images/en-us%20dark.svg" alt="Download Agent Usage Monitor from Microsoft Store" width="200">
</a>

<img src="assets/hero.png" width="800" alt="Agent Usage Monitor: Codex and Claude Code usage limits always in sight, on Windows and macOS">

</div>

## Overview

Agent Usage Monitor (AUM) sits in the Windows notification area, or in the macOS menu bar, and keeps the 5-hour and weekly usage windows of **Codex** and **Claude Code** one glance away. It reads only what the tools expose locally, shows remaining percentages with reset countdowns, and warns you with system notifications before a limit runs out.

AUM is built with **Rust** and **Slint**. It is an independent community project.

**Platforms:** Windows 10+ x64 (installer and portable ZIP on GitHub, plus the Microsoft Store) and, since **v0.4.0**, macOS 14+ on Intel and Apple Silicon. See [Download and install](#download-and-install), [macOS](#macos) and [testing](docs/testing.md).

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
- **App updates (new in v0.5.0):** an automatic check every 24 hours, a notification and tray entry when a new version exists, and one-click, cryptographically verified updates with automatic restart and rollback on failure for the GitHub installer, portable ZIP and macOS DMG editions. Your settings are kept. v0.5.2 improves handling of redirected release downloads. Microsoft Store manages the MSIX edition and Homebrew manages its own install. See [Updates](#updates).
- **Local-first:** settings and alert state stay in your user profile. AUM does not store provider credentials and does not change your agent settings.

## Privacy

Automatic update checks (once every 24 hours, on the GitHub installer, portable
and macOS DMG editions) request public GitHub release metadata over HTTPS; GitHub
sees the request IP address and ordinary HTTP metadata. AUM sends no provider
usage, credentials, conversation data, settings or account identifier. Microsoft
Store (MSIX) installs make no update requests. You can turn automatic checks off
in **Settings → Updates**. Provider refresh is separate from application updates.
See the [privacy note in English, Ukrainian, Polish and Russian](docs/privacy.md)
and the [v0.5.0 release notes](docs/release-notes/v0.5.0.md).

## Updates

AUM 0.5.0 and later can keep itself current on the GitHub installer, GitHub portable ZIP and macOS DMG (Intel and Apple Silicon) editions.

- **Check:** automatic every 24 hours (on by default for new profiles; profiles from earlier versions are asked once) or manually in **Settings → Updates**.
- **Notify:** a notification (once per version) and a tray / menu bar entry open **Settings → Updates**.
- **Update:** press **Update** once (on macOS, first switch on **Allow update installation** in **Settings → Updates**; it is tied to that copy of the app). AUM downloads the package, verifies the signed release metadata, package size and SHA-256, installs it, restarts, and keeps your settings. If anything fails, the previous version is restored automatically.
- **Not self-updating by design:** Microsoft Store installs are updated by the Store, Homebrew installs by `brew upgrade --cask valenticus/tap/agent-usage-monitor`, and copies AUM cannot prove it manages (for example a read-only folder) only show a notice.
- **First step from v0.4.1 or earlier:** install v0.5.2 manually once ([Download and install](#download-and-install)).
- **From v0.5.0 or v0.5.1:** the GitHub installer, portable ZIP and macOS DMG editions need one manual update to v0.5.2; the in-app update in those versions did not work. Store and Homebrew installs are not affected.

## Screenshots

Every picture shows Windows (system title bar) and macOS (traffic-light window buttons) side by side where both apply. The interface is the same Slint UI on both.

### One window for Codex and Claude

The 5-hour and weekly limits of both providers with reset timers, in dark and light.

<p align="center"><img src="assets/main-dark.png" width="800" alt="Full window with Codex and Claude 5-hour and weekly limits, dark theme, on Windows and macOS"></p>

<p align="center"><img src="assets/main-light.png" width="800" alt="Full window with Codex and Claude 5-hour and weekly limits, light theme, on Windows and macOS"></p>

### Limits at a glance from the tray

Rest the pointer on the tray icon (Windows) or menu bar item (macOS) for a compact preview. Double-click the tray icon on Windows, or click the menu bar item on macOS, for the full window with refresh and settings.

<p align="center"><img src="assets/tray.png" width="800" alt="Compact hover preview and full window on Windows and macOS"></p>

### Themes

Graphite, Bluish Dark and Light on Windows; Dark and Light on macOS.

<p align="center"><img src="assets/themes.png" width="800" alt="Settings in Bluish Dark, Graphite and Light themes on Windows and Dark and Light on macOS"></p>

### Settings

Theme, language, launch at sign-in and providers in one place.

<p align="center"><img src="assets/settings-dark.png" width="800" alt="General settings in a dark theme on Windows and macOS: theme, language, launch at sign-in and providers"></p>

<p align="center"><img src="assets/settings-light.png" width="800" alt="General settings in the light theme on Windows and macOS"></p>

### Notifications

Warning and critical thresholds, exhausted-limit and weekly-limit alerts, and a test notification.

<p align="center"><img src="assets/notifications.png" width="800" alt="Notification settings with thresholds and a Windows test notification, plus the macOS settings window"></p>

### Private by design

<p align="center"><img src="assets/about.png" width="800" alt="About page with Codex and Claude connection status on Windows and macOS"></p>

### Languages

Ukrainian, English, Polish and Russian.

<p align="center"><img src="assets/languages.png" width="800" alt="Settings and tray window in Ukrainian, English, Polish and Russian on Windows and macOS"></p>

## macOS

A native macOS build (macOS 14 or later; Intel and Apple Silicon) shares the Rust core, Slint interface, settings schema and localization with Windows. Native integration (menu bar, appearance, notifications, Codex discovery for Finder-launched apps) lives in separate macOS-only modules.

- **Status:** macOS support began with [v0.4.0](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.4.0), the first official macOS release. The current release, [v0.5.2](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.5.2), has a DMG for Intel and one for Apple Silicon, both ad-hoc signed. CI builds and tests both natively on every pull request. The DMGs are **not notarized** by Apple (no Developer ID signing yet), so macOS Gatekeeper may warn on first launch; see [Install on macOS](#install-on-macos).
- **Build from source:** see [Build from source](#build-from-source). `packaging/macos/build-app.sh` creates the `.app` bundle and `packaging/macos/build-dmgs.sh` the DMGs.
- **Privacy and opt-in:** Claude integration stays off until you enable it in Settings; AUM never reads Claude credentials or transcripts.
- **Verification:** what CI covers, what was checked by hand and what is still unverified is listed in [docs/testing.md](docs/testing.md).

## Download and install

Download from **[GitHub Releases](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.5.2)**; each release lists SHA-256 checksums in `SHA256SUMS.txt`. Windows users can also install from the **[Microsoft Store](https://apps.microsoft.com/detail/9N20DHG8SSS1)**, which is updated separately and may not yet offer the newest version.

Coming from v0.4.1 or earlier? Those versions have no updater, so install v0.5.2 once by hand with the files below; from then on AUM can update itself.

**Using v0.5.0 or v0.5.1?** Update to v0.5.2 by hand once with the files below (GitHub installer, portable ZIP or macOS DMG); the in-app update in those versions did not work. Your settings are kept. Microsoft Store and Homebrew installs update through their own channels.

v0.5.2 fixes updater handling of redirected GitHub release downloads for the Windows Installer, Portable ZIP and macOS DMG editions. See the [v0.5.2 release notes](docs/release-notes/v0.5.2.md).

| Platform | v0.5.2 download |
| --- | --- |
| macOS, Apple Silicon | [`Agent-Usage-Monitor-0.5.2-macOS-Apple-Silicon.dmg`](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/Agent-Usage-Monitor-0.5.2-macOS-Apple-Silicon.dmg) |
| macOS, Intel | [`Agent-Usage-Monitor-0.5.2-macOS-Intel.dmg`](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/Agent-Usage-Monitor-0.5.2-macOS-Intel.dmg) |
| Windows x64, installer | [`AgentUsageMonitor-0.5.2-win-x64-setup.exe`](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/AgentUsageMonitor-0.5.2-win-x64-setup.exe) |
| Windows x64, portable | [`AgentUsageMonitor-0.5.2-win-x64-portable.zip`](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/AgentUsageMonitor-0.5.2-win-x64-portable.zip) |
| Checksums | [`SHA256SUMS.txt`](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/SHA256SUMS.txt) |

Requirements: macOS 14 or later (Intel or Apple Silicon), or Windows 10 version 1809 or later (x64).

### Install on macOS

**With Homebrew:**

```sh
brew install --cask valenticus/tap/agent-usage-monitor
```

This installs the official DMG for your Mac's architecture from the [`valenticus/homebrew-tap`](https://github.com/valenticus/homebrew-tap) Cask (not the official `homebrew-cask` repository) and needs macOS 14 or later. A normal `brew uninstall --cask` keeps your settings; add `--zap` to remove them. The Gatekeeper note in step 3 below still applies, because the app is not notarized.

**Manually from the DMG:**

1. Download the DMG for your Mac and check it, for example `shasum -a 256 Agent-Usage-Monitor-0.5.2-macOS-Intel.dmg`, against `SHA256SUMS.txt`.
2. Open the DMG and drag **Agent Usage Monitor** to **Applications**, then start it. The icon appears in the menu bar; there is no Dock icon.
3. **Gatekeeper:** the app is not notarized, so macOS may say it cannot verify the app on first launch. To allow just this app, open **System Settings → Privacy & Security** and choose **Open Anyway** for Agent Usage Monitor (or Control-click the app and choose **Open**). Do not disable Gatekeeper. Developer ID signing and notarization are planned for a later release.
4. Notifications are off on a fresh profile; turn them on in Settings, and macOS will ask for permission then. **Launch at login** is an optional Settings switch.

### Install on Windows

#### Windows installer (recommended)

For the v0.5.2 release, the installer is named `AgentUsageMonitor-0.5.2-win-x64-setup.exe`. Run the setup wizard and launch **Agent Usage Monitor**. Installation is per-user; administrator access is not normally required. Installing over an earlier version upgrades it in place and keeps your settings.

The installer can create Start Menu and optional desktop shortcuts. AUM can optionally start when you sign in to Windows. Uninstalling the application can preserve your settings for a future reinstall.

The installer and the executables are not code-signed yet. Windows SmartScreen may therefore show "Windows protected your PC" for a newly downloaded file. Before running it, compare the file's SHA-256 checksum with the one on the release page (for example `Get-FileHash .\AgentUsageMonitor-0.5.2-win-x64-setup.exe` in PowerShell). If it matches, **More info → Run anyway** runs this one file; SmartScreen stays on for everything else.

#### Portable ZIP

For the v0.5.2 release, the archive is named `AgentUsageMonitor-0.5.2-win-x64-portable.zip`. Extract the archive and run `agent-usage-monitor.exe`.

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
- **Application updates:** v0.5.0 can check for new versions and, on the GitHub installer, portable and macOS DMG editions, install them in one click (see [Updates](#updates)). Microsoft Store (MSIX) installs are updated by the Store and Homebrew installs by `brew`; AUM does not replace them. Updating AUM is separate from background refresh of agent usage limits. Details: [update behavior](docs/update-checker.md) and [privacy](docs/privacy.md).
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

Agent Usage Monitor is licensed under the [MIT License](LICENSE). Copyright © 2026 Valentyn Fetisov. You may use, modify, distribute, and sell copies under the license terms; copies or substantial portions must retain the copyright and permission notices. The software is provided “AS IS,” without warranty. See the [third-party notices](THIRD-PARTY-NOTICES.md) for the applicable dependency notices. The v0.5.0 packages include these notices.

## Links

- [Download releases](https://github.com/valenticus/agent-usage-monitor/releases)
- [Report an issue](https://github.com/valenticus/agent-usage-monitor/issues)
- [Source repository](https://github.com/valenticus/agent-usage-monitor)
- [Claude Code status-line setup](docs/claude-status-line.md)
- [Testing matrix](docs/testing.md)
- [Provider icons](docs/provider-icons.md)
- [MIT License](LICENSE)
