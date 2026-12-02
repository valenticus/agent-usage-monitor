# feat/macos branch state

Milestone 1 builds the shared Rust workspace on macOS and restores Windows-specific regression coverage. The branch is based on `v0.3.0` (`ddf88741824f953154d99cdcd69b0006358ea6ae`). AUM uses one Core crate, one Slint application, one provider model, one settings schema, and shared localization. Native integration remains platform-specific.

## M3 · macOS Settings geometry

**Implemented in Milestone 1.** The shared Slint Settings view measures content and chooses a logical size. The macOS tests exercise content growth, layout stability, and scrolling with fixtures whose overflow does not depend on font widths. They use the Slint testing backend and do not verify actual on-screen window geometry.

**Current macOS limitations.** Screen work-area clamping and native DPI/display scaling integration are not implemented. The `center` parameter is unused on macOS. The monitor-fit timer remains Windows-only.

**Planned.** On macOS, resolve the active display and usable bounds, center the first Settings window within those bounds, and handle scale-factor changes when the window moves between displays. Verify that native resizing respects the content minimum and preserves a user-selected size. Test mixed-scale displays, changes in usable work area, and a window reopened after its original display disconnects.

## M4 · macOS application lifecycle

**Milestone 2 behavior (superseded by Milestone 5).** The initial macOS executable launch showed the shared usage window with a native frame and closing it quit the event loop. SIGTERM, SIGINT (Ctrl+C), and SIGHUP cancel the worker and queue an event-loop exit through the same asynchronous signal listener. Native Quit (Cmd+Q) joins that same worker before AppKit terminates the process. Closing the secondary Settings window leaves the usage window running.

The `--qa-isolated --empty` path remains debug-only. On macOS it opens Settings without starting providers or writing persistent data. Closing that Settings window exits the QA process.

Provider-side cleanup uses bounded async waits after signalling the dedicated process groups. The app joins the worker so it does not exit while the worker still owns provider processes. The join has no hard deadline. It still depends on the worker returning from synchronous OS calls such as process startup or filesystem I/O.

**Shutdown limits.** SIGKILL and process crashes can bypass cleanup. An unresponsive event loop can delay exit even after signal-driven worker cancellation, and native window or Quit events may not be dispatched. Cleanup covers descendants that stay in the dedicated process group. Descendants that move to a different group or session can survive.

**Milestone 5 replaces the standalone startup lifecycle with the background Menu Bar lifecycle described below.**

## macOS settings storage

The shared schema is stored in `~/Library/Application Support/Agent Usage Monitor/settings.json`. Alert state and user provider icons use the same application data folder. The parent directory is created when data is first saved. AUM uses an absolute home directory and has no current-directory, application-bundle, or temporary-directory fallback. If existing settings cannot be read, AUM preserves the file and explains that defaults are in use and changes cannot be saved during that session. Unavailable storage has its own message. A failed save keeps the previous settings and shows a retryable error.

Milestone 2 does not automatically migrate experimental data from the earlier macOS temporary-directory or `APPDATA` locations. A user who needs to retain an earlier valid configuration can copy it to the new location while AUM is closed and the destination has no settings file. Windows EXE/MSIX storage and migration rules continue to apply on Windows.

## M5 · Claude integration on macOS

**Implemented through Milestone 2.** The shared Claude usage and status-line parsing remain available. Optional macOS background CLI refresh retains its separate opt-in and cleans up its process group before reaping the leader. Non-reaping exit observation keeps the group ID reserved until cleanup, including on cancellation and timeout. The live bridge uses a Windows named pipe and remains unavailable on macOS, where its Settings controls are hidden.

**Planned.** Select and test a local, per-user macOS transport in Core, with a matching helper and clean listener shutdown. Keep Claude integration off by default. Require explicit user opt-in for the live listener and separate explicit consent for optional background CLI refresh. Provider enablement alone must never start the transport or enable background refresh. Keep opt-in state independent across macOS and the Windows EXE/MSIX distributions. Keep the official status-line JSON flow and leave the user's Claude configuration and credentials alone.

## M3 · Native macOS design system

One Rust workspace, one Core, one Slint application and the same Slint components; only the appearance backend is platform-specific (`macos_appearance.rs`, macOS only). The result is Slint controls coloured with real system colours, not AppKit controls.

### Colours (verified by tests and runtime)
Semantic `NSColor` values are resolved against the effective appearance with `performAsCurrentDrawingAppearance`, converted to sRGB with alpha preserved, and pushed to the shared Slint `Theme` as a `NativePalette`. No hardcoded macOS palette exists. Windows expressions are unchanged and used whenever no native palette is set.

| Token | NSColor |
|---|---|
| Window, sidebar | `windowBackgroundColor` |
| Cards | `controlBackgroundColor` |
| Fields | `textBackgroundColor` |
| Buttons | `controlColor` |
| Separators, borders | `separatorColor` |
| Text, headings and all status text (normal, warning, critical) | `labelColor` |
| Secondary and muted text, neutral (no data) status text | `secondaryLabelColor` |
| Disabled text | `disabledControlTextColor` |
| Quota track, switch off | `secondarySystemFillColor` |
| Hover, pressed | `quaternarySystemFillColor`, `tertiarySystemFillColor` |
| Selection, active navigation, list highlight | `selectedContentBackgroundColor` with `alternateSelectedControlTextColor` |
| Accent, switch on | `controlAccentColor` |
| Switch knob | `alternateSelectedControlTextColor` (the system label colour on accent) |
| Keyboard focus ring | `keyboardFocusIndicatorColor` |
| Popup shadow | `shadowColor` |
| Quota bars, status dots, legend (indicators only) | `systemGreenColor`, `systemOrangeColor`, `systemRedColor`, `systemGrayColor` |
| Status chips | the same colours at 16 % alpha (a transformation of a semantic colour) |

Status text is always the label colour because system orange and red are too faint for small text on a light background; the status colour stays on indicators, and the percentage also turns semibold at warning and critical so the state is not carried by colour alone. A test gives every palette field a distinct sentinel colour and requires every `Theme` colour token and level function to return one of them, so a token still resolving to a Windows literal fails. It verifies semantic token resolution only, not that every component binds the right token or that every rendered pixel is native. Disabled controls reduce opacity of the native colours (a transformation, not a palette). The brand mark (`AumMark`) keeps its fixed brand colours. Provider logos are images.

**Tray menu.** `TrayMenu` is created only under `cfg(windows)`; it and its `menu-*` tokens are unreachable on macOS and keep their Windows appearance. The native macOS Menu Bar is implemented in Milestone 5 below.

### Appearance model
Native Light and native Dark. The selector offers System, Light and Dark; System is an automatic preference that clears the `NSApp` appearance override, Light and Dark pin `NSAppearanceNameAqua` or `NSAppearanceNameDarkAqua` (which also restyles the native window frame). Classification uses AppKit matching (`bestMatchFromAppearancesWithNames:`), so Aqua and Dark Aqua and their accessibility variants are recognised. Graphite and Bluish Dark are not offered. The choice is stored in the optional `macos_appearance` field, never written on other platforms. A file without it migrates in memory: Graphite (the untouched default) follows the system, Light stays Light, Bluish Dark stays Dark; `theme_mode` is never rewritten.

