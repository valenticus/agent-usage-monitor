# F-9 Phase 2: audit and architecture of the one-click updater (target v0.5.0)

Status: **audit and plan only (F9.1)**. No updater code is written, the old checker stays disabled, the version stays 0.4.1. Everything below was read from the repository at `origin/main` 6cf697d (v0.4.1 + docs) unless marked **unverified** or **decision needed**.

## 1. Approved requirements (R1–R14)

R1 Installer, Portable, macOS Intel and ARM64 DMG update with one click. R2 Automatic check every 24 h, ON by default for new profiles that have their own updater. R3 Never overwrite saved explicit user settings. R4 The user is notified of a new version and confirms once. R5 After confirmation everything is automatic: download, verify, install, restart. R6 A compact window shows real progress. R7 No fully invisible install. R8 No auto-download toggle. R9 Keep all settings and permission/opt-in states. R10 Microsoft Store updates MSIX, Homebrew updates Homebrew. R11 AUM never replaces Store or Homebrew files. R12 Signed release manifest, package verification, SHA-256, downgrade protection, recovery after failure. R13 One Windows binary for all distributions and the existing cross-platform rules. R14 UA, EN, PL, RU and all themes (Graphite, BluishDark, Light; macOS native Light/Dark).

## 2. F9.1.1 Existing F-9 Phase 1 inventory