### Change observation
No polling. Sources: key-value observing of `NSApplication.effectiveAppearance` (documented), `NSSystemColorsDidChangeNotification` (documented), `NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification` (documented), plus the undocumented distributed notifications `AppleInterfaceThemeChangedNotification` and `AppleColorPreferencesChangedNotification` as additional hints only; correctness does not depend on them. Each signal re-resolves immediately and once more after 400 ms, and repaints only if the resolved colours changed. `NSApp.setAppearance` is called only when the preference changes (assigning even an equal appearance makes `effectiveAppearance` notify and caused a feedback loop during development). The observation object removes every observer when it drops at the end of `main`.

### Keyboard focus
With native appearance every interactive control (navigation items, header buttons, buttons, switches, dropdowns) contains a `FocusScope`: reachable with Tab, activated with Space or Return, drawing a 3 px ring in `keyboardFocusIndicatorColor` outside the control. It sits below the `TouchArea`, so mouse clicks do not show the ring. Dropdowns open with Space or Return; the open list takes the keyboard (Up, Down, Return, Escape). The focus scopes exist only while native appearance is active, so the Windows element tree is unchanged (a test asserts that Tab reaches nothing without native appearance). There are no text inputs in the application.

### Typography
No font family is named on macOS. Slint falls back to its generic system UI family, which fontique maps to the CoreText "System Font", file `/System/Library/Fonts/SFNS.ttf` (San Francisco). Reading `NSFont.familyName` (".AppleSystemUIFont") is not a valid way to select the font: fontique cannot resolve that name, so the earlier approach only worked through the fallback. Evidence: a test shows the generic system UI family resolves to `SFNS` and that ".AppleSystemUIFont" is unknown; a debug probe (`--qa-snapshot` with `--qa-font-probe`) renders the Usage window with several families and the renderings for "", "System Font", ".AppleSystemUIFont" and a nonexistent family are byte-identical, while "Helvetica" and "Helvetica Neue" differ. The `SFNS.ttf` face is a variable font; that Slint applies its weight axis (500/600) was judged from screenshots only. Slint's second fallback is Helvetica, so a failure of the system family would silently show Helvetica; the test guards the first step. No Apple font file is bundled.

### Metrics
A shared type scale and shape/control tokens have macOS values (caption 11, title 20, card radius 10, compact controls) and the original literals elsewhere. The structure of Usage and Settings is unchanged (Milestone 4).

### Runtime verification (isolated profiles, mock/demo providers, macOS 15)
Verified: Light and Dark; live system Light/Dark switching of a running app (resolution log and repainted windows); explicit Light and Dark pinned while the system differs; legacy migration and explicit preference from settings files; the system accent colour is taken from AppKit (a red accent set in System Settings turned navigation and switches red at launch); the focus ring renders in the system focus colour; graceful shutdown on SIGTERM; no leftover processes. System preferences were restored afterwards.

### Limitations (not verified or not possible)
- A live accent colour change could not be reproduced: UI scripting of System Settings needs Accessibility permission for the automation host, which is not granted, and `defaults write` does not refresh AppKit's colour cache in a running process (checked with a plain Swift program). Notification delivery for the accent path is therefore not verified from the real system.
- Increase Contrast could not be toggled from the command line. In a plain Swift program the semantic colours resolved against the named high-contrast appearances were identical to the standard ones, so a visible contrast change cannot be shown; the application re-resolves on the accessibility display-options notification, and what AppKit returns then is outside the application's control.
- Keyboard use of the dropdown list and the focus ring were verified with the Slint testing backend and one screenshot; they were not driven with a physical keyboard.
- Screenshots come from Slint's own renderer (`--qa-snapshot`, debug builds), so they show the Slint content without the native title bar; full-window capture needs Screen Recording permission, which `screencapture` does not have here.
- Windows behaviour has not been verified on Windows.

### Manual QA still required (not independently verified)
The project owner reported successful manual QA of Milestone 3 (see status below). The items here were not independently verified by tooling and stay open as limitations unless the owner's QA is recorded against them separately:
- Live accent colour changes through System Settings.
- Increase Contrast (and Reduce Transparency).
- Physical keyboard navigation and activation, including the dropdown list.
- Variable system font weights (500 and 600 of `SFNS.ttf`).
- Full-window screenshots including the native title bar (needs Screen Recording permission for the capturing tool).

### Deferred
Structural redesign of Usage and Settings (section headers, density, layout) is Milestone 4. The native Menu Bar (monochrome template images) is a separate milestone.

### Milestone 3 status
Technically accepted. Independent Codex review: pass with conditions; all required implementation corrections are complete. The workspace passes `cargo test --workspace --locked` (259 tests) and the release build passes. The project owner confirmed successful manual QA. The current visual layout is transitional and is not approved as the final macOS design. Limitations that were not independently verified stay as listed above, including variable system font weight resolution (500 and 600 of `SFNS.ttf`, judged from screenshots only). Windows behaviour has not been verified on Windows by this work; Windows CI is the check.

## Milestone 4 · Mandatory design requirements
Milestone 4 (structural redesign of Usage and Settings) remains with Claude Code as primary designer and developer; Codex remains the independent technical reviewer. The project owner requires:

- One consistent visual design for both Light and Dark appearances: identical layout, component hierarchy, dimensions, spacing and corner radii. Light and Dark must look like the same application under different system appearances, not two different designs.
- Identical grouping and visibility of cards and sections. Cards are not removed in Dark while kept in Light.
- Consistent visual depth and surface hierarchy in both appearances. No excessively dark, recessed-looking cards against a lighter dark-mode window background; use subtle, coherent native macOS surfaces.
- Actual AppKit semantic system colours and appropriate native materials. No invented custom HEX or RGB palettes.
- A compact, understated, professional macOS appearance, using macOS Sequoia native applications as the visual reference.
- The existing Windows design is preserved completely.

## Milestone 4 · Native Settings and Usage redesign (implemented and accepted)

One Rust workspace, one Core, one Slint application; Windows layout, themes and geometry are unchanged (every macOS value is a `Theme`/`Typography` token whose non-native value is the original literal; a test pins the Windows values).

### Surfaces (one design, two appearances)
Measured against `windowBackgroundColor` (gray 236 Light, 50 Dark): `controlBackgroundColor` is +19 in Light and -20 in Dark, which is the recessed card the owner rejected. No single non-deprecated NSColor is raised in both appearances (`controlLightHighlightColor` was, but Apple deprecated it), so the card surface is `controlBackgroundColor` in Light and `systemFillColor` in Dark: +19 and +20, a step asserted by a test. Window and sidebar: `windowBackgroundColor`; fields and buttons: `secondarySystemFillColor` (a translucent fill over the card); popup lists: opaque `windowBackgroundColor`; separators `separatorColor`; cards have no border, radius 10. Settings keeps its grouped cards (as on Windows). Layout, hierarchy and dimensions do not depend on the appearance (test `layout_is_identical_in_light_and_dark`).

### Settings (all three pages)
Window width 720 and sidebar 200, as on Windows (minimum 560); compact 28 pt navigation rows; page padding 24/20; group gap 16; rows 40/44; 24 pt dropdowns, 22 pt buttons; sentence-case group headings in the body size; native window title is the page name; the About links stack full-width (long translations do not fit side by side); the notifications description names macOS instead of Windows. No setting was removed. Settings that exist but do nothing on macOS yet (notifications, launch at login, bridge) are unchanged from Milestone 2.

### Usage (revised after owner feedback)
### Native window surface (implemented and independently reviewed)
**Problem.** A native macOS window is not filled with the flat `windowBackgroundColor`; it shows the `windowBackground` material. Measured on this machine (macOS 15.8.1, built-in Color LCD display, Reduce Transparency on) with an own-process window capture: native window 246 (Light) / 40 (Dark); flat `windowBackgroundColor` 236 / 50. AUM was about 10 levels off in both appearances, and every translucent fill was composited over the wrong base.

**Mechanism.** `sample_window_surface` renders an `NSVisualEffectView` (`.windowBackground`, behind-window, active) in an off-screen, never-ordered-in `NSWindow` with the resolved appearance, via the public `cacheDisplay`. `surface_from_bitmap` then converts the bitmap to sRGB with `bitmapImageRepByConvertingToColorSpace:renderingIntent:` and reads it. The result replaces the window, sidebar and popup colours; all other tokens are unchanged. No RGB value is hardcoded. It runs on the main thread inside `resolve` (startup, appearance, accessibility and system-colour notifications, the settle refresh); there is no polling. About 7 ms per run, one 16x16 bitmap.

**Colour-space contract (verified).**
1. The `cacheDisplay` bitmap is created in the sampling window's colour space (`NSWindow.colorSpace`, the display's space by default), reported by `NSBitmapImageRep.colorSpace`. Its bytes are numbers in that space, not sRGB. Same material, Dark: 40 in sRGB, Display P3 and the display space; 44 in Adobe RGB; 30 in Generic RGB. Light: 244 in Generic RGB, 246 elsewhere. Raw bytes are therefore not portable, and the first version of this change (raw bytes) was wrong in general.
2. Slint's software renderer hands 8-bit values to softbuffer 0.4.8, which presents them as a `DeviceRGB` image (BGRX, alpha ignored; `softbuffer/src/backends/cg.rs`). AppKit treats DeviceRGB as sRGB: converting a bitmap to `NSColorSpace.deviceRGB` returns sRGB-tagged data, and on this display DeviceRGB- and sRGB-tagged images, grey and saturated (accent), are displayed identically. So the colour Slint needs is the sample in sRGB, which is what the explicit conversion produces (the same space as every other token).
3. `NSBitmapImageRep.colorAtX:y:` is not used: it returns a Generic RGB colour, and converting that to sRGB gives 248 / 53 instead of 246 / 40 (a regression test pins this).
4. Layout handling: 8-bit chunky RGB or RGBA, red-green-blue order, alpha first or last, premultiplied or not. Anything else (16-bit, float, planar, non-RGB colour model, inconsistent sizes), a translucent sample, a non-uniform sample (every pixel of every row is compared with the centre pixel, within 2 levels, alpha included; row padding is not read; stride and size arithmetic is overflow-checked), or a conversion that is not sRGB-tagged is rejected.

**Verified.** Sampling window pinned to default, sRGB, Display P3, Adobe RGB, Generic RGB and Device RGB (per-window, no preference changed), Light and Dark: the sRGB result is 246 / 40 in every case and equals the native window capture (probe and `--qa-surface-probe`, result `ok`). A flat sRGB/DeviceRGB image of 246 / 40 captures identically to the native window. Visible result is unchanged from the approved appearance (246 / 40).