Phase 1 was added in `39ef66e` (2026-11-24, PR #6, "feat(updates): add GitHub release checking") and hidden in `a20b91e` (2026-11-29).

| Area | Location | Notes |
| --- | --- | --- |
| Checker core | `rust/agent-monitor-ui/src/update_checker.rs` (515 lines) | `Distribution`, `UpdateInfo`, `CheckError`, `UpdateStatus`, SemVer compare, scheduling math, WinHTTP transport (`platform::get`), 9 unit tests. |
| Wiring | `main.rs` (~L190, 1901–1902, 2361–2520, 5183–5405) | `update_checks_allowed`, manual callback, 60 s repeating timer + 3 s startup single-shot, `request_update_check` thread, `record_automatic_check_attempt`, `configure_about_update_ui`. |
| Settings | `settings.rs` L93–97, 125–127, 455–457 | `automatic_update_checks_enabled: bool`, `last_update_check_success_unix`, `last_automatic_update_check_attempt_unix`. `sanitize_import` resets them for the Store import. |
| UI | `ui/main.slint` (Settings → About) | check button, release button, status line, auto toggle, gated by `updates-ui-visible`. |
| Strings | `localization.rs` | `update_*` keys in UA/EN/PL/RU (check, checking, available, current, offline, http, invalid, timeout, store, unknown, release, auto, auto_description). |
| Docs | `docs/update-checker.md`, README L47, L169 | Describe discovery-only Phase 1 and its disabled state. |
| Tests | 9 in `update_checker::tests`, plus `main.rs` tests `unreleased_app_updates_are_hidden_and_never_run`, `hidden_update_block_takes_no_space_in_about`, `isolated_qa_blocks_update_network_actions`, About layout tests. | `cargo test -p agent-usage-monitor-ui update`: **13 passed** (run during this audit). |

Dependencies: `semver = "1"`, `serde_json`, `windows-sys` feature `Win32_Networking_WinHttp`. No crypto, no archive, no HTTP crate. Phase 1 is Windows-only at transport level (`#[cfg(not(windows))] get()` returns `Offline`).

Reuse assessment:

| Piece | Verdict |
| --- | --- |
| SemVer comparison (`cmp_precedence`, prerelease rejection) | Reuse, move into the shared core. |
| `automatic_check_due` (success + attempt timestamps, 5 min clock-skew tolerance, failed attempts wait 24 h) | Reuse unchanged. Well tested. |
| Overall-deadline budget helper (`remaining_timeout_ms`) | Reuse for the manifest request. |
| WinHTTP request code | Reuse the approach (system proxy, no redirects by default, overall deadline, size cap) but it is a one-shot GET into a `Vec`. Needs streaming to a file, progress, cancellation and a redirect allow-list for assets. Rewrite as `transport`. |
| `Distribution` and detection | Reuse the idea, **replace the logic** (section 5). |
| `parse_latest_release` (GitHub API JSON) | Replace. The signed manifest becomes the only source of truth. The API response must not be trusted for versions or URLs. |
| `UpdateStatus` / `CheckError` | Extend into a state machine (section 6). |
| Settings fields | Keep the timestamps. The bool is **not reusable as is** (section 4, finding S1). |
| UI block, localization keys | Reuse the About block and the strings. The progress window and the consent text are new (4 languages). |

## 3. F9.1.2 Why the checker is disabled in v0.4.1

Evidence chain:

1. `39ef66e` (v0.3.0 development, 2026-11-24): Phase 1 added as discovery only: no asset download, no checksum or signature validation, no installer launch. The branch state file `docs/state/feat-v0.3.0.md` L23 records the missing Phase 2 explicitly (publisher-verified assets, download UX, user-confirmed installer handoff, Store pathway, "no self-replacement should be assumed").
2. `a20b91e` (2026-11-29, "fix(settings): hide unreleased application update controls"): commit message and `docs/state/feat-v0.3.0-compact-installer.md` state "Application update checks are not part of v0.3.0" and "the feature never shipped (absent in v0.1.1/v0.2.0)". The mechanism is the compile-time constant `update_checker::APP_UPDATES_ENABLED = false` (L10). It hides all Settings controls and gates `update_checks_allowed`, so no manual, startup or 24 h check runs even if `automatic_update_checks_enabled` was saved as true.
3. `c61a885`: the About feature line was reworded so "updates automatically" is not read as application updates.
4. `48768b3`, then README L47/L169 for v0.3.0 → v0.4.1: documented as "disabled", manual download from GitHub Releases.

**Root cause:** a product-scope decision, not a defect. The feature was unfinished (discovery without any trust chain or install path) and a "check and open a web page" feature was judged not worth shipping with privacy implications. No bug, crash or security incident is recorded in Git, docs or state files. The repository does not record a more detailed owner rationale than "unreleased / unfinished". Do **not** flip `APP_UPDATES_ENABLED`: the old code path would call the GitHub API, would be ON-able by the stale `true` bool, and would offer only a release-page link.

## 4. F9.1.3 Behaviour audit of the Phase 1 code

| Topic | Finding | Severity |
| --- | --- | --- |
| Scheduling | 60 s repeating Slint timer + 3 s startup single-shot; `automatic_check_due` correct (24 h from last success, failures wait 24 h from last automatic attempt, future timestamps beyond 5 min are ignored). Timer lives in the settings window scope in `main`, only when `!demo_mode`. Fine. | OK |
| Timestamps | Saved as Unix seconds under `SETTINGS_MUTATION_LOCK` and `settings::save`. A save error is only logged. Backward clock changes beyond the tolerance re-trigger a check (acceptable). | OK |
| **S1 settings default** | `automatic_update_checks_enabled` has no `skip_serializing_if`, so **every `settings.json` written by v0.3.0, v0.3.x, v0.4.0 and v0.4.1 contains `"automatic_update_checks_enabled": false`, which the user never chose** (the UI was hidden). Files from v0.1.x/v0.2.0 lack it. A plain `bool` cannot tell "explicit false" from "not chosen". R2 + R3 therefore cannot be met with this field. A tri-state (`Option<bool>`, the precedent is `exe_claude_bridge_enabled`) is required. | **High (design blocker)** |
| Network transport | Windows: WinHTTP automatic proxy, HTTPS only, `WINHTTP_OPTION_REDIRECT_POLICY_NEVER`, per-phase timeout derived from one 20 s budget. Non-Windows: stub returning `Offline`. Hence **macOS has no transport at all**. | Gap |
| Response limit | 1 MiB hard cap on the body (good for a manifest). No limit exists for assets because none are downloaded. | OK / gap |
| User-Agent | `WinHttpOpen` agent string `AgentUsageMonitor update checker`: no version. Add `AgentUsageMonitor/<version>`. No other headers; no identifiers sent. | Minor |
| Rate limits | Uses `api.github.com/.../releases/latest` unauthenticated: 60 requests/hour per IP, shared behind NAT. A 24 h schedule is fine, but corporate NATs can see HTTP 403. Prefer the `releases/latest/download/<manifest>` redirect (no API quota). | Medium |
| Redirects | Redirects are disabled. Release asset URLs redirect to `objects.githubusercontent.com`; the downloader needs a controlled redirect policy (HTTPS only, host allow-list, max 5). | Design |
| SemVer | `semver` crate; prerelease tags rejected, build metadata ignored. Draft/prerelease flags rejected. Does **not** implement downgrade protection against a stale/replayed answer (no persisted high-water mark). | Gap |
| Cancellation | None. The check runs on a detached `thread::spawn` with an in-flight `AtomicBool`; WinHTTP is blocking. App exit during a check just ends the process. Acceptable for a 20 s metadata call, **not** for multi-MB downloads. | Gap |
| Error handling | Distinct Offline/Http/Timeout/Invalid states mapped to localized text. A **failed automatic request does not show anything** except the About status; there is no user notification path. | Gap |
| QA isolation | `qa_isolated` blocks network checks; preserved as an invariant for Phase 2. | OK |
| Tests | 9 + 4 UI tests pass. No test covers transport, TLS, redirect, partial body or cancellation (WinHTTP is not mockable as written). | Gap |

## 5. F9.1.4 Runtime distribution detection

One binary (`packaged::state()` from `GetCurrentPackageFullName`) is correct and stays. Phase 1 detection for the rest is **too weak for a component that overwrites files**:

| Distribution | Current detection | Problems | Phase 2 rule |
| --- | --- | --- | --- |
| MSIX | `PackageState::Packaged` | Reliable. | Never self-update; Store text only. Unchanged. |
| Unknown (identity query failed) | `PackageState::Unknown` | Reliable fail-closed. | Check allowed? **No** install and no network by default; show nothing actionable. |
| Windows Installer | `unins000.exe` next to the exe | Inno's file name can differ, can be deleted by the user, can exist beside a copied EXE, and a missing file silently turns the install into "Portable". | Require **both** the Inno uninstall key `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{AppId}_is1` (AppId from `AgentUsageMonitor.iss` L39, `PrivilegesRequired=lowest` so HKCU) with `InstallLocation` equal to the canonical exe directory **and** `unins000.exe` present. Installer = both. |
| Windows Portable | Everything unpackaged without `unins000.exe` | Includes `cargo run` / `target\debug` builds, copies of the installed EXE, and broken installs. A swap updater would corrupt those. | Portable = unpackaged **and** not Installer **and** a conservative portable-layout check: exe name `agent-usage-monitor.exe`, no `target\` ancestor, a writable directory (probe by creating and deleting a uniquely named temp file in the directory), not under `%ProgramFiles%`/`WindowsApps`. Anything else = `Unmanaged` (notify with release link, no self-update). |
| macOS DMG | Not detected. On macOS `packaged::state()` is always `Unpackaged` and `unins000.exe` is absent, so Phase 1 would label every Mac "GitHub Portable". | Must be fixed before any macOS update. | Bundle path ends with `.app`, `CFBundleIdentifier == com.valenticus.agent-usage-monitor`, canonical path not inside a Homebrew Caskroom, parent directory writable by the user (usually `/Applications`), not on a read-only volume or `/Volumes/<dmg>` (running from the mounted image), not translocated (`/private/var/folders/.../AppTranslocation/`). |
| Homebrew | Not detected | See below. | `Homebrew` ⇒ notify-only with `brew upgrade --cask valenticus/tap/agent-usage-monitor`; never replace files. |
| Dev/CI/QA | Treated as Portable | Updater would run on developer builds | `Unmanaged` when `qa_isolated`, `--demo`, or a path outside the expected layout. |

**Homebrew detection reliability (investigated, partly unverifiable from Windows).**

- Facts verified from `valenticus/homebrew-tap` (read-only): a Cask `agent-usage-monitor` exists with an `app "Agent Usage Monitor.app"` stanza installing the **same ad-hoc DMG** into `/Applications`, `livecheck strategy :github_latest`, and `uninstall quit: com.valenticus.agent-usage-monitor`. The tap's cask is at **0.4.0 while v0.4.1 is the latest release**, so Homebrew lags the release; a Homebrew user must not be nagged into a self-update that Homebrew would then fight (Homebrew believes 0.4.0 is installed and `brew upgrade` would reinstall over a self-updated app).
- Nothing in the bundle itself marks it as a Homebrew install. The installed app is an ordinary copy in `/Applications`. The only evidence is outside the bundle: `<prefix>/Caskroom/agent-usage-monitor/<version>/` (prefixes `/opt/homebrew` on Apple Silicon, `/usr/local` on Intel; `$HOMEBREW_PREFIX` is not trusted because a GUI app does not inherit shell environment).
- **Unverified (needs a real Mac):** exact Caskroom layout for an `app`-stanza cask in the current Homebrew (a staged copy or a symlink back to the app) and its behaviour with `--appdir`.
- Failure modes: (a) custom prefix or `--appdir`; (b) a user installs via Homebrew and later drags a newer DMG over it, leaving a stale Caskroom directory; (c) a user removed the Cask but a Caskroom leftover remains; (d) Caskroom unreadable.
- **Rule:** classify as Homebrew when the Caskroom directory for the token exists in `/opt/homebrew` or `/usr/local` (stale evidence is acceptable: the cost of a false positive is only "notify, do not self-replace"). The asymmetric-error rule applies to every channel: **when a channel cannot be proven to be self-managed, AUM does not replace files.** Optionally the tap can add a `postflight` marker file later (outside this repository; owner decision).

## 6. F9.1.5 Proposed architecture

### 6.1 Module layout (Core stays free of UI)

`AGENTS.md` keeps provider protocols in Core and UI behaviour in the Slint crate. The updater is neither a provider nor UI, and the Windows/Slint crate currently owns the Phase 1 code. Proposal: a new **platform-independent, UI-free module set in `agent-monitor-core`** (feature `update` or module `update::`, pure Rust, no Windows/AppKit API) and platform adapters in the UI crate behind `cfg`:

- Core `update::manifest`: manifest schema, canonical JSON, Ed25519 verification, SemVer, downgrade/rollback rules, asset selection per platform key.
- Core `update::policy`: scheduling, state machine, retry/backoff, journal format.
- Core `update::verify`: streaming SHA-256, size checks.
- Core traits `Transport` (manifest GET, streaming download with progress and cancel) and `Installer`.
- UI crate adapters: `update_windows_installer`, `update_windows_portable`, `update_macos_dmg`, `update_channel` (detection), `update_window` (Slint progress window), `transport_winhttp`, `transport_macos`.
- Single binary: `agent-usage-monitor.exe --apply-update <journal>` is a **mode of the same exe** (R13), copied to a temp location before it replaces its own directory. The existing second EXE `claude_status_line_bridge.exe` is part of the replaced set and must be listed in the manifest.

### 6.2 State machine

`Idle → Checking → Available(info) → Confirmed → Downloading(bytes/total) → Verifying → Preparing → WaitingForExit → Installing → Restarting → Done`, with `Failed(kind)` and `RolledBack` terminals. Cancel is allowed up to `Preparing`. Each transition is persisted in a small journal (`update-journal.json`, atomic write, in the distribution's data folder) so an interrupted run is recoverable. The notification of an available version and the single confirmation are the only user decisions; failures never re-prompt in a loop (an attempt per version per 24 h).

### 6.3 Signed release manifest and key management

- Format: `release-manifest.json` plus detached `release-manifest.json.sig` attached to the GitHub Release; fields `schema`, `version`, `sequence` (monotonic integer), `published_at`, `min_supported_version`, `notes_url`, `assets[]` (`platform` ∈ `win-x64-installer | win-x64-portable | macos-arm64-dmg | macos-x86_64-dmg`, `name`, `url`, `size`, `sha256`, plus for macOS `bundle_id`, `bundle_version`), `revoked_versions[]`.
- Signature: **Ed25519** over the exact bytes of the manifest file, verified in Rust with `ed25519-dalek` + `sha2` (both pure Rust, no system crypto, identical on all four targets). **D1 approved** (see section 10): verify-only, no signing code in the application.
- Keys: only the public **root key `B`** is **embedded in the binary**; the public release keys `P` arrive inside the `B`-signed key-status statement, so rotating or revoking `P` needs no new binary. Private keys `B` and `P` stay local with the owner (hardware token or offline machine) and are **never in CI or the repository** (consistent with `AGENTS.md`: no signing identities in public CI). Signing is a manual, owner-approved release step, like Developer ID/notarization. Rotation and revocation of `P`: `B` signs a new statement (section 13). A compromised `B` requires a manual reinstall release: the old binaries cannot be revoked remotely. Document that.
- **Downgrade/replay protection:** accept only `version > current` (SemVer precedence) **and** `sequence >= persisted_high_water` **and** not in `revoked_versions`; persist the highest seen verified `sequence`/version. Optional `expires_at` is rejected for now (clock-trust problems; a freeze attack only delays updates). **`sequence` and `revoked_versions` do not protect against a compromised signing key**; see section 13 for the compromise policy.
- Asset URLs must match `https://github.com/valenticus/agent-usage-monitor/releases/download/v<version>/<name>` exactly after parsing; the host allow-list for redirects is `github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com` (verify the current host list during the F9.2 transport work).
- A GitHub account compromise can replace both assets and the manifest but **not** sign them: the Ed25519 key is the root of trust. SHA-256 alone is integrity, not authenticity.
- The existing release process already publishes `SHA256SUMS.txt` (v0.4.1 assets list it). The manifest supersedes it for the updater; `SHA256SUMS.txt` remains for humans.

### 6.4 Bootstrap from v0.4.1

v0.4.1 has no updater and cannot be changed. **v0.5.0 must be installed manually once** (installer over the existing install, DMG, or Homebrew). The embedded root key `B` ships with v0.5.0, so the first self-update is v0.5.0 → v0.5.1. README, release notes (4 languages) and the v0.4.1 README line must say so. The manifest for v0.5.0 itself is still generated (it is the first signed entry and seeds the sequence), but nobody on 0.4.1 can consume it. Keep the legacy API checker permanently off.

### 6.5 Windows Installer (Inno Setup, visible unattended)

- Inno modes: `/SILENT` shows the progress window and no wizard pages; `/VERYSILENT` is invisible and is **ruled out by R7**. Combine `/SILENT /SUPPRESSMSGBOXES /NORESTART /NOCANCEL /SP- /LOG=<file>` and `/DIR` is not passed so the installed location is kept (upgrade by the same `AppId`, `PrivilegesRequired=lowest`, no UAC).
- The existing script already supports silent runs (`WizardSilent` branches in `AgentUsageMonitor.iss` L566, 666, 1196, 1385) and **does not relaunch the app in silent mode** (L1385 returns when `WizardSilent`), so AUM's helper must relaunch it itself after Setup exits successfully. `CloseApplications=no` and the custom `Local\AgentUsageMonitor.Setup`/`Singleton` mutex logic means Setup waits for AUM to exit (`WaitForAumReservation(not WizardSilent, …)`: **in silent mode `AllowWait` is false**, so by reading the script Setup appears to fail instead of waiting if AUM is still running; not yet run). Therefore the flow must be: AUM downloads and verifies → starts the helper (the same exe in `--apply-update` mode, copied to a temp folder) → AUM exits and releases the mutex → helper waits for the mutex, runs Setup `/SILENT`, relaunches AUM. **Unverified:** exact interplay of the installer migration code in silent mode (bridge opt-in preservation, `installer_migration.rs`), to be proven in F9.4 with real runs.
- Two windows are shown: AUM's compact progress window (download, verify) and then Inno's own progress window (install). The user sees real progress in both. **D2 approved with a condition:** the two windows are strictly sequential, never simultaneous: AUM closes its download window and exits (this is also required to release the single-instance mutex) before the helper starts Setup, and no extra confirmation is shown in the normal path.
- Rollback: Inno rolls back a failed file copy via its uninstall log; it does **not** recover from a killed Setup. The helper therefore snapshots `{app}` (the two EXEs, a few MB) to `{data}\update\backup-<version>\` before starting Setup, records it in the journal, and after a failed/aborted Setup restores it and relaunches the old version.
- Authenticode: the Windows packages are unsigned (`AGENTS.md`), so the signed manifest + SHA-256 are the only publisher proof. Files written by AUM do not carry Mark-of-the-Web, so SmartScreen does not trigger. No change to Windows signing is proposed.

### 6.6 Windows Portable (Rust helper with rollback)

Windows lets a running EXE be **renamed** but not overwritten. Flow: download the portable ZIP, verify manifest signature, size and SHA-256, extract to `<dir>\.aum-update\<version>\` (zip-slip protection: reject absolute paths, `..`, drive letters, duplicates, entries beyond the manifest list; expected files only: `agent-usage-monitor.exe`, `agent-usage-monitor-claude-bridge.exe`, `LICENSE`, `README.md`; the F9.5 plan adds the marker `aum-portable.json`), verify the extracted EXE hashes listed in the manifest, then: AUM exits, the helper (copy in temp) renames each current file to `*.old`, moves the new files in, starts the new version with a `--post-update <journal>` argument; on a failed launch within a timeout (new process does not mark the journal healthy) the helper restores every `*.old` and relaunches the old version. `*.old` files are deleted by the next successful start. Portable settings live in `%APPDATA%\Agent Usage Monitor` and are untouched. If the directory is not writable → `Unmanaged` behaviour (release link). The `agent-usage-monitor-claude-bridge.exe` may be locked by a running Claude Code (see the Inno comment L214–216): the helper must retry briefly and then roll back instead of leaving a mixed version pair.

### 6.7 macOS: Sparkle vs native updater

| Criterion | Sparkle 2 | Native Rust adapter (recommended) |
| --- | --- | --- |
| Shared signed-manifest, downgrade rules, one trust root | No: separate appcast + its own EdDSA key; second manifest format and key management | Yes: same manifest and Ed25519 key as Windows |
| Compact AUM progress window in 4 languages and all themes (R6, R14) | Sparkle's own UI; limited theming; Sparkle ships its own localisations | Same Slint window and strings as Windows |
| Fit with the build | Needs the Sparkle framework + XPC helpers embedded in the bundle, Objective-C bridging from Rust, changes to `packaging/macos/build-app.sh`, `validate-app.sh` and ad-hoc signing of nested code; larger bundle | Pure Rust + existing `objc2` usage |
| Ad-hoc/unnotarized app | Works with EdDSA only, but nested-framework ad-hoc signing and Gatekeeper behaviour is **unverified** and a risk | Own verification; no Apple trust either way |
| Maturity / swap edge cases (running app, permissions, relaunch) | Mature | We must implement and test it (this is the main cost) |
| Cask/Store exclusion (R10, R11) | Needs custom suppression | Detection is ours anyway |

Recommendation: **native adapter, no Sparkle.** Flow: download the arch-specific DMG, verify signature/size/SHA-256, `hdiutil attach -readonly -nobrowse -noautoopen -noverify` (SHA-256 was already verified) into a private mountpoint, find `Agent Usage Monitor*.app`, check `CFBundleIdentifier`, `CFBundleShortVersionString == manifest version`, `LSMinimumSystemVersion`, architecture slice, `codesign --verify --deep --strict`, copy with `ditto` to a sibling staging path in the **same directory** as the installed app, detach; the helper (after AUM quits) renames the old `.app` to `.app.old`, renames the new one in, `open`s it, and restores on failure. Not writable (`/Applications` owned by another user) or running from the DMG volume → `Unmanaged`.

macOS-specific risks (all **unverified, need real Macs and are explicit QA limitations**): (1) the app is ad-hoc signed and not notarized, so each build has a different code hash: confirm the bundle-ID-keyed notification permission, the login item (`SMAppService`) and the Claude bridge opt-in survive a replacement; (2) **D3 approved: macOS security mechanisms are preserved and AUM never removes or clears a quarantine attribute.** This leaves an open question (section 14, Q1): a process that does not opt in to quarantine writes files without the attribute, so Gatekeeper is simply not triggered; if a quarantined, non-notarized app is launched it triggers the Open Anyway flow, which breaks one-click. AUM neither adds nor removes the attribute and the owner must confirm that reading; (3) `hdiutil` and `ditto` are existing build-time tools, using them at runtime is new.

### 6.8 Settings model (resolves S1)

Add additive fields, **keep `schema_version = 1`** (a bump would make v0.4.1 reject the file on rollback, because `validate()` rejects any version except 1):

- `update_checks_choice: Option<bool>`: `None` = never chosen; set only by the user (new About toggle).
- Keep the two timestamps. Keep the legacy bool serialised for downgrade safety but ignore it.
- Effective value: `Some(v)` wins; `None` ⇒ default for the profile: **new profile** (no settings file) ⇒ ON where the distribution has its own updater (R2); **existing profile with a file** ⇒ **decision needed D4**. Recommendation: one first-run, localized consent card in v0.5.0 ("AUM can check for updates once a day. Check automatically?" with default focus on Yes; the answer is written as `Some(...)`), because the ignorable stale `false` makes silent ON a network behaviour change for users who never opted in, and R3 forbids reading that `false` as a choice. Until answered, nothing contacts GitHub.
- Profile that is Store, Homebrew, Unknown or Unmanaged never contacts GitHub and never shows the toggle (as Phase 1 for Store).
- `sanitize_import` (Store ← EXE import) keeps resetting these to unset.
- macOS `factory_defaults` and Windows defaults stay platform-deliberate; the update default is expressed in `factory_defaults`, not in `Default` (so files fall back to `None`).
- Test fixtures to add: v0.1.x file (field missing), v0.3–0.4.1 file with `false`, explicit `Some(false)`, import/sanitize.

### 6.9 Interrupted update behaviour

| Interruption | Detection | Recovery |
| --- | --- | --- |
| Network lost / killed during download | Partial file `*.part` + journal `Downloading` | Next run discards or resumes with `Range` (resume optional, not required); never installs a `*.part`. |
| Crash after verification, before swap | Journal `Preparing` | Re-verify the staged files; require a fresh user confirmation (R4) before continuing. |
| Kill during Setup (Installer) | Journal `Installing`, backup present, installed exe SHA-256 ≠ both expected hashes | Restore the backup, relaunch the old version, record `RolledBack`, do not retry that version for 24 h. |
| Kill during portable/macOS swap | `*.old` / `.app.old` present | Restore on next start (first thing in `main`, before the single-instance guard) or from the helper. |
| New version fails to start | Journal never reaches `Healthy` within 30 s after the relaunch | Helper restores the previous version. |
| Power loss | As above; atomic renames and journal writes via temp + rename | As above. |

All recovery runs before any network activity and before provider refreshes.

### 6.10 Security risks and blockers

1. **S1** tri-state setting (design blocker, section 4).
2. **No signing key exists yet** and key custody is an owner decision (D1/D5). Without it no production release can be verified (F9.8).
3. Unsigned binaries: authenticity rests only on the manifest key; SmartScreen/Gatekeeper do not help.
4. macOS trust model and permission continuity unverified (6.7); needs real Mac QA.
5. Homebrew cask lags (0.4.0 vs 0.4.1) and Caskroom layout is unverified.
6. `CloseApplications=no` + silent-mode mutex behaviour may require installer script changes (touching `AgentUsageMonitor.iss` risks regressions in the uninstall guard; the existing tests under `packaging/windows/tests/` and `installer_migration` tests must keep passing).
7. Windows `claude_status_line_bridge.exe` locking by Claude Code.
8. Zip-slip, path canonicalisation, symlink/junction on macOS, TOCTOU between verification and swap (stage inside a directory only AUM writes; re-hash immediately before the swap).
9. Rate limit/NAT, captive portals returning HTML (handled: signature check fails closed).
10. Privacy: request exposes IP and a UA string only; no identifiers (keep, document).
11. A bad release signed by a legitimate key cannot be recalled except by `revoked_versions` + a newer release; plan an emergency procedure.

## 7. Owner decisions (resolved)

| ID | Decision | Status |
| --- | --- | --- |
| D1 | `ed25519-dalek`, `sha2`, `zip`; minimise dependencies, pin versions, check licences. | **Approved.** Findings in section 10. |
| D2 | Sequential hand-off from the AUM download window to Inno's visible progress; never two windows at once; no extra confirmation in the normal path. | **Approved.** |
| D3 | Preserve macOS security mechanisms; never remove quarantine to bypass Gatekeeper. | **Approved**, one open question (Q1, section 14). |
| D4 | New profile: automatic check ON. Legacy profile where a system-default `false` cannot be told from an explicit refusal: one-time invitation. Explicit choices kept. | **Approved.** Exact rules in section 11. |
| D5 | Primary + backup Ed25519 keys; no production key yet; separate test keys for development; written offline procedure. | **Approved.** Procedure: [update-key-management.md](update-key-management.md). |
| D6 | Homebrew tap `postflight` marker. | **Deferred to F9.6.** The marker is an additional signal only, never a permission to replace files. |
| D7 | Is `AgentUsageMonitor.iss` modified for updates. | **Approved: existing Inno Setup, no `.iss` change at this stage.** Behaviour is confirmed finally in F9.4. |
| D8 | Signing model. | **Decided: `P` signs the release manifest; `B` is the root that manages trust, revocation and rotation. No 2-of-2 per release.** TTL, replay and recovery are justified in section 13.1. No production key is generated. |
| Q1 | macOS quarantine. | **Decided: AUM neither adds nor removes quarantine to bypass system protection. Real behaviour is verified in F9.6 runtime QA. One-click on macOS is not guaranteed until that is confirmed.** |

## 8. Staged plan, dependencies and acceptance criteria (final numbering F9.1–F9.8)

The roadmap has exactly eight stages; nothing was added and no number is empty. The stage names are the approved ones.

| Stage | Scope | Depends on | Acceptance criteria |
| --- | --- | --- | --- |
| **F9.1** Аудит наявного механізму | Audit of the existing update mechanism, decisions D1–D8, this document. No production code. | none | Accepted by the owner (done). |
| **F9.2** Спільне ядро оновлень та безпека | Settings (tri-state + migration), channel detection (`Installer`, `Portable`, `Msix`, `MacDmg`, `Homebrew`, `Unmanaged`, `Unknown`), `update` Core module (state machine, policy, journal, recovery, transaction root), signed manifest, Ed25519 trust verification (B-signed key-status, P-signed manifest, exact `key_status_id` binding, `TrustState`, anti-downgrade, revocation), streaming package verification. **Done:** everything verify-only. **Done since:** persistent `TrustState`, WinHTTP/macOS transports, redirect allow-list, caps, cancel, progress, package download (section 22). **Remaining:** manifest generator and offline signing tooling, release-process doc. **Status: ACCEPTED by the owner at HEAD 9e89e66 (independent audit PASS, P1 and P2 closed, 612 passed / 0 failed / 2 ignored at test-threads=4, all four CI gates green); the verify-only core is frozen and is not rewritten by F9.3.** | D1, D4, D5, D8 | Fixtures keep every other settings field byte-for-byte; defaults per platform unchanged; table-driven detection tests on Windows and macOS CI; trust tests (bad signature, wrong key, replay, rollback, expiry, revocation, binding of manifest to status); transport tests (truncated/oversized body, captive portal, foreign redirect, cancel); clippy `-D warnings` on all four jobs. |
| **F9.3** Інтерфейс та сповіщення | Consent card, notification/banner, compact progress window, About block, error states, localisation, themes; notify-only fallback when trust metadata is missing or expired. | F9.2 (can run in parallel to F9.4–F9.6 against a fake backend) | UA/EN/PL/RU strings, no clipped text in all four locales × Graphite/BluishDark/Light (+ macOS Light/Dark), Slint layout tests like the existing About tests, keyboard and screen-reader names, DPI. |
| **F9.4** Windows Installer | Helper mode of the same exe, backup, `/SILENT` Setup run, relaunch, rollback. | F9.2, D2, D7 | Real run on a disposable profile: v0.5.0 → test v0.5.1 keeps `settings.json`, autostart, bridge opt-in, shortcuts; failure injection (kill Setup, corrupt installer, locked bridge EXE) ends with the old version running; Store copy untouched. |
| **F9.5** Windows Portable | ZIP extraction safety, rename swap, rollback, `*.old` cleanup. | F9.2 | Zip-slip fixtures; read-only folder ⇒ `Unmanaged`; locked file ⇒ rollback; portable settings untouched; a second copy elsewhere unaffected. |
| **F9.6** macOS Intel та ARM64 | Detection (DMG vs Homebrew vs read-only), provenance beyond a marker, channel-change verification, Homebrew postflight integration (D6), DMG verification, `.app` swap, relaunch, rollback, per-arch asset; only then `NATIVE_MACOS_SELF_UPDATE` may be enabled. | F9.2, D3 | CI: unit tests on both macOS runners (native); manual limitation list: real Intel and Apple Silicon update, permissions/login item/bridge/notification continuity, Gatekeeper, Homebrew layout. |
| **F9.7** Microsoft Store та Homebrew | Notice-only channels: MSIX and Homebrew installs never self-replace; messaging, links, localisation and QA of the "update through the Store / `brew upgrade`" path; coordination of the cask-side marker (D6). | F9.2, F9.3, F9.6 | MSIX and Homebrew installs never reach the downloader or an adapter (tests); texts in four languages; Store runtime and Homebrew layout listed as manual limitations. |
| **F9.8** Інтеграційне тестування та реліз | End-to-end matrix, README/privacy docs (4 languages), release notes, bootstrap note, version bump to 0.5.0, release-manifest pipeline dry run, third-party notices. | F9.2–F9.7 | Full matrix green; CI green on `windows-x64`, `windows-packaging`, `macos-intel`, `macos-arm64`; every non-CI item listed as an explicit limitation in the branch state file, never claimed verified. |

### QA matrix

Rows are scenarios; columns are channels. A = automated (unit/CI), M = manual on real machine, N/A = not applicable, L = documented limitation (cannot be verified in CI).

| Scenario | Win Installer | Win Portable | MSIX | macOS Intel DMG | macOS ARM DMG | Homebrew |
| --- | --- | --- | --- | --- | --- | --- |
| Channel detection correct | A + M | A + M | A + M | A + L | A + L | A + L |
| Never self-updates | N/A | N/A | A + M | N/A | N/A | A + L |
| Fresh profile: auto check ON | A | A | N/A | A | A | N/A |
| Existing profile: no overwrite of explicit choice | A | A | N/A | A | A | N/A |
| 24 h schedule, restart, clock skew | A | A | N/A | A | A | N/A |
| Notification + single confirmation | M | M | N/A | L | L | N/A |
| Download progress real, cancel | A + M | A + M | N/A | A + L | A + L | N/A |
| Signature/SHA/size failure fail-closed | A | A | N/A | A | A | N/A |
| Downgrade/replay rejected | A | A | N/A | A | A | N/A |
| Settings, autostart, bridge opt-in preserved | M | M | N/A | L | L | N/A |
| Interrupted update recovery | M | M | N/A | L | L | N/A |
| Failed start → rollback | M | M | N/A | L | L | N/A |
| Offline / proxy / captive portal | A + M | A + M | N/A | L | L | N/A |
| UA/EN/PL/RU × all themes layout | A | A | N/A | A | A | N/A |
| Single binary / no second EXE added | A | A | A | N/A | N/A | N/A |
| `--demo` and QA isolation make no network call | A | A | A | A | A | A |

## 9. Out of scope for F9.1

Implementation, activating `APP_UPDATES_ENABLED`, version bump, release, merge, and any change to production code, installer scripts, packaging or CI.

## 10. D1 dependency review (ed25519-dalek, sha2, zip)

Probed in a scratch crate outside the repository with `rust-version = 1.85` (resolver 3 picks MSRV-compatible versions); the workspace was not touched. `rustc` here is 1.99.1; workspace MSRV stays 1.85.

| Crate | Resolved | Licence | MSRV | Notes |
| --- | --- | --- | --- | --- |
| `ed25519-dalek` | 2.2.0 (3.0.0 exists; not MSRV-resolved) | BSD-3-Clause | 1.81 | Use `default-features = false, features = ["std"]`: **verification only**, no `rand_core`, no signing/keygen feature, no `fast`. |
| `sha2` | 0.10.9 (0.11.0 exists) | MIT OR Apache-2.0 | n/a | `default-features = false, features = ["std"]`. |
| `zip` | 7.3.0 (7.4.0 needs Rust 1.88, rejected) | MIT | 1.83 | `default-features = false, features = ["deflate-flate2"]`: no bzip2/zstd/aes/lzma/time. Pin with `=`; re-check on every bump because zip's path-handling is security relevant. |

New transitive crates (about 20): `curve25519-dalek` (BSD-3-Clause), `curve25519-dalek-derive`, `ed25519`, `signature`, `subtle` (BSD-3-Clause), `zeroize`, `digest`, `crypto-common`, `block-buffer`, `generic-array`, `typenum`, `cpufeatures`, `cfg-if`, `typed-path`, `indexmap`, `hashbrown`, `equivalent`, `memchr`. `flate2`, `crc32fast`, `miniz_oxide`, `syn`, `quote`, `proc-macro2` are already in `rust/Cargo.lock` (via the existing PNG/SVG stack). All licences are permissive (MIT, Apache-2.0, BSD-3-Clause, Unlicense) and compatible with the project's MIT licence; a `THIRD-PARTY` note for BSD-3-Clause crates (copyright notice in binary distributions) must be added with the release documentation (F9.8). **Not verified:** a `cargo deny`/`cargo audit` run (tools not installed here); add it as a one-off check in F9.3 before the dependencies land.

Rules: the crates were added with the F9.2 trust-verification step (`zip` only in F9.5), keep `Cargo.lock` committed, `--locked` in CI is unchanged, pin `zip` exactly, and put the three crates behind the Core crate so the UI crate does not depend on them directly. `sha2` and `ed25519-dalek` must compile on `windows-x64` and both macOS runners; this is checked by CI.

## 11. D4, D6, D7 and the channel policy: exact content

### 11.1 D4 settings rules (replaces the loose wording in 6.8)

Fields (additive, `schema_version` stays 1): `update_checks_choice: Option<bool>` with `skip_serializing_if = "Option::is_none"`; the legacy `automatic_update_checks_enabled` stays serialised and is mirrored (`true` iff the choice is `Some(true)`) so a rollback to 0.4.1 reads a sane file; the two timestamps stay.

| Situation at load | Interpretation | Effect |
| --- | --- | --- |
| No settings file (brand-new profile) | `factory_defaults()` sets `Some(true)` | Auto check ON on channels that update themselves. No invitation. |
| File without the update fields (v0.1.x, v0.2.0) | Never chosen | One-time invitation. |
| File with legacy bool `false` and no `update_checks_choice` (v0.3.0–v0.4.1 wrote it automatically) | Not an explicit refusal | One-time invitation. |
| File with legacy bool `true` and no choice | Only a development build or a manual edit can have written it, so it is deliberate | Treated as `Some(true)`, migrated, no invitation. |
| `update_checks_choice` present | Explicit | Kept as is. |
| Import into the Store build (`sanitize_import`) | Resets to unset | No network on MSIX anyway. |

The invitation is a single localized card shown once after startup, only for a self-updating channel and not in `--demo` or QA isolation. **No network request is made before it is answered.** Yes ⇒ `Some(true)`; No ⇒ `Some(false)`; closing it without answering ⇒ `Some(false)` and the About toggle stays available. The card is never shown a second time. A manual check is always possible and does not depend on the choice. Persisting uses the existing `SETTINGS_MUTATION_LOCK` + atomic save path.

### 11.2 Channel policy (item 5: fail closed)

Self-replacement happens only on **positive evidence** of a self-managed channel. Any doubt downgrades the channel one step toward "do nothing".

| Channel | Evidence required | Network | Self-replacement |
| --- | --- | --- | --- |
| `WindowsInstaller` | confirmed unpackaged **and** HKCU Inno uninstall key `{11666F0A-E4E2-413E-B875-2472A4EFDB84}_is1` with `InstallLocation` equal to the canonical exe directory **and** `unins000.exe` there | yes | yes |
| `WindowsPortable` | confirmed unpackaged, not Installer, exe named `agent-usage-monitor.exe`, no `target`/`Program Files`/`WindowsApps` path, directory write probe passes | yes | yes |
| `MacDmg` | `.app` bundle, bundle ID `com.valenticus.agent-usage-monitor`, not Homebrew, not translocated, not on a read-only or `/Volumes` image, parent directory writable by the user | yes | yes |
| `Homebrew` | Caskroom directory for the cask in `/opt/homebrew` or `/usr/local` (or a future marker) | yes (notice only) | **never** |
| `Msix` | package identity | **no** | **never** |
| `Unmanaged` (positive evidence of nothing, or a failed probe, dev/QA build, unwritable folder) | any non-matching unpackaged state | notice only after the user choice | **never** |
| `Unknown` (package identity query failed) | `PackageState::Unknown` | **no** | **never** |

`classify()` returns the least-privileged channel when two rules disagree (for example Inno key present but `InstallLocation` differs ⇒ `Unmanaged`). The apply step re-runs detection immediately before touching any file and aborts on any change.

### 11.3 D6: Homebrew `postflight` marker (exact content; deferred to F9.6)

What it is: a stanza added to the cask in `valenticus/homebrew-tap` (a separate repository, outside this one) such as `postflight do ... end` that, as the installing user, writes a small file, for example `~/Library/Application Support/Agent Usage Monitor/install-channel` containing `homebrew\n`, and a matching line in the cask's `zap trash` list (the directory is already in `zap`). AUM would treat the file as an extra Homebrew signal, never as a permission to self-update.

Why: the Caskroom check covers only the two default prefixes; a custom prefix or `--appdir` would be missed (a false negative means AUM could replace a Homebrew-managed app, which R11 forbids).

Cost and risks: a change to another repository and to a user data folder; a stale marker after the user later replaces the Cask install with a DMG (then AUM only refuses to self-update, a safe error); it must not be created by AUM itself. **Not needed for F9.2 and not a blocker**: the fail-closed rule already protects the common case. Related, independent finding: the tap cask is at 0.4.0 while v0.4.1 is current; bumping it is a release-process task for the owner, not this work.

Decision: deferred to F9.6; the marker may only strengthen the Homebrew classification, never allow self-replacement.

### 11.4 D7: modifying `AgentUsageMonitor.iss` (exact content)

The question is whether F9.4 may change the installer script to support updates, for example a `/UPDATE` custom parameter, a silent-mode mutex wait, a silent relaunch after success, a machine-readable result file. Facts from the script: `CloseApplications=no`, a custom `Local\AgentUsageMonitor.Setup` mutex and AUM `Singleton` guard; `WaitForAumReservation(not WizardSilent, ...)` does not wait in silent mode; no relaunch in silent mode (L1385); migration markers under the registry key `{#MigrationKey}`.

Decision: **the existing Inno Setup is used and the script is not modified at this stage** (final behaviour confirmed in F9.4). The helper (a) waits for AUM to exit and release the mutex before starting Setup so no wait is needed, (b) uses only standard Inno switches (`/SILENT /SUPPRESSMSGBOXES /NORESTART /NOCANCEL /SP- /LOG=<file>`), (c) interprets Inno's documented exit codes (0 success; other codes map to failure/rollback) and the log, (d) relaunches AUM itself. Reason: the new Setup is what runs, but the **old** updater defines the command line; freezing it to standard switches means any future script change stays compatible, and it avoids regression risk in the uninstall-guard logic that v0.4.1 had to fix. If F9.4 failure injection proves a silent-mode problem that the helper cannot absorb, a backward-compatible script change is raised as a separate owner decision, with the existing installer tests (`packaging/windows/tests/`, `installer_migration` tests) kept green.

## 12. Windows Installer rollback: what must be restored (item 3)

Copying the two EXEs is **not** a rollback. State that an Inno upgrade touches (from `AgentUsageMonitor.iss` and Inno's behaviour):

| State | Written by | In a plain EXE copy? |
| --- | --- | --- |
| `{app}`: `agent-usage-monitor.exe`, `claude_status_line_bridge.exe`, `LICENSE`, `README.md`, `aum.ico` | Setup | partly |
| `{app}\unins000.exe`, `unins000.dat` (uninstall log), `unins000.msg` | Inno | **no** |
| `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{11666F0A-…}_is1` (DisplayVersion, InstallLocation, UninstallString, QuietUninstallString, estimated size, Inno's own `Inno Setup:` values) | Inno | **no** |
| Start Menu shortcut with the AppUserModelID (conditional `ShouldCreateStartMenuShortcut`) | Setup | **no** |
| Migration marker key `{#MigrationKey}` (`State`, `InstallExe`, `BridgeOptIn`; existing markers are terminal) | Setup | **no** |
| `HKCU\...\Run` autostart value, `HKCU\Software\Classes\AppUserModelId\…` | the app at runtime; Setup never writes the Run value except the legacy (<0.3.0) migration path | no (verify only) |
| `%APPDATA%\Agent Usage Monitor\settings.json` | the app | not touched by Setup; must stay untouched |

Proposed transaction (helper, journalled, idempotent):

1. **Snapshot** to `%APPDATA%\Agent Usage Monitor\update\backup-<from-version>\` (never inside `{app}`): every file in `{app}` including `unins000.*` with a SHA-256 list; a type-preserving export of all values of the `_is1` key and of `{#MigrationKey}`; the Start Menu `.lnk`; the Run value (read only, for verification).
2. Run Setup `/SILENT …` after AUM has exited. Inno itself rolls back an in-process failure of its install steps, but the script comment (L216) states that replacement at reboot/atomic rollback is not promised, and **a killed Setup is not recovered by Inno**.
3. **Verify** after Setup: exit code, expected SHA-256 of both new EXEs from the signed manifest, `_is1` `DisplayVersion` equals the manifest version, `InstallLocation` unchanged.
4. Relaunch the new AUM; it reports `Healthy` in the journal within 30 s (provider workers started, tray created). Otherwise, or on any failed verification: **restore** files first (write to temp names, then rename into place), then registry values (also deleting values that did not exist in the snapshot), then the shortcut; verify hashes and values; relaunch the old version; journal `RolledBack`; no retry of that version for 24 h.
5. After `Healthy` the snapshot is kept until the next successful start of the new version, then deleted. Rollback after a *successful* Setup is possible only because step 1 captured the uninstall metadata too.

Why this is feasible but not "proven": all restored state is per-user (`PrivilegesRequired=lowest`), small (a few MB) and fully enumerable. What cannot be promised: a power loss exactly while the helper restores (mitigated by the journal making restore resumable on the next start, before any other activity), antivirus locks, and Setup behaviours not yet observed (silent-mode migration code). F9.4 must therefore include failure injection (kill Setup mid-copy, kill the helper mid-restore, corrupt installer, locked `claude_status_line_bridge.exe`, no disk space, read-only `{app}` file) on a disposable profile, and these results gate the Windows Installer channel. **Rejected alternative:** the helper copying files itself and patching `DisplayVersion` (bypasses the uninstall log and the migration logic and breaks on any future `[Files]` change).

Also: restoring an `unins000.dat` snapshot from an installation made by v0.1.x–v0.2.x re-creates the old running-app uninstall problem fixed in v0.4.1; that state already existed before the update, so it is restored faithfully, not introduced.

## 13. Key compromise policy (item 4)

Threat: an attacker holding the release signing key can sign any manifest. `sequence`, `revoked_versions` and SemVer rules are **all authored by the signer**, so they provide no protection against that attacker (they can even be abused: a manifest with `sequence = 2^63` or `version = 99.0.0` freezes every client that accepted it, a denial of service).

Policy (TUF-style separation of duties; details in [update-key-management.md](update-key-management.md)):

1. **Two roles.** `P` (primary) signs release manifests. `B` (backup, kept offline and separate) is the **root authority**: it signs the *key status statement* and can authorise or revoke release keys. Only the public root key `B` is embedded in the binary; the public release keys `P` arrive inside the `B`-signed statement, so rotation and revocation of `P` need no new binary.
2. **Key status statement** (`key-status.json`, signed by `B`): `statement_id` (monotonic), `issued_at`, `valid_until`, authorised release key IDs with `not_before`, revoked key IDs, and `version_ceiling` (the highest version any manifest may carry). The updater fetches it with every check, verifies it with the embedded `B`, persists the highest `statement_id`, and **refuses to install** when the statement is missing, older than the persisted one, or expired. Since installing requires the network anyway, this fail-closed requirement costs nothing.
3. **Revocation of `P`:** `B` publishes a new statement revoking `P`'s key ID and authorising `P2`. Clients that fetch it stop trusting `P` immediately, without a new release. A manifest must be signed by a key authorised in the newest persisted statement and must not exceed `version_ceiling`.
4. **Anti-freeze:** `sequence` is trusted only up to the ceiling in the statement, and a `B`-signed statement may lower the persisted high-water marks (`sequence_floor`) to recover from a poisoned sequence or version.
5. **Residual risk, stated plainly:** (a) a client that has not yet seen a revocation statement still trusts `P`; an attacker who also controls the release origin (GitHub account compromise) can replay an *old* valid statement until it expires, so the exposure is bounded by `valid_until`, which is at most **365 days**; every release carries a new statement valid for 365 days from signing, so `B` comes online for the release ceremony that already exists and there is no separate re-signing schedule. (b) Compromise of `B` itself cannot be revoked remotely: recovery is a manual reinstall of a release with new embedded roots (Store and Homebrew users get it through their channels), announced on the repository, README and release notes in four languages. (c) A signature from a compromised `P` made *before* detection stays valid for clients that have not seen the statement.
6. **D8 decided:** no 2-of-2 per release; `B` stays offline between statements.
7. **Domain separation and test keys:** the signed payload includes the fixed context `AUM-UPDATE-MANIFEST-v1` and `channel: "production" | "test"`. Release binaries embed **no** test key and reject `channel: "test"`; test keys exist only in `cfg(test)`/an explicit non-release build feature. Test-signed manifests can never validate in a production build, and CI never holds production material.
8. **Incident response** (revoke, ceiling, announce, rotate, post-mortem) is in the procedure document.

### 13.1 Key-status TTL, replay protection and recovery (D8)

**TTL (final owner decision).** `valid_until` is at most `issued_at` + **365 days** (`MAX_STATUS_VALIDITY_SECONDS`; exactly 365 days is accepted, 365 days + 1 second is rejected). **Every release creates a new key-status statement** with a new, monotonic `statement_id`, valid for 365 days from the moment of signing; signing the statement is a mandatory step of the release ceremony. There is no periodic re-signing. Reasoning: the statement is the only freshness proof for the key set, and a replay of an old statement is possible only while it is valid, so the TTL bounds the exposure after a revocation for a victim whose origin is under attacker control; tying the statement to releases keeps `B` offline except when a release (or an incident) needs it. An incident statement may carry a much shorter `valid_until` because it is issued with `B` already online.

**At expiry** the updater fails closed for install and download (updates are blocked, **the application itself keeps working**); a new valid statement, delivered with the next release or an incident statement, restores updating without reinstalling. It still allows the notify-only message with a manual-download link, so users are told to update by hand instead of being stranded silently.

**Replay protection:** (a) `statement_id` is monotonic and persisted; an equal or lower id with different content is rejected; (b) the client also persists the highest `issued_at` and the latest local time it has seen, and refuses a statement whose `issued_at` is older than that high-water mark, so rolling the local clock back does not revive an expired statement; (c) a forward clock error only expires a statement early (safe, fail closed); (d) a statement is bound to `channel` and the context string, so a test statement never validates in production; (e) the manifest must reference the `statement_id` it was issued under and a manifest older than the persisted statement's `not_before` for its signing key is rejected.

**Recovery:** expired statement ⇒ the next release (or an incident statement) carries a new one and clients recover on their next check without any action; `P` compromised ⇒ revocation statement (section 13 rule 3); poisoned high-water marks ⇒ `sequence_floor` and `version_ceiling`; `B` lost or leaked ⇒ manual reinstall release with new embedded roots (cannot be done remotely). The step-by-step version is in [update-key-management.md](update-key-management.md) section 7.

## 14. Homebrew and macOS DMG: real QA blockers (item 6)

What CI **can** do (GitHub's `macos-15-intel` and `macos-15` runners are native and have Homebrew preinstalled; the existing jobs already run there): `hdiutil attach/detach` of a test DMG, `ditto`, `codesign --verify` of an ad-hoc bundle, the swap/rollback logic on a temp `.app`, bundle ID/version/arch checks, detection logic with fixture directories, and (in a dispatch-only job, **not** in the PR gate) `brew install --cask` from the tap to **observe the real Caskroom layout and `--appdir` behaviour**. That removes the Homebrew layout uncertainty without a physical Mac. It does contact the production tap and the v0.4.x DMG download, so it must run only as a deliberate manual workflow.

What CI **cannot** do, and therefore stays an explicit limitation in the branch state file (never claimed verified):

| # | Blocker | Why |
| --- | --- | --- |
| B1 | Notification permission, login item (`SMAppService`) and Claude bridge opt-in surviving the replacement of an ad-hoc signed, non-notarized bundle | Needs a real GUI login session, system prompts and a reboot/logout cycle. |
| B2 | Gatekeeper/quarantine behaviour of the swapped-in app (Q1 below) | Needs a real downloaded-and-quarantined copy and the Privacy & Security UI. |
| B3 | App Translocation (a freshly downloaded app run from `~/Downloads` is read-only and randomised) | Detection must refuse self-update there; behaviour only observable on a real Mac. |
| B4 | Apple Silicon GUI runtime (the `macos-15` VM has no usable interactive session) | Already listed as a project limitation. |
| B5 | `/Applications` ownership/permissions for standard (non-admin) users and managed Macs | Needs real user accounts. |
| B6 | Visible banner, menu-bar progress window, real clicks, focus | GUI automation is not available. |
| B7 | A published test channel (test-signed manifest + two test DMGs of different versions) | Must be built in the F9.2 transport work and F9.6; needs the test key and a local/test HTTP origin. |
| B8 | Custom Homebrew prefix / `--appdir` on a real machine | Only the default prefixes can be exercised on runners. |
| B9 | Real network conditions (proxy, captive portal, VPN) on macOS | The transport is new on macOS. |

**Q1 (decided; verified in F9.6):** the owner decided that AUM neither adds nor removes the attribute for the purpose of bypassing system protection and that one-click on macOS is not promised until runtime QA confirms it. The analysis below stays as the reason. D3 forbids removing quarantine. A process that does not opt in to quarantine writes files **without** the attribute, so a swapped-in app is not assessed by Gatekeeper; a quarantined, non-notarized app would instead hit the Open Anyway flow and break "one click". Options: (i) AUM neither adds nor removes the attribute and relies on its own Ed25519 chain (consistent with D3, recommended); (ii) AUM adds quarantine to what it downloads, which means macOS one-click is impossible until the app is Developer ID signed and notarized (a manual owner step per `AGENTS.md`). F9.6 must observe the real behaviour (including option (ii) outcomes) before any one-click claim is made in documentation or the UI.

## 15. Implementation scope for F9.2

Goal: settings model, channel detection and the platform-independent policy skeleton, **without network, crypto, UI or installer changes**. `APP_UPDATES_ENABLED` stays `false`; nothing contacts GitHub and nothing is shown to users.

In scope:

1. `settings.rs`: `update_checks_choice: Option<bool>` (additive, `skip_serializing_if`), mirror into the legacy bool, `factory_defaults()` sets `Some(true)` (all platforms; the macOS-specific defaults stay as they are), `Default` leaves `None`; `sanitize_import` resets it; helper `update_consent(&AppSettings, channel, qa, demo) -> {Disabled, Enabled, NeedsInvitation, NotApplicable}` per section 11.1. `schema_version` unchanged.
2. New module `update_channel.rs` (UI crate): `Channel` enum and `detect()` per section 11.2, with pure classification functions fed by small injectable probes (registry read, directory probe, path facts) so every row is unit-testable; Windows probes behind `cfg(windows)`, macOS probes behind `cfg(target_os = "macos")`; no AppKit in shared code. The old `update_checker::Distribution` stays until F9.3 and gets a mapping from `Channel`.
3. New Core module `update/` (no Windows/AppKit API, no new crates; `semver` moves/duplicates as a dependency of Core): `UpdateState` (the section 6.2 state machine as a pure type with a transition function), `Policy` (reuse `automatic_check_due` logic moved verbatim with its tests), journal data types with serde, atomic-write helper and a pure `recover(journal) -> RecoveryAction` function. No manifest parsing (it must only happen after signature verification, F9.3).
4. Docs: update `docs/update-checker.md` and the state file.

Out of scope for F9.2: dependencies from D1, transport, manifest/signature code, UI (invitation card included; the decision function is there, the card is F9.3), installer script changes, version bump, any behaviour change in the shipped app.

Acceptance criteria:

- Settings fixtures: file without update fields, file with legacy `false`, with legacy `true`, with `Some(false)`, with `Some(true)`, brand-new profile, Store import. Every other field is byte-for-byte unchanged by a load/save round trip; unknown-field and downgrade (rollback to 0.4.1 reading the new file) tests pass; `validate()` still accepts schema 1 only.
- Existing platform defaults unchanged (`factory_defaults` tests on macOS, `Default` on Windows); no macOS code reachable from Windows builds and vice versa.
- Channel tests (table-driven, both OS CI jobs): each row of 11.2, conflicting evidence picks the less privileged channel, dev/QA/demo ⇒ `Unmanaged`, `PackageState::Unknown` ⇒ `Unknown`, MSIX ⇒ no network.
- Consent tests: no network decision is possible while `NeedsInvitation`; explicit choices never overwritten; legacy `true` migrated.
- Recovery tests: every journal state in 6.9 maps to the expected `RecoveryAction`.
- `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` green on `windows-x64`, `macos-intel`, `macos-arm64`; `windows-packaging` unaffected and still green. The 13 existing update tests still pass.
- No production behaviour change is observable (`APP_UPDATES_ENABLED` still `false`; no new network, file or registry access at startup).

Dependencies: none new. Open items that do not block F9.2: D6, D7 recommendations, D8, Q1 (blocks F9.6 only), key ceremony (blocks F9.8 production release, not development).

## 16. F9.2 remediation after the independent audit (supersedes the conflicting wording above)

An independent audit of `9b97def` found five defects. Sections 11.2 and 15 keep their original text for history; where they differ, this section wins.

### 16.1 macOS channel: positive evidence of a direct install (P1)

The absence of the standard Caskroom directory does **not** prove a DMG install: Homebrew supports a custom prefix (`HOMEBREW_PREFIX`) and a custom `--appdir`, and installs the same DMG. `MacDmgIntel`/`MacDmgArm64` therefore require **both** `homebrew_evidence == No` **and** `direct_install_evidence == Yes`. Everything else is `Homebrew` (Homebrew evidence present, including contradictory data) or `Unmanaged` (no proof either way, unreadable or unavailable data). The only accepted proof of a direct install is the provenance marker `install-channel` (`channel=dmg`, `bundle=<this bundle path>`) in the per-user application support directory; a Homebrew marker (`channel=homebrew`) counts as Homebrew evidence. Nothing writes the marker until F9.6 (D6 postflight for the cask; the AUM updater itself after its first verified self-update), so **until then every macOS install is `Unmanaged` (notice only, never self-replaces)**. Real Homebrew runtime QA (custom prefix and appdir) stays F9.6.

### 16.2 Shared storage gate (P1)

`policy::automatic_check_gate(consent, storage, due)` and `run_automatic_check` are platform-independent. An automatic network check is allowed only when the consent is `Enabled`, the schedule is due **and** the persistent store is `StorageHealth::Writable`. Missing consent state, a corrupt or unreadable settings file, a read-only location or a disabled store (macOS fallback to `factory_defaults`) block the request (fail closed, Windows and macOS alike). The attempt timestamp is persisted **before** the request; if that write fails, no request is made. The in-memory attempt time is kept so a failing store cannot cause a retry storm. The UI crate only probes the store (`storage_health`) and calls the shared function.

### 16.3 Legacy settings mirror (P2)

An explicit `update_checks_choice` always wins over the legacy `automatic_update_checks_enabled` bool. `normalize_update_mirror()` runs on migration at load and on every save (on a clone), so the file always holds a consistent pair. Both contradictions (choice=false/legacy=true and choice=true/legacy=false) are tested, plus a simulated v0.4.1 reader that sees a consistent value in every state. `schema_version` stays 1.

### 16.4 Journal path contract (P2)

The journal is untrusted input. It no longer stores free paths: `staged`/`backup` are `TxName` values (a single validated path component derived from the channel and the two versions; `expected_staged_name`/`expected_backup_name`). Validation rejects traversal, separators, absolute and foreign paths, UNC, device/reserved names, invalid characters and any mismatch with the channel or versions; deserialization goes through the same validator. `TransactionRoot::resolve_checked` joins a name under a controlled transaction root and **re-checks every existing component for symlinks/reparse points**. Future file adapters (F9.4/F9.5/F9.6) must resolve every journal path only through `resolve_checked`; no file installer or portable updater exists yet.

### 16.5 Failure kinds per phase (P2)

`UpdateState::permitted_failure` defines exactly one permitted `FailureKind` for each phase, and the transition and journal reject any other kind (`WrongFailureKind`). Failures before installation end in `Failed`; failures after it require rollback (`requires_rollback`). `blocks_version` drives the retry policy (`retry_blocked`: at most `MAX_ATTEMPTS = 3` per version and a 24 h backoff); recovery maps a journal failure the same way. Negative tests cover every phase.

### 16.6 Residual risks

- No macOS install can be classified as self-updating until the F9.6 marker exists; this is intentional.
- File adapters do not exist; the `resolve_checked` obligation is a contract for F9.4+.
- macOS code paths are verified by CI only; Homebrew custom-prefix, Gatekeeper and permission continuity are F9.6 runtime QA.

## 17. F9.2 remediation, round 2 (supersedes sections 16.1 and 16.4 where they differ)

A repeat audit of `8f65381` left four open findings. The storage gate, the settings mirror and the per-phase failure kinds were accepted and are unchanged.

### 17.1 macOS: no native self-update before F9.6 (P1)

- `channel::NATIVE_MACOS_SELF_UPDATE = false`. The production `classify()` can therefore **never** return `MacDmgIntel`/`MacDmgArm64`: positive Homebrew evidence gives `Homebrew`, everything else on macOS gives `Unmanaged`. `classify_with` is a private function used only by `classify` and by the module's own tests (the rules stay testable for F9.6); it is not exported, and two `compile_fail` doctests guard that.
- No DMG marker can allow a replacement on its own. The marker is untrusted input (a plain file that can be forged, stale, copied or left over from an earlier install).
- Strict marker parser (`parse_install_marker`): exact keys `channel` and `bundle`; a duplicate key (same or different value, any order), an unknown key, a malformed line, a missing/unknown channel or a `dmg` marker without a bundle makes the whole marker `Unreadable`. Neither the first nor the last value is trusted. Unreadable marker means Homebrew evidence `Unknown`, direct evidence never `Yes`, so `Unmanaged`.
- Positive Homebrew evidence (Caskroom folder or a valid Homebrew marker) always wins, also over a valid DMG marker for the same bundle path (DMG replaced by `brew install --cask --appdir=<same dir>`).
- A DMG marker naming another bundle path (moved/copied app, stale record) is `direct_install_evidence = No`.

**F9.6 requirements (mandatory, not done here):** implement reliable provenance detection that does not rely on a marker alone (for example a combination of the bundle's receipt/quarantine-free origin, code-signature identity and install location checks plus the marker), verify channel changes in both directions (DMG to Homebrew and back, including the same `--appdir`), integrate and test the Homebrew `postflight` marker (D6) and only then turn `NATIVE_MACOS_SELF_UPDATE` on, with a test that fails if it is turned on without these checks.

### 17.2 Ancestor validation of the transaction root (P2)

`TransactionRoot::resolve_checked` now walks **every** component from the volume root down to the resolved name with `symlink_metadata`. A symbolic link, junction or reparse point anywhere is `LinkOrReparsePoint`; a missing or unreadable ancestor (including the root itself), or any error other than "only the final element does not exist yet", is `Io` (fail closed). Legitimate operating-system aliases (macOS `/var` to `/private/var`, a redirected Windows profile folder) are handled **once**, when the application establishes the root: `TransactionRoot::from_canonical` canonicalizes an existing root (Windows `\\?\X:\` prefix stripped; any other verbatim, UNC or device form refused) and keeps only the canonical path. After that no component may be a link, so a later swap of the root or of any ancestor is detected. `TransactionRoot::new` stays purely lexical and is not an alias-resolving constructor.

Tests: link in the final element, in the root, in the immediate ancestor, in a remote ancestor, a real Windows junction (`mklink /J`, no privilege needed), replacement of the root after set-up, missing and file-as-directory ancestors, alias resolution through `from_canonical`, and a plain valid path. Symlink tests are skipped (and say so) only when the machine cannot create links; on this Windows machine none was skipped.

### 17.3 TOCTOU contract (acceptance gate for F9.4-F9.6)

`resolve_checked` returns a `PathSnapshot`, not a `PathBuf`: a check at one instant, usable for diagnostics and as input to a race-free operation, **not** proof that a later `std::fs` call is safe. It narrows the window and detects planted links; it does not close it.

**Acceptance gate (F9.4 installer adapter, F9.5 portable helper, F9.6 macOS):** a file adapter is not accepted unless every operation inside the transaction root is race-free by construction:

- macOS: open the root once (`O_DIRECTORY | O_NOFOLLOW`), then `openat`/`renameat`/`unlinkat`/`fstatat(AT_SYMLINK_NOFOLLOW)` relative to that descriptor.
- Windows: open the root once and operate relative to its handle (`NtCreateFile` with `RootDirectory`, or `CreateFileW` with `FILE_FLAG_OPEN_REPARSE_POINT`), then confirm the final handle path (`GetFinalPathNameByHandleW`) is still below the root.
- Or another mechanism whose strength is justified in the PR and tested with a race harness. Plain path-based `std::fs` calls on a previously checked path do not pass the gate.

The adapters (and the dependencies they might need, for example `rustix` or `windows-sys` features) are not part of F9.2.

### 17.4 Unique transaction ids (P2)

- `TxId` is 32 lowercase hex digits (128 bits, never all-zero), generated by the adapter from the OS random source at the start of an attempt (`TxId::from_bytes`); the core has no RNG and adds no dependency.
- Staging and backup names are `staged|backup-<channel>-<version>-<tx_id>`; the journal stores `tx_id` and validation requires every recorded name to match it. Journals with a missing, malformed, foreign or traversal id, or with names built for another id, are rejected.
- `Journal::begin` refuses to reuse the previous journal's id; a retry of the same target version gets a new id, hence new folders.
- `Journal::owns(name)` and `recovery::leftover_action` define adoption: only the names recorded in the journal are `Own`; any other folder, including one left by an earlier attempt to the same version, or any folder when there is no journal, is `DiscardNeverReuse`. Recovery decisions (`RestoreBackupAndRelaunchOld`, `DiscardStagingAndIdle`) refer only to the journal's own folders.

### 17.5 Residual risks and deferred requirements

- F9.4-F9.6: all race-free file operations (gate above), real adapters, real `TxId` generation, discarding foreign leftovers, symlink behaviour on real volumes (network, OneDrive/known-folder redirection, APFS firmlinks) and a race test harness.
- F9.6: provenance beyond a marker, channel-change verification, Homebrew postflight, then enabling `NATIVE_MACOS_SELF_UPDATE`.
- macOS tests run only in CI; the macOS target was cross-checked with `cargo check` locally.

## 18. Signed manifest and trust verification (F9.2.2 to F9.2.4, F9.2.6, part of F9.2.7)

Pure Core code, **verify-only**: no network, no download transport, no file installation, no UI, `APP_UPDATES_ENABLED = false`, version 0.4.1. Roadmap numbering is the approved eight-stage list of section 8: F9.1 audit, F9.2 shared core and security, F9.3 interface and notifications, F9.4 Windows Installer, F9.5 Windows Portable, F9.6 macOS Intel and ARM64, F9.7 Microsoft Store and Homebrew, F9.8 integration testing and release. The transport that remains is part of F9.2.

### 18.1 Dependencies and audit

| Crate | Version | Features | Licence | MSRV | Notes |
| --- | --- | --- | --- | --- | --- |
| `ed25519-dalek` | 2.2.0 (3.x exists; not MSRV-resolved) | `default-features = false, features = ["std"]` | BSD-3-Clause | 1.81 | Verification only: no `rand_core`, no key generation, no `fast`; weak keys and non-canonical signatures are rejected (`verify_strict`, `is_weak`). |
| `sha2` | 0.10.9 | `default-features = false, features = ["std"]` | MIT OR Apache-2.0 | n/a | |
| `semver` | 1.x | default | MIT OR Apache-2.0 | n/a | **Not a new package**: already a dependency of the UI crate and in `Cargo.lock`; Core now declares it too (planned in section 15). Used for the strict release-version rules. |

Compiled transitive crates (checked with `cargo tree --target all`): `curve25519-dalek 4.1.3`, `curve25519-dalek-derive`, `ed25519 2.2.3`, `signature`, `digest`, `block-buffer`, `crypto-common`, `generic-array`, `typenum`, `cpufeatures`, `cfg-if`, `subtle`, `zeroize`, `fiat-crypto`. `Cargo.lock` additionally lists optional crates of those packages (`der`, `pkcs8`, `spki`, `base64ct`, `const-oid`, `rand_core`, `getrandom`) that are **not compiled** with these features. `zip` is not added (F9.5).

Security audit: `cargo audit` and `cargo deny` are not installed here, so every compiled crate/version was queried against the OSV database (which includes the RustSec advisories) over `https://api.osv.dev` (only crate names and versions are sent). Result: no advisory for any of them except **RUSTSEC-2026-0620** (`curve25519-dalek` 1.1.0 to 5.0.0, AVX-512 backend): it needs a nightly compiler (4.x) with the AVX-512 backend and a CPU with `avx512ifma`; the project builds with the stable toolchain only, so it is **not affected**, and the worst case described for `ed25519-dalek` is a valid signature appearing invalid, which fails closed. The fix (5.1.0) needs `ed25519-dalek` 3.x, which does not resolve with the MSRV; revisit when the MSRV moves. Re-run the audit (`cargo audit`) in CI/release prep (F9.8).

### 18.2 Trust model (D5/D8)

- `B` (root) is the only embedded trust anchor (`TrustAnchors`, **empty in production until the owner's key ceremony**: every production verification fails with `NoTrustedRoot`). A configured malformed, weak, duplicate, or dropped root invalidates the entire anchor set (`InvalidTrustAnchors`); there is no partial trust after a bad anchor. Test anchors can only be built under `cfg(test)`; no test key is a production anchor.
- `B` signs `key-status.json`: `statement_id`, `issued_at`, `valid_until` (at most 365 days: every release creates a new statement valid for 365 days from signing), the authorised release keys (`key_id`, `public_key`, `not_before`), `revoked_key_ids`, `version_ceiling`, `sequence_floor`, `sequence_ceiling`. The key id is **derived** from the public key (first 8 bytes of SHA-256) and checked, never trusted as stated. A key cannot be authorised and revoked in one statement.
- `P` (release key) signs `release-manifest.json`. A manifest verifies only against a key listed in a verified, unexpired statement, not revoked there, with `published_at >= not_before`, `key_status_id` exactly equal to `statement_id`, and not from the future (1 h skew).
- **Final owner decision:** only the public root key `B` is embedded in the production binary; the public release keys `P` are delivered through the `B`-signed statement, so rotation and revocation of `P` need no new binary. Private `B` and `P` stay local. Production anchors stay empty until the key ceremony.
- Replay and freshness: `TrustState` (persisted by the caller later) keeps the highest `statement_id`, its `issued_at` and digest, the latest local time seen, and the manifest marks. An older id, an equal id with other content, an older `issued_at` or a local clock that went backwards (> 1 h) is rejected; a clock that is too far ahead only expires the statement (fail closed). A damaged state is rejected.
- Statement missing, expired or unverifiable means nothing is offered (`evaluate_offer` returns `MissingTrustMetadata`). The notify-only fallback of section 13.1 remains a UI/F9.3 matter.

### 18.3 Signing format (one unambiguous form)

Message = `CONTEXT ":" channel "\n" document-bytes`, with `CONTEXT` = `AUM-UPDATE-MANIFEST-v1` or `AUM-UPDATE-KEYSTATUS-v1` and `channel` = `production` or `test`. The document is the **exact file bytes** (no canonicalization): the verifier verifies, then parses, the same bytes. The detached signature file is one line `<key_id 16 hex>:<signature 128 hex>` plus an optional final newline (`SignatureFile`). `signing_input()` is public so the feature-gated offline signer builds the identical message. Ed25519 pure signatures, `verify_strict`. Domain separation covers document kind and channel; the document also repeats `channel` and verification requires it to match the anchors. The signer is a separate Core binary, requires explicit `--features offline-signer`, is not built by default, and is not invoked by public CI.

### 18.4 Release manifest (`release-manifest.json`, schema 1)

Typed, `deny_unknown_fields`, duplicate fields rejected (serde), at most 64 KiB, no floats or negatives. Fields: `schema`, `channel`, `key_id`, `key_status_id`, `version` (strict SemVer, no build metadata, canonical spelling), `sequence` (>= 1), `published_at` (Unix seconds), `artifacts[]` (1 to 8) with `platform` (`windows`|`macos`), `arch` (`x86_64`|`arm64`), `distribution` (`installer`|`portable`|`dmg`), `name` (a validated single path component with the extension of its distribution), `url`, `size` (1 byte to 1 GiB), `sha256` (64 lowercase hex), and `revoked_versions[]` (at most 256, no duplicates, never the manifest's own version). Only four combinations exist: Windows x86_64 installer, Windows x86_64 portable, macOS x86_64 DMG, macOS arm64 DMG. Duplicate artifacts or names are rejected. The URL must equal exactly `https://github.com/valenticus/agent-usage-monitor/releases/download/v<version>/<name>`. The parser is not public: a `Manifest` exists only inside a `VerifiedManifest`.

### 18.5 Artifact selection and package verification

(crate-private since remediation round 3, section 21; formerly `select_artifact(&VerifiedManifest, Channel)`): Windows Installer to the setup `.exe`, Windows Portable to the `.zip`, macOS Intel/arm64 to the matching `.dmg`; `Msix`, `Homebrew`, `Unmanaged`, `Unknown` select nothing (`NotSelfUpdating`). The macOS channels are additionally refused (`NativeMacosDisabled`) while `NATIVE_MACOS_SELF_UPDATE` is false, so a hand-built channel value cannot bypass the F9.6 ban; the macOS mapping is tested through a private policy switch. An `AuthorizedArtifact` can only come from an `AuthorizedOffer` (section 21) and only it starts a `PackageVerifier`/`verify_reader` (streaming SHA-256 in 64 KiB chunks, never the whole package in memory; an over-long stream is stopped when the first extra byte arrives; short, long and hash mismatches are distinct errors).

### 18.6 Anti-downgrade policy (`rollback::evaluate_offer`)

Pure and fail closed. Rejects: missing manifest or statement, a manifest verified under a different statement, a damaged state, the installed version (`AlreadyCurrent`), lower versions (`Downgrade`), versions below the highest verified one (`VersionRollback`), versions above the statement's `version_ceiling`, prereleases for a stable install, versions revoked by this or any earlier manifest, sequences above the ceiling, below the floor, below the persisted mark (`SequenceRollback`) or equal with different content (`SequenceReplayConflict`). Persisted marks above the statement's ceilings are discarded, which is how a poisoned `sequence`/version recovers (section 13 rule 4). The returned `next_state` is what the caller persists. No persistence or file operation is implemented.

### 18.7 Residual risks and what remains

- No production keys; `PRODUCTION_ROOT_KEYS` is empty by design, so nothing can verify in a release build until the owner's ceremony (blocks F9.8, not development).
- A compromised `P` signing before a revocation is seen, and a compromised `B`, are bounded only as described in section 13.
- Persistence of `TrustState`, the journal-to-manifest link (journal records the target version and `tx_id`; binding to the manifest digest is F9.4), key-status/manifest fetch, redirect allow-list, the WinHTTP/macOS transports and the 20 s budget (F9.2 transport work) are **not implemented**; the download transport, file adapters and UI follow the roadmap unchanged.
- Offline signing/ceremony tool and manifest generator (`tools/`) are not written; tests sign with test keys only.
- The 3rd-party notice for BSD-3-Clause crates (`curve25519-dalek`, `ed25519-dalek`, `subtle`) must be added with the release documentation (F9.8).
- `cargo audit`/`cargo deny` should be run by CI or at release prep; here OSV was used.

## 19. Security remediation of the signed-manifest work (independent audit: 3 x P1, 1 x P2)

- **Key-status TTL (P1):** `MAX_STATUS_VALIDITY_SECONDS` = 365 days (final owner decision, replacing the 120-day/quarterly plan). Exactly 365 days is accepted, 365 days + 1 second is rejected; zero, negative, expired, future (> 1 h skew) and overflowing timestamps are rejected (`checked_sub`, saturating skew arithmetic). Every release creates a new statement with a new monotonic `statement_id`, valid 365 days from signing; an expired statement blocks updates only, and a new valid statement restores them without reinstalling. Signing it is a mandatory part of the release ceremony; the requirements of the future tooling are in `update-key-management.md` section 5. No tooling is implemented.
- **TrustState (P1):** `evaluate_offer` no longer trusts a previously obtained `VerifiedKeyStatus`: it re-checks it against the current state and clock through `TrustState::accept_status` (also the only public way to advance the state after a statement). Lower id, equal id with another digest, an older `issued_at`, an expired or future statement, a clock that went backwards and a statement that authorises a previously revoked key are rejected, and a failed call returns an error and no state, so nothing is ever lowered. Revoked key ids are remembered in the state (`revoked_key_ids`, additive and defaulted for older files) and a manifest signed by one is refused. The only way marks decrease is a newer verified statement discarding sequence/version marks above its own signed ceilings. `verify_key_status` applies the identical rules (`check_status`).
- **PackageVerifier (P1):** the first error (including a size overflow) puts the verifier into a terminal failed state: later `update` calls return the first error without hashing, `finish` can never return success, `is_failed()` reports it, and a retry needs a new verifier.
- **Trust model and numbering (P2):** only the public root key `B` is embedded in the production binary; public release keys `P` arrive in the `B`-signed key-status, so rotation and revocation of `P` need no new binary; private `B` and `P` stay local; production anchors stay empty until the key ceremony. Roadmap numbering is the approved list F9.1-F9.8 of section 8; no stage was added (see the table in section 8 and the note in section 18).
- Residual risks: persistence of `TrustState` and the clock source are the caller's (F9.2 transport work); the 1 h clock-skew tolerance can be abused only within that window; tooling and the key ceremony remain to be done.

## 20. Trust remediation, round 2: manifest bound to its statement, recovery only forward (audit: 2 x P1/P2)

- **Manifest <-> key-status binding (P1):** a manifest is valid only together with the one key-status statement published with it. `verify_manifest` requires `manifest.key_status_id == status.statement_id` (exact equality; previously "not newer"), so an old manifest can no longer be verified under a newer statement. `evaluate_offer` checks three more things: the manifest's recorded `status_digest` equals the digest of the `VerifiedKeyStatus` passed in (`StatusMismatch`), the ids are equal again (`ManifestStatusMismatch`), and the statement itself is re-checked against the persisted `TrustState` and the clock (an outdated statement is `StatusReplay`). After the state has moved to statement N+1, a manifest of release N can therefore neither be used with N (replay) nor with N+1 (mismatch).
- **Contract with the future release tooling:** every release creates a new key-status (`statement_id` strictly higher) **and** a manifest whose `key_status_id` is exactly that id; both are published together. The tooling must refuse to sign any other combination (see `update-key-management.md`, section 5).
- **Recovery of the high-water marks (P2):** `accept_status` lowers `sequence_high` / `manifest_digest` (above the signed `sequence_ceiling`) and `version_high` (above the signed `version_ceiling`) **only** when it accepts a statement with a strictly higher `statement_id`, signed by the root key `B`. The same id with the identical digest is idempotent and changes nothing (it does not reset the marks again; the fail-closed block stays until a newer statement arrives); the same id with another digest and any lower id are `StatusReplay`. Revoked key ids are only ever added to; revoked versions are never forgotten; recovery does not touch the installed-version checks, so it cannot enable a downgrade, and manifests of older releases stay rejected by the binding above.
- **Tests:** `update/binding_tests.rs` (manifest N + statement N allowed; N + N+1, N+1 + N, replaced digest, reuse of an old manifest after the state moved on or after recovery; idempotence; N+1 -> N; same id with another digest; recovery without downgrade; revoked keys and versions survive recovery; repeated recovery still rejects old and above-ceiling manifests). Two existing tests were adjusted to the stricter rules (`trust_tests`: a manifest naming an older id is now `StatusIdMismatch`; poisoned-state recovery now starts from an older statement id).
- **Not changed:** TTL 365 days, `PackageVerifier` terminal failure, the B/P model, manifest format, Ed25519 verification, artifact selection, `APP_UPDATES_ENABLED = false`, version 0.4.1, no production keys, no new dependencies, no transport/UI/installer/file adapters.

## 21. Trust remediation, round 3: typed authorization chain (audit: 1 x P1, replay protection bypass through the artifact/package API)

**Finding.** `select_artifact(&VerifiedManifest, Channel)` and `PackageVerifier::new(&SelectedArtifact)` / `verify_reader` accepted a `VerifiedManifest` that had never passed `evaluate_offer`; an old (replayed) manifest could therefore reach package verification without the replay, rollback and revocation checks.

**New public chain** (module `update::authorization`, all fields private, no `Deserialize`/`Default`/`Serialize`, no public constructor):

```text
VerifiedKeyStatus + VerifiedManifest
  -> evaluate_offer(OfferInputs { current, channel, manifest, status, state, now_unix })
  -> AuthorizedOffer                       (issued only by evaluate_offer; constructor pub(super))
  -> AuthorizedOffer::authorize_artifact(&Current)
  -> AuthorizedArtifact                    (the one artifact of the offer's channel)
  -> PackageVerifier::new(&AuthorizedArtifact, &Current) / verify_reader(.., &Current, reader)
  -> PackageVerifier::finish(&Current) -> VerifiedPackage
```

- Removed from the public surface: `Offer` (public fields), `SelectedArtifact`, `select_artifact`. Artifact selection is `pub(super) select_in` and is called only by `authorize_artifact`; the macOS ban (`NATIVE_MACOS_SELF_UPDATE`) stays inside it. `PackageVerifier::new` takes no raw `Artifact`; `verify_reader` has no unauthorised variant (the old signature was replaced, not duplicated). Re-exports checked: `update::{AuthorizedOffer, AuthorizedArtifact, VerifiedPackage, AuthorizationError, Current}` are exported; `Offer` and `SelectedArtifact` are not. Ten `compile_fail` doctests in uthorization.rs guard this (struct literal, `issue`, missing `select_artifact`/`Offer`/`SelectedArtifact`, raw `Artifact` into `verify_reader`/`PackageVerifier`, no `DeserializeOwned` for the three types).
- Test helpers live in `update/testkit.rs` under `cfg(test)` only; they call the same public chain.

**Freshness.** Each authorization carries a binding: manifest digest, key-status digest and `statement_id`, status `valid_until`, signing key id, target version, sequence and the distribution channel. `Current { state, now_unix, channel }` is what the caller knows now (freshly loaded `TrustState`, the clock, a freshly classified channel). `ensure_current` (offer, artifact, package) and `PackageVerifier::new`/`finish` refuse with `AuthorizationError`:

| Cause | Error |
| --- | --- |
| channel differs from the offer's | `ChannelChanged` |
| clock earlier than a time already seen | `ClockRolledBack` |
| key-status expired (`now >= valid_until`) | `StatementExpired` |
| another/newer statement id or digest accepted | `StatementSuperseded` |
| signing key revoked | `KeyRevoked` |
| target version revoked | `VersionRevoked` |
| a later sequence/manifest or higher version accepted | `OfferSuperseded` |
| malformed state | `InvalidState` |
| channel never replaces files / macOS before F9.6 / no artifact | `Select(..)` |

The state may be the one from before the offer was persisted or the one after it (`next_state`), never one that moved past it. A download that started while the authorization was current is checked again in `finish`.

**Obligation for F9.4-F9.6 (acceptance gate).** Before any file is replaced - and again after every wait (user confirmation, helper start) - an adapter must call `VerifiedPackage::ensure_current` with a freshly loaded `TrustState`, the current time and a freshly detected channel, and abort on any error. Persistence of `TrustState` and the adapters are not part of F9.2.

**Not changed:** TTL 365 days, the B/P model, manifest format and verification, recovery rules, `APP_UPDATES_ENABLED = false`, version 0.4.1, dependencies, roadmap, UI, installer, transport.

**Flaky test (investigation only, no Codex change).** `codex::tests::cancellation_kills_child_and_returns_cancelled_error` panics at `codex.rs:707` with "mock app-server descendant did not start": the fixture waits 40 s for its PowerShell descendant to create a marker file, and in a full parallel run (about 47 s of heavy tests incl. other shell-spawning tests) that start-up can exceed the budget. It passes alone (5 of 5, about 1.3 s) and with `--test-threads=4`; the cancellation logic itself is not what fails. The test is not changed or disabled; see the state file for the run log.

## 22. Persistent trust state, transport and package download (F9.2, third sub-step)

Accepted before this step: the verify-only core at `d040889` (independent audit passed, 491 tests).

### 22.1 Dependencies and architecture check (done before implementation)

- **No new crate.** The HTTP transport is a one-hop `Transport` trait in the Core crate; Windows uses WinHTTP through the already enabled `windows-sys` feature `Win32_Networking_WinHttp` (the existing checker already used it); macOS uses the system `/usr/bin/curl` (std `Command`, no crate).
- Rejected alternative for macOS: `NSURLSession` through `objc2-foundation`. It would need additional feature flags of an existing crate, a delegate class for redirect and progress callbacks, and cannot be exercised on the Windows development machine; the risk is not justified now. `curl` validates against the system trust store, honours the system proxy, streams the body and can be locked down completely (`-q`, `--proto =https`, TLS 1.2+, no `-L`, `--url`, no shell). If the owner prefers a native client later, only `transport_macos.rs` changes: the contract and all tests stay.
- Rejected: a Rust HTTP crate (`reqwest`/`ureq` + `rustls`): new dependency tree, its own trust store handling and licences; not approved.
- Time: `update::Clock` (`now_unix` + `monotonic`) is injected everywhere; `ManualClock` (tests only) drives expiry, budgets and stalls without sleeping.

### 22.2 Persistent `TrustState` (`update/store.rs`)

- File `trust-state.json` in the distribution's own data folder (EXE and MSIX never share it): `{schema, generation, state, sha256}`; atomic (temporary file + `sync_all` + rename); max 256 KiB.
- **Anti-rollback of the file:** `ensure_not_older` refuses a write with a lower statement id, lower marks under the same statement, another manifest at the same sequence, a forgotten revocation or an earlier `last_seen`; only a strictly newer statement may lower the marks (the recovery rule of `accept_status`).
- **Compare-and-swap:** `commit(base_generation, next)` fails with `Stale` if another writer got in between; `update(f)` is read-modify-write under the lock. Writers serialise through an operating-system file lock (section 26; 5 s bounded wait, then `Busy`; there is no takeover by age).
- **Fail closed:** a damaged, truncated, tampered, oversized, wrong-schema, linked or semantically invalid file is an error and is never replaced by a default state; writers fail too and leave the file untouched. Only a missing file (first run) yields the empty state. Known limit: deleting the file resets the protection of that installation (same trust level as replacing the binary).
- **Authoritative `Current`:** `Current` now owns its data and has no public constructor; `TrustStore::current(clock, channel)` is the only production source (it reads the persisted state). `TrustStore::is_current` detects a moved store. Test constructors are `cfg(test)`.

### 22.3 Transport (`update/transport.rs`, adapters in the UI crate)

- `UpdateUrl`: HTTPS only, visible ASCII, no user info, port, fragment, `..`, `//`, backslash or encoded dot/slash in the path; first requests only to `github.com` (fixed `releases/latest/download/<file>` for `key-status.json`, `release-manifest.json` and their `.sig`; package URLs must match the release-download pattern exactly, no query); redirects only to `github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com`, at most 5 hops, each target re-validated. **The GitHub API is not used.**
- `Fetcher`: byte cap, exact expected length (declared and delivered), overall budget and stall limit with the injected clock, cancellation between reads, mapping of reader errors (`Timeout`, `Incomplete`), a failing sink (for example disk full -> `StorageFull`).
- Adapters implement one hop only and never follow redirects: `transport_winhttp.rs` (system proxy, TLS 1.2/1.3, system certificate validation, no ignore-error flags) and `transport_macos.rs` (system curl, locked-down command line, head parser, exit-code mapping). Both stay unused until the UI stage (module-level `allow(dead_code)`).
- Real adapters were smoke-tested once by hand against the public v0.4.1 `SHA256SUMS.txt` (CDN redirect followed): WinHTTP on Windows and `curl.exe` (same argument set) on Windows; macOS runs the fake-curl process tests in CI. Those two live tests are `#[ignore]` and never run in CI.

### 22.4 Check and package download (`update/download.rs`)

- A `CheckPermit` (consent + storage + schedule + channel gates for an automatic check; consent not "not applicable" + network channel for a manual one) is required by `check_for_update`; `download_package` needs an `AuthorizedArtifact`.
- `check_for_update`: load the store (damaged store = no request) -> fetch status + signature -> verify against the persisted state -> **persist** the accepted statement (CAS) -> fetch manifest + signature -> verify -> `evaluate_offer` -> persist the marks (CAS); `Stale` restarts the attempt (3 tries). The four documents share a 20 s budget.
- `download_package`: re-authorize against a freshly read state before the first byte, stream into `<name>.part` (create-new; a leftover `.part` is removed, an existing final file is refused), hash and count on the fly, flush, read the state again and call `PackageVerifier::finish`, then rename. **Every error removes the partial file.** Progress is real (`received/total`). Nothing is extracted, started or installed.

### 22.5 Error coverage (tests, no real network)

Offline, timeout, TLS failure, HTTP statuses, hostile and looping redirects, interrupted body, short/long/corrupt/mismatching package, disk full, cancellation, expired and tampered documents, replay after restart, expiry or a newer statement during the download, damaged store before and during a download, concurrent writers (also from separate processes), interrupted atomic write, stale generation, busy lock, crashed lock owner.

### 22.6 Obligations and limits

- F9.3 must create the store in the distribution's data folder, pass the real clock, `WinHttpTransport`/`CurlTransport` and the production anchors, and map the errors to user messages; F9.4-F9.6 still call `VerifiedPackage::ensure_current` right before replacing files (section 21).
- Not verified here: real macOS curl runtime (CI runs the fake-curl tests only), proxy/captive-portal/VPN behaviour on a real network, real GitHub rate limits, behaviour on a full disk of a real volume (simulated by a failing writer).
- Not changed: `APP_UPDATES_ENABLED = false`, version 0.4.1, TTL 365 days, B/P model, roadmap, UI, installer, no production keys, no file adapters.
## 23. Final F9.2 remediation (audit of a7a6034: 2 x P1, 4 x P2)

1. **CheckPermit (P1).** `CheckPermit::issue(mode, &Conditions, clock)` binds the permit to one channel; it is single-use (moved by value into `check_for_update`, neither `Clone` nor `Copy`, compile_fail doctests), expires after `PERMIT_TTL` (60 s, monotonic clock) and has no channel argument to substitute. Before every attempt (so before any request) `ConditionSource::conditions()` is read again: expired permit, changed channel, withdrawn consent, unhealthy storage or a schedule no longer due stop the check with no request. MSIX/Unknown stay fail-closed.
2. **Downloader TOCTOU (P1).** New `secure_fs`: a verified directory handle (`StagingDir`), an exclusively created, held-open part file with a unique random name (`PartFile`), no-replace publication (Windows: rename by handle with `ReplaceIfExists = FALSE`, share mode read-only on the part, final-path checks against reparse points on any ancestor; macOS: `openat(O_NOFOLLOW)` chain, `O_EXCL|O_NOFOLLOW`, `linkat` without replace plus inode identity checks). After streaming, the same handle is rewound and hashed again with a second `PackageVerifier` against a fresh state, so the published bytes are the verified bytes. Cleanup removes only our own object (delete by handle / identity-checked unlink); foreign `.part` files are never adopted or removed (stale-part cleanup is F9.4 recovery).
3. **TrustStore API (P2).** `commit`/`update`/`commit_with` are gone from the public API (test-only `*_raw`). Writes only via `accept_status(&Current, &VerifiedKeyStatus)`, `record_offer(&Current, &AuthorizedOffer)` and `recover(&VerifiedKeyStatus, now)`; CAS by generation, monotonicity, atomic rename and the strictly-newer-statement recovery are kept. `ensure_not_older` is private.
4. **macOS curl (P2).** `--max-time` from the remaining budget (`Timeouts::total`, rounded up), a watchdog thread kills the child at the deadline (+1.5 s grace) or when the cancel flag is set, also while the header read blocks; the child is always killed and reaped on drop/error. Fetcher passes `total` and `cancel` for every hop.
5. **WinHTTP TLS (P2).** `WinHttpSetOption(SECURE_PROTOCOLS)` is checked through `configure_tls` (1.2+1.3, else 1.2 alone, else abort with `Tls`); certificate validation is untouched.
6. **Lost trust state (P2).** (Superseded by section 24: the witness is now a full ahead-written copy, the floor.) A witness file distinguished the first run from a lost state: `StoreError::Lost` blocks updating only; The SHA-256 in the state file detects accidental damage only and is not authentication. Limit: a local process with full write access that deletes both files, or restores an older consistent pair, resets that installation's protection; the bound is the 365-day statement validity. Files modifiable by the same user on macOS after hashing are the consumer's concern: F9.4-F9.6 must hash again through their own handle.

## 24. Crash-consistent trust state and atomic check reservation (audit of ee33941: 1 x P1, 1 x P2)

### 24.1 Trust state protocol (P1)
The first witness held only a statement id and was written *after* the state. An interruption between the two writes left a stale witness, and recovery then started from an empty state: a used statement could be accepted again and revocations, marks and the clock mark were lost. Reordering two files cannot fix that, so the protocol is now:

* `trust-state.floor` is a **full copy** of the state (same envelope: schema, generation, state, sha256), written **first**, then `trust-state.json`. Each file is replaced atomically (temp, `sync_all`, rename). Generations grow by one under a lock file (cross-process), writes are CAS on the generation and monotonic (`ensure_not_older`).
* Resolution on load (table in the `store` module docs): both equal = normal; floor newer = interrupted write or an older state copy, the **floor** is used and the state is rewritten (marks never go down); state newer = stale/lost floor, the state is used and the floor is rewritten at the next `current()` or write; floor generation 1 without a state = interrupted first write, not a loss; state missing with floor generation > 1, or a damaged state with a whole floor = `StoreError::Lost`; both unusable = the error (never a first run); same generation with different content = `Corrupt`.
* `Lost` blocks updating only. Recovery: `recovery_floor()` gives the complete last state, the new statement is verified **against that floor** (replay, expiry, clock, revoked keys), and `recover` accepts it only if its id is strictly newer than the floor's. The new state is `floor.accept_status(statement)`: revoked keys/versions and the clock mark are kept; marks fall only above the statement's signed ceilings (existing rule). Used, older and replayed statements are refused; a healthy store refuses recovery; if no newer statement exists the updater stays blocked.
* Tests: crash at each of the four write stages (including the first write), state newer than floor, floor newer than state, missing/damaged floor, state lost after an interrupted write, damaged copies, recovery keeping revocations, repeated recovery and replay, concurrent writers and recoverers from separate store objects.
* Limits (unchanged, documented): the SHA-256 is not authentication; a local process with full write access can delete both files or restore an older consistent pair.

### 24.2 Check reservation (P2)
* `AttemptLedger` (`update-attempts.json` plus a lock file, shared by all threads and processes of the installation) evaluates the schedule and persists the attempt timestamp in **one atomic step** (`reserve_automatic`). Only a `Reservation` leads to an automatic `CheckPermit` (`issue_automatic`); if the timestamp cannot be saved there is no permit and no request; a damaged ledger blocks automatic checks; manual checks do not use it.
* `Conditions` no longer contain the schedule: a reserved check is by construction not "due" any more, so the permit re-checks only consent, storage and channel. The TTL (60 s) and single use are unchanged.
* `GuardedTransport` re-reads the live conditions before **every request**: each of the four documents and each redirect hop (`TransportError::Refused`, reported as `CheckError::Blocked/ChannelChanged`). The same wrapper is to be used for the package download.

## 25. Acceptance gate for F9.4 to F9.6 (installer adapters)
No installer step may start unless all of these hold at that moment, each proven by a test or by native QA:
1. A **fresh authoritative `TrustState`** read from the store (not a cached one); `Lost`, `Busy` and any store error block.
2. The **channel is classified again** (`Current` is rebuilt, `ChannelChanged` stops).
3. The authorization chain is **re-checked** (`AuthorizedArtifact`/`VerifiedPackage::ensure_current` against that state).
4. The **SHA-256 of the very file object** that will be installed is computed again through the adapter's own handle (never by path), after the last point at which another process could write it.
5. All file operations are **protected and handle-relative** (`secure_fs`: verified directory handle, held part file, no-replace publication, own-object cleanup); no `resolve_checked` path is trusted.
6. Network steps of the download use `GuardedTransport` with live consent, storage and channel.
7. **Native QA** on real Windows and macOS (Intel and Apple Silicon): race harness on the real file systems, junction/symlink cases, the real WinHTTP/curl runtime and Gatekeeper behaviour. CI cannot do these; they stay explicit limitations until done.

## 26. Operating-system file lock (audit of 3262f85: FileLock)

The previous lock was a `create_new` file with takeover once the file was older than 60 s. A live but slow or suspended owner could lose its lock, and two owners could write at once. It is replaced; TrustState, floor-first, AttemptLedger and GuardedTransport are unchanged.

* **Mechanism.** The lock is bound to an open handle: Windows `LockFileEx` (exclusive, `LOCKFILE_FAIL_IMMEDIATELY`, byte 0..1), macOS `flock(LOCK_EX | LOCK_NB)`. The system releases it when the handle closes, **including when the process crashes or is killed**. A suspended process keeps it. There is **no takeover by age** and no code that deletes a lock file; `Drop` only unlocks, the file is permanent and empty. Other platforms fail closed (`Unsupported`).
* **Bounded wait.** Polling every 10 ms up to the caller's wait (5 s by default), then `LockError::Busy`; callers map it to `StoreError::Busy` / `ReserveError::Busy` (no write, no permit, no request).
* **Replacement of the lock file.** The file is opened without following links (`O_NOFOLLOW | O_CLOEXEC`; Windows `FILE_FLAG_OPEN_REPARSE_POINT`, no delete sharing), must be a regular file, and after the lock is taken the path is compared with the held object (dev/ino; Windows volume serial and file index). If another file now sits at the path, the lock is dropped and the acquisition retried against the real file; a directory or a link is refused.
* **Dependencies.** windows-sys feature `Win32_System_IO` (approved, needed for `OVERLAPPED`); macOS uses the existing `libc`. No new crate, Cargo.lock unchanged.
* **Integration.** `TrustStore` takes the lock around read-modify-write, so CAS by generation, floor-first writes, recovery and `ensure_not_older` run under one owner across processes; `AttemptLedger` takes it around schedule evaluation plus timestamp write, so one scheduled check yields one permit across processes.
* **Tests with real separate processes** (the test binary re-executes itself): a second process cannot take a held lock and can after an orderly release; a live owner keeps the lock for more than 60 s (a contender waits 63 s and is refused, also with an old-looking file); an owner suspended (`NtSuspendProcess` / `SIGSTOP`) and resumed still has it; a killed owner releases it automatically and the lock is re-acquired; 4 processes x 12 `TrustStore` writes lose no update (generation, marks and revocations intact, both files agree); concurrent recovery and writes from 4 processes end at the newest statement with revocations kept; 8 processes reserving the same automatic check yield exactly 1 permit. In-process tests: bounded wait, old unheld file is just a file, directory/link refused, replaced lock file detected.
* **Limits.** macOS runtime is verified only by the macOS CI jobs; network and exotic file systems whose locks are not honoured are outside the model; a same-user process with full write access can still delete the lock file or the data (documented limit of the store).

## 27. F9.2 acceptance and start of F9.3

* **F9.2 is accepted** at HEAD `9e89e66` (independent audit PASS; P1 trust state and P2 permit/reservation closed; OS file lock replaced; 612 tests passed, 0 failed, 2 ignored at `--test-threads=4`; `windows-x64`, `windows-packaging`, `macos-intel`, `macos-arm64` green). Accepted and frozen: TTL 365 days, B/P model, authorization chain, `TrustStore` floor-first protocol, `AttemptLedger`, `CheckPermit`, `GuardedTransport`, `FileLock`, `secure_fs`, transports. F9.3 consumes these APIs and does not change their rules.
* The roadmap (eight stages, section 8) is unchanged. F9.3 starts with a plan and a UI description for the owner's approval before any visible change (see the state document).

## 28. F9.3 Interface and notifications (implementation)

Approved plan with the owner's refinements; the F9.2 core is consumed unchanged.

* **Owner requirements recorded.** (1) Notification: no COM activator; the existing toast system shows the version number once per version; a tray-menu item opens Settings, About; the item disappears after the version is installed. (2) The update progress lives inside About, there is no new download window; one "Update" button runs the whole automatic cycle once the channel adapters are ready, with no repeated confirmation between download and install and with the Inno Setup visible progress preserved; no real installation in F9.3. (3) **Mandatory UI acceptance gate:** no vertical or horizontal scroll in Settings on any tab and in any update state (normal, invitation, checking, available, downloading, verifying, error, retry); the window adapts through the existing required-height mechanism; fonts, paddings, button and toggle sizes are not reduced; hiding the scrollbar is not a fix. (4) Production stays off: `APP_UPDATES_ENABLED=false`, empty production anchors (`MissingTrustMetadata` is never a confirmed update), real flows are tested through an injected transport and fixtures. (5) Consent policy, 24 h schedule, notification dedupe, install channels, B/P model, TTL 365 days and roadmap F9.1 to F9.8 are unchanged; no F9.2 security gate is weakened.
* **Seam.** `update_service.rs` (UI crate) wraps the core behind two traits: `UpdateEngine` (`check`, `download`, `cancel`; `CoreEngine` is built over `TrustStore`, `AttemptLedger` and `GuardedTransport` and keeps the `AuthorizedOffer` internally, so mock offers are possible) and `InstallerAdapter` (`is_ready`, `install`; `UnavailableInstaller` until F9.4 to F9.6). `Controller` owns the busy guard (one operation at a time, no duplicate requests), the phases `Idle, Checking, Current, Available, Downloading{received,total}, Verifying, Preparing, Installing, Restarting, Failed{stage,failure}` and the throttled real progress. `NotifiedStore` (`update-notified.json`) announces a version once, a newer one again. Failures map to localized causes (offline, timeout, TLS, HTTP, invalid, unverified, busy, storage, disk full, blocked, integrity, cancelled).
* **Surface per channel** (`surface(channel, consent)`): Windows Installer and Portable are self-updating (check, update, cancel, release link, automatic toggle); macOS Intel and ARM64 are DMG channels but `NATIVE_MACOS_SELF_UPDATE=false`, so they are not self-updating (notice, no network); Microsoft Store and Homebrew never self-replace (notice only); Unknown fails closed (hidden). The invitation card (legacy profile, unset choice) replaces the toggle card; no request is made before it is answered; Yes saves `Some(true)`, No saves `Some(false)`; closing Settings with the card on screen (About tab) saves `Some(false)`; it is never shown again.
* **View model.** `update_ui.rs` has one renderer for the real flow and the QA previews: `view(locale, surface, phase, installer_ready, installed)` and `apply`. At most two buttons at a time; a percentage only while bytes arrive, the other busy steps show a moving segment with no number; the Update button exists only with a ready installer on a self-updating channel; the check button doubles as retry; "unverified" is a notice with the releases link. UA/EN/PL/RU texts are complete (tested).
* **Automatic check.** A 3 s single shot plus a 60 s timer spawn a worker only when consent is `Enabled` and the controller is idle; the worker goes through `CheckPermit::issue_automatic` (live consent, storage, schedule, channel), never on the UI thread. Events return through `invoke_from_event_loop`. The toast respects the notification master switch, uses `TrayNotifier::notify` (Windows) or `show_macos` (macOS).
* **Tray.** Windows `TrayMenu` shows an optional "Update <version>" row between Settings and Exit (5 rows, +32 px; keyboard order kept: command 4 is Update, 3 is Exit); macOS menu bar has the same hidden-until-pending item. Both open Settings, About, and disappear when nothing is pending.
* **No-scroll implementation.** `about-page-window-required-height` equals the About page preferred height (the old "reclaim space for the status" trick is removed), so the shared `required-settings-height` follows the content and `required-height-changed` resizes the window: Windows through `windows_refit_settings_height` (follows content, grows a user-chosen size, never exceeds the work area), macOS through `macos_fit_settings_height`. The invitation and toggle cards are always instantiated and take `height: visible ? preferred : 0` instead of `if`, because an `if` card is not part of the measured height until a layout pass. The gaps are constants (16/16/16/10 px), nothing is compressed.
* **Tests.** Core untouched. UI: 15 `update_service` tests (fake engine, scripted transport, empty production anchors never produce an update, shared 24 h ledger, one operation at a time, throttled progress, notification dedupe) and the `update_ui` tests (texts, two buttons, real progress, gating, failures, retry, notices, invitation). Gate tests `every_update_state_fits_every_tab_without_scrolling` (all 19 preview states x 4 locales x Installer/Portable/Store x 3 tabs x 3 themes: scroll extent 0, footer inside the viewport, 12 px gap, status row holds the whole wrapped text), `update_block_height_follows_its_content` (progress row +14 px, invitation and toggle card heights, exact return to the start height, shared height across tabs), narrow-viewport wrapping, hidden block takes no space, `update_service_enabled` false in every channel and mode, tray menu row and keyboard mapping, invitation close rule, QA argument parsing. The old About tests that asserted a constant height were rewritten for the gate.
* **Local QA aid.** Debug builds on Windows accept `--qa-isolated --empty --qa-about-distribution=<installer|portable|store> --qa-about-status=<state> --qa-snapshot=<dir> [--qa-snapshot-name=<name>]`; Settings is shown, About is rendered with Slint's renderer, the scroll extent is printed and the process exits. Use a throw-away `APPDATA` for language and theme.
* **Limits (not verified here).** Real toast delivery and the click path; the macOS AppKit item and macOS runtime (CI compiles and unit-tests only); native DPI and multi-monitor geometry (Slint test backend and one real Windows window at 100 %); real transports against GitHub (`APP_UPDATES_ENABLED=false`, empty anchors); installer adapters and the Inno Setup progress (F9.4 to F9.6); Store and Homebrew behaviour (F9.7); screen-reader announcement of the progress bar. Manual UI QA from the screenshots is required.

## 29. F9.3 targeted UI QA (audit of 3613d53: PASS WITH CONDITIONS)

* **Geometry on real bounds.** The debug and test build now carries Slint element debug info (`build.rs`, only when `PROFILE=debug`), so tests read the real rectangle of every `SettingsButton`, `Text`, `Card`, `SettingsRow` and `StatusChip` (`ElementHandle`), not only `content-width == width`. `update_states_keep_every_element_inside_the_window` walks all 20 preview states forward and backward (every neighbouring transition), on the three tabs, in four languages and three channels, with the window sized like the live refit (`fit_window_to_content`), and checks: vertical scroll extent 0, no element outside the window horizontally or vertically, no button caption squeezed below its natural width (`button-label` against the hidden `button-label-natural`), the three themes on Installer. `settle_layout` walks the item tree first: conditional (`if`) elements are only part of the measured heights after that, as after the first layout pass of a live window. Earlier gate tests now settle too.
* **Work area (Windows).** `settings_geometry` clamps the window to the work area minus the 16 px margins and the 32 px caption; `settings_window_stays_inside_every_work_area` prints the matrix (taskbar 48 px at 100 %, scaled) for 1366x768, 1920x1080, 2560x1440 and 3840x2160. The window is always inside the work area. Where the content is taller the page scrolls (pre-existing design, `settings_geometry_keeps_content_scrollable_on_short_work_areas`): 1366x768 at every scale, 1920x1080 at 150 % and 200 %, 2560x1440 at 200 %; 1920x1080 at 125 % scrolls for states of 758 px and more (6 to 56 px hidden). The baseline About page (742 to 758 px) already scrolls there; the update states add 0 to 66 px. Plan in section 29.1.
* **UX remarks.** "Update" (and "Try again") is the one primary action: `SettingsButton.primary` fills it with the accent colour (`Theme.accent-text` for the caption). A revoked installed version has its own bold warning line (`update-warning`, warning colour) under the status, not a clause of it. The install failure no longer says "unchanged" by default: `InstallError::Reverted` (the adapter confirmed the previous version is intact) says it was restored and unchanged; `InstallError::Unconfirmed` says the state could not be confirmed and asks to restart and check the version. Failures at check or download never claim anything about the installed version.
* **Defect found and fixed.** `NotifiedStore` did not create its folder, so on a profile without the `update` folder the "told once" memory was never written and the same version was announced at every launch. It now creates the folder; test `the_notified_version_persists_even_when_its_folder_does_not_exist_yet`.
* **Runtime QA hooks (debug builds, isolated profile).** `--qa-isolated --empty --qa-update-offer=<version>` (Windows and macOS) runs the real `Controller`, `NotifiedStore`, toast and tray paths with a fake engine that always offers that version: two automatic and one manual check, the tray item text, the real tray action (`open_update_in_settings`), then quits. On Windows it registers the AUM toast identity for the user (as every normal launch does) and reads the Notification Center count. `--qa-snapshot=<dir> [--qa-snapshot-name=<n>]` renders the About tab on Windows (the macOS one existed) and prints the real scroll extent and sizes. Neither exists in release builds; production still has `APP_UPDATES_ENABLED=false`, empty anchors and no installer adapter.

### 29.1 Adaptive About (owner option 1) and the remaining decision

**Implemented.** `SettingsWindow.about-features-collapsed` (set from Rust) collapses the three-row informational features card (138 px with its 16 px gap) only when the About page, expanded, is taller than the logical height the work area leaves for the client (`settings_available_height`: work area minus 2 x 16 px margin and the 32 px caption, divided by the OS scale, so it follows the real logical work area, never the raw resolution). On a large work area nothing changes (`about_features_collapse_follows_the_logical_work_area` asserts the flag stays off wherever the tallest state fits). Fonts, buttons, switches and base spacing are untouched; no functional element is hidden (the card is informational); no scrollbar is used as the fix. The decision is re-evaluated on open, on tab and state changes and on a monitor or scale change (`windows_refit_settings_height`, `recalculate_settings_layout`; macOS `macos_fit_settings_height` from the visible frame).

**Is collapsing enough? No, not everywhere.** The test prints `QA_ADAPT` for all 20 states x 4 languages (expanded About up to 833 px, collapsed up to 695 px). The General page is up to 732 px and Notifications up to 623 px; those pages hold only functional controls, so collapsing the About card cannot shorten them.

| Display (logical work area) | Available | Result |
| --- | --- | --- |
| 1920x1080 at 100 % / 2560x1440 at 100 %, 150 % / 3840x2160 at 150 %, 200 % | 848 to 1328 | fits, design unchanged |
| 1920x1080 at 125 % (1536x816) | 752 | fits (card collapses for 75 of 80 cases) |
| 1366x768 at 100 % (1366x720) | 656 | still 76 px too tall (General page) |
| 1920x1080 at 150 % and 2560x1440 at 200 % (1280x672) | 608 | still 124 px too tall |
| 1366x768 at 125 % / 150 % | 502 / 400 | still 230 / 332 px too tall |
| 1920x1080 at 200 % (960x492) | 428 | still 304 px too tall |

On these configurations the overflow is **not hidden**: the window stays inside the work area and the page scrolls, as before.

**Two columns (owner option (a), implemented, Windows).** See 29.2. The matrix above is superseded by the one in 29.2.

> **Superseded by 29.4:** 29.1 (collapsed features card), 29.2 (two columns) and 29.3 (balanced General, inner pages) were intermediate designs. The owner replaced them with five logical tabs; the adaptive engine, pager and two-column mode are removed from the code (they stay in git history).

### 29.2 Adaptive two-column Settings (Windows)

* **Rule.** `choose_layout_mode` takes the first layout whose measured height fits the logical height the work area leaves for the client: `Single` (today's design) → `SingleCollapsed` (features card collapsed) → `TwoColumn` → `TwoColumnCollapsed`. Two columns need a real logical width, not a resolution: the window may be at most `settings_available_width` wide and at least 1040 logical px (each column keeps about 375 px of content; the window is 1100 px when there is room). `adapt_settings_layout` measures every candidate at the width it would really have (`probe-width` overrides the page width for the probe only), applies the chosen one and returns the window width. It runs on open, on every measured-height change (tab, language, update state), and on a monitor or scale change, so it is also the transition between modes; going back to a large work area restores the exact single-column baseline (tested). When nothing fits, the shortest layout is used and the rest scrolls; nothing is hidden.
* **Layout.** Each tab is two blocks. General: Appearance + Startup | Providers. Notifications: Alerts + Thresholds | Display. About: hero, features card, connections | update block + the two links; the legal footer spans both. With one column the blocks stack in the same order as before. Fonts, controls, row heights and base paddings are unchanged; the column gap is the existing 20 px section gap.
* **Measured (Slint test backend, Installer, 4 languages, 20 states; `QA_TWOCOL`).** Window 1040 px: General 555, Notifications 431, About 562 (462 collapsed), window 562 (555 collapsed). Window 1100 px: General 555, Notifications 421, About 552. Single column for comparison: General up to 732, Notifications up to 623, About up to 833 (695 collapsed). All three tabs, all 20 states, 4 languages and 3 themes: no element outside the window horizontally or vertically, no scroll extent once fitted (`two_column_layout_measurements_and_bounds`, `two_column_layout_holds_in_every_theme`).
* **Measured on real Windows windows** (debug `--qa-work-area=<w>x<h>` logical, `--qa-snapshot-tab`; screenshots in the QA scratchpad): work area 1366x720 (1366x768 at 100 %) and 1280x672 (1920x1080 at 150 %, 2560x1440 at 200 %): two columns, 1100 x 552 to 565, scroll extent 0 on all tabs; 1920x1032: unchanged single column 720 x 748. Real fonts are wider than the test backend: General is 565 px (Ukrainian) and 597 px (Polish, Russian) at 1061 px width.
* **Matrix (`QA_LAYOUT`, Ukrainian and Russian, 20 states).**

| Display | Logical work area | Available | Layout | Result |
| --- | --- | --- | --- | --- |
| 1920x1080 at 100 %; 2560x1440 at 100 %, 150 %; 3840x2160 at 150 %, 200 % | 848 to 1328 px | 848+ | single | fits, design unchanged |
| 1920x1080 at 125 % | 752 | 752 | single, card collapsed in most states | fits |
| 1366x768 at 100 % | 656 | 656 | two columns | fits (555) |
| 1920x1080 at 150 %; 2560x1440 at 200 % | 608 | 608 | two columns | fits (555 in the test backend; real Ukrainian window 552 to 565; Polish and Russian not run on real windows at this size) |
| 1366x768 at 125 % | 502 | 502 | two columns | **53 px (test) to 95 px (real Polish, Russian) hidden** on General |
| 1366x768 at 150 % | 400 | 400 | single, collapsed | 332 px hidden (width 879 px, no room for two columns) |
| 1920x1080 at 200 % | 428 | 428 | single, collapsed | 304 px hidden (width 928 px) |

The hidden remainder scrolls inside the window (never outside the work area).

### 29.3 Step 1 (balanced General) and step 2 (inner pages), implemented

* **Step 1.** In the two-column mode the Providers label and the Codex card sit under Startup in the left column; Claude is alone on the right, its card top aligned with the Appearance card. The single column order is unchanged. Real windows at the 1366x768 at 125 % work area (1093x566 logical, 1061 x 502 client): General fell from 565 / 597 px to 516 px with the About card collapsed in Ukrainian, Polish and Russian (14 px over the 502 px client), and to 484 px in English (fits). 1366x720 and 1280x672: 552 px in all four languages, no scroll.
* **Step 2, the paged mode.** Used only when single, collapsed, two-column and collapsed two-column all do not fit (`choose_layout_mode`, last choice). Each tab is a list of *units* (logical groups): General Appearance | Startup (+ Store import) | Providers label + Codex | Claude card; Notifications Alerts | Thresholds | Display; About hero | features | connections | update block (distribution, buttons, status, warning, progress, invitation, automatic checks) | the two links | footer (legal note, divider, copyright). Rust measures every unit at the paged width (`probe-width`; 880 px, or less when the work area is narrower), packs them in order with `pack_units` (greedy, whole units only) into the height left after the page chrome (28 top padding + 28 title row + 24 bottom padding; the pager sits in the title row, so it costs no extra height), assigns the pages to Slint and sets the window to the tallest page. A footer that fits a page does not get a page of its own (tested). The page count is dynamic, per tab and per language.
* **Pager.** "‹ 1 / N ›" at the right end of the title row, shown only in this mode; no new tab. Left/Right and PageUp/PageDown move while the pager has focus (a click on a button focuses it); the buttons have accessible labels in four languages; the ends are disabled. A tab change starts at page 1. The update status page is opened by `show_update_inner_page` when Settings is opened from the tray item (`open_update_in_settings`) and never on a progress event, so the reader's page is kept while the packing changes (the index is only clamped).
* **Measured in real Windows windows** (debug `--qa-work-area`, `--qa-snapshot-page`; 151 windows, scroll extent 0 in all): 1093x566 (1366x768 at 125 %): English two columns; Ukrainian, Polish, Russian paged, 2 pages per tab, window 1061 x 445. 911x464 (1366x768 at 150 %): 879 x 394, General 3 pages, Notifications 2, About 3 to 4 (4 languages, 3 themes, update states idle, available, downloading, installing, failed-install-unconfirmed, unverified, long). 960x492 (1920x1080 at 200 %): 880 x 425, General 2, Notifications 2, About 3 to 4. Every unit fits a page: **no functional section is taller than the smallest page** (the update block with the invitation card, the largest unit, fits 394 px).
* **Measured in the test backend** (`QA_LAYOUT`, 20 states, Ukrainian and Russian, plus bounds on every page of every tab): all twelve common work areas fit (1366x768 at 100 % two columns 552; at 125 % two columns collapsed 474 (real fonts: paged); at 150 % paged 394; 1920x1080 at 100 % single 824, at 125 % single collapsed 732, at 150 % two columns 552, at 200 % paged 425; 2560x1440 and 3840x2160 unchanged). The baseline test asserts that a work area that fits keeps today's design and exact height, and that going back to a large work area restores it.
* **macOS.** The same engine (`adapt_settings_layout`) runs in `macos_fit_settings_height` with the visible frame minus the title bar as the available height and the current width as the available width: single, collapsed About and paged are possible, two columns are not (the macOS window width is not app-sized). Only compiled and unit-tested here; behaviour on a small visible frame (More Space, small MacBook) needs the native QA in `docs/f9-3-macos-qa.md`.
* **Not covered / recorded.** If a single unit were taller than a page it keeps its own page and the engine reports it (`pack_units` overflow, the layout with the least height wins and the rest scrolls); no such unit exists in the measured configurations. Below about 400 px of client height (smaller than any work area in the matrix) this is not verified.

### 29.4 Five logical tabs (current design; approved by the owner, committed in 5a4ce94)

Left menu: General / Agents / Notifications / Updates / About (UA: Загальні / Агенти / Сповіщення / Оновлення / Про програму). The name "Providers" is not used.

- General: theme, language, autostart, storage and store-import warnings.
- Agents: all Codex and Claude settings.
- Notifications: unchanged.
- Updates: the whole update block (distribution label, check/update buttons, invitation, auto-check, statuses, progress, errors). Hidden together with its menu item while `updates-ui-visible` is false (production, `APP_UPDATES_ENABLED=false`); About then moves up and shows the distribution label.
- About: application info, GitHub, licence and authorship. The former Connections block was removed after visual approval: each data source line ("Limits via Codex app-server", "Limits via status line and Claude CLI") now sits in the existing Codex and Claude cards on Agents under the status description, next to the existing status chip; no duplicate card or status. After the change: Agents 509, About 447 logical px (test backend), scroll extent 0.
- Tray item for an available update, the invitation and the progress events select Updates (`UPDATES_TAB = 3`).

Geometry: one 720 logical px column, no scroll, no pagers, no horizontal mode, unchanged fonts, controls, paddings and cards. The shared window height is `settings_window_height(required, width) = max(required, width)` (vertical or at most square; the work area still caps it). **Interpretation to confirm:** "at most square" is read as height >= width, so the window is 720x720 when content is shorter.

Measured (test backend, worst of 20 updater states x 4 languages x 3 themes; real Windows fonts are wider): General 301, Agents 483, Notifications 623, Updates 307, About 600 logical px. Real debug window (UA, Graphite): required 606, window 720x720, scroll extent 0 on all five tabs in all 20 states. Test: `five_tab_pages_fit_a_vertical_window_without_scroll_or_clipping`.

Final decision (owner): the standard window is 720x720 or taller; one column; no horizontal widening, two columns, pagers or horizontal scroll; fonts, paddings and controls are not shrunk. Vertical scroll is an approved exception only when a physically limited work area cannot hold all the content (available client height = work area minus 32 px margins and the 32 px caption, logical px; for example 1366x768 at 125 % = 502, 1920x1080 at 200 % = 428). On normal screens scroll extent is 0, nothing is clipped and every functional element is reachable. Native Windows 125/150/200 % and macOS runtime are not verified.

## 30. F9.4 Windows Installer: audit of the existing installer and implementation plan (plan only, no code)

Status: **plan approved by the owner, including decisions O1-O6 (30.11); spike S1 is the only step started, no adapter code before its results are recorded.** F9.3 is accepted at `5a4ce94`. F9.2 (core, trust, store, transport, `secure_fs`, `FileLock`) is frozen and only consumed; the approved design, version 0.4.1, `APP_UPDATES_ENABLED = false` and the empty production anchors do not change. No `.iss` change (D7) and no adapter code is part of this step. Scope is the Windows **installer** channel (`Channel::WindowsInstaller`); portable (F9.5), macOS (F9.6) and Store/Homebrew (F9.7) are separate.

### 30.1 Audit of `packaging/windows/AgentUsageMonitor.iss` (1503 lines, read in full for the paths below)

Facts relevant to an unattended update, with the line of the script:

| # | Fact | Consequence for F9.4 |
| --- | --- | --- |
| A1 | `PrivilegesRequired=lowest`, `DefaultDirName={autopf}\AgentUsageMonitor`, `DisableDirPage=yes`, `UsePreviousAppDir=yes`; stable `AppId` `{11666F0A-E4E2-413E-B875-2472A4EFDB84}` | Upgrade in place, no UAC, install folder kept. Setup must be started **without** `/DIR`. |
| A2 | `[Files]` installs five files into `{app}`: `agent-usage-monitor-claude-bridge.exe` (first), `agent-usage-monitor.exe`, `LICENSE`, `aum.ico`, `README.md`. Inno adds `unins000.exe/.dat/.msg`. | The bridge is `agent-usage-monitor-claude-bridge.exe`; sections 6.1 and 12 call it `claude_status_line_bridge.exe` (that is only the Cargo source file name). **Documentation correction; the snapshot must list the real names.** |
| A3 | `InitializeSetup` (L912-945) reads `DisplayVersion` and `Inno Setup: App Path` from the `_is1` key; a missing or unparsable value or **a newer installed version** shows a `MsgBox` and aborts; the **same** version is allowed. | With `/SUPPRESSMSGBOXES` the box gets its default answer and Setup ends with exit code 1 and no useful text. The helper must never start Setup for a version that is not strictly newer and must read the log. |
| A4 | `PrepareToInstall` (L1167-1207): `InstallPathMismatch` when the stored `App Path` differs from `{app}`; `InstallPathOccupied`; `WaitForAumReservation(not WizardSilent, ...)`. **In silent mode `AllowWait` is false**: if the AUM mutex `Local\AgentUsageMonitor.Singleton` is held, Setup returns an error (Inno exit code 7) instead of waiting. | Confirms D7: AUM must have fully exited and **released the mutex** before Setup starts. The helper itself checks the mutex before launching Setup and waits (bounded), so no Setup-side wait is needed. |
| A5 | `SetupMutex=Local\AgentUsageMonitor.Setup`: a second Setup run exits immediately. | A concurrent manual Setup makes the update fail with a clear exit code; the helper maps it to `Install` failure with rollback (nothing was changed) and does not retry. |
| A6 | `WriteMigrationMarker` in `PrepareToInstall` and `WriteCompletedMigrationMarker` at `ssPostInstall`; markers under `HKCU\Software\Valenticus\AgentUsageMonitor\InstallerMigration` are **terminal** (never rewritten). A `[Registry]` entry creates the key with `uninsdeletekey dontcreatekey`. | For a normal 0.5.0 to 0.5.1 update the marker already exists and is not touched. The snapshot still captures it (a failed Setup could write it before it rolls back; see matrix F14). |
| A7 | `CurStepChanged` (L1357-1400): `ssPostInstall` releases the mutex; **no relaunch when `WizardSilent`** (L1385); no `[Run]` entry. | The helper must start the new AUM itself (as the current user, not elevated, no inherited handles). |
| A8 | No `[Run]`/`[UninstallRun]`; the Run (autostart) value is written only by the app, and Setup writes it never (except the pre-0.3.0 migration path L1065 `RemoveMigratedRunFlag` that edits an old value). | Autostart is expected to be unchanged after Setup; the helper **verifies** it (value and command) and rolls back if Setup changed it unexpectedly. |
| A9 | `RefreshOwnedStartMenuShortcut` (L1046) rewrites the Start Menu `.lnk` only with migration evidence; the `[Icons]` entry uses `Check: ShouldCreateStartMenuShortcut`. | The `.lnk` (with `AppUserModelID`) is part of the snapshot and of the post-check. |
| A10 | `CloseApplications=no`, `RestartApplications=no`; the file replacement uses Inno's normal retry flow; the comment at L216 says no reboot-replacement and no atomic rollback is promised. A locked `bridge.exe` (Claude running it) triggers an Abort/Retry box. | With `/SUPPRESSMSGBOXES` the documented default for Abort/Retry is **Abort** (exit 4 or 5 after Inno's own rollback of copied files); the matrix covers a locked bridge. |
| A11 | `ShowLanguageDialog=yes` and `UsePreviousLanguage=no` only matter interactively; `/SILENT` never shows the language list. The wizard compact layout code (`ApplyWizardLayout`, L418) is tied to pages; in silent mode only Inno's progress window is shown. | **Unverified:** the visual result of the compact progress window in `/SILENT` (see spike S1). |
| A12 | The script is covered by `packaging/windows/tests/uninstall-guard/*` (harness `.iss` + PowerShell) and `installer_migration` unit tests; CI job `windows-packaging` builds ZIP, installer and MSIX. | These stay green and unmodified; F9.4 adds tests beside them, never inside the `.iss`. |

Inno Setup documented exit codes used by the helper (to be confirmed by spike S1 on Inno 6.7.3, not assumed): 0 success; 1 failed to initialize; 2 cancelled before install; 3 fatal error preparing the next phase; 4 fatal error during install; 5 cancelled/aborted during install; 7 `PrepareToInstall` refused; 8 same plus restart needed. **Only 0 is success**; everything else is a failed install and goes through verification and rollback. The helper always passes `/LOG=<file>` below the transaction root and records the tail in the journal for diagnostics (no paths of the user in the UI text).

Gaps found by the audit (none is a blocker, each has a decision below):

1. **No per-file hashes in the signed manifest.** The artifact record has `name`, `url`, `size` and the installer SHA-256 only. Section 12 step 3 ("expected SHA-256 of both new EXEs from the signed manifest") cannot be implemented without changing the F9.2 manifest. The installed files are produced by the signed, hash-verified installer, so the post-install check uses: Setup exit code 0, `DisplayVersion` equals the offered version, `InstallLocation`/`App Path` unchanged, the PE `FileVersion` of **both** EXEs equals the offered version, `unins000.exe` exists, and the new AUM's own health report (30.5). Hashes of the installed EXEs are computed and journalled **for rollback**, not as proof of authenticity (decision O1).
2. **Documentation said the bridge name wrongly** (A2); corrected here and in the snapshot list.
3. **`/SILENT` progress window and mutex behaviour are unobserved** (A4, A11); spike S1 below runs before any adapter code.
4. **No `--apply-update` mode exists yet** (grep of `main.rs`: none). `UnavailableInstaller` is the only `InstallerAdapter`; `InstallError::{NotReady, Reverted, Unconfirmed}` already map to the approved About texts.

### 30.2 Process and state model

Journal phases (frozen in F9.2) map to the user-visible states of section 6.2:

| Journal phase | Owner of the step | UI state | Notes |
| --- | --- | --- | --- |
| `Downloading` to `Verified` | AUM (F9.3, done) | Downloading, Verifying | Staged installer already published with `secure_fs`. |
| `Prepared` | AUM | Preparing | Gate re-check, helper copy, backup (30.3). |
| `WaitingForExit` | AUM then helper | WaitingForExit | AUM exits; helper waits for the mutex. |
| `Installing` | helper | Installing | Setup `/SILENT` running. |
| `Installed` | helper | Restarting | New AUM started, health pending (deadline 30 s). |
| `Healthy` | new AUM | Done | Helper exits; backup deleted at the next successful start. |
| `RollingBack` to `RolledBack`/`Failed` | helper (or recovery helper) | RolledBack | Old version relaunched; version blocked 24 h. |

One transaction at a time: `can_begin_transaction`, a new random `TxId` per attempt (OS random), the `FileLock` on the journal, names only via `TxName`.

### 30.3 Step-by-step flow

**In AUM (before it exits), progress shown in the About/Updates block:**

1. *Channel check.* `update_channel::detect()` must return `Channel::WindowsInstaller` **and** `packaged::is_packaged()` false; the install folder (`current_exe` canonical) must equal the `Inno Setup: App Path` and `InstallLocation` of `_is1` (fact `windows_facts` already measures this). Any other result (portable, Store/MSIX, unknown, dev/QA build) stops with `NotReady`; nothing is written.
2. *Authorization (gate 25.1-25.3).* Load a fresh `TrustState` from the store (`Lost`/`Busy`/error block), re-detect the channel, call `VerifiedPackage::ensure_current`. Repeated after every wait (the user's click, the helper start) and once more inside the helper.
3. *Installer file identity (gate 25.4, TOCTOU).* Open the staged installer through `secure_fs` handle-relative from the verified `StagingDir`, with `FILE_SHARE_READ` only (no write or delete sharing), keep that handle, and recompute the SHA-256 and size **through that handle**. The same handle is kept until Setup has started (see 30.6).
4. *Helper copy.* Copy `agent-usage-monitor.exe` (the running image) into `update\helper-<TxId>\aum-update-helper.exe`, created exclusively below the transaction root with the same handle-relative primitives; re-hash the copy against the running image hash. The helper is the **same binary** (R13, one exe for all distributions), selected by `--apply-update`.
5. *Backup (30.4)*, journal `Prepared` with `backup.complete = true` only after every item was verified.
6. *Start the helper* with `--apply-update <journal-file-name>` (a name, never a path; the helper derives the root from its own known data folder and validates the name with `TxName`). Flags `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP`, no inherited handles, `CREATE_BREAKAWAY_FROM_JOB` when allowed (a refusal is reported as `Prepare` failure, never ignored). Journal `WaitingForExit`.
7. *Exit AUM cleanly:* stop workers, flush settings, destroy the tray icon, release `Local\AgentUsageMonitor.Singleton`. The helper is not allowed to terminate AUM; if AUM does not exit within 60 s the helper ends the transaction as `Failed(Prepare)` (nothing was replaced), relaunches nothing and leaves AUM running.

**In the helper:**

8. *Wait* for the mutex to become free (`TryReserveAumMutex` equivalent: create the mutex, hold it for the whole Setup run so a user cannot start AUM in the middle, release it just before the relaunch). Re-run the authorization gate (step 2) and re-verify the installer handle (step 3) after the wait.
9. *Pre-flight:* `_is1` `DisplayVersion` equals `from_version` and is **strictly older** than `to_version` (prevents A3 message-box failure), `App Path` unchanged, free disk space for installer plus backup, `{app}` writable.
10. *Journal `Installing`* then start `Setup.exe /SILENT /SUPPRESSMSGBOXES /NORESTART /NOCANCEL /SP- /LOG=<log>` through `CreateProcessW` on the held handle's path inside a **Job Object** (kill-on-close is not used: a helper crash must not kill Setup half-way; the job only lets the helper wait for the whole tree, because Inno Setup normally re-launches itself from a temp folder; to be confirmed in S1).
11. *Wait* for Setup with a 10 minute ceiling and a progress heartbeat in the journal; Inno's own progress window is the visible progress (D2: strictly sequential windows, no extra confirmation in the normal path).
12. *Verify* (30.5). Failure or non-zero exit: rollback (30.4), relaunch the old version, record `RolledBack`.
13. *Relaunch* the new AUM as the current user (`CreateProcessW`, not elevated, working directory `{app}`, fresh environment, no handles), journal `Installed`.
14. *Health check:* the new AUM, as its first activity (`recover_on_start`), reads the journal; when `phase == Installed` and the running version equals `to_version`, it reports `Healthy` after tray creation, provider workers and the settings load succeeded (not before). The helper waits up to 30 s (`HEALTH_DEADLINE_SECONDS`); no `Healthy` in time, or the new process died, means rollback.
15. The helper deletes the transaction's staging after `Healthy`; the **backup is kept until the next successful start** of the new version (section 12 step 5), then removed by the new AUM.

### 30.4 Backup and rollback (files, registry, shortcut)

Snapshot folder: `backup-windows-installer-<from>-<TxId>` below the transaction root `%APPDATA%\Agent Usage Monitor\update\`, created handle-relative; never inside `{app}`.

| Item | How it is captured | How it is restored |
| --- | --- | --- |
| Every file in `{app}` incl. `unins000.exe/.dat/.msg` | Copy through handles, SHA-256 list in the snapshot manifest (also records files that did **not** exist) | Write to a temp name next to the target, flush, verify hash, rename over the target; delete files that did not exist before. |
| `_is1` key (all values, types preserved: `REG_SZ`, `REG_EXPAND_SZ`, `REG_DWORD`) | `RegEnumValueW`/`RegQueryValueExW` into a typed list | `RegSetValueExW` of each value, delete values absent from the snapshot; key deleted if it did not exist. |
| `InstallerMigration` key | Same typed export (may not exist) | Same; an existing terminal marker is restored byte-exact, never "completed". |
| Start Menu `.lnk` | File copy | File replace; deleted when absent in the snapshot. |
| `Run` value `AgentUsageMonitor` | **Read-only** capture for verification | Restored only if its value changed during the transaction. |
| `AppUserModelId` key | Read-only presence check | Not restored (created by the app at runtime). |
| `settings.json`, provider-icons, trust state, journal, `update\` folder | **Never touched** | Never touched (verified by a before/after hash in tests). |

Rollback is resumable and idempotent: it records `RollingBack`, restores files, then registry, then the shortcut, re-verifies every hash/value, and only then relaunches the old version (`RolledBack`). After a successful rollback the version is blocked for 24 h (`FailureKind::Install`/`Relaunch` already `blocks_version`). If rollback itself cannot be verified the outcome is `Failed` with `InstallError::Unconfirmed` (the approved text asks the user to restart and check) and **no file is deleted further**.

### 30.5 Verification after Setup (decision O1)

Exit code 0; `DisplayVersion == to_version`; `Inno Setup: App Path` and `InstallLocation` unchanged; both EXEs exist, are regular files below `{app}` (no reparse points) and carry PE `FileVersion == to_version`; `unins000.exe` exists; the Start Menu shortcut still targets `{app}\agent-usage-monitor.exe`; the Run value is unchanged; the migration marker is unchanged or newly terminal. Then the new AUM's `Healthy`. Everything is compared against facts recorded in the journal/snapshot before Setup.

### 30.6 TOCTOU protections (acceptance gate 17.3 and 25)

- Staging, backup, helper copy and logs are created and opened **only** through handle-relative operations on a verified directory handle (extending `secure_fs`: `NtCreateFile` with `RootDirectory` or `CreateFileW` + `FILE_FLAG_OPEN_REPARSE_POINT`, then `GetFinalPathNameByHandleW` below the root); `resolve_checked` stays diagnostic.
- The installer is hashed through the **held handle** with write/delete sharing denied; a changed size or hash between hash time and `CreateProcess` is impossible while the handle is held, and the Setup process maps the image from that same file object. After Setup exits the handle is closed and the file removed through the handle.
- The helper image is copied by AUM with exclusive creation and re-hashed; it runs from a folder only the user can write (same user, so a same-user attacker with full write access is an accepted limit, as in section 26).
- The journal is untrusted: read through `Journal::read` (size cap, schema, names re-derived from the id, versions parsed); a journal whose names, versions, channel or `TxId` do not match is rejected and **not** repaired; the helper receives a file **name**, never a path.
- Registry and `{app}` operations never follow links: a reparse point on any component of `{app}` aborts before the first write.
- Checks are repeated after every wait (user click, helper start, mutex wait), as required by 25.
- A race harness (see 30.9) swaps the staged file, a directory component and the journal while the operation runs.

### 30.7 Recovery after interruption

`recover_on_start()` runs **before** any other startup work in every AUM process (and in `--apply-update --recover`). It loads the journal through `FileLock`, measures `RecoveryFacts` (hashes of `{app}` against the snapshot manifest = old; PE version and `DisplayVersion` = new; staging intact) and applies the pure `update::recover` decision:

| Journal phase on start | Typical interruption | Result |
| --- | --- | --- |
| `Downloading` | AUM killed while downloading | Discard staging, idle. |
| `Verified` / `Prepared` / `WaitingForExit` | AUM or helper died before Setup | Old version intact: ask for a fresh confirmation or discard. |
| `Installing` | Setup or helper killed mid-copy | Old files intact: discard; mixed files: restore the backup via a **helper copy** (the running image may be one of the replaced files) and relaunch the old version. |
| `Installed` within 30 s and running version is new | Helper died after relaunch | `AwaitHealthReport` and report `Healthy` when ready. |
| `Installed` after 30 s without health, or the clock went backwards | New version cannot start or hangs | Restore the backup, relaunch the old version, block the version. |
| `RollingBack` | Power loss during restore | Resume the restore (idempotent). |
| `Healthy` | Backup not yet deleted | Delete the backup. |
| No backup or incomplete backup and files match neither version | | `ReportBrokenInstall`, no file touched, About shows the "reinstall manually" text. |

Foreign folders under `update\` (other `TxId`, no journal) are `DiscardNeverReuse`. A journal from a newer schema is ignored with a diagnostic and never deleted.

### 30.8 Dependencies, files and seams

No new crates. New `windows-sys` features need approval (owner decision O3), by purpose: registry (`Win32_System_Registry`), job objects and process creation (`Win32_System_JobObjects`, `Win32_System_Threading` if not already enabled), handle-relative opens (`Win32_Foundation`, `Win32_Security`, `Win32_System_IO`, `Win32_Storage_FileSystem`; the last two are already used by `secure_fs`/`FileLock`). The PE `FileVersion` is read by a small hand-written `VS_VERSIONINFO` parser (no `version.dll` linkage). The exact final set is stated at the start of F9.4a, before any code that needs it.

Files (UI crate, `cfg(windows)`, behind `windows_installer` module): `update_windows_installer.rs` (the `InstallerAdapter`: steps 1 to 7, `is_ready()` true only for `Channel::WindowsInstaller` and never while `APP_UPDATES_ENABLED = false`), `update_helper.rs` (`--apply-update`, steps 8 to 15, rollback, recover), `update_registry.rs` (typed export/import), `update_fault.rs` (fault injection, `cfg(debug_assertions)` and a QA-only environment gate, compiled out of release). Core receives **no** change; if one proves unavoidable it is raised as a separate owner decision. `main.rs` only dispatches `--apply-update` before any UI or single-instance code.

### 30.9 Test matrix with deliberate failures

Unit/integration tests run on a temporary tree and a **fake Setup** (a tiny test executable that copies files, writes registry values in a test hive path, and exits with a chosen code or sleeps), plus a real-Inno disposable-profile run (QA, Windows only, not CI). Every row asserts the final state of files, registry values, shortcut, journal and the process list (old or new version running, never none unless reported).

| ID | Injected fault (phase) | Expected outcome |
| --- | --- | --- |
| F1 | Channel is portable/Store/dev/unknown | `NotReady`, nothing written. |
| F2 | `TrustState` Lost/Busy/error; channel changed; revoked version; wrong asset | Stop before any file change (each gate separately, before and after the waits). |
| F3 | Staged installer replaced after the first hash (same name, other content) | Held handle prevents it, or the second hash rejects; no Setup run. |
| F4 | Staged installer truncated or hash wrong | `Verify` failure, staging discarded, version not blocked beyond policy. |
| F5 | Directory component of the transaction root replaced by a junction | `LinkOrReparsePoint`, abort before writes. |
| F6 | Journal edited: foreign names, other `TxId`, version mismatch, huge, malformed, newer schema | Rejected, not repaired, no file touched. |
| F7 | Disk full while copying the backup | `Prepare` failure, old version keeps running, partial backup removed. |
| F8 | Backup item unreadable (locked bridge exe read) | `Prepare` failure with a clear reason; no Setup run. |
| F9 | AUM does not exit in 60 s | `Failed(Prepare)`, AUM keeps running, nothing replaced. |
| F10 | User starts AUM while the helper holds the mutex | New instance exits quietly; update continues. |
| F11 | Setup exit codes 1, 2, 3, 4, 5, 7, 8 and unknown | Verification, rollback, old version relaunched, version blocked 24 h. |
| F12 | Setup killed mid-copy (new bridge written, AUM exe old) | Mixed state detected by hashes; restore; old version relaunched. |
| F13 | Locked `agent-usage-monitor-claude-bridge.exe` (held open) | Setup aborts per default; rollback; message in log. |
| F14 | Setup writes the migration marker, then fails | Snapshot restores the previous marker state exactly. |
| F15 | Setup changes the Run value or the shortcut unexpectedly | Detected by post-check; rollback. |
| F16 | Read-only file in `{app}` (e.g. `README.md`) | Setup fails or succeeds as Inno decides; either way state is verified, and rolled back on failure. |
| F17 | Setup succeeds, `DisplayVersion` or PE version mismatch | Rollback. |
| F18 | Setup succeeds, new AUM never reports `Healthy` (crashes at start, hangs, 31 s) | Rollback after 30 s; old relaunched. |
| F19 | New AUM starts but the helper was killed | Next start: `AwaitHealthReport` then `Healthy`, or restore after the deadline. |
| F20 | Helper killed at each journal phase (parametrized over all phases) | `recover_on_start` converges to old or new version, idempotent when repeated. |
| F21 | Helper killed during restore (every step of 30.4) | Restore resumes and finishes. |
| F22 | Power loss simulated between the temp-file write and the rename | Temp files ignored/removed; restore resumes. |
| F23 | Second helper started concurrently / second AUM starts an update | `FileLock` `Busy`, second one exits; one transaction only. |
| F24 | Clock goes backwards during the health window | Not trusted as in time; rollback path (existing `awaiting_health` rule). |
| F25 | Antivirus-style lock on a restored file | Retry with bounded backoff, then `Unconfirmed` and no further deletion. |
| F26 | Long path / non-ASCII user name / OneDrive-redirected `%APPDATA%` | Works or fails closed; no path escapes the root. |
| F27 | Same-version or older installer offered (policy bypass attempt) | Refused before Setup (A3 pre-flight), no message box. |
| F28 | `settings.json`, trust state, provider icons | Hash identical before and after in every scenario above. |
| F29 | Autostart present/absent before | Same state after success and after rollback. |
| F30 | Rollback of a rollback (second failure while restoring) | `Unconfirmed`, nothing more deleted, the user gets the manual-reinstall text. |

Race harness (separate from the fault table): a thread swaps the staged file, a directory and the journal at randomized points around steps 3, 8, 10 and 12 while the real handle-relative code runs; zero accepted swaps is the pass criterion.

### 30.10 Staged delivery and gates

| Step | Content | Gate |
| --- | --- | --- |
| **S1 spike** (no product code) | Disposable profile, two **test** installers built from a branch build with test version numbers, run by hand: `Setup.exe /SILENT /SUPPRESSMSGBOXES /NORESTART /NOCANCEL /SP- /LOG=...` with AUM running and not running, locked bridge, killed Setup, `/SILENT` progress window, exit codes, what Setup changes in registry/shortcut. Result is written into this section. | Owner reviews the findings. If a silent-mode problem the helper cannot absorb appears, a backward-compatible `.iss` change is a **separate** decision (D7). |
| F9.4a | `--apply-update` dispatch, helper copy, journal I/O, `update_registry`, backup/restore engine with the fake Setup and all fault tests F5-F8, F20-F23, F28. | Tests green in CI (`windows-x64`). |
| F9.4b | Setup runner (job object, held-handle execution), post-checks, health report, relaunch, rollback tests F9-F19, F24-F27, F29-F30. | Tests green; race harness green. |
| F9.4c | `WindowsInstallerAdapter` wired to `InstallerAdapter` (`is_ready` still false in production), recovery at startup, UI messages (`Reverted`/`Unconfirmed` already exist), docs. | All gates; `APP_UPDATES_ENABLED` still false. |
| F9.4d | Native QA on a real Windows profile (v0.5.0 test build to test v0.5.1) with the real Inno Setup; results in the state document. | Required before the Windows Installer channel counts as accepted (section 8 QA matrix): `settings.json`, autostart, shortcut, Run value, bridge opt-in kept; rollback proven by killing Setup and by a failing health check. |

Native QA that CI cannot do stays an explicit limitation until done: real `/SILENT` progress window and DPI, antivirus/SmartScreen behaviour, OneDrive-redirected folders, multiple monitors, real power loss. Native Windows 125/150/200 % and macOS QA from F9.3 remain **mandatory pre-release checks** (state document). No production signing, release or manifest publication is part of F9.4; the empty production anchors still block any real update (F9.8 key ceremony).

### 30.11 Owner decisions O1-O6: all approved as recommended (spike S1 started)

| ID | Question | Recommendation |
| --- | --- | --- |
| O1 | Post-install proof without per-file hashes in the signed manifest (30.1 gap 1): accept `DisplayVersion` + PE `FileVersion` + health report, or change the frozen F9.2 manifest to carry `files[]` hashes. | Accept the version-based proof now; hashes of installed EXEs are recorded for rollback only. Revisit only if the owner wants post-install authenticity. |
| O2 | Spike S1 before any code (real Inno runs on a disposable profile). | Yes; it settles A4/A11 and the exit-code table. |
| O3 | `windows-sys` features listed in 30.8 (no new crate). | Approve the final list at the start of F9.4a. |
| O4 | AUM prepares and backs up before exiting (progress visible in AUM) and the helper does the rest, versus the helper doing the backup after AUM exited. | AUM prepares (the user sees real progress); the helper owns everything after `WaitingForExit`. |
| O5 | Visible gap between AUM exiting and Inno's window appearing (a few seconds, no window of ours). | Accept; do not add a third window (D2). |
| O6 | Correct sections 6.1 and 12 for the bridge executable name. | Done in this section; the older text stays as history. |

### 30.12 Spike S1 results (real Inno Setup 6.7.3, disposable identity) and the refined plan

**Method.** `AgentUsageMonitor.iss` was copied and **only identities were renamed** (AppId, app name, install folder `%LOCALAPPDATA%\Programs\AUMSpike`, both mutexes `Local\AUMSpike.*`, migration key, Run value name, data folder `%APPDATA%\AUM-Spike`, Start Menu shortcut); compression was lowered to `lzma2/fast`. The code of the script is otherwise the production code. Two test installers (0.5.0 and 0.5.1, about 65 MB each) carried **stand-in executables** (a tiny Rust program, 30 MB of random padding per EXE so the copy takes visible time) instead of AUM; the stand-in can hold a named mutex. The real AUM installation (it has no Inno uninstall key on this machine), its keys and its data folder were never touched (checked after the runs: the spike left no files, keys or shortcuts). A harness (PowerShell, outside the repository) started Setup non-elevated, polled the process tree and all visible windows every 25 ms, took screenshots and diffed files (SHA-256), the `_is1` and migration keys, the `Run` value, the shortcut and a planted `settings.json` before and after every run. Everything ran on one Windows 11 machine, Ukrainian UI, no antivirus test.

| # | Experiment | Observation |
| --- | --- | --- |
| E0 | **Unmodified script, `/SILENT /SUPPRESSMSGBOXES /NORESTART /NOCANCEL /SP-` (also `/VERYSILENT`, also without `/SUPPRESSMSGBOXES`)** on a clean profile | **Exit code 1 after about 1.2 s; nothing installed; no window, no dialog.** Log: `Failed to proceed to next wizard page; aborting. Got EAbort exception.` Cause found by bisecting the script: `WizardForm.NextButton.Visible := False;` in `CurPageChanged` (line 693). Hiding the same button only in `InitializeWizard` is harmless. **The v0.4.1 installer script cannot run silently at all**; the CI step with `/VERYSILENT` installs Inno Setup, not AUM, and the uninstall-guard tests use a harness script. |
| E1 | Same script with the minimal patch below, fresh install | Exit 0; files, `_is1` key, migration marker `State=Done` and the shortcut created; autostart (`Run`) untouched; **no AUM process started** (silent mode never relaunches, confirmed). |
| E2 | Upgrade 0.5.0 to 0.5.1, app not running | Exit 0 in 3.4 to 6.1 s (65 MB payload). Changed: the five payload files, `unins000.dat/.exe` and `DisplayVersion` only. **Unchanged: `settings.json`, the `Run` value, the shortcut, the migration marker, `InstallLocation`, `App Path`.** |
| E3 | AUM mutex `Local\...Singleton` held by another process (this is what a helper holding it would do) | Setup starts, then **exits 7** after 2.8 s from `PrepareToInstall` ("close AUM first" text; suppressed box), **no file or registry change**, no wait. After the holder exits, the same Setup run succeeds (exit 0). |
| E14 | Mutex presence while Setup runs (probed with `OpenMutex`, 100 ms) | Absent for the first 1.5 s (Setup start-up and extraction), **present from `PrepareToInstall` until `ssPostInstall`** (Setup itself reserves it for the whole copy), absent afterwards. |
| E4 | Same version over same version | Exit 0 (a reinstall). |
| E4 | **Downgrade** 0.5.0 over 0.5.1 | **Hangs on a modal task dialog** ("installed version is newer ... downgrade blocked") with `/SUPPRESSMSGBOXES` **not** suppressing it: the script's own `MsgBox` calls in `InitializeSetup` are not suppressible, only Inno's own boxes are. Setup waits forever; no change on disk. |
| E5 | Second Setup started while the first one runs | Second exits with code 1 within a second (the `SetupMutex` prompt takes its suppressed default, Cancel); the first finishes with exit 0. |
| E6 | Installed `agent-usage-monitor-claude-bridge.exe` opened without delete/write sharing | Inno retried for about 7 s, then took the suppressed default (Cancel): **exit 5**, "Rolling back changes", **state identical to before** (verified by hashes). |
| E7 | Installed bridge EXE running (image in use, access denied) | Same as E6: exit 5, rolled back, state identical. |
| E8 | Setup process tree killed 1.4 s into the run, right after the bridge EXE was replaced | **Mixed state:** new bridge EXE, old `agent-usage-monitor.exe`, old `unins000.dat`, `DisplayVersion` still 0.5.0, temporary `is-*.tmp` files in `{app}`; no Setup process left. Inno did not roll back. **Re-running the same Setup repaired everything (exit 0).** |
| E-UAC | All runs | `User privileges: None`, `Administrative install mode: No`, install below `%LOCALAPPDATA%`; no `consent.exe` process and no elevation prompt in any run. |
| E-UI | Visible windows | Success path: exactly one top-level window class `TWizardForm` (about 496x221, the compact AUM layout with the icon, "extracting files" text and a real progress bar) plus Inno's hidden `TApplication`; it appears about 1.5 to 2 s after the process starts (extraction of the 65 MB package) and stays until the copy ends. **No other dialog in any success path.** With `/NOCANCEL` the Cancel button is disabled. |
| E-process | Process tree | The outer `Setup.exe` starts a child `...setup.tmp` from `%TEMP%\is-*.tmp` and propagates its exit code (7, 5 and 1 above were all seen on the outer process). |
| E-locale | Log encoding | The `/LOG` file is written in the ANSI/OEM code page and follows the system language; the helper must read it as bytes and never show it to the user. |

Screenshots of the real window (patched script): `01-progress-window-upgrade.png`, `02-progress-window-final-patch.png` (Next button hidden), and the downgrade dialog `03-downgrade-dialog-not-suppressed.png`. They are in `settings-s1-results.zip` next to the harness output.

**Minimal patch proposed (decision D7-bis, not applied to the repository).** The cause is one line (`CurPageChanged`, line 693); the tested variant changes both places that hide the button (`InitializeWizard` line 635 and line 693) for symmetry, and F9.4a may reduce it to line 693 after a re-test. Replace `WizardForm.NextButton.Visible := False;` with the following, which changes nothing for interactive runs and keeps the control present but invisible during silent runs:
`WizardForm.NextButton.Visible := WizardSilent; if WizardSilent then WizardForm.NextButton.SetBounds(0, 0, 0, 0);`
Tested: silent fresh install and upgrade pass (exit 0), the window shows no Next button (screenshot 02); the interactive path is the same expression with `WizardSilent = False`, so it still hides the button. Verification still required in F9.4a: the existing `packaging/windows/tests/uninstall-guard` suite, the interactive installer by hand (license page, accept button, Preparing/Retry page) and a CI step that runs **the real installer silently** (install, upgrade, same-version, locked file) so the regression cannot return.

**What S1 changes in the plan (supersedes the corresponding statements above):**

1. **D7 is reopened.** "No `.iss` change" cannot hold: without the patch the installer cannot be driven by `/SILENT`. The patch is two lines, does not touch the migration, uninstall-guard or mutex logic, and does not change the command line (frozen standard switches). Because the updater always runs the **new** version's installer, the fix only has to be in the installer of the first target version (0.5.1); putting it in the 0.5.0 release as well is recommended so that every shipped installer behaves the same.
2. **The helper must not hold the AUM mutex while Setup runs** (E3: exit 7). Step 8 of 30.3 is replaced: after AUM exited the helper takes only its own exclusive guard (the journal `FileLock` plus a journal phase `WaitingForExit`/`Installing`), releases nothing else, and starts Setup. AUM's startup checks that journal state first and **refuses to start** (no window, exit 0, optional diagnostic) while an update is in `WaitingForExit`, `Installing` or `RollingBack`; this closes the roughly 1.5 s gap in which the mutex is absent but Setup has not reserved it yet (E14). If the race is still lost, Setup exits 7 with no change; the helper records `Install` failure with `Reverted` (nothing changed) and the user's own AUM keeps running.
3. **Pre-flight is mandatory, not optional** (A3 corrected): script `MsgBox` calls in `InitializeSetup` are **not** suppressed and block forever (downgrade, unreadable version). The helper must refuse to start Setup unless `DisplayVersion` is parseable and strictly older, and it **kills the Setup tree** after the 10 minute ceiling (job object); a hung dialog is mapped to `Install` failure and rollback.
4. **Exit codes (observed on 6.7.3).** 0 success (also a same-version reinstall); 1 init failure or second instance; 5 aborted during install after a suppressed Abort/Cancel default, **Inno's own rollback restored the previous state in both lock tests**; 7 `PrepareToInstall` refused (mutex, path mismatch); -1 forced kill. 2, 3, 4, 8 were not provoked; the helper treats every non-zero code identically (verify state, then rollback), so the table is diagnostic only. A failed Setup that reports exit 5 or 7 is **not** assumed unchanged: the helper still compares hashes (the kill case E8 shows that a dead Setup can leave a mixed state without any exit code).
5. **Recovery gains a second path.** After E8 a second run of the same verified installer repaired the mixed state. The primary rollback stays the journalled backup restore (it works without the installer and without network), but `RestoreBackupAndRelaunchOld` may fall back to "re-run the verified installer" only when the backup cannot be restored and the installer file is still present and re-verifies (owner decision O7).
6. **Temporary files.** A killed Setup leaves `is-*.tmp` files in `{app}` and in `%TEMP%`; the snapshot comparison must ignore only names matching `is-*.tmp` and delete those that are not in the snapshot during restore.
7. **Visible progress is Inno's own window** (E-UI), about 1.5 s after the helper starts Setup; before that nothing is shown (decision O5 accepted). No third window.
8. **Unproven by S1:** behaviour with the real AUM EXE (PE version resource, tray, autostart relaunch), antivirus locks, OneDrive-redirected `%APPDATA%`, non-ASCII user names, long paths, the `/SILENT` window at 125/150/200 % DPI, real power loss, and Setup language other than Ukrainian. They stay in F9.4d (native QA).

**Refined staged delivery:**

| Step | Content (changes against 30.10 in bold) | Gate |
| --- | --- | --- |
| **F9.4-0 (decision)** | **Owner approves D7-bis (two-line `.iss` patch) and O7 (installer re-run as a fallback).** | Approval before any change to the script. |
| F9.4a | **The `.iss` patch plus a CI test that installs and upgrades the real installer silently on `windows-packaging` (isolated `/DIR`, `HKCU` cleaned afterwards) and keeps `uninstall-guard` green**; `--apply-update` dispatch, helper copy, journal I/O, typed registry export/import, backup/restore engine with a fake Setup; tests F5-F8, F20-F23, F28 and **F31-F33**. | CI green on all four gates; interactive installer checked by hand. |
| F9.4b | Setup runner (job object, **no AUM mutex held**, held-handle execution), pre-flight, post-checks, health report, relaunch, rollback; tests F9-F19, F24-F27, F29-F30. | Tests and race harness green. |
| F9.4c | `WindowsInstallerAdapter` wired to `InstallerAdapter` (`is_ready` false in production), **AUM startup refusal during an update**, recovery at startup, UI texts; `APP_UPDATES_ENABLED` still false. | All gates. |
| F9.4d | Native QA on a real profile with the **real** AUM EXEs and real Inno (v0.5.0 to test v0.5.1), killing Setup and failing health on purpose; DPI and screen-reader checks of the progress window. | Required before the Windows Installer channel is accepted. |

**Added test rows:** F31 downgrade/unparsable version offered (helper refuses before Setup; if forced, a hung dialog is killed after the ceiling and rolled back); F32 second Setup or manual installer started during an update (exit 1/7, no change, one transaction only); F33 user starts AUM in the 1.5 s gap (startup refusal; if the mutex race is lost, Setup exit 7, no change); F34 a package installer **without** the patch is used (exit 1, no change, reported as `Install` failure, version blocked 24 h).

**Decisions requested:** D7-bis (apply the two-line patch, F9.4a), O7 (installer re-run as a recovery fallback).

### 30.13 Owner decisions D7-bis and O7 (approved) and F9.4a result

**D7-bis: approved.** The minimal patch of `packaging/windows/AgentUsageMonitor.iss` is applied at both places that hid the button (`InitializeWizard` and `CurPageChanged`): `NextButton.Visible := WizardSilent;` plus `if WizardSilent then NextButton.SetBounds(0, 0, 0, 0);`. Interactive runs evaluate the same expression with `WizardSilent = False`, so they keep hiding the button. No change to the command line, the migration, the uninstall guard or the mutex logic. Verified: `Test-UninstallGuard.ps1` (19 of 19 PASS) and the new `Test-SilentUpdate.ps1`. **Not automatable, kept as an explicit limitation:** a person clicking through the interactive installer (license page, accept button, Preparing/Retry page, upgrade over an existing install, uninstall from Settings) must be checked by hand before the release.

**O7: approved, with these conditions (implemented in `update_helper/engine.rs`).**
1. One automatic re-run of the verified installer, and only when restoring from the backup failed (bounded restore attempts, then the single retry).
2. Before the re-run the authorization is checked again (`Authorizer::recheck`: trust state, channel, signature chain, SHA-256 of the installer file object). If it is not current, there is no retry and the transaction ends `Broken`.
3. The decision is persisted per transaction (`recovery-<tx>.json`: `restore_runs`, `installer_retry_used`, `broken`). A damaged or foreign state file counts as exhausted. After `Broken` no later start repeats anything: no endless recovery loop.
4. An unconfirmed installation is never started; backup, journal and user data are never deleted by a failed recovery.

**Measured in F9.4a (real installer, `Test-SilentUpdate.ps1`, Inno 6.7.3):** silent install, upgrade and same-version reinstall exit 0; Setup against a **locked** executable exits 5 and leaves a **mix of both versions** (the unlocked bridge is replaced, the registry version is unchanged): Inno keeps no rollback here, so the journalled backup restore is required, not optional; with the application mutex held Setup exits 7 and changes nothing; data folder files survive every step.

**Start gate (race-free).** AUM start and the helper's `WaitingForExit -> Installing` transition decide under one OS lock (`update.lock`, `LockFileEx`), and AUM creates its single-instance mutex while still holding it (`main.rs`). The helper writes `Installing` only while the mutex is absent and the journal still says `WaitingForExit`. Checking that a journal exists is not used as the guard. A 150-round two-thread test (`f33_the_start_gate_and_the_installing_transition_never_overlap`) shows the mutex never appears after `Installing`.

**F9.4a delivered.** `.iss` patch; `Test-SilentUpdate.ps1` plus a `windows-packaging` CI step; `--apply-update` dispatch (production stand-ins refuse safely: `NotReady`); `update_helper` module (`lock`, `fsx` pinned-directory file operations, `registry` typed export/restore, `backup` create/verify/restore with crash injection, `engine`); tests F5, F6, F7, F8, F20 (every crash point, plus Setup killed half-way), F21 (restore killed at every step), F22, F23, F28 (user data hash identical in every scenario), F31, F32, F33 (gate and race), and the O7 cases. Not in F9.4a: the real Setup runner, health report, relaunch, UI wiring, the production `Authorizer` (F9.4b to F9.4d); recovery on start for a dead helper is wired in F9.4c (the gate lets such a start proceed; the single-instance mutex still refuses it while a Setup runs).

### 30.14 F9.4a accepted with conditions (finding P2) and F9.4b delivered

**F9.4a accepted at `476c97c`, independent audit PASS WITH CONDITIONS.** Finding **P2**: `PinnedDir` opened its directory by path (only the last component was checked for a reparse point, so a junction in the *middle* of the path was followed) and then read, copied, renamed and deleted through path strings, so an ancestor could be swapped between the check and the use. Closed in F9.4b, before anything else, as follows.

**P2 fix (`update_helper/fsx.rs`).**
- `PinnedDir::open` walks the path from the volume root **one component at a time**; each component is opened *relative to the handle of its parent* (`NtCreateFile` with `RootDirectory`), as the link itself (`FILE_OPEN_REPARSE_POINT`), without delete sharing, and a reparse point on any component is refused (`Escaped`). Relative paths, `..` and `:` (stream names) are refused. All handles of the chain are kept, so no ancestor can be renamed or deleted while the directory is pinned.
- Every operation below it is handle-relative: read (`open_read`), hash, copy (`copy_in`), atomic write, rename (`NtSetInformationFile` rename on the open temp handle with `RootDirectory`), delete (disposition on the open handle), listing (`NtQueryDirectoryFile`), sub-directories (`create_subdir`, `open_subdir`, `remove_subdir`) and lock files (`open_lock_file`). No path string is resolved below the pinned directory any more; `backup.rs`, `lock.rs` and `engine.rs` use only these operations. The update folder stays pinned for the whole life of `update.lock`, so the path-based journal I/O of the frozen core runs under a pinned parent.
- Tests: real races (`engine/tests/race.rs`): an attacker thread tries to rename ancestors while 150 rounds of read, hash, copy, atomic write, list and delete run (0 successful swaps); an attacker swaps `real\b` for a junction to a decoy tree while the victim opens the path repeatedly (thousands of attempts, **0 landed in the decoy**; the decoy tree is byte-identical afterwards); a file name is swapped for a junction while it is read, copied and deleted (never followed); a junction in an *ancestor* component is refused; links are removed as links and their targets are untouched.
- **Cross-process hand-over tests (real processes, abrupt death):** a live application process holds the single-instance mutex and the helper process waits; killing the application with `TerminateProcess` releases the helper, which installs; an application started while Setup runs is refused; after the helper is killed mid-Setup a start soon after is still refused (grace) and a start long after asks for recovery; the owners of `update.lock` and `helper.lock` are killed and the system releases both locks; 14 rounds of application start versus hand-over show that the application either started before the hand-over (and the helper waited) or was refused, never both.

**F9.4b (all behind `NotReady`/empty anchors; `APP_UPDATES_ENABLED=false`, `InstallerAdapter::is_ready` stays false).**
- `setup_runner.rs`: `HeldInstaller` (installer opened read-only without write/delete sharing, SHA-256 computed through that handle, kept open until Setup ends); `InnoSetupRunner` runs the agreed switches only (`/SILENT /SUPPRESSMSGBOXES /NORESTART /NOCANCEL /SP- /LOG=`; no `/DIR`) in a **Job Object** with `KILL_ON_JOB_CLOSE`, created suspended and assigned before it runs, 10-minute timeout, whole tree terminated, a descendant that outlives Setup counts as not finished, exit code reported exactly. Verified against the **real** Inno installer built with an isolated identity (exit 0, uninstalled afterwards; ignored test `real_inno_setup_runs_inside_the_job_and_reports_its_exit_code`).
- `authorizer.rs`: `ProductionAuthorizer` re-checks the channel from the *installed* executable (`detect_installed`, because the helper runs from a copy), then the trust decision through the core (`TrustStore::current`, `verify_key_status`, `verify_manifest`, `evaluate_offer`, `authorize_artifact`, `verify_reader` over the held handle, `ensure_current` again), then that the held installer still hashes to what was verified. The signed documents are read from the staging folder next to the package (`<staged>.manifest`, `.manifest.sig`, `.status`, `.status.sig`); persisting them at download time is part of F9.4c. **Limitation:** the core's test anchors are `cfg(test)` of the frozen core, so an end-to-end run with real signatures cannot be built in the UI crate; the signature, replay and revocation logic is covered by the core's own tests, and this crate tests the order of the checks, the fail-closed paths and the empty production anchors.
- `engine.rs`: after Setup the exit code, `DisplayVersion` and the presence of the application executable are checked; the new version is started (`Relauncher`), the helper waits up to 30 s for its health report (`health-<tx>.json`, written by the new application through `report_health_in` only when the journal says `Installed` for exactly that version, timer 5 s after start) and ends the transaction (`Healthy`, backup, marker and counters removed); no report, an early exit or a failed start stops the new process, restores files, registry and shortcut from the backup and starts the old version again; a failed install is rolled back and the old version is started too; O7 (one verified-installer retry, fresh authorization, bounded) is unchanged and now also goes through the health check.
- `apply.rs`: `--apply-update --tx <id>` rebuilds everything from disk (journal, `InstallLocation`, held installer, trust store) and runs the engine; `prepare_helper_copy` copies the running executable into the update area by hash. Nothing launches it in this build.

**F9.4c (next, only after F9.4b is accepted):** the user-interface adapter, the helper hand-over (journal `Verified` with the signed documents), start-up recovery, cleanup of the helper copy and logs, `is_ready`.

### 30.15 F9.4b accepted and F9.4c delivered

**F9.4b accepted at `07afead`** (independent audit PASS WITH CONDITIONS; finding P2 closed; no new findings; all four CI gates green).

**F9.4c (all dormant: `APP_UPDATES_ENABLED=false`, `adapter::WINDOWS_ADAPTER_READY=false`, so `InstallerAdapter::is_ready` is false; production anchors empty; version 0.4.1; F9.2 core, F9.3 interface and the five tabs unchanged; no production key).**

1. **Wiring.** `CoreEngine::with_staging(policy)` (the Windows installer channel only) and `update_helper::windows_installer_adapter` replace `UnavailableInstaller` in `start_update_service`; every other channel is unchanged. The controller still starts nothing while the adapter is not ready.
2. **Signed documents.** The core verifies the offer from four documents but does not keep their bytes, and the helper must verify the same chain in its own process. `RecordingTransport` wraps the real transport and copies the bodies of exactly those four URLs while the core reads them (complete bodies only, bounded to 256 KiB each, a new check forgets the old ones, a stale reader cannot write); it makes no decision. `WindowsStaging` stores them next to the package as `<staged>.manifest`, `.manifest.sig`, `.status`, `.status.sig` (flat names inside `staging`, written atomically through the pinned folder) and `CoreEngine` passes the package the only name the journal allows (`expected_staged_name`), so a foreign file is never adopted. The helper's `CoreTrust` verifies these files against the compiled-in anchors; a replaced document fails the check.
3. **Hand-over AUM -> helper.** `StagingPolicy::begin` writes the journal (`Downloading`) under `update.lock` (an unfinished transaction gives `Busy`; a blocked retry `Blocked`; previous leftovers of a finished transaction are removed), `verified` stores the documents and advances to `Verified`, `failed` ends it (`Failed(Download|Verify)`; a user cancel leaves no trace and no retry delay). `WindowsInstallerAdapter::install`: `Engine::prepare` (fresh authorization of channel, TrustState, authorization and SHA-256 through the held handle, versions, backup, `Prepared`), `hand_over` (`WaitingForExit`), helper started from a hash-verified copy in the update folder (`--apply-update --tx`, detached, breakaway from the parent's job when allowed), then the application is asked to exit (`slint::quit_event_loop`), which releases the single-instance mutex. A failure at any step before the helper starts ends the transaction `Failed(Prepare)`, removes backup and staged files and reports `Reverted`.
4. **Exit before Setup / parallel start.** Unchanged from F9.4a/b: the helper writes `Installing` only under `update.lock` when the mutex is absent and the journal says `WaitingForExit`; a start during the transaction is refused by the start gate.
5. **Start-up recovery** (`startup::recover_at_start`, called after the single-instance mutex exists; nothing is touched or created without a journal): before the hand-over (`Downloading`/`Verified`/`Prepared`) nothing of the installation was changed, so the engine closes the transaction and the cleanup removes its files (`Downloading`/`Verified` are closed without comparing files, because no backup exists yet); `WaitingForExit`/`Installing`/`RollingBack` with a dead helper (the start gate's `NeedsRecovery`) and `Installed` for another version than the one running are handed to a new helper and the application exits; the helper waits for the mutex, recovers (restore, old version restarted; an installed version still inside its health window is started and waited for); a healthy new application ends an `Installed` transaction itself when no helper is alive (`report_health_in`); terminal transactions are cleaned up.
6. **Interface statuses.** The live stages come from the adapter only when they happen. A transaction that ended badly and was not shown yet is reported once at the next start (`Reverted`: previous version confirmed; `Unconfirmed`: broken recovery), recorded in `update-reported.json`.
7. **Tests.** `update_helper/integration.rs` (disposable tree, in-memory registry, real authorizer around a stand-in signature check): normal update from download to healthy; adapter not ready; authorization lost (revoked offer, changed channel, replaced signed document); helper cannot start; missing or foreign transaction; failed Setup (exit 5 and partial) rolled back, reported once and cleaned; no health report; helper dead after Setup (the new application finishes it); dead helper with another version running; application dead before the hand-over; broken recovery reported as unconfirmed; no journal; **crash injected at every numbered point of the helper (two Setup scripts) with restarts until the transaction ends in `Healthy` with the new files or `RolledBack`/`Failed` with files and registry exactly the old ones, user data identical and nothing left behind**. `staging.rs` (8), `update_service.rs` recording tests (4), engine tests (health ends the transaction without a live helper), and a cross-process test (`engine/tests/race.rs`): the adapter in the test process owns the mutex, a real helper process waits (journal `WaitingForExit`, files untouched) and installs after the mutex is closed.
8. **Not verified and not claimed:** see the state file (end-to-end signed verification, `CoreEngine::download` with a real signed offer, a real update of an installed application, real application exit on the tray application, UAC/Defender/SmartScreen/antivirus behaviour, real power loss; the interface may still show "Restarting" when the application cannot exit and the helper gives up after 60 s). **Ignored tests:** the two live-download tests (they contact github.com) and the real-installer test (`AUM_REAL_SETUP`).

### 30.16 F9.4c audit (PASS WITH CONDITIONS, one P2) and its fix

**Finding P2 (HEAD `83767b8`):** after the hand-over `install` returned at once with the stage `Restarting`. If the application did not exit, the helper gave up after 60 s (`Failed(Prepare)`), but nothing told the interface, which stayed in `Restarting` for good.

**Fix (no change to the interface, the design, the core or the guarantees of F9.2 to F9.4b).**
- After asking the application to exit, `WindowsInstallerAdapter::install` **waits for the helper's verdict in the journal** (`await_result`, bounded by `WaitPolicy::production`: the helper's 60 s exit wait plus 30 s; polling 250 ms; a helper that never takes `helper.lock` within the 20 s start grace is dead). A normal exit simply ends the process during the wait, as before.
- Only a **confirmed** state is reported: `RolledBack`, or `Failed` with nothing replaced, gives `Reverted`; a restore declared broken, a helper that died with the installation possibly replaced, or no verdict in time gives `Unconfirmed`; `Healthy` while this old process still runs is success confirmed by the helper (the exit is asked for again). The interface therefore always leaves `Restarting` for `Failed(Install, Reverted|Unconfirmed)` (the controller already did so for any error) and success is never shown without the helper's `Healthy`.
- A helper that never started (`WaitingForExit`, no helper lock after the grace) is closed with `Failed(Prepare)`, backup and staged files removed; the phase is re-checked under `update.lock`, so a helper that starts at that moment still wins the race (it writes `Installing` under the same lock). A transaction that is **still active** (helper hung or dead mid-Setup) stays in the journal, so no second update can begin (`Busy`) until the helper or the next start's recovery closes it; a closed one is not shown a second time at the next start.
- `Host::exit_wait` makes the helper's exit wait injectable for tests; the production value is unchanged (60 s).
- Tests (`integration.rs`, `update_service.rs`): normal exit with the helper's confirmed success; application that does not exit (helper gives up, `Reverted`, files and registry old, nothing left, outcome shown once); helper that never runs; helper killed mid-Setup (`Unconfirmed`, second update refused with `Busy`, next start recovers to the exact old state); helper that hangs (the wait is bounded by its own limit, not by the helper); restore declared broken (`Unconfirmed`, kept for the next start); controller never left in `Restarting` and free for a new operation.
- Still not claimed: the same items as in 30.15 (real tray application exit, real signed offer, UAC/antivirus, real power loss, DPI and macOS QA).

**F9.4d (next, only after F9.4c is accepted), as agreed in section 30.12:** native QA on a real Windows profile with the real AUM executables and the real Inno Setup (v0.5.0 test build updating to a test v0.5.1), killing Setup and failing the health check on purpose, DPI and screen-reader checks of the progress window; results in the state document. `is_ready` stays false until the owner decides.

### 30.17 F9.4c accepted and F9.4d (native QA) delivered

* **F9.4c accepted** by the owner at `1941ffd` (audit PASS WITH CONDITIONS, P2 closed at production-code level).
* **Hang regression test hardened.** `WaitPolicy` gained a `WaitClock` (`RealClock` in production, the production timeout is unchanged); the test now runs on a virtual clock and asserts the exact bound (90 s, 360 polls of 250 ms) independently of runner speed.
* **Native QA on an isolated lab** (full report with PASS / NOT TESTED per scenario: `docs/f9-4d-native-qa.md`; scripts: `packaging/windows/tests/native-qa/`; screenshots: `docs/qa/f9-4d/`). A disposable copy of the tracked tree is patched (identity `AUMLab`, versions 0.5.0 and 0.5.1, throw-away `test`-channel root key, local-folder transport, the two switches on) and built in release mode together with the real installer script and the real Inno Setup. The shipped source keeps `APP_UPDATES_ENABLED=false`, `WINDOWS_ADAPTER_READY=false`, empty production anchors, version 0.4.1; no production key was generated.
* **Observed:** the complete cycle through a real click (detect, download with progress, verify, backup, exit, Setup window, new version, health, settings kept) in about 20 s without UAC; rollback to a byte-identical old install after a locked file, a killed Setup, a killed helper (recovered at the next start) and a new version that never reports health; a hung helper keeps the transaction and a second start is refused; an application that cannot exit ends the transaction after the helper's bounded 60 s wait as a confirmed failure with nothing installed; interactive install, update and uninstall through the real wizard; the uninstall-guard harness 29 of 29.
* **Finding F-1 (P3):** a quit that was queued while the UI thread was blocked is executed after the helper has given up, so the application can end without an update and without relaunch. Not changed (application wiring of F9.4c); a conditional exit request is proposed in the report.
* **Not covered:** toast and tray item, `Restarting` / `Reverted` / `Unconfirmed` as interface text on a live run, DPI scaling, screen reader, antivirus and SmartScreen, OneDrive and non-ASCII profiles, power loss, other Setup languages, the real GitHub transport and TLS, MSIX, macOS.

## 31. F9.5 Windows Portable: audit and plan (plan only, no code)

F9.4 (Windows Installer) is **accepted at 55c9fa1** (independent audit PASS; 742 tests passed, 0 failed, 3 ignored; all 8 CI jobs green; F-1, F-3 and earlier findings closed). The audit of the existing Portable package, the zip dependency re-check (7.3.0 lies in the range of RUSTSEC-2026-0546), the positive channel definition, the rename-swap design, the interruption matrix, the sub-stages F9.5a to F9.5f with their acceptance gates, the test matrix and the decisions DP-1 to DP-8 are in [9-5-portable-plan.md](f9-5-portable-plan.md). Section 6.6 is superseded where the two differ (hidden .aum-update\<tx> instead of *.old, in-ZIP marker, helper target sidecar), once the owner approves the plan. No code, no version change (0.4.1), APP_UPDATES_ENABLED = false, installer adapter inactive, production anchors empty.