**Supported assumptions.** DeviceRGB is displayed as sRGB (AppKit's own behaviour, verified on this display only). Window colour space is per-window and was varied only that way.

**Fallback.** Any rejection keeps the semantic `windowBackgroundColor` for the three surfaces and logs `APPEARANCE: window surface sample rejected (reason)`. Fallback is covered by tests for every rejection reason.

**Not verified.** Any display other than this built-in Color LCD (external sRGB, Display P3, HDR, other profiles): the conversion is profile-aware by construction but has no measured evidence here. Non-grey materials. Reduce Transparency disabled (the real window is then translucent and wallpaper-tinted; changing the setting was out of scope; the sample is accepted only if opaque and uniform).

**No translucency, no tinting.** The result is a static opaque colour. AUM does not show wallpaper tinting or native translucency: the Slint software renderer is opaque (softbuffer discards alpha) and neither Slint nor softbuffer is patched. The sample is refreshed when appearance, system colours or accessibility options change.

**Tests.** Unit tests build synthetic `NSBitmapImageRep`s and exercise the real extraction and conversion: channel order (distinct channels), alpha first/last, premultiplied/non-premultiplied, no-alpha, translucent rejection, 16-bit/float/planar rejection, grey and CMYK colour-model rejection, non-uniform rejection (a differing pixel at edges, corners and next to the centre, a translucent stray pixel, a within-tolerance difference accepted), row-stride and padding handling, conversion from sRGB, Display P3, Adobe RGB and Generic RGB checked against AppKit's own conversion, the `colorAtX:y:` regression, and semantic fallback for every rejection reason in both appearances. The AppKit-window part (main thread) is covered by the debug-only `--qa-surface-probe` run described above, which uses the real sampler.

**Compositing.** Light cards (`controlBackgroundColor`, white) are +9 over the 246 base (was +19 over 236), as in native grouped content; Dark cards (`systemFillColor` over 40) stay raised. A test asserts both stay raised over a material-like base. Layout, dimensions and typography are unchanged.

The first Milestone 4 design (one raised card per provider, a squarer 400 pt window) was rejected: too square, nested surfaces, lost identity. The Usage window is again the original AUM v0.3.0 flyout: the same cardless layout on one window surface, 440 pt wide with the same height formula (about 1.8:1), providers separated by one `separatorColor` line, the original header hierarchy (provider mark, name, status dot and text; two quota rows with label, bar, percentage and reset time). Only colours (AppKit), the system font and the focus ring differ. The 440 pt width and the height are asserted equal to the Windows values by a test. `ProviderSection` is the reusable block for the future Menu Bar flyout.

### Verification and limits
Verified: tests (278: 40 + 3 + 235), release build, keyboard focus order and appearance switching (Milestone 3 mechanisms unchanged), identical Light/Dark layouts, Light and Dark screenshots of the Usage window and all three pages. Not verified: native window frames and title bars in screenshots (Screen Recording permission), physical keyboard use, Windows rendering. The About page still defines the common window height, so General has empty space below its content. "In the tray" copy on the About page still describes Windows; it changes with the Menu Bar milestone.

## Approved macOS design direction

- Exactly two visual appearances, native macOS Light and Dark; System is an automatic preference, not a third theme. Implemented in Milestone 3.
- Semantic `NSColor` values resolved against the effective appearance, no custom HEX or RGB palettes, system accent colour, native typography, reaction to appearance changes. Implemented in Milestone 3 as described above.
- Future Menu Bar icons must be monochrome native template images. Menu Bar work remains a separate milestone.
- Preserve all existing Windows themes and Windows visual behavior. Retain one shared Rust Core and Slint application.
- Full structural macOS redesign of Usage and Settings is Milestone 4. Finder-launched CLI discovery remains a known follow-up.

## Milestone 5 · Windows-parity native Menu Bar (implementation in progress)

The macOS backend uses one AppKit `NSStatusItem` and one monochrome template image generated from the existing two-column tray geometry. `UiSnapshot::tray_values` remains authoritative for the four provider-enabled combinations. Fresh fill, track, stale fill, and unavailable track use alpha levels in a black template image, allowing AppKit to supply the native foreground color. The 48 px source is rendered at 16 pt for Retina displays and image updates are skipped when quota values or warning thresholds have not changed.

macOS keeps two independent instances of the shared Slint `MainWindow`: a pinned full window and a compact hover preview. They share the provider snapshot, settings, localization, and UI components. AppKit tracking areas start the existing parity intervals (400 ms hover, 2 s leave); Slint single-shot timers implement the refresh hold and timeout without pointer polling. A native context menu uses the shared localized Open, Refresh, Settings, Exit order. Window close hides the relevant window. The application uses accessory activation policy and starts without a visible Usage window; graceful quit returns through the existing Slint shutdown path. A process-lifetime per-user `flock` guard prevents duplicate instances. NSWorkspace's public wake notification schedules the existing 10 s resume refresh delay.

Slint/Winit creates the preview's native window only after entering the event loop. The app realizes this shared preview off-screen at zero opacity and leaves it shown as a hidden host, which retains Slint's event loop in background mode. Its position and opacity change only while the shared flyout is presented. AppKit hover tracking attaches after Slint's asynchronous Winit-window future resolves; it does not depend on a startup-time raw handle being available.

**Verified by source and tests:** shared provider-column mapping for all four enablement combinations; renderer geometry and bottom-up minimum fill at 16/20/24/32/48 px; fresh, stale, unavailable and zero-quota masks; negative-origin AppKit-to-top-left geometry conversion; main and preview state independence; and lock ownership/release plus symlink rejection. `cargo fmt --check`, `cargo check --workspace --all-targets --locked`, `cargo test --workspace --locked` (40 Core + 3 bridge + 241 UI = 284 passed, 0 failed), and `cargo build --release -p agent-usage-monitor-ui --locked` succeed on the development Mac. `git diff --check` passes.

**Verified in a release runtime:** `--demo` launched without live provider requests and remained running for at least 1 minute 48 seconds after the initial hidden preview realization. The startup log contained no Menu Bar initialization or preview-tracking error. PID 78369 showed 0.0% CPU in five 2-second `ps` samples. RSS grew from 93,080 KiB at 45 seconds to 102,200 KiB at 1 minute 39 seconds, then stayed stable across five 2-second samples. This checks process persistence and idle resource use only; the computer-use capture did not expose the accessory status item, so its on-screen visibility, icon rendering and user interactions are not yet runtime-verified.

**Windows preservation:** Windows keeps its existing Win32 tray, notification, positioning, timer, and menu implementations behind their existing platform gates. The shared RGBA tray renderer retains its existing output for all prior sizes; size 48 and alpha-mask rendering are used only by the macOS backend. Windows runtime and CI verification remain pending for this Milestone 5 change.

**Owner/independent review next:** inspect the already-running release `--demo` process. Test left single/double click, right click, hover pointer transitions, Settings close, Exit/Cmd+Q, Light/Dark appearance, and available displays. Do not treat untested display arrangements as verified. Windows CI/runtime verification also remains pending; no commit or push has been made.

## Milestone 5 owner QA remediation (in progress)

The remediation adds clipped AppKit backing layers to both shared Slint window surfaces. A 12 pt `CALayer` corner radius with `masksToBounds` clips the rendered content; the host `NSWindow` is non-opaque with a clear background and retains its native shadow. This is native rounded clipping, not a second renderer or a promise of native material/translucency. Physical on-screen confirmation is pending.

Hover remains event-driven and keeps the 400 ms enter, 2 s leave, 5 s refresh hold and 60 s refresh timeout. The hover controller now refuses to show while the native menu is open or the main window is foreground, and retries when the main window loses focus while the pointer is still over the status item. Menu close rechecks pointer position against the status-item screen rect. `AUM_TRACE_MENU_BAR=1` enables event diagnostics; without it, these traces are silent. No pointer polling was added.

Historical implementation note: the initial Menu Bar renderer exposed Compact, Balanced and Roomy comparison variants. This experiment is superseded by the finalization record below; only the owner-approved B2 geometry remains in source and is used in every macOS build.

Right-click and Control-click on the status item use an event monitor to open the existing localized native menu. Plain left click is not assigned an action; the two-click recognizer remains the Open action. Menu opening dismisses the preview, and menu close reconciles pointer state. The menu titles continue to come from shared localization in Open, Refresh limits, Settings, Exit order.

**Validation of remediation:** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `cargo test --workspace --locked --offline`, `cargo build --release -p agent-usage-monitor-ui --locked --offline`, and `git diff --check` pass. The workspace test run reports 40 Core + 3 bridge + 244 UI = 287 passed, 0 failed. UI check warnings remain the existing macOS dead-code warnings for Windows-only paths; no warnings are suppressed. Unit coverage includes menu-click classification, hover suppression, exact English menu order, and all icon variant bounds/alpha semantics. Windows runtime and CI are not verified for this uncommitted change.

**Earlier release runtime startup/idle check (superseded by the second owner QA section below):** the demo process (PID 78369) was verified and stopped; the later run used PID 80113. The checks confirmed process persistence and idle resource use only. The computer-use surface did not expose the accessory status item or a usable app-specific accessibility target, so native hover/click/menu interactions remained unverified at that stage.

## Milestone 5 second owner QA remediation (in progress)

**Confirmed code-level geometry defects:** the earlier hit test passed `NSStatusBarButton.frame` (superview coordinates) to `NSWindow.convertRectToScreen` (window coordinates). Also, the status item is hosted by a special off-screen `NSWindow`; its reported frame `(0,-24,32,24)` is not an ordinary screen origin, so standard window-to-screen conversion yielded an off-screen rectangle. The full button bounds are now converted through the view hierarchy, then mapped using the status host's offset from the display's top edge. The inverse mapping is used for screen-pointer hit testing and diagnostics. Pure tests cover the observed host geometry and a display with a negative horizontal origin. The relationship to the reported physical left/right symptom remains a hypothesis until native interaction logs are collected.

`AUM_TRACE_MENU_BAR=1` logs status-item length, button frame/bounds/visible rect, converted screen and window bounds, display frame and backing scale, image point/pixel dimensions and scaling, tracking-area rect/options, pointer screen and button-local coordinates, native click dispatch and hit result, menu presentation attempts, tracking callbacks, and hover timer/suppression transitions. The tracking area uses the button's explicit full `bounds` with `MouseEnteredAndExited | ActiveAlways`; it avoids `InVisibleRect`, which returned an expanded visible rect on this machine. Right/control-click hit testing uses event-window local coordinates when possible and maps the screen pointer through the status host geometry as a fallback. One tracking area and one native button cover the icon, columns, gap, and button padding.

Historical implementation note: a framed prototype and multiple bar dimensions were temporarily available during QA. They were removed during finalization; production and demo now share the single approved B2 mask without an outer frame.

**Automated validation (verified):** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `cargo test --workspace --locked --offline`, `cargo build --release -p agent-usage-monitor-ui --locked --offline`, and `git diff --check` all pass. Tests: 40 Core + 3 bridge + 246 UI = 289 passed, 0 failed. The check reports 81 app-binary and 35 test-binary warnings, primarily existing Windows-path dead code in this macOS build; warning suppression was not added. The new status-host coordinate test passes. No Windows CI/runtime run was performed.

**Earlier release startup observation (superseded):** PID 81827's startup trace reported a computed rectangle `(8,1027,16,22)` from the status-button host window. The follow-up owner interaction log showed that x=8 was not the actual visible status-item location; this inferred global rectangle was invalid. PID 81827 was verified and stopped before the next instrumented build. Its evidence is preserved at `/tmp/aum-m5-owner-qa-second-preserved.log`.

## Milestone 5 native interaction regression remediation (owner QA follow-up)

**Prior physical QA log preserved:** `/tmp/aum-m5-owner-qa-second.log` was copied to `/tmp/aum-m5-owner-qa-second-preserved.log` before restarting the demo. It records passing right-clicks and Control-click, but failed hover and double-click reports.

**Confirmed hover/placement defect:** native `mouseEntered` callbacks and 400 ms timers fired, and the previous log says “hover delay elapsed; showing preview.” The recorded button host had `window_frame=(0,-24,32,24)` while native pointer samples during icon interaction were near x=1200. The old computed screen anchor was x=8, derived from the host window; it was not the visible system status item's global location. Consequently the requested preview and full window were placed far from the status icon. The local Y values computed by the old screen-to-button inverse were also around 1,050–1,080, outside button bounds 0–22; native events themselves still delivered in-window coordinates and right-click hit tests passed. AppKit documents `NSEvent.mouseLocation` as screen coordinates and `NSWindow.mouseLocationOutsideOfEventStream` as window-base coordinates; the former is now captured on native status-item entry/click and converted for window placement, while event eligibility remains in the event window's own coordinates. The host frame is no longer treated as the visible item's global frame.

**Context-menu lifecycle defect:** the preserved log contains “context-menu presentation attempted/returned” but no `menuWillOpen`/`menuDidClose` traces. The old hover state therefore had no observed delegate transition around the native popup. The popup call is now bracketed directly with the existing menu-open and menu-close actions; after its synchronous tracking loop returns, hover resumes from the status button's native enter/exit state. The 400 ms enter and 2 s leave delays are unchanged.

**Double-click evidence and correction:** the old log reports generic “Open action dispatched” events, but it does not record `NSEvent.type`, `clickCount`, or whether Open came from a menu command versus the double-click recognizer. It cannot prove the number of clicks received. The recognizer already required two clicks and its action was not gated by the failing context-menu hit test; the same invalid x=8 anchor explains why an opened window could appear far from the icon. The action now has a distinct double-click trace label, and native mouse-down logging records event type, click count, same-window status, and button-local coordinates. The two-click threshold remains exactly two; a single click remains inert.

**After-main-close evidence:** the previous log records suppression while `main_active=true`, as intended, but contains no focus-loss/close trace to show whether the application reevaluated hover after the main window closed. The focus-loss callback now logs its reevaluation. Native enter after close remains the normal event path; no polling or timing changes were added.

**Regression tests:** the anchor test uses the observed pointer coordinate near x=1200 and verifies the calculated anchor follows that point rather than the host x=0; a negative-origin coordinate case is retained. The button hit-test regression still covers both quota columns, gap, and padding. A test pins the double-click recognizer requirement to two clicks. Manual post-fix hover, double-click, main-close, and menu-dismissal verification is still required; no physical success is claimed here.

**Current follow-up validation (verified):** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `cargo test --workspace --locked --offline`, `cargo build --release -p agent-usage-monitor-ui --locked --offline`, and `git diff --check` pass. Tests: 40 Core + 3 bridge + 247 UI = 290 passed, 0 failed. The check emitted 81 app-binary and 35 test-binary warnings, primarily existing Windows-only dead code in this macOS build; the release build emitted the app-binary warning set. No warning suppression was added. The previous instrumented release demo PID 81827 was verified and stopped with SIGTERM. Corrected isolated `--demo` PID 83177 is running with `AUM_TRACE_MENU_BAR=1`; its new log is `/tmp/aum-m5-owner-qa-regression.log`. Startup is clean and its geometry line labels the launch-time cursor as a pointer sample, not the status-item's position. No physical post-fix hover/click/menu verification has yet been performed. Await owner QA before further review; Windows CI/runtime was not run.

## Milestone 5 audit-driven native remediation (in progress)

The audit confirmed that the compact preview's AppKit window stayed at level 0 and could be covered by the active app. The preview role now resolves its `NSWindow` through the retained native view and applies AppKit's `NSStatusWindowLevel` (25) while the compact preview is presented. Every style sync reads the live level again, so a Winit reset is repaired on the next UI tick; the show path also syncs after presenting. The main and Settings windows are not raised. The preview uses `FullScreenAuxiliary` while raised and returns to `Default` at normal level when its state is hidden. `CanJoinAllSpaces` is intentionally not set: a transient hover should remain scoped to the current Space. Actual full-screen Space behavior remains a manual QA item.

The old owner trace and AppKit probe establish the status host after AppKit placement as `(1193,1026,32,24)` in AppKit screen coordinates. It converts to stable top-left logical bounds `(1193,0)-(1225,24)`, including the native 8 pt side padding; no pointer coordinate is used as the flyout anchor. The initial unplaced `(0,-24,32,24)` frame is rejected because it does not intersect an active screen. The previous pointer-anchor trace showed the preview shift as the pointer moved; that code has been removed. Scale is taken from the status host's screen and existing screen clamping remains in the flyout.

**Historical click design (superseded by the M6.2 correction below):** right/control click and double-left click were initially routed through a local AppKit mouse-up event monitor. The probe later confirmed that `NSStatusBarButton` tracking consumes left mouse-up before the local monitor receives it, making that design unreliable for Open. The current implementation monitors left mouse-down for Open and retains right mouse-up for context-menu behavior. The full status-host content view remains the hit-test target: preserved owner events show clicks at x≈24 and x≈30, outside the button's 16 pt bounds, while the host content is 32 pt wide. The native status host tracking area uses `MouseEnteredAndExited | ActiveAlways | InVisibleRect` on the host content view. Menu close samples fresh `NSEvent.mouseLocation`, checks it against the current host window frame, and cancels stale show/hide callbacks before resuming the hover state machine. An active refresh timer is preserved if Refresh was selected from the menu.

All `AUM_TRACE_MENU_BAR=1` events now share a monotonic elapsed timestamp. Diagnostics include validated host geometry, tracking callbacks/options, native mouse event type/count/modifiers and full-host hit status, menu transitions and dismissal pointer, hover timers/suppression, flyout anchor/scale/placement, and native preview level/visibility when applied.

The existing isolated release demo PID 83177 was identity-checked, its log was copied to `/tmp/aum-m5-owner-qa-regression-preserved.log`, and it was stopped with SIGTERM before rebuilding. Existing QA logs and `/tmp/aum-audit/` probes remain unchanged. Current source validation: formatting, `cargo check --workspace --all-targets --locked --offline`, and workspace tests pass; the test totals remain 40 Core + 3 bridge + 247 UI = 290. The release build and fresh instrumented demo will be recorded after the final-source rebuild. Actual post-fix hover/click and stacking verification is still pending; Windows CI/runtime is not available in this macOS session.

## Final audit validation — 2026-12-01

The audit-driven remediation is implemented in the working tree; no commit or push was made. Formatting (`cargo fmt --all -- --check`), the locked offline workspace check (`cargo check --workspace --all-targets --locked --offline`), the locked offline workspace tests (`cargo test --workspace --locked --offline`), the release UI build (`cargo build --release -p agent-usage-monitor-ui --locked --offline`), and `git diff --check` pass. The final test run reported 40 Core tests, 3 bridge tests, and 247 UI tests: 290 passed, 0 failed. The workspace check emitted 81 app-target and 35 test-target warnings, primarily Windows-only code unused on macOS; no global suppression was added. The release build had already completed successfully from the current source after the hover timer cleanup.

The corrected isolated release `--demo` app is running for owner QA with deterministic mock provider data and `AUM_TRACE_MENU_BAR=1`; current PID is 84918 and output is tee'd to `/tmp/aum-m5-audit-remediation.log`. SIGINT shutdown of the prior managed demo was observed with exit code 0 and `SHUTDOWN: SIGINT`. Startup diagnostics confirm that the initial unplaced status host frame `(0,-24,32,24)` is rejected as an anchor. Automated UI pointer placement did not produce a hover trace or visible preview, so post-fix hover, full-host click dispatch, context-menu dismissal, preview level/CGWindow stacking, and active/maximized foreground-app behavior remain unverified pending owner interaction. Existing owner logs and probe files were preserved.

The current native session is a single 1680×1050 logical display at 2× backing scale. Negative-origin and host-padding geometry are covered by unit tests, but multiple physical displays, fullscreen Spaces, menu-bar auto-hide/limited space, and Retina scaling on another display still require manual native QA. Windows behavior is guarded by platform cfg and unit coverage, but Windows CI/runtime has not been rerun in this remediation.

Next: owner should exercise the running demo's host hover, inert single-left, double-left open, right/control-click menu, refresh action, menu-dismiss pointer transition, and preview stacking while a foreground app is active or maximized; return diagnostics before further changes.

## Milestone 5 finalization (owner approval recorded; independent review pending)

### Final Menu Bar icon

The owner approved B2. It is now the sole macOS Menu Bar icon in both normal and demo launches. The monochrome AppKit template mask is 48×48 px at 3× for a 16×16 pt canvas. It contains two centered columns, each 14×30 px, separated by 5 px, with 3 px corner radii and 4×4 antialias coverage. There is no frame. The A/B/C/B2 selection enum and demo-only icon selection environment variable have been removed. One fixed renderer serves normal and demo macOS launches. Windows retains its original RGBA tray renderer and supported sizes (16/20/24/32 px); the experimental generic monochrome conversion helper was removed.

Quota remains bottom-up and preserves fresh, stale, unavailable, zero/exhausted, and missing values. The fractional one-pixel cap regression test remains, covering the float-bound inversion found on the initial B2 demo launch. The production renderer no longer accepts a variant parameter, so a demo cannot silently select a different icon.

### Accepted native behavior and owner QA

The owner reports all 10 manual native functional checks passed. The preserved trace `/tmp/aum-m5-audit-remediation.log` directly records the placed status-host anchor `(1193,0)-(1225,24)`, repeated stable preview placement `(1978,74)` at 2×, visible AppKit preview level 25 and reset to normal level when hidden, status-host hover entry/exit, and context-menu open/close with fresh pointer-state sampling. Right-click hit testing is recorded over the complete host. Native interaction diagnostics remain available through `AUM_TRACE_MENU_BAR=1`.

Approved behavior remains event-driven 400 ms hover entry, 2 s leave delay, 5 s refresh hold and 60 s refresh timeout; non-activating preview; native preview stacking; 32×24 pt host interaction area; single-left inert, double-left opens and right/Control-click opens the localized menu; independent main and preview windows; background lifecycle; single-instance lock; and graceful shutdown. These behaviors were not changed during icon finalization.

### Independent audit findings and resolution

The audit-driven corrections are retained: flyout anchoring uses the placed status host rather than the pointer or the host window's off-screen initial frame; hit testing covers the full native status host including padding; menu dismissal reconciles fresh pointer state; preview stacking applies the AppKit status-window level only to the transient preview; and rounded clipping is applied to the existing Slint-backed windows. Event timestamps and interaction transitions remain available through the trace setting. The owner reports all 10 manual functional checks passed after these corrections. Hardware-specific multi-display/fullscreen/auto-hide combinations remain unverified as noted below.

### Settings dropdown appearance

No color change was made. The Slint Settings dropdown uses AppKit-derived `windowBackgroundColor` / sampled window surface, while grouped cards use raised semantic AppKit colors (`controlBackgroundColor` in Light and `systemFillColor` in Dark). Selection and hover use AppKit-derived tokens. Tests verify the popup and card tokens remain distinct in both appearances. The darker popup is intentional semantic surface hierarchy; the native Menu Bar context menu is unrelated.

### Final validation and resources

**Verified 2026-12-01 on macOS:** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `cargo test --workspace --locked --offline`, `cargo build --release -p agent-usage-monitor-ui --locked --offline`, and `git diff --check` all pass. The workspace run reported 40 Core + 3 bridge + 248 UI tests: **291 passed, 0 failed** (plus 0 doc tests). The check emitted 80 app-binary warnings and 35 test-binary warnings, primarily existing Windows-path dead code in this macOS build. The release build emitted the app-binary warning set. No warning suppression was added.

Final release demo is running as PID **88493**, launched with `--demo` and `AUM_TRACE_MENU_BAR=1`; no icon-selection environment variable was set. The previous visual-polish demo was identity-checked as stopped before launch. The deterministic demo path does not issue real provider requests, and Claude bridge remains disabled. Five two-second idle `ps` samples reported **0.0% CPU** and **92,092 KiB RSS** each. The startup trace confirms the native 16 pt item uses a 48×48 bitmap at 2× display backing scale; it is logged at `/tmp/aum-m5-finalization.log`. Earlier successful QA logs were preserved unchanged, including `/tmp/aum-m5-audit-remediation.log`.

### Compatibility and remaining limitations

Windows tray rendering, themes, appearance, and interactions remain on their existing Windows code paths; the Windows renderer's accepted sizes were explicitly restored to 16/20/24/32 px. No Windows-specific behavior change was intended. **Windows CI is pending** and no Windows runtime verification is claimed. The owner previously reported all 10 native functional QA checks passed; the freshly launched release demo remains available for final visual inspection. Multi-display combinations, fullscreen Spaces, menu-bar auto-hide/limited space, and other Retina display profiles remain hardware QA limitations. Independent Claude review is next. No commit or push has been made; Milestone 6 has not started.

## Milestone 5 final audit remediation — 2026-12-01

### Audit corrections

- **M-1, Windows topmost fade-out:** `native_style` uses `visible && preview` on Windows, so a preview remains topmost while its mode is already `Hidden` but its fade-out window remains visible. It drops topmost when hidden. macOS retains the mode-aware predicate; its realized, invisible off-screen preview host returns to the normal AppKit window level. The regression test now pins both platform outcomes. The Windows path was source-reviewed and covered by cfg-specific tests, but Windows CI/runtime has not been run here.
- **M-2, dynamic preview tracking:** the preview's AppKit `NSTrackingArea` now uses `InVisibleRect`, which tracks the view's current visible bounds as Slint content resizes. Status-item tracking retains its previous `InVisibleRect` behavior, and the menu manager still retains/removes the tracking area and view on teardown. Unit tests pin the dynamic-area options and fixed-area behavior. Physical pointer movement into newly expanded preview content remains native QA.
- **M-3, screen origin:** AppKit-to-Winit Y conversion now uses the first entry in `NSScreen.screens()` as the primary-display reference; it no longer uses `mainScreen`, which follows the key window. Empty screen lists return `None` instead of guessing. Tests cover a primary screen differing from the active screen, unequal display heights, negative X origin, and displays vertically above/below the primary. Conversion remains in global logical points before the existing flyout scale conversion. Mixed-DPI cross-display placement assumes the flyout remains anchored to the status item's display; this has not been verified on physical mixed-scale displays.

### Selected Low findings

- **L-1:** warning and critical thresholds were removed from the monochrome icon cache key and renderer call; neither affects the template output.
- **L-2:** identical renderer failures are logged once per input key. Failed results are not entered in the success cache, so each later update still retries; a successful render clears the error key.
- **L-6:** deterministic tests now exercise the production hover timing/state helpers: 400 ms enter, 2 s leave, 5 s post-refresh hold, 60 s refresh timeout, menu open/dismissal, stale callback suppression, and foreground-window suppression. Timings and interaction semantics were not changed.
- **L-3 (deferred):** native trace-string formatting allocates unnecessarily when `AUM_TRACE_MENU_BAR` is disabled.
- **L-4 (deferred):** partially filled column edges have a minor alpha-compositing difference.
- **L-5 (resolved in M6.2 click delivery correction):** the Open action now requires exactly `clickCount == 2`; a third click no longer dispatches Open again.
- **L-7 (deferred):** when `TMPDIR` is unset, the fallback lock-file directory is `/tmp`, which carries a potential denial-of-service risk.

### Validation and native QA

Verified on macOS: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `cargo test --workspace --locked --offline`, `cargo build --release -p agent-usage-monitor-ui --locked --offline`, and `git diff --check` pass. Tests: **40 Core + 3 bridge + 256 UI = 299 passed, 0 failed** (0 doc tests). The check emitted 80 app-target and 35 test-target warnings, mainly existing Windows-only dead code in this macOS build; release emitted the app-target warnings. No warnings were suppressed.

The previous demo PID 88493 was verified by its exact command line and exited after SIGTERM before replacement. The corrected B2 release demo is running as PID **89875** with `--demo` and `AUM_TRACE_MENU_BAR=1`; it makes no real provider requests and the Claude bridge remains off. Its startup trace is `/tmp/aum-m5-audit-remediation-final.log`. Five two-second idle samples showed 0.0% CPU and 93,096 KiB RSS. Earlier successful QA logs remain preserved.

The final independent audit verdict is **PASS**; all mandatory findings are resolved. Workspace tests passed **299/299**, including **256/256 UI tests**. The owner reports native functional QA **10/10**, and the final B2 icon is approved. No physical multi-display or mixed-DPI verification is claimed. Fullscreen Spaces, menu-bar auto-hide/limited space, and other Retina display profiles remain native QA limitations. Windows CI/runtime compatibility has not been verified by this macOS run; CI should provide the Windows check after push. No commit or push was made before this acceptance step; Milestone 6 has not started.

## Milestone 6.1 · Provider and discovery audit

The accepted audit confirmed that Codex already has one shared implementation in Core: `CodexRateLimitProvider`, the app-server JSON-RPC client, shared snapshots/state, worker refresh scheduling, cancellation, timeout handling, process-group cleanup, and the five-minute production refresh loop. The UI had previously passed the bare `codex` name to Core, which resolves from process `PATH`; a Finder-launched app does not inherit shell startup configuration, so this was not a dependable macOS discovery policy. M6.2 keeps that shared provider/protocol and adds only macOS launch-time executable discovery. Windows retains its existing `PATH` resolver and `.exe`/`.cmd`/`.ps1` execution.

## Milestone 6.2 · Codex provider integration (implemented; controlled live QA passed)

### Discovery and boundaries

macOS resolves the executable lazily on the existing provider worker's first Codex refresh; there is no second persistent worker. Priority is: (1) explicit `macos_codex_executable_override` absolute path in AUM settings; (2) supported MacPorts, Homebrew, and user-local locations; (3) trusted absolute `PATH` directories; (4) the official `openai.chatgpt` VS Code extension. No shell is run to read profiles, empty/relative/current-directory PATH entries are ignored, and discovery does not search arbitrary extension directories. An invalid explicit override returns a distinct error and never falls back. Successful resolution is cached with executable and extension metadata identities; replacement/update invalidates that cache. Failed discovery is throttled for at least 30 seconds, then retried by a later provider refresh. Signature verification is not repeated on every successful five-minute refresh.

Every selected path must resolve to an executable regular file with a compatible Mach-O architecture. Candidate paths are canonicalized and trusted directory ownership/write permissions checked. Standalone, PATH, and explicit-override candidates are trusted by location/ownership, executable permissions, Mach-O architecture, and app-server compatibility; they are not claimed to have vendor signature verification. The extension fallback first chooses the highest matching semantic version, then validates only that selected extension. A malformed/incomplete newest extension fails closed and never silently falls back to an older version; malformed metadata and a missing executable have distinct errors. The selected extension must match exact publisher/name/version, remain under its extension directory, pass Apple's strict signature verification with the requirement `anchor apple generic and certificate leaf[subject.OU] = "2DC432GLL2"`, and pass `app-server --help`. This verifies the Apple chain and OpenAI vendor requirement cryptographically rather than trusting a printed TeamIdentifier string. The installed CLI labels `app-server` experimental, so extension-bundled support is a compatibility fallback rather than a public install guarantee. No credential, transcript, or global configuration is read.

The override is an optional macOS-only settings-file field; there is no visible Settings control. For manual support use, it must be an absolute path in `macos_codex_executable_override`. Changing this explicit override while AUM is running currently requires restarting AUM; the active provider keeps its initial override. With no override, discovery is automatic. The field is compiled only on macOS, so the Windows settings schema and serialization are unchanged. Discovery runs off the UI/main thread through the existing provider worker's blocking pool; subprocesses have finite deadlines, are launched in dedicated process groups, and are killed/reaped on cancellation, timeout, or completion. The overall discovery deadline is 30 seconds and verifier cleanup is bounded. The resolver returns only a canonical path to the existing shared `CodexClientConfig`; Core continues to invoke it directly (no shell wrapper) and sends the existing `initialize`, `initialized`, and `account/rateLimits/read` sequence.

### Error and provider behavior

Discovery reports separate missing, stale-override, permission, trust, architecture/compatibility, extension ambiguity, and signature categories. Core reports timeout, cancellation, process, protocol, authentication-unavailable, and provider errors without copying server error text or account data into diagnostics. A discovery error is carried through the existing provider error snapshot; no alternate provider or refresh schedule is introduced. Last-known-good snapshots and existing worker cancellation remain shared behavior.

### Debug QA mode and executable verification on this Mac

The selected executable on this Intel Mac is `/Users/macbook/.vscode/extensions/openai.chatgpt-26.51120.50957-darwin-x64/bin/macos-x86_64/codex`; source does not contain its machine-specific versioned path. It is `codex-cli 0.171.0-alpha.13.2`, a 64-bit x86_64 Mach-O. `/usr/bin/codesign --verify --strict --all-architectures -R='anchor apple generic and certificate leaf[subject.OU] = "2DC432GLL2"' <installed-cli>` exited 0. The discovery-only probe, run with `PATH=` and the current `HOME`, selected `source=vscode-extension architecture=x86_64` and exited 0.

**Controlled live QA (2026-12-02): PASS.** After verifying that no normal AUM instance was running, the fresh debug executable was invoked exactly once as `target/debug/agent-usage-monitor --qa-codex-once` with an empty `PATH` and the existing `TMPDIR` preserved. It selected the official extension executable above and completed the single `initialize`, `initialized`, and `account/rateLimits/read` sequence. Sanitized output: `CODEX_QA_ONE_SHOT: result=success`; exit code **0**, total duration **17.904 s**. Core returned `Ok(Vec<RateLimitSnapshot>)`, confirming that the actual rate-limit response was parsed into the existing provider model. The observed app-server process was PID **1895**, process group **1895**; no observed child/descendant remained active after exit. The normal per-user instance lock was reacquired after process exit, confirming release. The QA path started no UI, periodic provider worker, Claude listener, or Claude polling, and emitted no raw response or account identifiers. No retry or second account request was made.

### Automated verification and outstanding QA

Deterministic tests use temporary directories, synthetic Mach-O headers, mock verifier decisions, and isolated verifier subprocess fixtures; they do not depend on the installed CLI. The fixtures are created under `HOME` and therefore require that directory and its ancestors satisfy the trusted-directory policy (N-2). Invalid matching extension version names and catalogs exceeding the scan limit fail closed (N-3). Coverage includes failed-discovery throttling and later installation recovery, cached executable identity replacement, VS Code extension catalog invalidation, explicit-override and standalone precedence, empty/relative/current-directory PATH rejection, non-executable and incompatible-architecture rejection, unsafe writable-directory rejection, PATH symlink signature-bypass prevention, equal-precedence extension ambiguity, thin and universal Mach-O parsing, Intel and Apple Silicon install roots and extension layouts, Apple-chain/OpenAI codesign requirement construction and acceptance/rejection, newest extension selection before metadata validation, no fallback after malformed selected metadata, distinct missing-executable errors, verifier timeout/cancellation, and descendant termination. The UI regression tests were restored for these discovery/security cases, including end-to-end provider failure before Core request construction. Core tests cover successful and failed mock app-server exchanges, sanitized authentication classification, timeout, cancellation, and descendant process cleanup. Windows executable resolution and command wrappers are not modified; Windows CI is still required for runtime regression evidence.

The Core test total is **41 rather than the earlier 42** because the `startup_error` mechanism was removed from `CodexClientConfig` and discovery-failure handling moved into the macOS provider. The restored UI regression coverage now exercises discovery precedence, path and permission rejection, architecture parsing, extension ambiguity and layout policy, alias-based signature bypass, and provider-level failure propagation.

**Verified after final test restoration:** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `cargo test --workspace --locked --offline`, `cargo build --release -p agent-usage-monitor-ui --locked --offline`, and `git diff --check` passed. Tests: **41 Core + 3 bridge + 278 UI = 322 passed, 0 failed** (0 doc tests). Workspace check produced 80 app-target and 35 test-target warnings; release build produced 80 warnings. No warnings were suppressed. No dependency or Cargo.lock change was made.

The debug-only `--qa-codex-once` mode refuses to run while a regular AUM process owns the per-user instance lock. It checks the persisted Codex enablement setting and performs at most one Core request, with no UI, Claude listener, periodic scheduler, or second provider worker. SIGINT/SIGTERM cancellation is wired to the same token and bounded provider cleanup. The controlled one-shot live account request described above **was run successfully**; no live UI acceptance session is claimed by that result.

**Normal live UI acceptance (2026-12-02).** With owner authorization, the current release binary was built from the workspace and launched through its normal production path after temporarily setting only `codex_enabled=true`, `claude_enabled=false`, `claude_cli_refresh_enabled=false`, `claude_bridge_listener_enabled=false`, and `alerts_enabled=false`. The other settings were preserved. A mode-0600 local settings backup was retained until AUM exited; the original settings were then restored byte-for-byte, verified against the backup checksum, and the backup removed. The initial Codex provider read succeeded in **15.920 s** (the measured provider call includes discovery and app-server work; those stages were not separately timed). The successful response was recorded as the provider snapshot and reached the Slint event loop (`UI_PROPAGATION`, 0 ms scheduling); current Slint code then forwards the same snapshot to the Menu Bar icon updater. No raw quota values or account payloads were logged. No Claude polling log or AUM child process was observed; the macOS bridge is platform-disabled and its settings toggle was false. One idle resource sample at 1:43 after launch showed **0.0% CPU** and **71,452 KiB RSS**. PID **3059** was subsequently stopped with SIGTERM and its process group was empty. The normal five-minute refresh schedule was unchanged. Owner QA later reported the double-left-click Open action failing while context-menu Open worked; other reported checks passed.

**M6.2 native double-click correction (2026-12-02).** The standalone AppKit probe at `/tmp/aum-clickprobe.log` (preserved) confirmed that local monitoring receives `LeftMouseDown` with click counts 1, 2, and 3, while the corresponding `LeftMouseUp` is consumed by `NSStatusBarButton` tracking and reaches its native target/action instead. The probe also confirmed the native target/action receives the mouse-up and that AppKit hit-tested the button; its extreme-padding coverage remains unverified. This event-delivery defect predates M6.2 provider integration: the M6.2 diff did not modify native Menu Bar, hover, flyout, click classification, activation, or event-loop setup.

The macOS-only `macos_menu_bar.rs` monitor now observes `LeftMouseDown | RightMouseUp`. Only left-down with `clickCount == 2` dispatches Open; count 1 passes through, and counts 3+ do not dispatch another Open. Control-left-down takes precedence and dispatches the native context menu; right-up retains its existing menu behavior. Left-up is not monitored or classified as an action. The existing full status-host hit test remains in force. Handled events are consumed. A small dispatch state deduplicates the same AppKit event number across alternate Control-click paths and consumes nested context-menu events while a menu is open. The historical mouse-up Open design is superseded by this probe-backed correction (L-B resolved). No target/action handler, gesture recognizer, global monitor, polling, dependency, icon change, or Windows change was added.

Regression coverage now pins the event mask, single/double/triple click behavior, left-up inertness, right-up and Control-left-down menu handling, Control precedence, event consumption, full-host exclusion, duplicate Open/context-menu suppression, and reentrant menu suppression. Validation passed: formatting, workspace check, workspace tests, release build, and `git diff --check`. Tests: **41 Core + 3 bridge + 286 UI = 330 passed, 0 failed** (0 doc tests). The check emitted 80 app-target and 35 test-target warnings; release emitted 80 app-target warnings. No warnings were suppressed. Windows paths are unchanged and Windows CI/runtime has not been run as part of this correction. L-5 is resolved because triple-click no longer dispatches Open a second time. The previous live Codex settings have been restored and the temporary backup removed.

Owner native QA subsequently passed for the corrected double-click behavior. Independent Claude review returned **PASS WITH CONDITIONS**, with no Critical, High, or Medium findings; all 330 workspace tests passed independently. The final demo PID **4991** was verified as the release executable running `--demo`, then gracefully stopped with SIGTERM; no associated children remained. Its preserved trace is `/tmp/aum-click-qa-dmfluyzh.log` (mode 0600). The earlier PID 4826 is stale and is not the final QA instance. L-5 (triple-click dispatching Open again) is resolved by requiring exactly two clicks. Extreme status-host padding, multiple displays, and Spaces/full-screen behavior remain deferred native QA; no Apple Silicon or Windows runtime verification is claimed.

### Deferred findings

- L-1: one successful live request verifies the required JSON-RPC sequence for the installed CLI version above. `app-server` remains experimental, so this does not establish forward compatibility with later CLI versions.
- L-4: strict ownership/write-permission checks may reject a legitimate group-writable Homebrew installation.
- L-5: some discovery failures still map to generic localized provider messaging.
- L-7: authentication classification uses message keyword heuristics and can misclassify unusual server wording.

Windows CI/runtime was not run during this remediation and is not claimed.
