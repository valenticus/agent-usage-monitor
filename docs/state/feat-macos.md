# feat/macos branch state

Milestone 1 builds the shared Rust workspace on macOS and restores Windows-specific regression coverage. The branch is based on `v0.3.0` (`ddf88741824f953154d99cdcd69b0006358ea6ae`). AUM uses one Core crate, one Slint application, one provider model, one settings schema, and shared localization. Native integration remains platform-specific.

## M3 · macOS Settings geometry

**Implemented in Milestone 1.** The shared Slint Settings view measures content and chooses a logical size. The macOS tests exercise content growth, layout stability, and scrolling with fixtures whose overflow does not depend on font widths. They use the Slint testing backend and do not verify actual on-screen window geometry.

**Current macOS geometry.** Main and hover preview use Menu Bar anchoring in logical screen coordinates. Settings auto-height uses measured content and is capped below the native title bar. Settings frames are kept in the visible work area; if a frame is taller than that area, AppKit's bottom-up coordinates place its top edge on the upper visible boundary so the native title bar stays reachable. Windows retains separate monitor-fit and manual-size behavior. Physical mixed-DPI multi-display placement remains a hardware QA limitation.

**Historical plan, superseded by M6.7.** Settings uses the active display's usable bounds. Windows retains an explicitly user-resized size; macOS recalculates its content-based height and does not persist manual size. Mixed-scale displays and a window reopened after its original display disconnects remain hardware QA items.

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

**Historical release runtime check (PID 78369; stopped).** `--demo` ran without live provider requests for at least 1 minute 48 seconds after the initial hidden preview realization. The startup log contained no Menu Bar initialization or preview-tracking error. It showed 0.0% CPU in five 2-second samples. RSS rose from 93,080 KiB to 102,200 KiB and then stabilized. This checked process persistence and idle resource use only; the computer-use capture did not expose the accessory status item, so visibility, icon rendering and interactions were not verified in that check.

**Windows preservation:** Windows keeps its existing Win32 tray, notification, positioning, timer, and menu implementations behind their existing platform gates. The shared RGBA tray renderer retains its existing output for all prior sizes; size 48 and alpha-mask rendering are used only by the macOS backend. Windows runtime and CI verification remain pending for this Milestone 5 change.

**Historical review checkpoint (demo stopped).** The planned owner review covered status-item clicks, hover, Settings close, Exit/Cmd+Q, appearance and display placement. Later owner QA and final M6.7 acceptance are recorded below. Unverified hardware display arrangements remain limitations.

## Milestone 5 owner QA remediation (in progress)

The remediation adds clipped AppKit backing layers to both shared Slint window surfaces. A 12 pt `CALayer` corner radius with `masksToBounds` clips the rendered content; the host `NSWindow` is non-opaque with a clear background and retains its native shadow. This is native rounded clipping, not a second renderer or a promise of native material/translucency. Physical on-screen confirmation is pending.

Hover remains event-driven and keeps the 400 ms enter, 2 s leave, 5 s refresh hold and 60 s refresh timeout. On macOS, `MacosHover` receives AppKit tracking-area enter/exit callbacks and runs the one-shot hover timer; after checking menu and pointer state it dispatches `preview.hover()`. This path does not suppress hover because Main Usage is focused, and the preview is kept non-activating. Menu close rechecks pointer position against the status-item screen rect. `AUM_TRACE_MENU_BAR=1` enables event diagnostics; without it, these traces are silent. No pointer polling was added. Windows continues to use its existing shared foreground suppression.

Historical implementation note: the initial Menu Bar renderer exposed Compact, Balanced and Roomy comparison variants. This experiment is superseded by the finalization record below; only the owner-approved B2 geometry remains in source and is used in every macOS build.

Right-click and Control-click on the status item use an event monitor to open the existing localized native menu. Plain left click is not assigned an action; the two-click recognizer remains the Open action. Menu opening dismisses the preview, and menu close reconciles pointer state. The menu titles continue to come from shared localization in Open, Refresh limits, Settings, Exit order.

**Validation of remediation:** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `cargo test --workspace --locked --offline`, `cargo build --release -p agent-usage-monitor-ui --locked --offline`, and `git diff --check` pass. The workspace test run reports 40 Core + 3 bridge + 244 UI = 287 passed, 0 failed. UI check warnings remain the existing macOS dead-code warnings for Windows-only paths; no warnings are suppressed. Unit coverage includes menu-click classification, hover suppression, exact English menu order, and all icon variant bounds/alpha semantics. Windows runtime and CI are not verified for this uncommitted change.

**Earlier release runtime startup/idle check (PIDs 78369 and 80113 stopped).** The checks confirmed process persistence and idle resource use only. The computer-use surface did not expose the accessory status item or a usable app-specific accessibility target, so native hover/click/menu interactions remained unverified at that stage.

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

**Historical follow-up validation (demo PID 83177 stopped).** Formatting, check, tests, release build and diff check passed at that checkpoint (40 Core + 3 bridge + 247 UI = 290). The isolated demo verified startup diagnostics only; later native interaction results are recorded in the final M6.7 sections below.

## Milestone 5 audit-driven native remediation (in progress)

The audit confirmed that the compact preview's AppKit window stayed at level 0 and could be covered by the active app. The preview role now resolves its `NSWindow` through the retained native view and applies AppKit's `NSStatusWindowLevel` (25) while the compact preview is presented. Every style sync reads the live level again, so a Winit reset is repaired on the next UI tick; the show path also syncs after presenting. The main and Settings windows are not raised. The preview uses `FullScreenAuxiliary` while raised and returns to `Default` at normal level when its state is hidden. `CanJoinAllSpaces` is intentionally not set: a transient hover should remain scoped to the current Space. Actual full-screen Space behavior remains a manual QA item.

The old owner trace and AppKit probe establish the status host after AppKit placement as `(1193,1026,32,24)` in AppKit screen coordinates. It converts to stable top-left logical bounds `(1193,0)-(1225,24)`, including the native 8 pt side padding; no pointer coordinate is used as the flyout anchor. The initial unplaced `(0,-24,32,24)` frame is rejected because it does not intersect an active screen. The previous pointer-anchor trace showed the preview shift as the pointer moved; that code has been removed. Scale is taken from the status host's screen and existing screen clamping remains in the flyout.

**Historical click design (superseded by the M6.2 correction below):** right/control click and double-left click were initially routed through a local AppKit mouse-up event monitor. The probe later confirmed that `NSStatusBarButton` tracking consumes left mouse-up before the local monitor receives it, making that design unreliable for Open. The current implementation monitors left mouse-down for Open and retains right mouse-up for context-menu behavior. The full status-host content view remains the hit-test target: preserved owner events show clicks at x≈24 and x≈30, outside the button's 16 pt bounds, while the host content is 32 pt wide. The native status host tracking area uses `MouseEnteredAndExited | ActiveAlways | InVisibleRect` on the host content view. Menu close samples fresh `NSEvent.mouseLocation`, checks it against the current host window frame, and cancels stale show/hide callbacks before resuming the hover state machine. An active refresh timer is preserved if Refresh was selected from the menu.

All `AUM_TRACE_MENU_BAR=1` events now share a monotonic elapsed timestamp. Diagnostics include validated host geometry, tracking callbacks/options, native mouse event type/count/modifiers and full-host hit status, menu transitions and dismissal pointer, hover timers/suppression, flyout anchor/scale/placement, and native preview level/visibility when applied.

The existing isolated release demo PID 83177 was identity-checked, its log was copied to `/tmp/aum-m5-owner-qa-regression-preserved.log`, and it was stopped with SIGTERM before rebuilding. Existing QA logs and `/tmp/aum-audit/` probes remain unchanged. Current source validation: formatting, `cargo check --workspace --all-targets --locked --offline`, and workspace tests pass; the test totals remain 40 Core + 3 bridge + 247 UI = 290. The release build and fresh instrumented demo will be recorded after the final-source rebuild. Actual post-fix hover/click and stacking verification is still pending; Windows CI/runtime is not available in this macOS session.

## Final audit validation — 2026-12-01

The audit-driven remediation is implemented in the working tree; no commit or push was made. Formatting (`cargo fmt --all -- --check`), the locked offline workspace check (`cargo check --workspace --all-targets --locked --offline`), the locked offline workspace tests (`cargo test --workspace --locked --offline`), the release UI build (`cargo build --release -p agent-usage-monitor-ui --locked --offline`), and `git diff --check` pass. The final test run reported 40 Core tests, 3 bridge tests, and 247 UI tests: 290 passed, 0 failed. The workspace check emitted 81 app-target and 35 test-target warnings, primarily Windows-only code unused on macOS; no global suppression was added. The release build had already completed successfully from the current source after the hover timer cleanup.

**Historical owner QA demo (PID 84918 stopped).** Its startup diagnostics confirmed rejection of the initial unplaced status-host frame `(0,-24,32,24)`. Automated pointer placement did not produce a hover trace or visible preview at that checkpoint; subsequent owner interaction results are recorded below. Its historical trace was `/tmp/aum-m5-audit-remediation.log`.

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

**Historical finalization demo (PID 88493 stopped).** It used `--demo`, made no provider requests, and reported 0.0% CPU in five idle samples. Its startup trace recorded the 16 pt item using a 48×48 bitmap at 2× backing scale. The trace was `/tmp/aum-m5-finalization.log`.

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

**Historical B2 demo (PID 89875 stopped).** It used `--demo`, did not contact providers, and showed 0.0% CPU in five idle samples. Its startup trace was `/tmp/aum-m5-audit-remediation-final.log`.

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

Owner native QA subsequently passed for the corrected double-click behavior. Independent Claude review returned **PASS WITH CONDITIONS**, with no Critical, High, or Medium findings; all 330 workspace tests passed independently. The final demo PID **4991** was verified as the release executable running `--demo`, then gracefully stopped with SIGTERM; no associated children remained. Its preserved trace is `/tmp/aum-click-qa-dmfluyzh.log` (mode 0600). L-5 (triple-click dispatching Open again) is resolved by requiring exactly two clicks. Extreme status-host padding, multiple displays, and Spaces/full-screen behavior remain deferred native QA; no Apple Silicon or Windows runtime verification is claimed.

### Deferred findings

- L-1: one successful live request verifies the required JSON-RPC sequence for the installed CLI version above. `app-server` remains experimental, so this does not establish forward compatibility with later CLI versions.
- L-4: strict ownership/write-permission checks may reject a legitimate group-writable Homebrew installation.
- L-5: some discovery failures still map to generic localized provider messaging.
- L-7: authentication classification uses message keyword heuristics and can misclassify unusual server wording.

Windows CI/runtime was not run during this remediation and is not claimed.

## Milestone 6.3a · Claude Code discovery and compatibility (implemented; no usage request)

The shared Claude snapshot model, status-line JSON parser, refresh scheduler, error snapshots, last-known-good behavior, and cancellation path remain in the existing Core/UI provider architecture. Windows retains its existing executable resolution and `.exe`/`.cmd` invocation paths. The Windows named-pipe bridge and its ACL/protocol code are unchanged. macOS executable discovery is isolated in `macos_claude.rs`; low-level trusted-directory, Mach-O, and bounded process-group execution helpers used by both macOS providers were extracted into `macos_discovery.rs` from the accepted Codex implementation.

macOS discovery order is: an explicit absolute `macos_claude_executable_override`; trusted standalone locations (`~/.local/bin/claude`, `~/.claude/local/claude`, MacPorts, and Homebrew locations); trusted absolute `PATH` candidates; then the default VS Code Anthropic extension catalog. Invalid explicit overrides fail closed rather than falling through. Relative/empty/current-directory PATH entries and aliases into the extension catalog are excluded from PATH selection. Candidates must be regular executable files with trusted ownership/write permissions and a Mach-O slice for the current architecture. The official extension fallback uses VS Code's bounded `extensions.json` active-install registry and `.obsolete` removal map, rather than treating every version-shaped directory on disk as installed. It requires an exact `Anthropic` / `claude-code` package identity, matching semver directory and manifest, canonical containment, strict Apple-chain codesign validation for code identifier `com.anthropic.claude-code` and Team ID `Q6L2SF6YDW`, and compatible CLI checks. Obsolete or unregistered extension folders are not candidates; ambiguity or malformed selected metadata fails closed without falling back to an older folder. Only native Mach-O executables are supported; shell wrappers and scripts are intentionally rejected.

Successful discovery is cached against executable, extension directory, manifest, `extensions.json`, and `.obsolete` identities; changes invalidate the cache before reuse. Failed discovery is throttled for 30 seconds. Discovery and compatibility subprocesses run outside the UI thread in dedicated process groups, with bounded deadlines, cancellation, descendant termination, and reaping. Both macOS providers have a 120-second overall discovery deadline and 90-second signature-verification deadline; individual compatibility checks remain separately bounded (Claude version/help checks: 6 seconds each; Codex app-server help: 5 seconds). Compatibility checks invoke only `--version` and `-p --no-session-persistence --help` with a cleared, temporary user environment; they do not invoke `/usage`, inspect credentials/configuration, or send prompts. This environment isolation does not guarantee Keychain isolation. The actual usage command remains the shared approved `claude -p --no-session-persistence /usage` command and only runs when both Claude provider enablement and the separate `claude_cli_refresh_enabled` opt-in are true. The listener remains independently opt-in and OFF by default. Both opt-ins default OFF for new installations; discovery does not infer either opt-in from provider enablement. The optional absolute-path override is macOS-only and currently requires an AUM restart to take effect; it is not exposed as a Settings control.

### Installed extension verification on this Mac

The current VS Code `extensions.json` active registry entry identifies Anthropic Claude Code extension **2.1.334**, platform `darwin-x64`, publisher `Anthropic`; older 2.1.332 and 2.1.333 directories are marked obsolete and are ignored by discovery. Its executable is `/Users/macbook/.vscode/extensions/anthropic.claude-code-2.1.334-darwin-x64/resources/native-binary/claude`, a thin x86_64 Mach-O on this Intel Mac. Production discovery selected this executable as `source=vscode-extension`, verified its strict Apple-chain signature with code identifier `com.anthropic.claude-code` and Team ID `Q6L2SF6YDW`, and reported version **2.1.334**. Discovery completed in **26.038 seconds**: signature verification 24.562 s, `--version` 0.518 s, and `-p --no-session-persistence --help` 0.886 s. A second production resolver call reused the cached verified result (reported 0 ms). These checks established executable identity and CLI compatibility only. No `/usage` invocation, account request, credential/configuration read, model prompt, or global configuration change was made. These machine-specific observations do not establish compatibility on Apple Silicon or future extension releases.

The production Codex resolver was also measured without starting its account protocol: it selected the official VS Code extension executable (`codex-cli 0.171.0-alpha.13.2`, x86_64), completed in **18.576 seconds** (signature verification 17.797 s; `app-server --help` 0.767 s), and reused its verified cache on the second lookup (0 ms). This is discovery/compatibility evidence only, not a provider request.

### M6.3a automated verification

Deterministic offline tests cover explicit override precedence and fail-closed behavior; standalone and trusted absolute PATH precedence; rejection of empty, relative, and current-directory PATH entries; non-executable and wrong-architecture files; exact extension identity and signature-verifier requirements; equal-version ambiguity; PATH alias signature-bypass prevention; cache invalidation after extension update; VS Code obsolete-entry handling (including newer-active/older-obsolete selection and multiple-active ambiguity); and pre-cancelled and active discovery cancellation. Existing Codex discovery tests remain in place. Final validation passed: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `cargo test --workspace --locked --offline`, `cargo build --release -p agent-usage-monitor-ui --locked --offline`, and `git diff --check`. The updated suite reports **351 passed, 0 failed**: 41 Core + 3 bridge + 307 UI tests, 0 doc tests. Formatting, check, test, and release build were run offline with the lockfile enforced. The workspace check emitted 80 app-target and 35 test-target warnings; the release build emitted the existing platform-conditional dead-code warnings. No warnings were suppressed. No dependency, Cargo manifest, or Cargo.lock change was made.

### M6.3b planned · Local status-line bridge transport (design only)

Implement both ends of a macOS-only Unix-domain socket transport for the existing shared status-line JSON bridge: the existing `claude_status_line_bridge` binary must send through the macOS implementation of `send_claude_status_snapshot`, and AUM must receive through a macOS listener. Keep endpoint discovery deterministic and shared by client and listener. The proposed endpoint is `/private/tmp/aum-<uid>/claude.sock`, where `<uid>` is the current numeric user ID. Its ASCII path is at most 39 bytes for a ten-digit UID (40 bytes including the terminating NUL), well below Darwin `sockaddr_un.sun_path` capacity of 104 bytes. The implementation must measure the encoded filesystem-path bytes, include the required terminator in the capacity check, and fail closed rather than truncate or fall back if an endpoint (including any supported override) exceeds the limit. No production override is required by this design; if an override is supported later, canonicalize it and require it to remain inside the verified private runtime directory.

Create the dedicated per-user directory without following symlinks; verify its canonical location, directory type, owner UID, and exact mode `0700` before use. Verify the trusted `/private/tmp` parent and do not accept a replacement/symlinked runtime path. Create the socket with mode `0600`; before binding or connecting, use no-follow metadata checks to reject symlinks, directories, regular files, and foreign-owned endpoints. AUM must hold the existing per-user single-instance lock before inspecting or removing a stale socket. Only after a failed connect may the lock-owning listener remove a stale endpoint, and only after rechecking that it is a socket owned by the current UID and recording its device/inode identity. Recheck the path before bind and unlink. On shutdown, remove only the socket whose identity and ownership match the listener's own bound socket; never unlink an unexpected replacement. The listener validates the connecting peer UID with `getpeereid`; the client should also validate that its peer is the same UID before sending data.

Preserve the protocol contract: a four-byte little-endian payload length, nonzero and at most 2048 bytes (the frame header is not part of that payload limit), followed by the existing JSON snapshot; acknowledge accepted data with one byte `1` and rejection/failure with `0`. Keep finite connect, read, and write deadlines on both sides. Bound concurrent connections, select cancellation while accepting and serving, close active streams promptly on cancellation, and ensure cancellation does not wait indefinitely on a client. Start the listener only when Claude provider enablement and the independent explicit bridge opt-in are both enabled. Do not edit Claude settings or install status-line hooks automatically. Gate this implementation with `cfg(target_os = "macos")`; preserve the Windows named-pipe transport, framing, and security unchanged, and retain existing unsupported behavior on other non-Windows platforms. This transport is not implemented in M6.3a.

### Deferred M6.3a limitations and follow-up

- Codex discovery currently scans extension directories instead of consulting VS Code's active extension registry. A rollback to an older active Codex extension could therefore cause discovery to select a newer obsolete executable. Schedule Codex registry parity under M6.5 reliability work.
- Only native Mach-O executables are supported; scripts and wrapper executables are rejected.
- Changing the explicit macOS executable override requires relaunching AUM.
- Standalone, PATH, and explicit override candidates receive trusted-location, ownership/permission, architecture, and compatibility checks, but are not vendor-signature-verified.
- Temporary environment isolation does not guarantee macOS Keychain isolation.
- Successful executable discovery and compatibility checks do not prove that a real Claude usage retrieval will succeed; no live Claude usage request was made in M6.3a.
- Apple Silicon and Windows runtime behavior remain unverified for this milestone.

**M6.3a status:** implementation and requested offline validation are complete; awaiting independent Claude review and coordinator approval. Do not start M6.3b until explicitly authorized.

## Milestone 6.3b · Native macOS Claude Bridge

The baseline working tree was clean at `393dd7e`, synchronized with `origin/feat/macos`. The [M6.3a Windows CI job](https://github.com/valenticus/agent-usage-monitor/actions/runs/46972208903) passed.

Core now hosts the macOS Unix-domain socket listener and client. Both resolve `/private/tmp/aum-<effective uid>/claude.sock` and reuse the normalized snapshot parser and provider model. The macOS Settings preference `macos_claude_bridge_enabled` defaults off on new and existing profiles, and is separate from the EXE, MSIX, and CLI refresh preferences. The provider must also be enabled to run the listener. The existing watch-driven worker owns the listener lifetime under the application instance guard. Manual setup uses the existing bridge helper beside AUM and an explicit clipboard action in Settings.

The listener verifies the root-owned sticky temporary directory and the private user-owned runtime directory (0700). It rejects extended ACLs on the directory chain and unsafe endpoint types and ownership. A runtime directory or socket path occupied by another UID causes a safe bridge startup failure. The socket is 0600. Both endpoints check the peer UID. The application instance lock coordinates cooperating AUM instances, and the directory lock serializes cooperating listeners even when their TMPDIR settings differ.

`ECONNREFUSED` shows that the socket did not accept a connection at the time of inspection. The original process may still be alive. Stale cleanup requires that result and rechecks the socket ownership and device/inode before calling `unlinkat` relative to the verified directory descriptor. The identity check and unlink are separate operations. Cancellation closes the active connection and uses the same identity check for cleanup, leaving the private directory for restart.

The four-byte little-endian length bounds the JSON payload to 2048 bytes. The socket serves one accepted stream at a time with finite connect and I/O deadlines. ACK 1 confirms validation and acceptance into the snapshot queue. UI rendering happens asynchronously afterward. The two-second service deadline applies to an accepted connection. Time waiting in the connection queue is additional.

All nine focused socket tests passed on Intel macOS. The locked offline all-target workspace check passed with 79 app-target and 34 test-target warnings, all in existing platform-conditional code. The Windows named-pipe server, client, and ACL implementation were compared with the M6.3a baseline. The locked offline workspace suite passed **363 tests** (50 Core, 3 bridge helper, 310 Slint UI, 0 doc tests). The Windows-only bridge process integration target contributed zero tests on macOS. Formatting and `git diff --check` passed. The locked offline UI release build also passed with 79 existing platform-conditional warnings. No warnings were suppressed. The AppKit clipboard uses the existing objc2-app-kit dependency with its `NSPasteboard` feature enabled. Cargo.lock and dependency versions are unchanged. The separate locked offline bridge helper release build also passed without warnings.

The protocol authenticates the effective local UID. Processes running as that UID share the user's trust boundary and can occupy the endpoint or submit locally valid synthetic snapshots. That trust boundary also applies to path changes between verification and cleanup. A stalled same-user client can use the full two-second service window. The listener fails closed if the runtime directory has unexpected permissions or ACLs. The Settings copy action requires the separately built helper beside AUM. AUM leaves the Claude Code setup to the user.


### Native Intel macOS QA (2026-12-03)

Ran the release AUM and release bridge helper through their normal entry points with a temporary home and settings profile. Codex, Claude CLI refresh, update checks, and alerts were disabled. Claude Code was never executed, and the owner's profiles were untouched.

- With the macOS listener off, and separately with the listener opted in but the Claude provider off, the helper returned exit 3 and AUM created no IPC directory. The profile had both Windows opt-in fields set to confirm that neither activated the macOS listener.
- With both the macOS opt-in and Claude provider on, checked ownership and modes 0700 / 0600 at the production endpoint. An oversized frame received ACK 0. Three sequential synthetic status-line messages passed through the release helper and reached the Slint event loop. The helper exited 0 on each valid delivery.
- With a connection partway through a frame, SIGTERM closed the connection and joined the worker. AUM exited 0 in 0.324 s and removed the socket.
- The next launch recovered a deliberately orphaned socket at the same endpoint, accepted a further synthetic status-line message, and published it to Slint. It exited cleanly in 0.126 s. The temporary profile and the empty QA-created runtime directory were removed.

The Apple Silicon follow-up is the same locked validation and native IPC smoke test, including the Settings copy action. The macOS Settings helper command and preference are covered by automated tests; runtime switching through the native Settings control and the live clipboard action were not exercised. Windows risk is low by source comparison and the distribution-selection tests. Windows CI on the M6.3b changes and native EXE/MSIX named-pipe smoke testing remain outstanding. Run both distribution opt-in paths and check delivery, disablement, and shutdown under Windows.

### Independent audit and remediation

Independent Claude audit returned **PASS WITH CONDITIONS**. It passed all 363 tests and found no Critical, High, or Medium defects. Both Low findings were addressed. The macOS Settings hint offers optional manual setup in all four supported languages and asks users to preserve an existing `statusLine` command. The IPC documentation now states the limits of stale detection, cleanup, UID trust, queue acknowledgments, and connection deadlines.

Final remediation validation passed on Intel macOS: formatting, locked offline workspace and all-target checking, locked offline workspace tests, locked offline UI release build, and the Git whitespace check. All 363 tests passed (50 Core, 3 helper, 310 Slint UI). The commit's Windows CI is the post-push gate. Apple Silicon QA, native Windows EXE/MSIX smoke tests, native Settings switching, and live clipboard verification remain outstanding.

## Milestone 6.3c · Live Claude integration and native acceptance QA

The starting tree was clean at `b5fe488cb7e342b96f79f2b113894b010a026bf5`, with no divergence from `origin/feat/macos`. The [Windows CI run for that commit](https://github.com/valenticus/agent-usage-monitor/actions/runs/47086539638) passed. This milestone has no transport or provider implementation changes so far.

### Integration preparation

The VS Code active-extension registry still selects Anthropic Claude Code **2.1.334**, `darwin-x64`. Its native executable is an x86_64 Mach-O and independently passed the strict Apple signature check for `com.anthropic.claude-code` and Team ID `Q6L2SF6YDW`. M6.3a recorded isolated `--version` and print-mode help compatibility for this same version. The x86_64 release helper is executable (0755) and sits beside release AUM in `rust/target/release`. The single-quoted absolute helper command ran via `/bin/sh` with synthetic status-line JSON on stdin. The [official status-line contract](https://code.claude.com/docs/en/statusline) defines separate 5-hour and 7-day windows with used percentages and epoch-second resets. Either window can be absent, and the subscription fields appear after an API response on supported plans. Actual invocation by the installed extension's graphical panel was not observed.

### Synthetic release QA on Intel macOS

The release AUM and release helper ran with an isolated home and settings profile. Codex, Claude CLI refresh, alerts and update checks were off. A disabled listener or disabled Claude provider left the socket absent even with the Windows preferences on. The active listener had a 0700 runtime directory and 0600 socket, returned ACK 0 for an oversized frame and delivered three synthetic helper messages to Slint. The synthetic fixture produced 77% and 58% remaining. SIGTERM while a frame was incomplete exited cleanly in 0.046 s, closed the stream and removed the socket. Restart recovered a deliberately orphaned socket and delivered another snapshot. Three idle samples after synthetic delivery showed 0.0% CPU and 83,328–83,376 KiB RSS, with zero AUM child processes. This is a bridge-only idle measurement. Existing adapter tests separately cover reset countdowns and coexistence of Claude and Codex snapshots.

Formatting, locked offline workspace and all-target checking, locked offline workspace tests, locked offline UI release build and the Git whitespace check passed. All **363 tests** passed (50 Core, 3 helper, 310 Slint UI).

### Native Settings acceptance with synthetic data

A debug build of the same source opened native Settings with a temporary home. The bridge was initially off. Using the actual Settings control switched the listener on without restarting AUM, while both CLI refresh and Codex stayed off. The helper delivered synthetic values and Settings changed from Waiting for data to Connected. The main usage window showed **9% / 57% remaining** with **59m / 23h 59m** reset countdowns from the synthetic timestamps. The Copy setting button changed to Copied and the AppKit clipboard write succeeded. The existing command-construction test and the shell run above independently cover the command shape. Turning off the bridge in Settings removed the socket while AUM was still running. Turning it back on persisted the opt-in, and restarting the same isolated profile recreated the listener with CLI refresh still off. AUM shut down gracefully and cleaned up the socket. Native hover preview and the rendered B2 icon were not visually verified during this run.

### Authorized single CLI attempt

The owner explicitly approved one invocation of the verified extension executable with `-p --no-session-persistence /usage`. Release AUM's existing background refresh path made exactly one scheduler attempt with Codex and the live bridge off. A temporary AUM home and temporary Claude configuration protected the owner profile. The CLI exited successfully in **2.960 s**, but AUM classified the output as `unrecognized_format`. It published the error state through the existing Slint propagation path and exited cleanly on SIGTERM, joining the provider worker. Only sanitized metrics and the failure category were reviewed. No real quota values were obtained. The result does not establish whether the isolated CLI authenticated or whether the account was contacted. No retry or Codex account request was made. Live limit parsing, live reset times, native rendering of real data, real Codex/Claude coexistence, and idle performance after a successful authenticated integration remain unverified.

### Owner acceptance

1. Run the release AUM with `agent-usage-monitor-claude-bridge` executable beside it. In AUM Settings enable the Claude provider and Live updates from Claude Code. Keep Background refresh off to test the bridge independently.
2. Use Copy setting. If the desired Claude Code settings scope has no existing `statusLine`, merge the copied member into its top-level JSON object while preserving other keys. If there is already a `statusLine` command, preserve it and pause setup until you choose how both integrations should coexist. AUM does not install or edit the setting. The default user settings path is `~/.claude/settings.json`.
3. Use an already-authorized normal Claude Code session. Start with the terminal interface on a supported plan and let a normal response make the quota fields available. Verify the 5-hour and weekly remaining percentages and reset times only for windows emitted by Claude Code. Compare the main window, hover preview, and B2 icon, then disable Live updates and verify that deliveries stop. Verify graphical VS Code-panel behavior separately if required; the installed extension version and binary identity alone do not establish that the panel invokes this status line. See the [official VS Code integration guide](https://code.claude.com/docs/en/vs-code).
4. Treat authenticated CLI refresh and live dual-provider testing as separate acceptance checks. A further agent-run account request requires fresh owner authorization. The current isolated CLI result provides no usable quota data.

M6.3c live CLI retrieval, dual-provider snapshot propagation and the owner's 7/7 visual acceptance have passed. Direct real-session Claude statusLine bridge delivery, Apple Silicon verification, and Windows EXE/MSIX native smoke tests remain outstanding.

### M6.3c compatibility investigation · read-only verification

The Windows and macOS refresh paths use the same print-mode arguments, stdout parser, exit-status handling, and refresh scheduler. Production usage commands inherit AUM's environment and working directory. Windows resolves the CLI from PATH and handles native EXEs and CMD shims. macOS resolves a verified native executable and uses process-group cleanup. The cleared, temporary environment for macOS version/help verification is separate from the usage subprocess. Tests and Windows CI do not establish live authenticated quota support.

Static inspection of the installed, previously verified 2.1.334 native executable found a local `usage` command with non-interactive support enabled. Its subscription formatter still produces the two headings and numeric used-percent syntax recognized by AUM when the corresponding windows are available. The same handler can return session cost or other text without those headings. This is build-specific evidence. Anthropic documents the command and print-mode flags without publishing AUM's expected textual quota schema as a stable interface.

Anthropic's [authentication documentation](https://code.claude.com/docs/en/authentication#credential-management) specifies that a different `CLAUDE_CONFIG_DIR` selects a different macOS Keychain entry as well as a different file fallback. The QA process used a new empty configuration directory with a temporary home and stripped direct Anthropic API/auth/token environment variables. It therefore did not exercise the normal profile's directory-scoped authentication. The log proves exit 0, nonempty stdout without either supported quota heading, and one scheduler attempt. Stderr was drained and discarded. A successful no-quota report caused by the isolated context is the leading explanation. The sanitized evidence does not establish the exact text branch, whether an account was contacted, or whether the ordinary authenticated context will supply both quota windows.

For the next owner test, use the existing bridge in an already authenticated terminal session with the normal Claude profile, background refresh disabled, and no new periodic status-line interval. Use a regular response already planned by the owner if a quota-bearing status-line event is not available yet. Preserve any existing status-line command. An owner-reviewed, command-specific adapter can fan out the exact stdin bytes in memory, retain the original command's stdout/stderr and exit status, and make bounded AUM delivery independent and best-effort. An arbitrary command cannot be wrapped transparently without testing its behavior. VS Code's integrated terminal is a distinct, documented CLI surface. Invocation and quota delivery in the graphical extension panel require separate acceptance evidence.

No new live command, credential access, configuration change or production correction was performed. Awaiting coordinator approval. If CLI-specific validation is still required, obtain new authorization for one attempt under the owner's established CLI context, with Codex, bridge, and automated retries excluded for that attempt. Capture only structured classifications and field presence. Any parser adjustment requires evidence of a quota-bearing response that the shared parser rejects.

### M6.3c controlled authenticated CLI acceptance

The owner separately authorized one live `claude -p --no-session-persistence /usage` invocation in the established environment. No AUM application process or bridge socket was present before the run. The installed official Claude Code VS Code extension executable (2.1.334, Darwin x86_64) passed strict Apple signature verification. An ignored, exact-name one-shot test in a temporary copy of the accepted source acquired the normal AUM instance lock, preserved the inherited HOME, authentication environment and CLAUDE_CONFIG_DIR, and ran from an empty working directory. It called the existing AUM command builder, refresh runner, parser and provider-model merge. A single-use marker prevented a second execution. The test did not start Codex, IPC, notifications, or the periodic scheduler and did not load or edit the owner's AUM settings. No raw CLI response or account information was recorded.

| Observation | Result |
| --- | --- |
| Exit code and elapsed time | 0 in 8.297 s |
| Recognized quota sections | Both five-hour and all-models weekly sections present |
| Parser | Accepted |
| Parsed windows | Five-hour and weekly both available |
| Existing provider model | Claude snapshot merged successfully. Both quota columns were available |
| Subprocess cleanup | The dedicated process group was absent after the runner finished |

The established authentication/configuration context produced valid quota output with the same executable, arguments and parser used by the earlier isolated QA. These runs demonstrate environment-dependent output and do not require a parser or invocation change. The one-shot run exercised the shared provider model without opening the real Usage window or rendering live values on native surfaces.

The existing release AUM and executable bridge helper remain ready beside each other in `rust/target/release`. For owner bridge acceptance, start with the Claude provider and Live updates enabled, with Background refresh off. In an existing authenticated terminal session, use the copied `statusLine` member only if the intended settings scope has no active command that would be replaced. If a command already exists, preserve the member and add a best-effort helper call inside the existing script where it already has the stdin JSON buffered, or use a reviewed per-command adapter. Give AUM a copy of the same input without changing the existing command's visible output or status. Do not pipe the existing command's rendered stdout to the helper. Prefer an event in the existing session and a normal response already planned by the owner if the quota fields are still absent. The native graphical VS Code panel was not observed invoking the helper. Test first in a terminal session, including VS Code's integrated terminal with the standalone CLI, and treat graphical panel delivery as separate.

With a real bridge snapshot, compare five-hour and weekly availability and reset countdowns in the main Usage window and hover preview, then compare the B2 monochrome icon against the enabled providers. For simultaneous-provider QA, check that a Claude status-line update does not replace the Codex column. Do not initiate another account request as part of this acceptance without separate owner approval. Live Claude CLI parsing, dual-provider model delivery and owner visual acceptance passed. Native bridge delivery from a real session, Apple Silicon verification, and Windows EXE/MSIX runtime smoke tests remain open. No production code, parser, invocation, or owner configuration was changed.

### M6.3c owner visual acceptance · live release session

Started release AUM with no launch flags and the normal inherited authenticated environment after verifying that no other AUM was running. The original owner settings were backed up byte-for-byte in a private local directory and the backup checksum was verified before launch and after refresh. The acceptance profile enables Codex, Claude and Claude Background refresh, with Claude Bridge and alerts disabled. The normal five-minute cadence remains in effect.

Both startup refreshes succeeded. Codex returned a provider response in 28.658 s, and Claude CLI exited successfully in 6.781 s before the shared parser accepted the response. Both provider updates reached the Slint event loop. The sanitized Claude reset trace reported no 5-hour reset text and reported weekly reset text that the parser did not convert to a timestamp. This trace does not establish whether the 5-hour quota percentage was present. AUM was left running for owner inspection. In the post-refresh sample it showed 0.0% CPU and 74,712 KiB RSS, with no child processes and no Claude Bridge socket.

**Owner visual acceptance: PASS.** The owner verified both providers in Main Usage and the hover preview, accurate remaining percentages, both columns in the B2 monochrome Menu Bar icon, double-click and context-menu behavior, and manual refresh. The accepted UI design and behavior were preserved.

**Reset-format investigation.** No additional provider requests were made. The sanitized trace establishes that the five-hour line had no recognized reset text after `% used`, while the weekly line had reset text beginning with `resets` that did not parse. It deliberately omits the reset strings, so it cannot identify whether the live cause was an unrecognized date spelling/locale, time notation, timezone spelling, an ambiguous/nonexistent local time, or a date outside the parser's supported horizon. The shared parser recognizes abbreviated English month/day dates, `h:mmam`/`h:mmpm` and `h:mm am`/`h:mm pm`, IANA timezone names, and hour-rounded times such as `5pm`; ambiguous/nonexistent local times and unknown zones remain unavailable. It chooses the current or next year and accepts reset instants from one day before observation through eight days after it. The parser is shared by Windows and macOS, so the limitation is not platform-specific. Existing tests cover its supported forms and fail-closed cases. Because the sanitized evidence does not expose the rejected syntax, no production parser change is justified; no timestamp is inferred when reset data is absent or unparseable.

**Session cleanup.** After owner QA, release AUM PID 15190 was identified by its exact release executable path and stopped with SIGTERM. It exited gracefully. No AUM or Claude usage subprocess remained, and the per-user bridge socket directory was empty. The original owner settings were restored with an atomic replacement after both the saved backup and staged restore matched the recorded SHA-256 `9f8fc82ecbcfe7e7f32a0a6cd825ee3e8fe26967adcf093a96a9daac392f7b51`; the installed file's post-restore checksum matched. The private backup and temporary QA metadata were removed only after that verification.

For live bridge acceptance, preserve the existing Claude Code configuration. In AUM, enable Claude and **Live updates from Claude Code**, while leaving Background refresh off to isolate the bridge. Use AUM's Copy setting action, then inspect the intended Claude settings scope. Only merge the copied top-level `statusLine` member if there is no existing `statusLine` command. If one exists, keep it and have the owner decide on a reviewed, best-effort fan-out from that command's script while its original JSON stdin is available; preserve the command's output and exit status, and send the same input to the AUM helper. Do not pipe rendered command output into the helper. Validate first from an ordinary authenticated terminal session, preferably using a status-line event from work already planned by the owner. Claude Code's integrated terminal is a terminal CLI session. The official VS Code graphical extension panel is a separate integration surface; the installed extension does not provide verified evidence that its graphical panel invokes the configured statusLine helper. Treat panel delivery as unverified unless separately observed. Confirm only fields Claude supplies, then compare the main window, hover preview, and B2 icon. The owner visual pass covered the CLI-refreshed Codex/Claude snapshots, not a real Claude statusLine bridge delivery.

Apple Silicon behavior, Windows EXE/MSIX runtime smoke tests, graphical VS Code-panel bridge delivery, and direct real-session statusLine bridge delivery remain outstanding native QA limitations. No parser or UI production code was changed, and no new provider request was made.

## M6.4 · Native macOS notifications

macOS alert events use Apple's public `UserNotifications` framework through `UNUserNotificationCenter`. They are generated from the existing shared `AlertEngine` events and provider snapshots; warning, critical, exhausted, weekly-window, threshold, freshness, and reset-cycle semantics remain shared with Windows. The engine now exposes candidates separately from accepted events. On macOS, AUM persists deduplication only after the system notification service accepts scheduling. A rejected request remains eligible at a later normal provider refresh or explicit test-action recheck; AUM does not poll for permission changes or queue old events. When the explicit Settings test action grants permission, AUM reevaluates only the current provider snapshot. Windows retains its existing synchronous mark-before-toast semantics and delivery path.

Each in-flight alert is coalesced by provider/window to prevent concurrent scheduling races. The stable native request identifier includes provider, window and severity. Repeating the same severity in a later reset cycle intentionally replaces the previously delivered notification with the same identifier instead of stacking a stale alert; an escalation has its own severity identifier. Scheduling acceptance means only that macOS accepted the request. It does not guarantee user-visible presentation, which remains controlled by authorization, the per-app system settings, Focus and Notification Center. The native delegate is strongly retained on the main thread because `UNUserNotificationCenter.delegate` is weak. Its `willPresent` callback queries current system preferences and requests the allowed alert/banner, Notification Center list and sound presentation while AUM is active. On event-loop shutdown AUM detaches the delegate and releases it; pending completion closures own their callback state independently. Windows behavior is unchanged.

The app consolidates notification authorization checks and scheduling. Refresh and bridge events never trigger a permission prompt: an undetermined state is suppressed, and denied or unavailable states produce localized Settings feedback in Ukrainian, English, Polish and Russian. The explicit **Show test notification** Settings action is the only path that may request alert authorization, and only when macOS reports `NotDetermined`; repeated clicks are coalesced while a permission request is pending, and AUM does not re-prompt after denial. A later normal refresh reevaluates the latest snapshot after authorization is enabled in System Settings. AUM requests sound authorization with alert authorization, but attaches the default sound only when macOS reports sound enabled, preserving system sound preferences. The Windows-only popup-duration preference is hidden on macOS, where the system controls presentation duration. A missing main-bundle identifier is treated as unavailable. This follows Apple's [`UNUserNotificationCenter`](https://developer.apple.com/documentation/UserNotifications/UNUserNotificationCenter), [`willPresent` delegate callback](https://developer.apple.com/documentation/usernotifications/unusernotificationcenterdelegate/usernotificationcenter%28_%3Awillpresent%3Awithcompletionhandler%3A%29) and [notification authorization guidance](https://developer.apple.com/documentation/usernotifications/asking-permission-to-use-notifications).

### Validation and QA evidence

The full locked, offline workspace suite passed **377 tests**: 55 Core, 3 bridge-helper and 319 UI tests (including seven macOS notification policy tests), with no failures. Targeted cases cover unaccepted candidates remaining eligible after a scheduling failure, reset-cycle changes invalidating stale candidates, duplicate candidate suppression, permission-state transitions, concurrent permission-request coalescing, in-flight duplicate suppression, system sound preference and existing threshold/rearm semantics. Tests use synthetic events/snapshots and do not contact providers, request system permission or deliver a native notification.

The adapter compiles on the macOS host. This checkout is the raw release executable rather than the final `.app` bundle and has no stable `CFBundleIdentifier`; accordingly, no native Notification Center delivery, foreground presentation, authorization grant/denial, unavailable-service behavior, settings action or shutdown with native callbacks in flight was claimed as GUI-tested. No test notification was requested and no permission prompt was shown. Native delivery acceptance remains an owner QA item after packaging.

### M7 packaging requirements

Before owner-facing notification QA, M7 must create the macOS `.app` bundle with a stable unique bundle identifier and appropriate `Info.plist` identity, then verify `NSBundle.mainBundle().bundleIdentifier()` at runtime. M7 must explicitly verify: foreground and background presentation; the Settings test notification; first-run authorization, denial and subsequent authorization; recovery of suppressed current events without duplicates; shutdown while native callbacks are pending; and actual notification delivery from the final `.app` bundle. Signing and notarization remain distribution requirements: Apple requires valid code signing before notarization, but this implementation adds no notification-specific entitlement. See Apple's [bundle structure](https://developer.apple.com/go/?id=bundle-structure) and [distribution preparation](https://developer.apple.com/documentation/Xcode/preparing-your-app-for-distribution) guidance. M6.4 does not create that packaging or change the approved app identity.

The previously recorded M6.3c limitations remain: Claude reset timestamp format needs further evidence; real-session Claude statusLine bridge delivery and graphical VS Code panel delivery remain unverified; Apple Silicon and Windows EXE/MSIX native smoke tests remain outstanding. No live provider request was made for M6.4.

### M6.4 final targeted audit follow-up · N1–N4

**N1 — Windows event ordering.** The initial Core regression verified the ordered engine path. Independent review found that the application still called the coalescing API on Windows. The runtime correction restores the path from baseline `9c149cac84835540c40e46b10d727002c55885d4`. Non-macOS `AlertRuntime::refresh` calls `AlertEngine::refresh` and saves the state before delivery. Windows passes the ordered events to `TrayNotifier::notify`. macOS calls `AlertEngine::candidates` and marks a candidate accepted only from the native scheduling completion. Runtime tests feed synthetic `UiSnapshot` fixtures directly into `AlertRuntime::refresh` for duplicate keys within a cycle, duplicate keys across a reset, and a standard single limit.

**N2 — scheduling race.** The alert scheduling callback commits accepted state while holding the per-key RAII reservation. The notification adapter explicitly drops the reservation before invoking the callback that queues the Slint snapshot recheck. The authorized Settings Test path also queues its recheck after releasing its reservation. Coalesced Test clicks leave authorization-pending feedback visible. The reservation test verifies that the key is held during the commit and available during the follow-up, and retains rejection and cancellation coverage.

**N3 — reset timestamp enrichment.** Alert windows now persist a backward-compatible `cycle_generation` (missing values deserialize as generation zero). Learning a first reset timestamp after an unknown reset does not increment the generation, so a valid pending callback for that same cycle remains acceptable. A strictly later known reset increments the generation, rearms severity, and rejects callbacks from the older cycle. Tests cover unknown-to-known enrichment and stale callbacks across a known quota reset; reset timestamps are never inferred.

**N4 — Settings and system preferences.** Stored Settings feedback now has its own `MacAuthorizationFeedback` type. `PermissionPending` is recorded only after AUM successfully starts the single in-flight authorization request. Scheduling acceptance clears authorization feedback and restores the normal Settings description; it is not shown as a persistent “accepted” status. Failed test scheduling is transient. Authorization denial, disabled banners with Notification Center list still enabled, disabled presentation channels, and unavailable service have distinct localized copy in all four languages. The foreground delegate re-reads current macOS authorization, alert style, Notification Center and sound settings and requests only the corresponding alert/banner, list and sound presentation options. Duplicate cfg attributes and redundant status-update branches were removed.

The final runtime correction passed all five checks on Intel macOS: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `cargo test --workspace --locked --offline`, `cargo build --release -p agent-usage-monitor-ui --locked --offline`, and `git diff --check`. The workspace passed **387 tests** (57 Core, 3 bridge-helper and 327 UI), preserving all 384 previous tests and adding three runtime regressions. The macOS assertions executed locally. The Windows assertions are compiled into the same regression tests on Windows and still require execution on a Windows host. Tests used synthetic data. No provider requests, native permission prompts or Notification Center deliveries occurred.

### M6.4 finalization

The coordinator accepted the remediation. The pre-commit review on `feat/macos` reconfirmed the ordered Windows refresh, asynchronous macOS candidates, acceptance before reservation release, recheck after release, and persistent authorization-pending feedback on coalesced Test clicks. The Intel macOS re-run passed formatting, locked offline workspace and all-target checking, locked offline workspace tests, the locked offline UI release build, and the Git whitespace check. All **387 tests** passed again (57 Core, 3 bridge-helper and 327 UI), including the three application runtime regressions. The post-push Windows CI gate will verify that the same runtime tests execute with the Windows assertions. M6.5 remains outside this milestone.

The first Windows CI run passed formatting and static MSIX validation, then stopped at Clippy before running tests. It flagged the macOS notification identifier as dead code in the Windows binary and the shared alert delivery signature for its argument count. The follow-up compiles the identifier only on macOS and in tests and documents the narrow Clippy allowance for the shared delivery entry point. The Windows alert refresh and delivery logic are unchanged. The follow-up push triggers the complete Windows CI gate again.

M7 packaged-app acceptance remains mandatory for actual Notification Center delivery, foreground/background presentation, the Settings test action, permission grant/denial/subsequent authorization, suppressed-event recovery without duplicates, and shutdown while native callbacks are pending. These code-level tests do not claim those native runtime outcomes.

## M6.5 · macOS reliability and performance hardening

The working tree started clean on `feat/macos` at `77e40670e2fcc0791a76f6e8c399554f27a7c32d`, matching the upstream and the remote branch tip. The [accepted baseline Windows run](https://github.com/valenticus/agent-usage-monitor/actions/runs/47144326175) passed 274 tests, including all three M6.4 application runtime alert regressions, Clippy, and the Windows build.

### Discovery and refresh reliability

- Codex previously selected the newest matching directory, which could run an obsolete executable after a VS Code extension rollback. It now selects the sole active matching registration in `extensions.json`, excludes folders marked in `.obsolete`, and fails closed on multiple active candidates or invalid selected metadata. An absent registry leaves the VS Code fallback unavailable. Explicit override, standalone, and trusted PATH precedence remain as before. The extension candidate still checks executable ownership and mode, Mach-O architecture, canonical containment, strict Apple-chain OpenAI Team ID, and the bounded app-server help check.
- Both providers bind bounded metadata reads to the file identity recorded from the same descriptor. The shared reader requires a regular trusted-owner file with no group/other write permission, rejects symlinks, and bounds the read even if the file grows. Codex rechecks the verified executable and extension identities before publishing a successful resolution. Claude retains its existing selection and verification policy, with its post-verification check now comparing the registry and manifest identities captured while reading. Cached identities include owner and change time. Cache hits reuse verification. Executable replacement, manifest or registry changes, and changes to `.obsolete` invalidate the relevant extension cache. Existing process-group cleanup, discovery deadlines and failure throttling remain in place.
- On macOS, disabling Codex cancels the existing operation and awaits cleanup before discarding its result. Enabling Codex refreshes once immediately and resets the interval so the initial overdue tick cannot run a second request. The five-minute interval and Windows refresh code remain intact. Each provider has one worker with serialized requests. The existing timer/manual paths, one-slot queues, wake delay and recent-success suppression remain. Claude's CLI scheduler already cancels on provider or CLI opt-out and retains its failure cooldown. Stale data continues to come from the last successful observation, with the existing 900-second threshold.
- Release shutdown testing reproduced an unbundled-app crash in both the accepted baseline and the M6.5 performance build. Crash reports identify `shutdown_macos` calling `UNUserNotificationCenter.currentNotificationCenter()` even though startup skipped notification setup for the missing bundle identity. Teardown now calls the native detach only when AUM holds a delegate installed at startup and retains that delegate through the detach. A regression verifies teardown leaves the native service untouched when no delegate was installed. Native delivery and authorization paths are unchanged.
- Six synthetic regressions cover Codex registry rollback and obsolete-list invalidation, Codex executable replacement during verification, Claude registry replacement during verification, macOS Codex disable/cancel/discard, re-enable with an already-due interval tick, and notification teardown without an installed delegate. Existing tests cover timeout, process-group cancellation and reaping, resolver cache reuse and failure recovery, wake request suppression, provider-state retention and stale snapshots. No new parser, UI, timer cadence or notification behavior was introduced.

The installed active registry entries on this Intel Mac were Codex extension `26.51123.101703` and Claude Code extension `2.1.335`. Both selected binaries were x86_64 Mach-O and independently passed their strict all-architecture Apple signature requirements (16.79 s and 19.88 s respectively). The installed binary checks invoked only the system signature and file inspection tools. The resolver cache tests exercised repeated calls with mock verifiers and confirmed that cache hits avoid repeated verification.

### Deferred evidence and release gates

| Classification | Items |
| --- | --- |
| Safe to resolve in M6.5 | Codex registry rollback and invalidation, metadata replacement during verification, prompt Codex runtime disable and single re-enable refresh, unbundled notification teardown, and safe platform gating. |
| Requires real-account evidence | Exact rejected Claude weekly reset text, direct quota-bearing Claude status-line delivery from a real session, graphical VS Code-panel delivery, and current live CLI compatibility. Existing quota values and reset parser behavior stay as accepted. |
| Requires M7 packaging | Stable bundle identity, signing/notarization, native foreground and background Notification Center delivery, Settings Test, permission transitions, suppressed-event recovery, and pending notification callback shutdown. |
| Requires physical or platform QA | Apple Silicon discovery and resource measurements, Windows EXE/MSIX runtime smoke tests, native sleep/wake on the target systems, and multi-display placement. |

The five-minute cadence, recent-success wake suppression, queue coalescing, timeout and cleanup paths were reviewed against the scheduler and shared process tests. The release QA fixture exercises the actual macOS Codex worker and models a transport interruption by terminating its local RPC stream. Accepted tests exercise Claude's separate opt-in scheduler, stale snapshot behavior, and preservation of one provider's data when the other fails. Simultaneous native live-provider operation and physical sleep/wake were outside the synthetic run.

### Validation and measurement status

The locked offline Intel macOS test run passed **393 tests** (57 Core, 3 bridge helper, 333 UI), preserving all 387 accepted tests. The locked offline all-target check passed with 62 app-target and 28 test-target warnings, down from 79 and 34 in the accepted baseline. Platform gates cover Windows Settings geometry, startup reconciliation, notification helpers and selected tray helpers. Test-only builds retain the previously accepted cross-platform tests. No global lint allowances were added. Formatting, locked offline release build and the Git whitespace check also passed.

### Intel macOS release measurements

The baseline and the M6.5 performance build, measured before the teardown guard, used separate temporary profiles and the same synthetic native Mach-O Codex executable. Claude and alerts were disabled. The fixture handled the production app-server RPC exchange locally and provided successful, interrupted and hanging responses. Samples use `ps` CPU and RSS, `ps -M` thread count, and direct child count. The baseline run used an outbound-network-denying launch profile. The corrected run used a validated fixture override, restricted PATH and an empty extension/install search in its isolated home so it could also exercise normal process group shutdown. Each build was measured once under these different launch conditions. There is no baseline physical-footprint measurement. The RSS difference cannot be confidently attributed to M6.5.

| Activity | Baseline CPU / RSS / threads / children | M6.5 CPU / RSS / threads / children |
| --- | --- | --- |
| Menu Bar idle, before interaction | 0.0% / 81.3–81.4 MiB / 5–9 / 0 | 0.0% / 84.8–84.9 MiB / 5–8 / 0 |
| Five hover previews | 0.2–0.4% / 82.0–82.9 MiB / 7–8 / 0 | 0.3–0.8% / 81.6–82.5 MiB / 6–8 / 0 |
| Five Main Usage interactions | 0.1–0.4% / 85.8–86.8 MiB / 8 / 0 | 0.2–0.4% / 85.2–86.9 MiB / 8 / 0 |
| Five Settings interactions | 0.0–0.3% / 114.4–115.0 MiB / 8 / 0 | 0.4–0.8% / 114.4–135.1 MiB / 9 / 0 |
| Three manual synthetic refreshes in flight | 0.1–0.9% / 115.1 MiB / 7–8 / 1 | 1.1–3.3% / 135.2–135.3 MiB / 9 / 1 |
| Extended idle after interactions | 0.0% / 115.0–115.2 MiB / 5–8 / 0 | 0.0% / 128.9–129.1 MiB / 5–9 / 0 |
| SIGTERM with stalled provider and descendant, before the teardown fix | 1.9% / 115.1 MiB / 7 / 1 | 2.0% / 129.0 MiB / 7 / 1 |

WindowServer confirmed all five Main Usage open/close cycles and all five Settings open/close cycles on the corrected release. Before interaction, both builds were within the historical 73–93 MiB RSS range. The corrected run showed a higher resident step during Settings, then leveled off. Two `vmmap` samples over four minutes apart recorded the same 26.7 MiB physical footprint and 16.6 MiB of default-zone allocations, with 37.7 MiB resident in reusable large-allocation regions. The observed plateau and allocator readings show no evidence of a leak in this run. They do not prove the absence of a leak. Source review found the shared one-minute countdown and freshness update, existing five-minute provider cadence, and event-driven hover timers. The Windows high-frequency presentation timers remain gated.

Both performance runs completed successful manual refreshes, published a synthetic transport failure, recovered on the next manual refresh and returned to zero children. On M6.5, the automatic fixture execution began approximately 300 seconds after the final manual refresh completed. The shutdown samples include one direct helper and its separate descendant. Both pre-fix runs removed the provider processes (1.046 s baseline and 0.837 s M6.5) and then exited via SIGSEGV in notification teardown. The final release passed three isolated SIGTERM runs with the provider and its descendant blocked in startup RPC. The app exited with code 0 in 0.069–0.185 s and both fixture processes were gone in all three runs. Immediately before SIGTERM these fresh launches sampled 45.6–72.4% startup CPU, 79.1–86.7 MiB RSS, 8–9 threads, one direct child and one descendant. These startup samples are distinct from the warm shutdown row.

Darwin reported `EPERM` while signaling already-exited provider leaders. A local process-group control reproduced the diagnostic for an exited `true` process and successfully signaled a live `sleep` group. The fixture logs and PID checks confirmed successful reaping. The existing provider cleanup code was retained.

### Final audit remediation

The independent audit passed with conditions and independently ran all 393 tests from the initial M6.5 work. F6 adds an application resolver regression that atomically replaces Codex's `extensions.json` during signature verification. Resolution rejects the old selection as untrusted, leaves the success cache empty, and then reports the extension unavailable when the replacement registry is read after the failure cooldown.

#### Installed executable probes

Both existing debug discovery-only entry points passed through the production resolver and its final identity check on Intel macOS. The probe environment was restricted to a temporary home and directory, a system-only PATH, and a link to the installed VS Code catalog. The sandbox denied networking. Only the existing signature, version and help diagnostics ran. Neither probe initiated a provider request or an account operation.

| Provider | Sanitized source and architecture | First resolution | Second resolution |
| --- | --- | --- | --- |
| Codex | VS Code extension, x86_64 | 16,908 ms | 0 ms reported, verified cache reuse |
| Claude Code 2.1.335 | VS Code extension, x86_64 | 23,435 ms | 0 ms reported, verified cache reuse |

#### Fail-closed synthetic QA preflight

The preliminary performance launch used `"language": "en"` instead of `"english"`. The production loader rejected it, and application startup used default settings with Codex enabled and settings writes disabled. With no fixture override loaded, the worker used automatic discovery and logged a failed refresh. The records cannot establish whether the installed CLI contacted a provider. The launch was stopped and excluded from measurements. Later benchmark refreshes used the local fixture only. Production fallback remains unchanged.

Use one private, disposable home and temporary directory per run. Start from an empty extension catalog and use a fixture executable built from reviewed local source. Use its canonical absolute path as `macos_codex_executable_override`. Enable Codex only. Disable Claude, background CLI refresh, the macOS Claude bridge, alerts, and update checks in the temporary settings. Use `env -i` to supply only the isolated `HOME`, `TMPDIR`, a restricted system-only `PATH`, and the local fixture's inputs. Keep the environment identical across preflight and launch. Do not copy real extensions or provider configuration into this home.

1. With that environment, run the debug app with `--qa-validate-synthetic-settings=<canonical fixture path>`. It calls the production settings loader against the same path the release app will read. Invalid settings, a missing or mismatched fixture override, or unsafe feature switches exit nonzero before any worker starts. Require exit 0 and `QA_SYNTHETIC_SETTINGS: valid`. Treat any other result as an aborted measurement.
2. Before any release launch, enforce and test an OS sandbox policy that denies network access and denies executable launches except the canonical release app and local fixture. On the Intel QA host the `sandbox-exec` policy used `(version 1)`, `(allow default)`, `(deny network*)`, `(deny process-exec)`, and `(allow process-exec (literal "<release app>") (literal "<fixture>"))`. Use exact file paths, with proper escaping for sandbox string literals. Verify the fixture can run its local help check and that an unrelated executable such as `/usr/bin/false` fails at exec with an explicit sandbox denial. Confirm the override still names the allowed fixture. Abort if these checks fail. The allowlist keeps installed provider executables from launching even if settings become invalid after the preflight.
3. Launch the release app under the verified policy with the same isolated environment. Verify that the recorded child is the intended fixture and that it exchanges only synthetic data. Label the launch policy in the measurements because sandboxing can affect comparisons and process diagnostics.

#### Deferred audit findings

- **F3:** Windows retains its existing scheduling. A disabled Codex interval can still be overdue when Windows re-enables it, which can run a periodic refresh soon after the immediate refresh. The macOS timer reset does not apply to Windows.
- **F4:** Codex RPC has a 15-second request timeout and a five-second cleanup budget. Claude's CLI operation has a 90-second deadline, with a two-second macOS cleanup wait after cancellation, timeout, or process I/O failure. Discovery uses a 120-second deadline with individual verifier limits and a two-second cancellation cleanup wait. The discovery wait bounds how long the caller waits, and synchronous filesystem operations in the blocking task can outlive that wait. Process-group cleanup targets the group and reaps its leader. The provider worker join on application shutdown is separate from these budgets.
- **F5:** M7 must verify that a bundled app detaches an installed notification delegate before releasing it, including shutdown with native callbacks in flight.
- **F7:** Both VS Code fallbacks consult the default `~/.vscode/extensions` catalog. VS Code Insiders, alternate extension roots and profile-specific extension registrations require separate evidence and support.

#### Final validation

The hardened procedure rejected the invalid language before starting workers, accepted the explicit fixture profile through the production loader, and enforced both the exec allowlist and network policy. A sandboxed release run exchanged one synthetic RPC response with the fixture and exited cleanly on SIGTERM.

All five requested checks passed on Intel macOS with the lockfile and offline mode enforced for check, test and build. The workspace passed **395 tests** (57 Core, 3 bridge helper and 335 UI), preserving all 393 independently accepted tests. The final all-target check emitted 62 app-target and 28 test-target warnings, and the release build emitted 62 warnings. The accepted 274-test Windows baseline remains the pre-push reference. The same Windows workflow gates finalization on formatting, Clippy, tests, build and static MSIX validation.

## M6.6 · Comprehensive macOS integration QA

QA ran on `feat/macos` at `540bb904a5e48b638e285114f65d681349d425b1` (clean tree, equal to `origin/feat/macos`). The Windows CI run for that commit passed: 54 + 3 + 1 + 216 = **274** tests plus formatting, Clippy, build and static MSIX validation. Only this file was changed by M6.6; no production code was modified. Status values: PASS, FAIL, BLOCKED, NOT TESTED. Intel macOS only.

### Isolation (PASS, with recorded deviations)

- Release app, isolated `HOME` and `TMPDIR` (separate single-instance lock), `env -i`, system-only `PATH`, explicit local Mach-O fixture as `macos_codex_executable_override`, Codex only.
- The debug `--qa-validate-synthetic-settings` preflight returned `QA_SYNTHETIC_SETTINGS: valid` for the profile and `settings_invalid` (exit 2) for `"language":"en"`.
- `sandbox-exec` policy `(allow default) (deny network*) (deny process-exec)` plus a literal allowlist of the release app and the fixture. Verified: fixture help check runs, `/usr/bin/false` and `curl` fail at exec, and a sandboxed Python TCP connect is denied.
- Deviations: (1) the fixture had to live under the git-ignored `rust/target/` because discovery rejects any ancestor directory that is group/other writable, including `/private/tmp`; (2) scenarios needing Claude enabled or alerts enabled start from the preflighted profile and then edit the temporary settings file, because the preflight rejects those switches by design (containment there relied on the exec allowlist, restricted PATH and network denial, not the preflight); (3) a person physically used the isolated instance's windows at times (hardware-numbered events in the menu-bar trace), which toggled Claude and Background refresh in the temporary profile once. The sandbox contained it (`CLAUDE_REFRESH ... category=cli_missing`); no Claude executable ran. Pointer-driven steps were repeated or replaced by accessibility actions and restart-based checks.
- The owner's own AUM (PID 26214, live Claude and Codex settings, live bridge socket) was running throughout and was not touched.
- No real provider account was contacted and no notification permission prompt was possible (unbundled app: native notification service never initialised).

### Confirmed defect

**D1 — Activation policy reverted to Regular after startup (RESOLVED, originally High).** Baseline sampling showed Accessory at about 0.3 s and Regular with a Dock item by about 0.6 s. AUM now passes Accessory explicitly to winit's event-loop builder. See the [source diagnosis and native remediation evidence](#m66-remediation-follow-up) for the startup, window lifecycle, and extended idle checks.

### Functional matrix

| Area | Status | Evidence |
| --- | --- | --- |
| Safe QA environment and fail-closed preflight | PASS | See Isolation. |
| Startup | PASS | Main window hidden off-screen at start; status item registered; first background refresh completes against the fixture. |
| Single instance | PASS | Second launch with the same `TMPDIR` exits 0 with `INSTANCE: another AUM instance already owns this user session`. |
| Menu Bar-only background operation | PASS | D1 resolved. See the [remediation QA matrix](#remediation-qa-matrix). |
| B2 icon rendering across quota levels | NOT TESTED | Screen Recording is not granted, so pixels cannot be read. A 32x24 status-item window is present. Only unit tests cover icon rendering. |
| Codex provider | PASS | Fixture 20%/40% used shows 80%/60% remaining; 55%/70% shows 45%/30%. |
| Claude provider disabled | PASS | "Disabled" with provider-specific text. |
| Claude provider enabled without data | PASS | Row shows Unavailable with em dashes, alongside live Codex values. |
| Claude data delivery, both providers with data | BLOCKED | Needs the status-line bridge. The per-user socket path is fixed (`/private/tmp/aum-<uid>/claude.sock`) and is owned by the owner's running AUM; the bridge helper would deliver synthetic data into that real instance. |
| Error and stale states | PASS | Fixture `exit` and `malformed` failures keep the last good 80%/60% and label them "Stale data"; recovery restores "just now" with new values. |
| Transport hang and 15 s timeout | NOT TESTED | Hang mode was used only for disable-in-flight and shutdown. |
| 900 s stale threshold | NOT TESTED | Covered by unit tests only. |
| Manual refresh | PASS | Menu "Refresh limits" runs `id=N origin=Manual`; Claude skipped as disabled. |
| Automatic refresh | PASS | Background refresh at start and after re-enable. The five-minute tick was not re-observed in M6.6 (observed in M6.5). |
| Provider disable/enable | PASS | Disabling during a hung request removes the fixture and its descendant (0 processes); settings persist; re-enable runs exactly one refresh. |
| Hover preview | PASS | Appears about 468 ms after entry (target 400 ms), hides about 2.05 s after exit, centred under the status item at y=37, frontmost app unchanged (Finder before, during, after). |
| Single click / double-click / context menu | PASS | Single click inert; double-click opens Main Usage under the icon; right-click menu shows Open, Refresh limits, Settings, Exit; Esc dismisses; repeated opens work. Localized in all four languages. |
| Main Usage and Settings lifecycle | PASS | 30 open/close cycles via accessibility actions; close buttons hide the windows. |
| Theme | PASS | System, Light and Dark each persist; surface resolves to [246,246,246] Light and [40,40,40] Dark. |
| Languages (restart-loaded) | PASS | Ukrainian, Polish, Russian and English each load from the profile and localize the Main window and context menu. |
| Language switching in a running session | NOT TESTED | Interference from concurrent pointer input made the scripted attempt unreliable. |
| Settings persistence and restart | PASS | Codex toggle, theme and language persist and reload. |
| Notification candidates, dedup, reset | PASS (unit) | Covered by the 395-test suite. |
| Notification runtime, unbundled | PASS | With alerts on and 15% remaining, Settings shows "macOS Notification Center is unavailable"; no native calls, no prompt. |
| Notification delivery and authorization | NOT TESTED | Requires a bundled app (M7). |
| Shutdown with active provider and descendant | PASS | SIGINT 0.047 s, SIGHUP 0.252 s, SIGTERM 0.112 s; exit code 0; log `SHUTDOWN: <signal>` and `provider worker joined=true`; fixture leader and descendant gone. |

### Extended stability (PASS, no leak evidence)

Same release binary, profile and fixture; each cycle = hover preview, leave, double-click Main, close, open Settings from the menu, close. Sampled with `ps`, `ps -M`, `pgrep -P`, `footprint` and `vmmap -summary`.

| Point | CPU | RSS | Footprint | Threads | Children |
| --- | --- | --- | --- | --- | --- |
| Start | 3.7% | 82.8 MiB | 16 MB | 9 | 0 |
| After first 2 cycles | 0.1% | 181.8 MiB | 76 MB | 8 | 0 |
| After 10 / 20 / 30 further cycles | 0.1–0.5% | 157.9 / 158.8 / 131.5 MiB | 78 / 78 / 78 MB | 6 | 0 |
| After 120 s idle | 0.0% | 193.8 MiB | 59 MB (peak 152.6 MB) | 6 | 0 |

Footprint steps up on the first Settings use and then stays flat through 30 cycles; RSS moves in both directions. `vmmap` shows 101 MiB in MALLOC_LARGE_REUSABLE (85.7 MiB resident), which indicates allocator and renderer cache retention. A leak would show monotonic footprint growth, which was not observed. The M6.5 footprint (26.7 MiB) was measured under different conditions and is not directly comparable; one run per condition, no baseline-build comparison.

### Outstanding verification matrix

| Item | Classification |
| --- | --- |
| Real Claude reset-format evidence | NOT TESTED. Needs a real quota-bearing account; non-blocking for M7, document as a limitation. |
| Real-session statusLine bridge delivery | BLOCKED here (owner instance holds the endpoint) and NOT TESTED with a real session. Must be verified in M7 on a machine where AUM can own the socket. |
| VS Code graphical extension compatibility | NOT TESTED. Non-blocking limitation; discovery of the installed extension was verified in M6.5. |
| Physical sleep/wake | NOT TESTED. M7 or a documented limitation. |
| Multiple displays and mixed DPI | NOT TESTED. M7 (single built-in display only here). |
| Fullscreen Spaces and auto-hidden Menu Bar | NOT TESTED. M7. |
| Apple Silicon | NOT TESTED. M7 (release gate). |
| Windows EXE/MSIX native runtime | NOT TESTED here. Latest evidence is the 274-test Windows CI run. |
| Packaged-app notification delivery and authorization | NOT TESTED. M7 (release gate). |

### Regression validation

`cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline` (62 app-target and 28 test-target warnings), `cargo test --workspace --locked --offline` (**395 passed**: 57 Core, 3 bridge helper, 335 UI), `cargo build --release -p agent-usage-monitor-ui --locked --offline` (62 warnings) and `git diff --check` all passed.

### Remaining release blockers

1. D1 resolved for the unbundled app. See the [native remediation evidence](#remediation-qa-matrix). Packaged-app verification remains in M7.
2. Real-session Claude status-line bridge delivery (M7).
3. Packaged-app notification delivery and permission flows (M7).
4. Apple Silicon verification (M7).

### M7 acceptance checklist

- Menu Bar-only operation in the packaged app: no Dock icon or app-switcher entry for the whole session (`LSUIElement` and runtime policy).
- Dismiss the native context menu with the physical Escape key.
- Bundle identity, signing, notarization; delegate detach with pending native callbacks on shutdown.
- Notification permission grant, denial and re-authorization; delivery in foreground and background; Settings Test; recovery of suppressed events without duplicates.
- Real Claude status-line bridge delivery and reset-format capture on a machine where AUM owns the socket.
- B2 icon at several quota levels, Light and Dark menu bars, visually.
- Multiple displays with mixed DPI, fullscreen Spaces, auto-hidden Menu Bar, physical sleep/wake.
- Apple Silicon discovery, signing checks and resource measurements.
- Windows EXE and MSIX smoke tests on Windows hardware.

### QA harness notes

Synthetic mouse events carry `event_number=0`, which AUM's native click deduplication treats as duplicates, so the context menu opened only once per process until the harness assigned unique event numbers; this is a harness artifact, not an AUM defect. Accessibility `AXPress` works for menu items, Settings checkboxes and window buttons but does not switch Settings pages via the navigation radio buttons; those need a real click. The first accessibility query after a window opens can return no elements.

### M6.6 remediation follow-up

The remediation started on `feat/macos` at `540bb904a5e48b638e285114f65d681349d425b1`. The uncommitted QA report above was retained as the baseline record.

**D1 source diagnosis.** AUM had applied AppKit's Accessory policy before creating the Slint backend. Slint 1.19 used winit 0.30.13's default event-loop builder, which had no explicit activation policy. In winit's macOS `applicationDidFinishLaunching` handler, that state selects Regular for an unbundled application. AUM now passes an explicit Accessory policy through Slint's winit event-loop builder for the macOS Menu Bar app. This retains the initial Accessory assignment and prevents the launch callback from replacing it. The explicit window-focus and hover-preview paths remain unchanged. The debug Settings-only QA mode retains its prior lifecycle. The release and interactive regression results are recorded below.

**Bridge safety boundary.** The owner instance was identified by its executable path, UID and open descriptor on the per-user Claude socket. It will only be stopped with the owner's explicit authorization. A controlled synthetic launch can use a separate settings home and instance lock, an executable allowlist, and a deny-network policy with a narrow exception for the single local Unix socket. A disposable socket probe confirmed that the narrow exception permits local transport under the policy. AUM's production socket path is unchanged.

**Authorized bridge QA.** The owner authorized temporary SIGTERM of PID 26214. The owner was reverified immediately before shutdown. The process exited and its socket disappeared. The owner settings file's SHA-256 matched before and after the test window. The owner’s live AUM instance was intentionally left stopped after the test window. It was not automatically restarted, to avoid initiating real account refreshes.

The isolated release launched with loader-validated settings and used only a sandbox-allowlisted local Codex fixture. Claude Background refresh and alerts stayed off. The sender and receiver sandbox policies denied outbound network access, with an exception only for the bridge helper's connection to the exact local Unix socket. Before every send, the helper's harness verified the receiving process, socket ownership, and permissions. The private directory was mode `0700` and the socket mode `0600`.

- With the bridge initially off, no socket was created. Enabling Claude and Live updates in Settings created the endpoint. The sandboxed helper delivered 87% and 57% remaining from a synthetic payload. Settings showed Connected, and accessibility inspection showed both values in Main Usage and hover preview alongside the synthetic Codex values. Finder stayed frontmost during the preview.
- A second payload changed Claude to 66% and 35% remaining. The count of native B2 template installations increased from four to five following delivery. The status-item trace reported a 16 pt template image, a 48×48 bitmap and a 32×24 pt host. The trace verifies propagation to the native install path. Screen Recording access remains unavailable for visual pixel verification.
- SIGTERM joined the worker and removed the socket. Restarting the isolated app with its app-written temporary settings recreated the listener and accepted a new 75% and 48% payload. Turning Live updates off at runtime removed the socket. Turning it back on recreated a mode-`0600` socket with a new inode. The second graceful shutdown joined the worker and removed the socket. No synthetic data was sent to the owner instance.

#### Remediation QA matrix

The rows below update the corresponding entries in the baseline matrix above.

| Area | Status | Evidence |
| --- | --- | --- |
| Accessory policy, Dock and window focus | PASS | Native release app reported Accessory after launch, with hover shown and dismissed, with Main Usage focused after double-click, after Main Usage closed, and with Settings focused and closed. Dock accessibility showed no item for the QA app at startup, in Settings and after close. The background item remained available when both windows were closed. |
| Hover focus | PASS | Finder remained frontmost through the native hover preview, including during bridge snapshot display. |
| Context menu and explicit window actions | PASS | Right-click presented the native menu. Open and Settings took keyboard focus. Outside click dismissed the menu. Synthetic Escape dismissal was inconsistent. A test-harness artifact is the probable explanation. Physical Escape dismissal remains an M7 check. |
| Claude socket lifecycle and restart | PASS | Local endpoint permissions, runtime disable and re-enable, cleanup on graceful shutdown, and persisted opt-in on restart were confirmed with the isolated release. |
| Claude snapshot propagation | PASS | Helper delivery, Settings Connected state, Main Usage and hover preview values, and native B2 template installation were observed. On-screen icon pixels remain unverified. |
| Runtime language switching | PASS | The same release process switched Settings from English to Polish and back via its real Language control, retaining window focus and Accessory policy. |
| Stale snapshot expiration | PASS (unit) | Existing synthetic timestamps exercise last-known-good retention and stale classification at 901 seconds in the adapter and tray mapping. Native wall-clock expiration was not replayed. |
| Provider timeout | PASS | Native manual refresh against a stalled local Codex fixture failed after 15.005 seconds. The fixture leader and its descendant were reaped. The next local refresh succeeded. |
| B2 at different quota levels | PASS (native install and unit) | Native Main Usage showed 100%/100%, 1%/5%, and 0%/0%. Each update installed a B2 template. The renderer tests exercised B2 geometry and pixel invariants. Screen Recording is unavailable for on-screen pixel comparison. |
| Extended idle and Quit | PASS | All 13 native samples at 10-second intervals over two minutes showed Accessory with only the status item visible. Dock accessibility still showed no QA app item. The native context menu's Exit action joined the provider worker and the release process exited 0. |

#### Validation and remaining release gates

All five requested commands passed on Intel macOS. The locked offline workspace suite preserved **395 passing tests** (57 Core, 3 bridge helper, 335 UI). The new interactive test, `app_stays_accessory_after_winit_finishes_launching`, is excluded from unattended runs and passed when invoked explicitly in the WindowServer session. It launches an isolated demo child, waits for AppKit's finished-launching state, verifies Accessory and checks clean shutdown. App-target and release warnings remain at 62, and test-target warnings remain at 28. Windows code paths retain the previous backend setup. The accepted 274-test Windows CI run remains the native baseline.

Independent Claude review returned PASS WITH CONDITIONS and reported a passing WindowServer regression. The independent mutation test also passed by detecting the activation-policy regression when the correction was disabled. The production correction was retained.

M7 still owns the bundled Accessory and Dock check, including the bundle's `LSUIElement`, plus actual notification authorization and delivery, real-session Claude bridge and reset-format verification, and the physical device and display checks in the baseline matrix. The synthetic bridge blocker for this Mac was resolved without modifying the owner's profile. Independent targeted review and coordinator approval remain pending.

## M6.7 · Final native macOS window polish

Baseline `bbd4f676bed705ac153407f8b4187a0601ffb99a`. Not committed; awaiting owner visual acceptance and the independent Codex audit.

### Owner-approved requirements
1. Genuine AppKit window controls on Main Usage and Settings: native traffic lights on the left; red Close hides the window (never quits); yellow minimize and green zoom/full screen disabled; no custom Close button; dragging, keyboard focus and Accessory policy preserved; Cmd+W closes the active window; Cmd+Q still terminates gracefully.
2. Main toolbar: Refresh and Settings stay on the right; no gap left by Close; right-edge inset matches the native controls' left inset; controls vertically centred on the traffic lights; compact.
3. Main Usage and hover preview are about 9 % wider with an identical logical width; provider layout, horizontal padding, percentage and reset columns unchanged (extra width goes to the progress bars); hover preview stays frameless; Windows unchanged.
4. No Light/Dark, Settings, B2 icon, provider, refresh or notification regressions.

### Implementation
- `main.slint`: new `native-controls`, `controls-inset`, `controls-center-y` properties. With `native-controls` the window is framed, the Close button is dropped, `top-pad` follows the measured traffic-light centre (28 px row centred on it), the right glyph inset equals the measured left inset, and the drag region is kept. `flyout-width` is 480 with native appearance (macOS only) and 440 otherwise. Windows tokens are untouched.
- `macos_flyout.rs::configure_native_controls`: runs on the realized Main window. Applies FullSizeContentView, a transparent title bar and a hidden title through `NSWindow` (winit's attribute hook runs before Slint knows the title, so a title-keyed hook never matched), disables minimize and zoom through `set_enabled_buttons(CLOSE)`, measures the close button (12 pt circle centred in its frame) and re-applies the content size once if the style changed. The custom rounded-corner treatment is skipped for the framed window.
- `main.rs`: Main sets `native-controls`; Settings keeps its resizable frame and gets `set_enabled_buttons(CLOSE)` after show.
- `macos_menu_bar.rs`: the existing local key monitor also handles Cmd+W (`performClose` on the key window when it has a Close button). Shortcut matching now uses the Latin letter and falls back to the ANSI key code for non-Latin layouts. QA found the owner's Ukrainian layout reports "ц"/"й", so the previous Cmd+Q branch never matched there (AppKit's default Quit item masked it). Dvorak-style Latin layouts still match the letter.

### Measurements (logical points, synthetic data, two providers)
| Item | Before | After |
|---|---|---|
| Main / preview width | 440 / 440 | 480 / 480 (+9.1 %) |
| Main height | 235 + 8 (top padding) = 243 | 235 |
| Preview height | 185 | 185 |
| Traffic lights (AX frames, window-relative) | n/a (frameless) | close x=6, minimize x=26, zoom x=46, y=6, 16x16 |
| Toolbar | Refresh, Settings, Close; 16 px inset | Refresh, Settings; inset from AppKit metrics; row centred at y=14 |
Progress-bar length grew by the 40 pt of extra width; padding (16), name column and the percentage/reset columns are unchanged.

### Native QA (isolated synthetic profile, sandbox, no network, release build)
| Check | Result |
|---|---|
| Red Close (AXPress) hides Main, app stays alive | PASS |
| Yellow / green | PASS: AXEnabled=0 on Main and Settings; no AXFullScreenButton |
| Cmd+W | PASS: closes Settings, then hides Main; app stays alive |
| Reopen Main by double-click on the status item | PASS |
| Gear in toolbar opens Settings | PASS |
| Window sizes | Main 480x235, preview 480x185, Settings 720x626 |
| Accessory policy | PASS (`app_stays_accessory_after_winit_finishes_launching`) |
| Light and Dark Slint renders (Main, preview, Settings pages) | PASS, identical geometry |
| Hover timing/position and context menu | Unchanged code path; spot-checked with the hover preview at 480x185 |

Not verified: Screen Recording is not granted, so `screencapture` of other windows returned only the wallpaper. The images in `qa/snap` are Slint content renders (no native title bar). Traffic-light inset parity is therefore based on AppKit metrics and AX frames, not on pixels. Languages and one-provider layouts are covered by the layout tests, not by a fresh visual pass. Physical keyboard (non-synthetic) Cmd+W, Cmd+Q and Escape remain for the owner or M7.

### Validation
`cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline` and `git diff --check` pass. `cargo test --workspace --locked --offline` passes with 398 tests (395 plus three new: traffic-light geometry, native toolbar mirroring, shortcut matching). The interactive WindowServer test passes. `cargo build --release -p agent-usage-monitor-ui --locked --offline` succeeds. Windows was not built on this machine; its tokens are asserted unchanged (`windows_geometry_tokens_are_unchanged`, 440 px).

### Final owner QA corrections

The initial M6.7 release reproduced all three observations in an isolated demo. AppKit accessibility reported 30 pt between the toolbar button centres and 20 pt between Close and Minimize. While Main Usage had focus, the native hover trace reached the 400 ms deadline and reported `main_active=true` as the reason for suppression. Dragging Main Usage from `(853,37)` to `(570,285)` and closing it made the next opening reuse `(570,285)`.

- The toolbar now uses the AppKit traffic-light centre pitch, with 20 pt as the fallback. Native buttons use the measured pitch as their hit width and retain the 28 pt row height and 16 pt glyphs. The glyph edge inset and vertical alignment remain driven by AppKit. Windows keeps its 30 pt pitch and 28 pt hit width.
- The actual macOS hover path is `MacosHover`: AppKit tracking-area callbacks start its 400 ms one-shot, and the due callback checks `HoverFlags::should_show()` before dispatching `preview.hover()`. That production path does not suppress hover because Main Usage is focused; the preview remains non-activating. The two-second leave timer and native context-menu suppression remain in place. The preview rests off-screen between hovers so winit does not re-show it with `makeKeyAndOrderFront`. The obsolete shared `hover_timer_foreground` helper was removed; Windows keeps its foreground suppression in the shared pointer scheduler.
- A fresh macOS Main Usage opening reads the current native status-item anchor and its display work area in logical points. Main and preview use the accepted shared anchor; an unavailable status-item frame uses the primary work area. An already visible Main Usage window is only focused by Open and retains its dragged position. Windows keeps its saved-position path and Settings keeps its existing placement behavior.

**Final remediation validation:** `cargo fmt --all -- --check` passes. `cargo check --workspace --all-targets --locked --offline` passes. `cargo test --workspace --locked --offline` passes with **401 tests** (57 Core + 3 bridge + 341 UI), preserving all 398 prior passes and adding three focused regression assertions/tests for traffic-light pitch, focused-Main preview dispatch at the existing 400 ms deadline, and reopening from the current status-item anchor after a simulated drag. The unattended suite reports the interactive WindowServer test as ignored, as designed. `cargo build --release -p agent-usage-monitor-ui --locked --offline` succeeds. The explicit interactive command `cargo test -p agent-usage-monitor-ui --test macos_menu_bar_lifecycle --locked --offline -- --ignored --nocapture` passes in WindowServer: the isolated child stayed accessory after Winit finished launching and shut down cleanly. `git diff --check` passes. Existing cross-platform dead-code warnings remain; Windows runtime/build was not run.

**Historical owner visual QA demo (PID 44374 stopped).** The detached `--demo` process used isolated HOME `/tmp/aum-m67-owner-qa.En6qOD` and synthetic values; its startup trace confirmed Menu Bar host geometry, 2× backing scale and the B2 icon bitmap. It made no provider requests and did not access owner settings.

**Checkpoint at this stage (superseded by the owner acceptance below):** physical confirmation of focused-Main hover, toolbar spacing against rendered traffic lights, dragging, and current-anchor reopening was still pending. The owner later approved the native window design in Light and Dark and reported final manual QA 4/4 PASS.

### M6.7 · Final two owner QA defects (2026-12-04)

Owner manual QA reported two failures: Main Usage reopened at its last dragged position, and the first Settings page had a small vertical scroll. The corrective implementation and its subsequent owner acceptance are recorded in this section and later M6.7 records.

**Native QA tooling.** A Swift helper (scratchpad, not in the repo) reads AX window frames and WindowServer bounds (`CGWindowListCopyWindowInfo`, on-screen flag and frame), double-clicks and right-clicks the status item with real HID events, presses context-menu items through AX, drags Main by its header with real mouse events and clicks the red Close button. Synthetic clicks need a unique `mouseEventNumber`; otherwise the status-item monitor correctly discards them as duplicates. Every run used `--demo` with a temporary HOME and TMPDIR and `AUM_TRACE_MENU_BAR=1`. No real providers were contacted and no owner settings were read or written.

**Defect 1, Main Usage position: root cause.**
- The owner's demo binary (built 23:05:07 after the last source edit at 22:59:37) was not stale. On that binary, drag → red Close or Cmd+W → double-click or menu Open reopened at the anchor `(888,234)` in every synthetic cycle. A 1.5 ms WindowServer timeline showed no intermediate frame at the old position.
- A native discrepancy reproduces the reported symptom. AppKit can order Main out without a close request, for example when the application is hidden (simulated with AX `AXHidden`) or when the window is on another Space. Slint's `is_visible()` follows only Slint's own show and hide calls, so it stays `true`. `open_full` then took the "already visible" branch and only called `focus_window`. Measured on the old code: dragged to `(588,454)`, application hidden (`on=false`), double-click left Main hidden. When it was shown again, it appeared at the dragged `(588,454)` with no recalculation.
- The owner's exact close method was not captured (the trace of PID 44374 was not persisted), so it is not proven that this was the owner's path. It is the only path found that produces the symptom on the release binary.

**Defect 1 fix.** `Flyout::open_full` decides between Focus and Present with `open_action(mode, slint_visible, native_on_screen)`. On macOS, `native_on_screen` is `NSWindow.isVisible && isOnActiveSpace && !NSApp.isHidden` (`macos_flyout::native_presence`). A window that Slint believes is shown but that is not on screen is hidden through Slint, the application is unhidden without activation, and the normal hidden-window presentation runs. That presentation places Main at -32000, shows it, and positions it from the current status-item anchor. A window that is really on screen is only focused and keeps its dragged position. The trace now logs every open decision and the native frame after positioning. Hover preview, Windows and Settings placement are unchanged.

**Defect 1 native results (final release binary, logical pt, WindowServer frames).**
| Cycle | Open via | Opened at | Dragged to | After Close |
|---|---|---|---|---|
| 1 | double-click | 888,234 | 798,289 | off screen |
| 2 | menu Open | 888,234 | 708,344 | off screen |
| 3 | double-click | 888,234 | 618,399 | off screen |
| 4 | menu Open | 888,234 | 528,454 | off screen |
| 5 | double-click | 888,234 | 438,509 | off screen |
| 6 | menu Open | 888,234 | 348,564 | off screen |
| App hidden | double-click | 888,234 (was stuck hidden, then 588,454) | 588,454 | AppKit hidden |
| Already visible | double-click | stays at 688,384 (action=Focus) | n/a | n/a |
Closing used the red Close button (real click). Cmd+W was tested earlier with synthetic key events. Synthetic Cmd+W is unsafe when AUM is not the active application, because the key event reaches the frontmost application. One such event in this session went to the previously frontmost application.

**Defect 2, Settings height: root cause.** On macOS, Settings height is computed on the hidden window before it is shown. Windows has a post-show re-measure, but macOS had none. Native measurement before the fix (English, General): NSWindow frame 626, client 598, title bar 28, scale 2.0, Flickable viewport 598, General content 611, **scroll extent 13**. The other pages measured 482 (Notifications) and 590 (About).

**Defect 2 fix.**
- `macos_fit_settings_height` sets the client height to `macos_settings_client_height(required, work_area, title_bar)`. That value is the tallest page's measured height rounded up to a whole point, limited to the display's visible frame minus the native title bar, with no extra padding.
- The fit runs right after `show()`. It also runs whenever `required-settings-height` changes, through a new Slint `changed` → `required-height-changed` callback. Tab, language and content changes all go through that callback.
- `keep_inside_work_area` clamps both horizontal and vertical frame origins to the display's visible work area when the window grows or is repositioned. Settings height on macOS remains content-measured and automatic; manual size persistence is Windows-only. The 720 pt width and visual design are unchanged. Windows code paths are untouched.

**Defect 2 native results (final release binary).** In all four languages (en, uk, pl, ru), every page (General, Notifications, About, then General again) measures: frame 639, client 611, title bar 28, scale 2.0, work area 1025, viewport 611, content 611, **scroll extent 0.00**. Russian About is 603 and still fits within 611. A display too short for the content keeps scrolling (unit test).

**Regression tests (3 new).**
- `flyout::open_focuses_only_a_window_that_is_natively_on_screen`: Slint-visible but AppKit-hidden Main must be Presented, not Focused.
- `macos_settings_height_follows_content_and_caps_at_the_work_area`.
- `macos_settings_fit_leaves_no_scroll_on_any_page_or_language`: reproduces the stale-height scroll (> 12 pt), then asserts zero extent on every tab in all four languages on one window across live language changes, no extra height, scrolling kept on a short work area, and that language changes fire the refit callback.

**Validation.**
- `cargo fmt --all -- --check` passes after `cargo fmt`.
- `cargo check --workspace --all-targets --locked --offline` passes.
- `cargo test --workspace --locked --offline`: **404 passed** (57 Core + 3 bridge + 344 UI). That is all 401 previous tests plus 3 new ones, with 1 interactive test ignored as designed.
- `cargo build --release -p agent-usage-monitor-ui --locked --offline` passes.
- The interactive WindowServer test `app_stays_accessory_after_winit_finishes_launching` passes.
- `git diff --check` passes.
- Windows was not built on this machine.

**Historical owner QA demo (PID 48096 stopped).** It used `--demo` with isolated HOME/TMPDIR under `/tmp/aum-m67b-ukrainian.FP0Cza`; its synthetic settings and log are historical and are not present as a running process.

**Remaining for the owner.**
- Confirm Main reopening with physical double-click, physical drag and the close method normally used. If it still fails, the `main open request` and `flyout presentation ... native_frame` lines in that log show the decision and the real frame.
- Physical Cmd+W.

Do not commit, push, modify main or start M7 until requested.

### M6.7 · Final positioning and visual consistency (2026-12-04)

The owner's screenshot showed Main Usage and the hover preview open at the same time. This section records the pre-acceptance investigation and correction; final owner acceptance follows in chronological order below.

**Positioning.**
- Main opened 197 pt below the status item because `present` reserved the preview's height plus a 12 pt gap, even when no preview was visible. `macos_flyout::placement`/`anchored_position` no longer take a preview height. Main and the preview now share one anchor directly below the status item: `(889,37)` on this display, with the status item at x 1113–1145.
- Native QA exposed a follow-on issue. After context-menu Open, the menu closes with the pointer still over the icon. Hover then resumed, and after 400 ms the status-level preview covered the new Main toolbar at the shared anchor. Drags and Close clicks then hit the preview.
- `MacosHover::open_full` now sets `awaiting_exit` through `HoverFlags::opened_main`. `should_show` stays false until the pointer leaves the status item (`exited_icon`); a later hover works normally. The 400 ms and 2 s timers are unchanged.
- The native-visibility fix from the previous section (`open_action`, hidden or other-Space reopening) is unchanged.

**Visual comparison (final accepted AppKit properties).**
| Property | Hover preview | Main Usage |
|---|---|---|
| Style | borderless preview | titled, native controls, full-size content |
| Opaque / background | false / clear | false / clear |
| Content layer | radius 12, masksToBounds, borderWidth 0 | square clipping, opaque Slint content, borderWidth 0 |
| Native controls | none | genuine AppKit traffic lights |
| Shadow / focus | native shadow, non-activating | native shadow; focused on explicit Open |

**Historical independent border investigation (2026-12-04; before the A/B experiment).**

The focused and inactive runtime traces show no Slint border or Core Animation layer border on either window (`border_width=0`). Main is `titled | closable | fullSizeContentView`, opaque with AppKit `windowBackgroundColor`, radius 0 and a visible shadow. Preview is `borderless | closable`, non-opaque with a clear background, radius 12 clipping and a visible shadow. Thus the outline is not an explicit Slint border or layer stroke. Its source is the native window/compositor edge associated with Main's titled, opaque AppKit surface and its contrast against the sampled window surface; the probe does not isolate whether the one-pixel light rim is drawn as AppKit frame decoration or produced by WindowServer composition. No pixel capture was available, so the former cannot be asserted as an exact drawing primitive.

At the investigation checkpoint the trace was observed in Dark. Main reported `key=true` when focused. Preview reported both `key=true` on some enter paths and `key=false` later, even though its intended show path did not request activation. It was therefore inaccurate to treat preview role/window level as proof of inactivity. The later controlled A/B comparison and owner approval in Light and Dark are recorded in the following sections.

**Supported public AppKit alternatives considered at that point.** Apple documents `titlebarSeparatorStyle = .none`, which can suppress the titlebar/content separator only; Main already used a transparent title bar and full-size content, and this API does not claim to remove the outer edge. A non-opaque titled NSWindow with clear background was selected for the controlled A/B experiment below. The borderless alternative would require a custom NSWindow subclass and explicit key eligibility, with trade-offs to native controls, focus, keyboard, drag and close behavior. No private API or rendering hack was used.

**Finding and recommendation.** The current evidence identifies the relevant layer as native NSWindow/WindowServer composition, not AUM's own border drawing, but cannot distinguish AppKit's titled-frame rim from compositor treatment at a pixel level. A supported route exists in principle—transparent, non-opaque titled NSWindow—so the prior claim that the rim cannot be changed while retaining real traffic lights was too categorical. Whether that route removes the observed rim while keeping opaque-looking content and the required shadow is unverified. Do not change production code on this evidence. The next valid investigation step is an owner-approved isolated Light/Dark pixel capture of Main both key and inactive, then an A/B native-only trial of `isOpaque=false`/clear background and `.none` separator against the current configuration; compare content edges, shadow, native controls, focus and drag. Screen Recording is not granted here, and changing owner permissions or system appearance was not authorized.

**Native results (final release build, WindowServer frames, logical pt).**
| Scenario | Result |
|---|---|
| A. Open Main without hover | Main at 889,37 |
| B. Open while the preview is visible | Preview at 889,37 (layer 25) before; after double-click only Main at 889,37 (preview dismissed) |
| C. Hover while Main is open | Preview at 889,37 above Main; Main unmoved and still the focused window; after leaving, the preview hides and Main keeps focus |
| D. Six cycles of open, drag, red Close, reopen (double-click and menu Open alternating) | Every opening at 889,37; drags reached 799,107 … 349,457; every close took the window off screen |
| E. Open while Main is already visible | Stays at the dragged 689,237 |
| F. Reopen after the application was hidden | 889,37 |
| Settings (regression check) | client 611, viewport 611, scroll extent 0 on every tab |

**Tests.** One new test (`open_suppresses_the_preview_until_the_pointer_leaves_the_status_item`). `reopened_main_uses_current_anchor_and_leaves_room_for_preview` was replaced by `main_and_preview_share_the_status_item_anchor_without_reserved_space`, because the reserved-space behaviour it asserted was removed on purpose.

**Validation.**
- `cargo fmt --all -- --check` passes.
- `cargo check --workspace --all-targets --locked --offline` passes.
- `cargo test --workspace --locked --offline`: **405 passed** (57 Core + 3 bridge + 345 UI); 1 interactive test ignored as designed.
- The release build passes.
- The interactive WindowServer test `app_stays_accessory_after_winit_finishes_launching` passes.
- `git diff --check` passes.
- Windows was not built on this machine; the code changes are macOS-only.

**Historical owner QA demo (PID 49520 stopped).** It used `--demo` with isolated HOME/TMPDIR under `/tmp/aum-m67b-ukrainian.MabizD`, system appearance, synthetic values and tracing; it made no provider requests and did not touch owner settings.

**Historical review checkpoint (superseded by owner approval below).** The owner subsequently approved variant B in both appearances and reported the final visual QA results in the following acceptance record.

### M6.7 · Isolated native outline A/B experiment (2026-12-04)

Historical experiment record: A/B configurations were prepared behind QA-only launch flags; the production default was left unchanged until owner comparison. Both used a native titled/closable/full-size-content NSWindow with genuine standard traffic lights, key-window behavior, 480×235 pt Main client geometry, and native shadow. The experiment did not use the preview or Windows paths.

**Historical configurations.** A was the opaque window with `windowBackgroundColor`. B set `isOpaque = false`, a clear NSWindow background and a square, clipped, opaque content layer. Both reported style mask 32771, a 0 pt layer border and `hasShadow = true`. The experiment switches were removed after owner approval; B is now the production Main window configuration. Light/Dark comparison used isolated synthetic QA profiles.

**Light/Dark runtime comparison at experiment time.** The release build was launched in all four combinations. A and B both opened at 480×235 pt at the status item anchor (Main frame origin x=909, y=37 on the 1680×1050 pt display). The resolved sample surface was [246,246,246] in Light and [40,40,40] in Dark. In all four runs the style mask, zero layer border, square content radius and shadow were retained. Main became the app key window when open. B's native `opaque=false` and clear background properties were verified in its Dark trace; the same B settings were applied in Light. Pixel capture was unavailable during the automated experiment, so no visual conclusion was drawn there. The owner later confirmed B's perimeter in Light and Dark and approved it, as recorded below.

**Preview focus investigation.** The earlier `preview key=true` trace was an inconsistent observation on one enter path, so a key-window snapshot is now recorded immediately before and after the preview presentation. In focused Main + hover runs for both A-Light and B-Light, the app was active, Main matched `[NSApp keyWindow]`, `main_is_key=true`, and `preview_is_key=false` both before and after showing the preview. The preview remained at its normal hover delay and anchored position. Thus the previous trace alone did not establish keyboard focus theft; controlled A/B checks show no focus change. The preview remains a non-activating window.

**Owner comparison at experiment time.** B-Dark was left open as PID 50891 with synthetic data and an isolated temporary profile. The owner later approved B in both appearances; all temporary comparison processes have since exited. No provider accounts or owner settings were accessed.

**Validation on the experiment source.** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `cargo test --workspace --locked --offline` (**405 passed; 1 interactive test ignored**), and `cargo build --release -p agent-usage-monitor-ui --locked --offline` passed. The interactive WindowServer lifecycle test `app_stays_accessory_after_winit_finishes_launching` passed. `git diff --check` passes. These results validated build and focus/window behavior at experiment close; the owner's later visual approval is recorded below. Windows was not built on this macOS host, and no Windows source path was changed.

**Owner visual approval and final acceptance are recorded below.**

### M6.7 · Final production cleanup and owner acceptance (2026-12-04)

The owner approved variant B in Light and Dark. Final manual QA: **4/4 PASS**. Previous functional QA: **5/5 PASS**. Variant B is now the permanent macOS Main Usage surface: the titled NSWindow is non-opaque with a clear background; its square content layer clips the opaque Slint content, and the native shadow and AppKit traffic-light controls remain enabled. The native content remains 480 pt wide, and the accepted toolbar alignment, anchor positioning, hover behavior, automatic Settings height, live theme switching, Cmd+W and Cmd+Q are unchanged. Windows code and rendering behavior are unchanged.

Removed the experimental A/B and appearance launch switches, the experimental auto-open/hover path, the process-wide appearance override, and the outline/focus-specific runtime diagnostics. The normal settings-driven appearance path now always determines the AppKit appearance and Slint theme. General isolated QA mode, snapshots, geometry tools and standard Menu Bar tracing remain available.

**Temporary demo cleanup.** The approved B-Light synthetic QA process (PID 51460) and its temporary launch job were no longer present when production cleanup ran; `launchctl` reported the LaunchAgent service was already unloaded. Its temporary plist and wrapper script were removed. During final audit remediation, a separate verified `--demo` process (PID 52913) using isolated HOME/TMPDIR was stopped, and both synthetic QA profiles and their logs were removed. No AUM QA LaunchAgent remains loaded. No real provider accounts or owner settings were accessed.

**Final validation.** `cargo fmt --all -- --check` passes. `cargo check --workspace --all-targets --locked --offline` passes. `cargo test --workspace --locked --offline` passes with **405 passed, 0 failed** (57 Core + 3 bridge + 345 UI); the single WindowServer integration test is ignored in the unattended suite. `cargo build --release -p agent-usage-monitor-ui --locked --offline` passes. The interactive WindowServer test `app_stays_accessory_after_winit_finishes_launching` passes (1 passed). `git diff --check` passes. Existing platform-conditional dead-code warnings remain; there are no build or test failures.

**M6.7 closure at that date.** Windows was not built or run on that macOS host; no Windows source path was changed. The six Low findings were resolved, then targeted review was pending. This historical gate was superseded by M6 acceptance and the later M7.1 records below.

### M6.7 · Initial Claude audit remediation (six Low findings)

Resolved all six Claude Low findings while preserving the owner-approved variant B Main window, native traffic lights, 480 pt geometry, Menu Bar anchoring, live theme behavior, keyboard layout support, provider integrations, notification semantics and Windows paths.

1. Removed the trace-only 100 ms and 500 ms Settings callbacks after opening and the 50 ms trace callback after tab selection. Content measurement and visible-height recalculation remain event-driven; the 16 ms post-layout open turn and native title-bar retry remain for geometry/creation timing. `AUM_TRACE_MENU_BAR=1` still enables on-demand geometry traces.
2. Kept macOS Settings height content-based, including work-area capping and scrolling only when content cannot fit. No macOS manual-size persistence was added. Comments now state that retained user sizing and its `WM_SIZING` tracker belong to Windows.
3. Removed the unused `hover_timer_foreground` branch. macOS hover production uses AppKit tracking-area callbacks in `MacosHover`, the existing 400 ms one-shot, `HoverFlags::should_show()`, then `preview.hover()`; the preview remains non-activating. The regression exercises the macOS production hover decision path, and Windows foreground suppression remains in its shared pointer scheduler. The state description now names `macos_hover.rs` as the timer/state owner.
4. Replaced the main-thread `expect()` in Cmd+W handling with a logged safe return. At that stage Shift/Option filtering applied to both Cmd+W and Cmd+Q; the later targeted audit restoration of accepted Cmd+Q modifier behavior is recorded in the closure below. Character/key-code matching for supported layouts remains.
5. `keep_inside_work_area` now clamps both coordinates against the visible frame, including negative-origin displays and windows larger than the available area. Added boundary regression coverage; Settings' automatic height and Menu Bar anchoring continue to use their existing placement flows.
6. `apply_main_window_surface` obtains the NSWindow through the shared `ns_window()` helper before applying the clear background, clipping and shadow properties.

**Validation:** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `cargo test --workspace --locked --offline`, release build, interactive WindowServer lifecycle test and `git diff --check` all pass. Workspace tests: **407 passed, 0 failed** (57 Core + 3 bridge + 347 UI), preserving all 405 earlier passes and adding two focused regression tests for shortcut modifiers and work-area clamping. The unattended suite reports the interactive lifecycle test as ignored; the explicit `cargo test -p agent-usage-monitor-ui --test macos_menu_bar_lifecycle --locked --offline -- --ignored --nocapture` run passed in WindowServer. Release command: `cargo build --release -p agent-usage-monitor-ui --locked --offline`. Existing macOS cross-platform dead-code warnings remain; Windows runtime/build was not run.

**Synthetic QA cleanup at this checkpoint:** the remaining `--demo` process used an isolated temporary HOME/TMPDIR and synthetic data; it exited on SIGTERM. The two profiles `/tmp/aum-m67b-english.Xunjiz` and `/tmp/aum-outline-b-light-final.ci6maV` were removed. The later targeted audit inventory and cleanup are recorded in the closure below. No AUM QA LaunchAgent remained loaded. Real provider accounts and owner settings were not accessed.

**Review checkpoint before targeted Claude follow-up.** The targeted audit findings and their resolution are recorded in the final closure below.

### M6.7 · Targeted Claude audit closure (2026-12-04)

Resolved all four remaining Low findings without changing the owner-approved appearance, keyboard layout matching, Menu Bar anchoring, Settings automatic height, or Windows behavior.

1. **Cmd+Q modifiers:** `command_q_shortcut` accepts Command with Shift and/or Option, preserving the previously accepted behavior. `command_w_shortcut` alone rejects Shift and Option, preventing unintended Cmd+Shift+W and Cmd+Option+W. Both still use the existing character/key-code matching, including non-Latin layouts; focused tests cover Cmd+Q variants and Cmd+W filtering.
2. **Oversized Settings frames:** normal frame clamping remains unchanged. When the Settings frame exceeds its visible work area, `clamp_frame_origin` returns `visible_origin + visible_extent - frame_extent`. Since AppKit's Y axis grows upward, this aligns the frame's upper edge with the upper visible boundary and keeps the native title bar reachable. The regression test now expects that placement at both normal and negative monitor origins.
3. **State documentation:** corrected the current geometry summary and stale Main/preview surface claims; marked historical demo processes as stopped; marked A/B flags and earlier conclusions as historical; and ordered the final records as owner defect fixes, positioning, A/B, owner acceptance, initial Claude audit, and targeted closure.
4. **QA cleanup:** verified 34 isolated synthetic M6.7 QA directories using their demo traces, isolated profile contents, QA-only lock markers, and prior launch records. Removed those directories plus six matching/stale outline path pointers. Preserved other temporary paths such as `/private/tmp/aum-auth-qa.qo15xB`, `/private/tmp/aum-audit`, and older M2/M6.3 QA directories. No owner settings or real provider account data were accessed.

**Validation passed:** `cargo fmt --all -- --check`; `cargo check --workspace --all-targets --locked --offline`; `cargo test --workspace --locked --offline`; `cargo build --release -p agent-usage-monitor-ui --locked --offline`; `cargo test -p agent-usage-monitor-ui --test macos_menu_bar_lifecycle --locked --offline -- --ignored --nocapture`; and `git diff --check`. Workspace tests: **408 passed, 0 failed** (57 Core + 3 bridge + 348 UI), preserving all 407 prior passes and adding the Cmd+Q modifier regression test. The unattended suite reports the one WindowServer lifecycle test as ignored; its explicit interactive run passed (1 passed). Existing cross-platform dead-code warnings remain. Windows CI will run after the requested push.

**M6.7 final review gate (historical):** signed commit and push to `origin/feat/macos` were requested; no `main` or PR changes were made.

## M7.1 · Native application bundle and notification QA (historical baseline)

M7.1 starts from the accepted M6.7 baseline `1124e72caae8b86b484b701466714f8f5d6caf02` on `feat/macos`. Packaging files are being added under `packaging/macos`; generated app bundles remain under the ignored `rust/target/` directory. The proposed stable bundle identifier is `com.valenticus.agent-usage-monitor`, with `LSUIElement=true`, the existing official `assets/icon.png` rendered to `AppIcon.icns`, and the Claude status-line helper in `Contents/Helpers`. The monochrome B2 Menu Bar icon and Windows paths remain unchanged.

The host is Intel `x86_64`, macOS 15.8.1. `security find-identity -v -p codesigning` reports one valid **Apple Development** identity; its certificate Team ID is `K9XMA8AGM9`. No Developer ID identity is available. Local Apple Development signing is suitable for native QA. Notarization is not currently possible without a Developer ID Application identity and the required Apple notarization credentials. No key material or credentials were read.

The app's native UserNotifications flow is already implemented: the delegate is installed only with a main bundle identity; only Settings' explicit test action requests Alert and Sound authorization; normal alert delivery checks current authorization; the foreground delegate respects alert style, Notification Center and sound settings; alert candidates are committed only after the native service accepts scheduling; duplicate reservations and pending-callback delegate teardown have unit coverage. Actual authorization decisions and visible banner/Notification Center/sound delivery are not yet claimed. Permission state was not reset or changed.

**Bundle implementation and validation (2026-12-04).** Added `packaging/macos/build-app.sh`, `validate-app.sh` and `Info.plist.in`. The builder derives version `0.3.0` from Cargo metadata, builds the locked offline Intel workspace, converts the existing 1024×1024 official app mark to `AppIcon.icns`, copies the release app and Claude Bridge helper, and signs the app/helper. It defaults to ad-hoc signing; local QA can pass an explicit identity. Generated output is under ignored `rust/target/macos/`.

The resulting `rust/target/macos/Agent Usage Monitor.app` has bundle identifier `com.valenticus.agent-usage-monitor`, `CFBundleDisplayName=Agent Usage Monitor`, version `0.3.0`, `LSUIElement=true`, and the B2 Menu Bar icon remains the existing runtime-rendered monochrome template. The x86_64 main executable is in `Contents/MacOS`, the helper is signed in `Contents/Helpers`, and the icon is in `Contents/Resources/AppIcon.icns`. Bundle structural validation, plist lint, Intel Mach-O checks and `codesign --verify --deep --strict` pass. The helper resolver prefers `Contents/Helpers` inside a bundle and retains the Cargo sibling-helper layout; two focused regression tests cover both paths.

**LaunchServices and lifecycle evidence.** The first `open --new` run exposed that `LSUIElement=true` makes AppKit launch already in Accessory policy, for which a redundant `setActivationPolicy(Accessory)` returns `false`. AUM now detects that state before requesting a change and verifies the final policy; a focused regression test covers the already-applied case. The corrected app was opened with `/usr/bin/open` and system-only `PATH`; LaunchServices returned while process PID `56269` continued under PPID 1. `NSRunningApplication` reported `finishedLaunching=true` and activation policy `Accessory`; WindowServer listed the 32×24 pt status-item window at `(1119,0)` and the Main Usage window remained hidden at its existing off-screen hidden position. A second LaunchServices launch with the same isolated `TMPDIR` exited with `INSTANCE: another AUM instance already owns this user session`; the original PID remained alive during that observation and was later stopped. Its AppKit appearance resolved to Dark. The app ran with `--demo` in isolated profile `rust/target/macos-qa.K7hMmp`, later verified synthetic-only and removed during final audit cleanup; no provider subprocesses or accounts were used. The CUA app list had no Dock entry for AUM.

**Signing and distribution.** The host has one valid Apple Development signing identity; its certificate Team ID is `K9XMA8AGM9`. The local app and nested helper verify through the Apple Development certificate chain. No Developer ID Application identity is available, so notarization cannot currently be performed. Public distribution still needs Developer ID Application signing, hardened runtime configuration, Apple notarization credentials and a successful notarization result. The current QA signature is not notarized. Gatekeeper settings and quarantine protections were not changed.

**Automated validation.** `cargo fmt --all -- --check` passes. `cargo check --workspace --all-targets --locked --offline` passes. `cargo test --workspace --locked --offline`: **411 passed, 0 failed** (57 Core + 3 bridge + 351 UI); this preserves the previous 408 and adds two helper-path regressions plus one Accessory-policy regression. The unattended suite still ignores the WindowServer integration test by design; explicit `cargo test -p agent-monitor-ui --test macos_menu_bar_lifecycle --locked --offline -- --ignored --nocapture` passes **1/1**. `packaging/macos/build-app.sh --sign-identity <local identity>` completes the release build and bundle. `packaging/macos/validate-app.sh` passes. `git diff --check` passes. Existing platform-conditional dead-code warnings remain.

**Native notification acceptance remains owner-dependent.** The actual `.app` registered and launched with a valid bundle identity, but the Settings “Show test notification” action was not reachable through the available UI automation, so no OS permission prompt was requested and no native notification was scheduled. This intentionally leaves the app's per-bundle notification setting untouched. Unit tests cover authorization states, foreground presentation options, system sound preference mapping, deduplication, accepted-candidate state, eligible-alert recheck and safe delegate detach; those are not visual delivery evidence. The owner must use the manual checklist below to choose grant/deny and verify banner, Notification Center and sound. No result from a scheduling callback should be read as proof of visible delivery.

**Manual notification checklist at initial package review (superseded).** The owner later completed and reported the 5/5 native test-notification QA; its prior open checklist is retained here only as the history of the initial test plan.

**Packaged lifecycle scenarios not covered by the owner notification result.** A fresh packaged pass of Finder launch, traffic-light interaction, hover focus, Cmd+Q, context-menu commands, single-instance enforcement and callback-pending shutdown was not recorded in this continuation; these scenarios remain unverified against the final signed bundle. The prior accepted M6.7 WindowServer checks remain their baseline. Windows EXE/MSIX behavior was not changed or tested on this macOS host.

### M7.1 · Notification acceptance continuation (2026-12-04)

The owner reports manual notification QA **5/5 PASS** for authorization, visible test notification, Notification Center delivery, AUM application identity and sound under current system preferences. The bundle identity and existing `UNUserNotificationCenter` implementation remain unchanged.

**Packaged lifecycle observations.** Re-opened the packaged app through LaunchServices in an isolated synthetic HOME. Settings displayed the current thresholds and alert controls. Closing Settings exposed Main Usage; Main showed synthetic provider values. Cmd+W closed the window while the accessory process remained alive. The corrected WindowServer lifecycle test and existing activation-policy regression cover accessory launch and graceful SIGTERM shutdown. The status-item window and Accessory policy were observed in the earlier packaged run. A full fresh pass of Finder launch, Main/Settings reopen, traffic-light interaction, hover focus, Cmd+Q, status-item commands and callback-pending shutdown was not completed in this continuation; those are not claimed as packaged pass results.

**Synthetic automatic Claude feed.** Added `packaging/macos/qa-synthetic-notifications.sh`. It checks that the current PID is exactly the packaged AUM executable and that the isolated QA profile has Codex and Claude CLI refresh disabled, Claude bridge opt-in enabled, and alerts enabled. It then uses only the bundled status-line helper to send Warning, duplicate Warning, Critical, duplicate Critical, a recovered new reset cycle and a rearmed Warning. It does not modify Settings, request authorization, invoke Claude CLI or contact provider accounts. The QA app profile is `rust/target/macos-qa-notifications`; process PID `57074` was left running detached for that owner QA and was subsequently stopped. It had Codex disabled, Claude bridge enabled, CLI refresh disabled, warning 60%, critical 20%, weekly alerts disabled, and synthetic status-line data only.

The bundled helper successfully delivered synthetic Claude status-line updates at 50% and 15% remaining to the running app. `alert-state.json` recorded the current reset cycle, but `highest_severity` remained `null`, so the native scheduling callback did not confirm acceptance for these automatic candidates. The helper's successful ACK confirms only local status-line transport, not notification scheduling or visible delivery. No test-notification action was used and no OS permission setting was readjusted. PID `57074` was subsequently stopped after its profile was verified as synthetic-only.

**Automatic alert coverage and limits.** The workspace suite confirms Core behavior for provider/window independence, escalation, duplicate suppression, reset-cycle rearming, stale data rejection, unaccepted candidate retry and authorization recovery logic. Those tests are not proof of the packaged native callbacks. End-to-end Codex thresholds were not exercised because the release discovery path intentionally rejects an unsigned synthetic Codex executable and contacting a real Codex account is prohibited. Claude synthetic transport was exercised, but native scheduling acceptance was not confirmed. Background native delivery with Main and Settings closed, independent Codex/Claude delivery, duplicate suppression through the macOS notification service, automatic reset/rearm delivery, authorization recovery and shutdown with a native callback pending remain open QA items.

**Validation on this continuation.** `cargo fmt --all -- --check` and `cargo check --workspace --all-targets --locked --offline` passed. The first full test run had one timing failure in `failed_refresh_uses_cooldown_before_retrying` while debug tests and the release compiler were competing for CPU; that test passed alone, then the complete workspace suite passed with **411 passed, 0 failed** (57 Core + 3 bridge + 351 UI; one interactive WindowServer test ignored in the unattended suite). The Intel release workspace build completed; bundle structural validation, Intel binary checks, plist lint, nested code-signature verification and `git diff --check` passed. Packaging scripts pass `bash -n`. Explicit `cargo test -p agent-usage-monitor-ui --test macos_menu_bar_lifecycle --locked --offline -- --ignored --nocapture` passed **1/1**. Existing cross-platform dead-code warnings remain.

### M7.1 · Automatic notification pipeline diagnosis (2026-12-04)

**Confirmed cause.** Read System Settings → Notifications without interacting with controls. It showed `Agent Usage Monitor — Off`; accessibility reported `allow-notifications` with value `off`, and Banner style, Notification Centre and sound controls were disabled. This current state explains the `highest_severity: null` symptom: the real macOS adapter reads `UNNotificationSettings.authorizationStatus() == Denied`, returns `MacNotificationStatus::Denied`, and does not schedule or commit an alert candidate. It does not indicate bad synthetic bridge data or an application-side threshold defect. This read-only observation is later than the owner's earlier 5/5 test-notification pass; it does not establish when or why authorization changed. No permission was requested, reset or changed.

**Pipeline trace.** The status-line helper's ACK means only that the local socket receiver accepted its bounded JSON frame. The bridge validates the normalized snapshot and freshness, then maps each remaining percentage to the Core used-percent model (`used = 100 - remaining`) while preserving independent reset times. The QA profile enables both providers and alerts, with warning 60%, critical 20%, weekly alerts enabled, exhausted alerts disabled, and Claude CLI refresh, bridge listener and automatic update checks disabled. The shared `AlertRuntime` receives current synthetic timestamps and fresh Codex and Claude snapshots. At 50%/55% remaining it produces Warning candidates; at 15%/10% it produces Critical candidates. New primary and weekly reset timestamps independently rearm each provider/window cycle. `deliver_alerts` passes candidates into the real signed-bundle macOS adapter, which queries current authorization; with system authorization denied, it reports `Denied`, schedules nothing, and leaves persisted `highest_severity` null so those alerts remain eligible after authorization is restored.

**Signed-bundle native exercise.** Added a debug-only `--qa-notification-sequence` mode and `packaging/macos/run-signed-notification-qa.sh`. It builds a separately signed debug `.app` with the stable production bundle ID, creates a distinct synthetic HOME with Codex and Claude enabled, and never starts a provider worker or requests permission. It runs nine deterministic snapshots three seconds apart through the production `AlertRuntime` and real AppKit notification adapter; both app windows are hidden first. The log records `QA_WINDOWS: main_hidden=true settings_hidden=true`. PID `58553` was a detached QA run at this historical point and was stopped before the subsequent repeat run. The later PID `58819` in the same isolated profile was gracefully stopped during final audit cleanup; see the final cleanup record below. PID `57074` was already stopped before this run.

| Step | Snapshot | AlertRuntime candidates | Native results | Expected if system authorization is enabled |
|---|---|---:|---|---|
| 1 | Primary 50% Codex / 55% Claude remaining | 2 | Both `Denied` | Codex + Claude Warning |
| 2 | Repeat same primary values and reset cycle | 2 | Both `Denied` | No duplicate |
| 3 | Primary 15% Codex / 10% Claude remaining | 2 | Both `Denied` | Codex + Claude Critical |
| 4 | Repeat same critical values and reset cycle | 2 | Both `Denied` | No duplicate |
| 5 | Weekly 50% Codex / 55% Claude remaining | 2 | Both `Denied` | Codex + Claude weekly Warning |
| 6 | Repeat same weekly values and reset cycle | 2 | Both `Denied` | No duplicate |
| 7 | Both windows recover to 90% remaining with new reset timestamps | 0 | No adapter calls | No alert; rearm cycles |
| 8 | Primary falls into Warning in new cycle | 2 | Both `Denied` | Codex + Claude Warning again |
| 9 | Repeat rearmed primary values | 2 | Both `Denied` | No duplicate |

All 16 generated provider/window candidates reached the signed app's native adapter and returned `Denied`; no callback reported scheduling acceptance and every persisted `highest_severity` stayed null. The repeated snapshots therefore cannot prove native duplicate suppression while the OS rejects all requests: rejected candidates correctly remain uncommitted and retryable. Reset recovery and rearmed candidate generation, provider/window independence, the real no-focus/background path, and denied authorization handling were confirmed. Existing Core/UI and AppKit-mapping unit tests cover post-acceptance deduplication, delayed callbacks, permission transitions, provider/window isolation and reset-cycle rearming. A real accepted notification for each provider, visible presentation, reauthorization recovery and shutdown during an outstanding native callback remain blocked on owner-controlled authorization; this run had no pending callback because the denied status returned immediately.

**Historical owner-triggered sequence (stopped).** The debug bundle and synthetic profile from this run were removed in the later cleanup. The expected notification times above are historical; no process remains alive.

**Timing-sensitive test investigation.** The earlier single full-suite failure in `claude_refresher::tests::failed_refresh_uses_cooldown_before_retrying` is timing-sensitive: it uses 25 ms and 80 ms wall-clock sleeps around an 80 ms cooldown. It occurred while a release compiler and debug test compilation competed for CPU. Ten isolated repetitions passed, and both complete workspace runs in this continuation passed the test and the full suite. Evidence indicates an existing load-sensitive test, not a notification-path regression.

**Validation on this continuation.** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, and two full `cargo test --workspace --locked --offline` runs passed. Each full run preserved **411 passed, 0 failed** (57 Core + 3 bridge + 351 UI; the unattended WindowServer integration remains intentionally ignored). `cargo build --workspace --release --locked --offline` passed. The explicit `cargo test -p agent-usage-monitor-ui --test macos_menu_bar_lifecycle --locked --offline -- --ignored --nocapture` passed **1/1**, including Accessory policy and clean SIGTERM shutdown. Both signed QA and release `.app` bundles passed Info.plist, Intel executable, helper, icon, nested code-signature and designated-requirement validation. Packaging shell syntax checks and `git diff --check` passed. Existing platform-conditional dead-code warnings remain; Windows runtime/build was not run.

**Gate at this point (superseded by the next record).** The owner-reported manual native test action remained 5/5 PASS, while automatic delivery was blocked by the then-current Off authorization. The isolated synthetic app was running detached; independent Claude audit was pending. No commit, push, `main` modification, provider access, permission reset/change or later M7 work was done.

### M7.1 · Authorized automatic notification QA (2026-12-04)

The owner enabled Agent Usage Monitor notifications in System Settings. No permission control or production setting was changed by this QA run. Reused the existing signed debug `.app` and isolated synthetic profile `rust/target/macos-notifications-qa.FONLVz`; the profile still enables Codex, Claude, alerts and weekly windows at 60%/20% thresholds while disabling Claude CLI refresh, bridge input and automatic update checks. No real provider was contacted.

**Native scheduling and background path.** A complete nine-step run through the signed app produced 2 primary Warning candidates, 2 primary Critical candidates, 2 weekly Warning candidates, 2 rearmed primary Warning candidates, then zero candidates on all repeated and recovery steps. The eight expected requests (two providers per each of four events) returned native scheduling `Accepted`. Main and Settings were hidden, and the log confirmed `QA_WINDOWS: main_hidden=true settings_hidden=true` before scheduling. This verifies accepted scheduling through the background path while both app windows were hidden. It does not by itself prove a visible banner, Notification Centre entry or audible sound; those remain owner-observed results.

Core duplicate suppression passed: steps 2, 4, 6 and 9 each reported `candidates=0`. The native adapter also reported four `Duplicate` callbacks during those accepted runs while same-scope requests were still in flight; no extra notification was scheduled for those callbacks. A follow-up run began with already-persisted primary Warning state, so step 1 correctly produced zero candidates; steps 3, 5 and 8 produced the six expected Critical/weekly Warning/rearmed Warning requests, all accepted, while repeated steps again produced zero candidates.

**Persisted state evidence.** Isolated `alert-state.json` snapshots captured after the Critical transition show `five_hour:codex` and `five_hour:claude` at `highest_severity=critical`, while both weekly keys independently remain `warning`. At the recovery step the already-delivered primary severity remains until the new cycle reaches an alert threshold. The rearmed Warning then persisted with a later primary reset timestamp and incremented `cycle_generation` (2 → 3); weekly state remained independent at Warning with its own reset and generation. Final state contains separate Codex/Claude × five-hour/weekly records, with primary Warning restored after rearming. This confirms Warning → Critical escalation, duplicate suppression, reset-cycle rearming and persistence for both providers/windows.

**Owner-visible timeline.** The controlled sequence was: approximately +3s, Codex and Claude primary Warning (50% / 55% remaining); +9s, both primary Critical (15% / 10% remaining); +15s, both weekly Warning (50% / 55% remaining); +24s, both primary Warning again in the new reset cycle. The +6s, +12s, +18s and +27s repeated snapshots produced no new candidates; +21s recovery produced none. At this QA stage PID `58819` (PPID 1) was running the signed QA `.app` with both windows hidden and the one-shot sequence complete. It was later gracefully stopped and its isolated profile removed during final audit cleanup. Accepted scheduling is not visible-delivery evidence.

No production Settings were modified. No source changes, commits, pushes, `main` changes or later M7 work were made in this continuation. The completed QA process and profiles are historical; their cleanup is recorded below.

### M7.1 · Final audit remediation (2026-12-04)

Owner acceptance recorded before this audit: notification QA **12/12 PASS**. This supersedes earlier 5/5, 7/7, and 8/8 interim counts. Scheduling acceptance remains distinct from visible delivery; it does not independently prove a banner, Notification Centre entry, or sound.

**Remediated.** The debug-only notification sequence requires the approved launcher's 256-bit token and owner-private marker; its profile and Settings directory must resolve canonically below the Cargo workspace target, must not redirect through symlinks, and must not equal the real user's home. Validation runs before loading Settings, creating alert state, starting provider workers, or initializing/scheduling notifications. The debug flag is explicitly refused in release builds. Six positive/negative guard tests pass. The signed launcher writes marker and Settings via exclusive, no-follow file creation with Settings mode 0600. A launcher refusal exposed an off-by-one workspace-target path (`../../target`); the source now resolves `../target`, focused tests pass, and the complete signed launch subsequently succeeded.

The bundle validator now queries each Mach-O executable independently with `lipo`, accepts matching Intel, ARM64 or universal architecture sets, rejects missing/unsupported/mismatched sets, and verifies the main executable and helper signatures separately. Focused Python tests cover matching Intel/ARM64/universal sets and negative cases.

The minimum supported version is macOS **14.0**, required by native `NSColor` APIs currently used by the macOS appearance implementation. Packaging sets `MACOSX_DEPLOYMENT_TARGET=14.0`, the Info.plist template supplies `LSMinimumSystemVersion=14.0`, and the builder explicitly links the Claude Bridge helper with the same minimum. Other checked APIs and dependencies declare lower minimums. The validation host is macOS 15.8.1; runtime compatibility on macOS 14 has not been tested and is not claimed. No appearance fallback was added, and the accepted UI is unchanged.

The Claude refresh cooldown test now waits for an explicit signal emitted after the worker polls/registers its Tokio timer. It uses paused time and nonblocking event checks: no retry at 79 ms, retry at 80 ms. A deliberate mutation replacing the 80 ms cooldown with the 1 s normal refresh interval failed at the 80 ms boundary as expected. Ten repetitions passed while the release build compiled. The prior failure came from a wall-clock timing test and was test synchronization, not a production cooldown change.

The documentation's repeated, now-completed permission checklist was removed. Local QA signing remains Apple Development only; no Developer ID identity or notarization credential is available, so distribution signing/notarization remains outstanding. The earlier completion records distinguish accepted native scheduling from actual owner-observed presentation. Windows was not modified or tested on this macOS host.

**Validation (2026-12-04).** `cargo fmt --all -- --check` and the 14.0-target `cargo check --workspace --all-targets --locked --offline` pass. The final `cargo test --workspace --locked --offline` run passes **417 tests, 0 failed** (57 Core + 3 bridge + 357 UI); one interactive WindowServer test is ignored by default. The six focused synthetic QA guard tests pass. The explicit WindowServer regression passed **1/1**. The cooldown test passes at 79/80 ms, the deliberate 1 s interval mutation fails as expected, and the final test binary passed **10/10 repetitions during release compilation**. Packaging Python tests pass 6/6. Shell syntax/help checks and cleanup zero/multiple/repeated functional runs pass on Bash 3.2. The release workspace build passed; because Cargo relinks the helper at its default minimum, the packaging workflow's explicit helper relink was run afterward. Both final release executables independently report x86_64 and `LC_BUILD_VERSION minos 14.0`. `git diff --check` passes.

The bundle validator now requires an explicit expected architecture set for each build and expected Team ID, checks main, helper and enclosing app independently, enforces minimum 14.0, and rejects architecture or Team mismatches. Pure tests cover Intel, arm64, universal, mismatch, missing slices, minimum parsing and signing Team parsing. The production builder requires Team K9 and validates a signed staging bundle before safely replacing an output bundle. Python packaging tests pass 6/6, including secure Settings creation and symlink protection.

The explicit interactive command `cargo test -p agent-usage-monitor-ui --test macos_menu_bar_lifecycle --locked --offline -- --ignored --nocapture` passed **1/1** under the active WindowServer. It confirmed the accessory lifecycle and graceful SIGTERM exit. This test executable is unbundled, so its log reported notification service unavailable due to absent app bundle identity; that is expected for this lifecycle test and is not notification-delivery evidence.

**Synthetic QA cleanup.** The current Bash 3.2 cleanup uses a temporary line list rather than arrays, safely handling no profiles. It passed with zero profiles, two freshly created synthetic-only 0600 Settings profiles, and a repeated empty cleanup; each run reported success and the synthetic folders were removed. The script unregisters only the QA and stale `macos-audit-candidate` bundle paths, re-registers the production app, and verifies its registration. It verified the retained production app's code signature. No QA profiles remain. Notification permissions, owner Settings and production app files were preserved.

**Signing identity discrepancy resolved.** The certificate's CN contains developer identifier `P5BQTVYAYZ`; its subject OU (the Team ID) is `K9XMA8AGM9`. The certificate SHA-1 is `071C613044B367B5D821BFD8C5BF9597F70716FD`, identical to the sole valid codesigning identity. The earlier conclusion that no K9 identity was available incorrectly treated the CN identifier as the Team ID. No Developer ID Application identity is available.

**Production bundle rebuilt and validated.** Rebuilt `rust/target/macos/Agent Usage Monitor.app` from current sources using that identity. The actual retained bundle passes `validate-app.sh` with expected x86_64 and Team K9. Its stable bundle ID is `com.valenticus.agent-usage-monitor`, `LSUIElement=true`, and `LSMinimumSystemVersion=14.0`. Main executable, Claude Bridge helper and app signature all verify with Team K9; each executable is independently x86_64 and targets macOS 14.0. No Gatekeeper or quarantine setting was changed. Public distribution still requires Developer ID Application signing, hardened-runtime distribution configuration, notarization credentials and a successful notarization result.

**Isolated signed QA launcher verified.** After fixing the launcher preflight process check (it had matched its own invoking shell), it built, signed and launched the debug QA `.app` through LaunchServices with the production bundle ID and Team K9. The corrected synthetic-profile guard resolves the workspace target as `CARGO_MANIFEST_DIR/../target`. The fresh isolated profile had `0600` Settings and marker files, both windows were hidden, and the log confirmed `live providers disabled`. The nine steps produced candidate counts 2/0/2/0/2/0/0/2/0. The eight distinct Codex/Claude Warning and Critical requests across primary, weekly and rearmed primary transitions were `Accepted`; four concurrent Claude callbacks were `Duplicate`; repeated and recovery steps scheduled none. Persisted state kept independent Codex/Claude × five-hour/weekly records, ending at Warning for each. This confirms native scheduling acceptance, not visible banner delivery. The QA process was stopped gracefully; cleanup removed its verified profile and debug bundle registration, removed the stale audit-candidate registration, and confirmed the production app remained registered and signed. Notification permissions and owner settings were not changed.

**Remaining unverified scenarios.** macOS 14 runtime compatibility was not tested; validation host is Intel macOS 15.8.1. Universal/ARM64 matching is covered by pure validator tests, but no such bundle was built. Owner notification QA remains **12/12 PASS**. The synthetic scheduling callbacks do not claim new visible-banner, Notification Centre or sound verification. Windows EXE/MSIX behavior was not changed or exercised on this host.

**Final independent audit acceptance.** The independent Claude audit accepted the M7.1 final remediation after the signing identity discrepancy was resolved. The audit acceptance confirms the CN developer identifier (`P5BQTVYAYZ`) and OU Team ID (`K9XMA8AGM9`) were distinguished correctly; the retained signed production bundle and isolated synthetic launcher results above are the verified evidence. The macOS 14 runtime limitation remains open.

No real provider was contacted, no owner Settings or notification permission was changed, and no `main` modification, PR or later M7 task was made.

### M7.1 · Windows CI lint closure (2026-12-04)

The Windows CI failure on baseline `b55f5212f41dac9cc59c1a99595833317ffbd2b9` was limited to Clippy's `too_many_arguments` lint on `run_with_intervals_observed`. Added a narrowly scoped `#[allow(clippy::too_many_arguments)]` with a comment documenting why the worker inputs and test timer-registration observer remain explicit. This does not alter provider behavior or the deterministic cooldown test; its timer-registration synchronization and 79/80 ms boundary assertions are unchanged.

Local formatting, locked offline workspace check, all **417 workspace tests**, and `git diff --check` passed. The host-target `cargo clippy --workspace --all-targets -- -D warnings` reports unrelated target-conditional lint warnings on the macOS host; the actual Windows CI Clippy step passed with its configured command. Windows CI run [47400403641](https://github.com/valenticus/agent-usage-monitor/actions/runs/47400403641) completed successfully, including Clippy, tests and Windows application build. M7.1 closure is recorded; no M7.2 work was started.

## M7.2 · Native launch at login (owner QA 11/11 PASS; final audit accepted; uncommitted)

Baseline `fcd750b`. Uncommitted working-tree change; nothing was committed or pushed, and `main` was not modified. ARM64 and DMG work has not started.

**Implementation.** The existing General Settings startup row now drives a macOS login item through the public `SMAppService.mainApp` API (ServiceManagement, macOS 13+; AUM's minimum is 14.0). There is no LaunchAgent plist, script, `sudo`, helper login item or polling. The objc2 bindings crate for ServiceManagement is not in the locked offline registry, so the four calls (`mainAppService`, `status`, `registerAndReturnError:`, `unregisterAndReturnError:`) are sent with `objc2::msg_send!` and the system framework is linked directly; no dependency or `Cargo.lock` change was made. The backend plugs into the existing `StartupController` (already used by MSIX): every SMAppService call runs on its short-lived worker thread inside an autorelease pool, one request at a time, and results are applied on the UI thread.

**Ownership rules.** The system registration is the source of truth; `launch_at_startup` in `settings.json` is only a mirror written when the user toggles. At launch and whenever Settings opens AUM only reads the status, so changes made in System Settings → General → Login Items are shown on the next Settings open, and a toggle sends the desired state straight to the idempotent `register`/`unregister` call (the preflight read was removed in the latency correction below); the shown and persisted state always comes from the fresh post-change read, so a stale "off" click on an item the user already enabled (or a stale "on" click on one already removed) changes nothing. AUM never registers on its own, including when an older settings file says `launch_at_startup: true`.

| `SMAppServiceStatus` | Row | Toggle |
|---|---|---|
| `enabled` | on | operable (unregister) |
| `notRegistered` | off | operable (register) |
| `notFound` | off | operable; no record exists, registering remains the user's choice |
| `requiresApproval` | off, with "allow it in System Settings → General → Login Items" | not operable; never re-registered by AUM (the existing `DisabledInWindows` state, as for MSIX `DisabledByUser`) |
| unknown value / read failure | error text | not operable; re-read on next Settings open |

A failed `register`/`unregister` re-reads the status: if the requested state is in place (e.g. `kSMErrorAlreadyRegistered`) or registration is waiting for approval (`kSMErrorLaunchDeniedByUser`), that actual state is shown; otherwise the error (domain, code, description) is logged and the row shows the error text.

**Availability.** The row appears only when the running process is the bundle `com.valenticus.agent-usage-monitor`, and never in `--qa-isolated` or the debug `--qa-notification-sequence` run (which shares the bundle ID). A bare `cargo run` executable keeps the row hidden as before. Windows EXE (HKCU `Run`) and MSIX (`StartupTask`) paths, strings and behaviour are unchanged: the shared helper still returns the MSIX controller only for packaged builds. macOS overrides only the five startup strings (label, description, approval, error, checking) in Ukrainian, English, Polish and Russian; the Windows strings are untouched. Login launch uses the normal launch path: Menu Bar only, Main and Settings hidden, `LSUIElement` Accessory policy and the existing per-user single-instance lock.

**Tests.** 6 new tests (423 total: 57 Core + 3 bridge + 363 UI, 1 interactive ignored by default): status mapping for all four `SMAppServiceStatus` values plus unknown values; reads never register or unregister; user register/unregister then fresh re-read; external System Settings changes are respected and `requiresApproval` is never overridden; register/unregister errors (`LaunchDeniedByUser`, `AlreadyRegistered`, `InvalidSignature`, failed and effectively-successful unregister, unreadable state); and macOS startup copy in all four locales.

**Validation (2026-12-04, Intel macOS 15.8.1).** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `cargo test --workspace --locked --offline` (**423 passed, 0 failed**), the interactive WindowServer test (**1/1**) and `git diff --check` pass. Clippy reports no warnings in the changed code (existing host-target warnings remain). `packaging/macos/build-app.sh` rebuilt the release production bundle signed with Team `K9XMA8AGM9`; `validate-app.sh … x86_64 K9XMA8AGM9` passes (minimum 14.0 for main and helper, nested signatures). The main executable links `/System/Library/Frameworks/ServiceManagement.framework`.

**Native registration check.** The rebuilt production bundle was launched through LaunchServices with an isolated synthetic HOME and `--demo` (no providers, owner settings untouched). Initial system status: not registered (off). Through the Settings switch (Accessibility press): `Set(true) -> enabled`; after Quit and a fresh launch AUM read `enabled` at startup. Then `Set(false) -> not enabled`; a fresh launch read off. The owner's original state (not registered) was restored. Each launch showed only the status item (Main and Settings hidden, Accessory policy, bundle ID confirmed); a second launch during the run exited with the existing single-instance message. The synthetic profiles were removed. A `sfltool dumpbtm` read was attempted and stopped immediately because it requires administrator access; no prompt was answered and nothing changed. No logout, restart or System Settings change was performed.

**Not verified here.** Actual launch after logout/login; `requiresApproval` produced by turning AUM off in System Settings; the macOS "Login Item Added" notification; Ukrainian/Polish/Russian System Settings path names against the localized macOS UI; Windows runtime (unchanged code paths; CI after push).

### M7.2 · Owner QA checklist

1. Quit any running AUM. Open `rust/target/macos/Agent Usage Monitor.app` normally (Finder or `open`).
2. Settings → General: "Open at login" is **off** (nothing was registered automatically).
3. Turn it **on**. macOS may show "Login Item Added". System Settings → General → Login Items lists Agent Usage Monitor as allowed.
4. Quit AUM, reopen it, open Settings: the switch is still **on**.
5. Log out and log back in (or restart). AUM starts in the Menu Bar only: no Main, no Settings, no Dock icon. Open the menu once: exactly one AUM status item and process.
6. In System Settings → Login Items, turn AUM **off**. Reopen AUM Settings: the switch is off and the row says to allow it in System Settings; the switch is not operable and AUM does not turn it back on.
7. Turn AUM back on in System Settings, reopen AUM Settings: the switch shows **on**.
8. Turn it **off** in AUM Settings: System Settings no longer lists AUM as allowed (or removes it). Log out/in: AUM does not start.
9. Switch language (Ukrainian, English, Polish, Russian) and check the row text and the System Settings path wording.
10. Leave the switch in your preferred final state.

### M7.2 · Sign-in toggle latency investigation (2026-12-04)

**Baseline timing evidence.** With `AUM_AUTOSTART_TRACE=1` in the isolated synthetic demo, the two startup `SMAppService.status` calls took **2167.065 ms** and **1425.153 ms**. Their worker queue waits were **0.346 ms** and **0.296 ms**. The Settings render took **1.392 ms** and **1.464 ms**; result event-loop waits were **0.182 ms** and **0.163 ms**; the result-to-UI path took **17.863 ms** and **20.052 ms**. These were launch-time refreshes, not user-toggle samples. The code path for a toggle also performed a fresh `status` read before register/unregister and a second read afterward. The measured native status cost, combined with that avoidable pre-read, explains the several-second delay much better than worker scheduling or UI rendering. The owner-reported 4–5 seconds was not independently timed from a click in this session.

The final corrected demo's launch refresh measured **1238.482 ms** in `SMAppService.status`, **1.667 ms** in worker queue wait, **2.129 ms** in Settings rendering, **0.208 ms** waiting for UI event-loop delivery, and **22.974 ms** through result application. This is a post-correction startup sample only; it does not measure register/unregister or toggle completion.

**Correction.** `SMAppService.register`/`unregister` now receives the requested desired state directly; the subsequent `status` read remains the authority for the displayed and persisted state. If the native mutation fails, AUM still reads actual state and only accepts it if it matches the request or requires user approval; unreadable or contradictory state stays an error. This removes one status round trip per successful toggle without optimistic switch changes. The worker remains independent of Settings visibility. A failed operation is retained in the Settings row after the panel is closed and reopened, until a retry succeeds.

**After-correction verification.** The focused fake-Service regression confirms one post-change status read on success, idempotent handling of stale desired-state requests, actual-state reconciliation after API errors, and worker completion after its result listener is gone. A UI-row regression confirms failure feedback survives the close/reopen path. The full workspace suite passes **425 tests** (57 Core + 3 bridge + 365 UI; the WindowServer test is ignored in the default command). The explicit interactive WindowServer lifecycle test passes **1/1**. Formatting and locked offline workspace check pass. A post-correction native register/unregister duration and click-to-visible-completion sample could not be collected: this computer-use session exposed the app window but not the system status-item menu, and the ScreenCaptureKit interaction failed with `SCStreamErrorDomain -3812`. The fresh trace-enabled synthetic demo is left running so the owner can capture that real click path; its profile disables Codex, Claude, Claude CLI refresh, bridge and alerts. No provider account was contacted, no owner settings or login-item state was changed.

#### Owner toggle traces and optimistic response (2026-12-04)

PID 76590's isolated synthetic demo recorded three ON and three OFF
interactions after the redundant preflight status read was removed. These are
stage-level measurements from the owner's actual Settings interactions, with
times measured from UI callback entry (not hardware click):

| Toggle | Native mutation | Post-mutation `SMAppService.status` | Worker backend total | Callback to final UI |
|---|---:|---:|---:|---:|
| ON 1 | register 494.256 ms | 345.344 ms | 840.004 ms | 862.483 ms |
| ON 2 | register 491.129 ms | 347.646 ms | 839.031 ms | 861.104 ms |
| ON 3 | register 481.637 ms | 345.265 ms | 827.144 ms | 849.773 ms |
| OFF 1 | unregister 575.285 ms | 347.807 ms | 923.479 ms | 947.454 ms |
| OFF 2 | unregister 568.554 ms | 350.996 ms | 919.884 ms | 943.880 ms |
| OFF 3 | unregister 598.256 ms | 345.331 ms | 943.834 ms | 966.487 ms |

Mean completion was 857.787 ms ON and 952.607 ms OFF. Mean native
register/unregister time was 489.007/580.698 ms; the verifying status read
averaged 346.085/348.045 ms. Worker queue waits were 0.100–0.156 ms,
callback-to-submit was 0.065–0.118 ms, UI event-loop delivery waited
0.046–0.062 ms, and final UI application took 21.827–23.693 ms. The earlier
4–5 second figure is an owner-reported baseline without per-toggle stage
traces, so it is not an apples-to-apples measured comparison. The earlier
instrumented launch-time status reads were 1.425–2.167 seconds; they were
refreshes, not toggles. These actual post-correction toggle samples confirm
that remaining latency is largely native registration and verification, not
queueing or a blocked UI.

The macOS switch now immediately reflects the desired state using its normal
interactive styling while the serialized ServiceManagement request is in
flight. A further click replaces the queued target; after each response, AUM
compares that target with the returned OS state and makes at most one next
request if the OS still allows app control. The confirmed OS state remains
authoritative and is what gets persisted. On failure, optimistic state is
cleared unless another queued user intent remains, the error is logged and
shown in Settings, and the notice survives closing/reopening Settings until a
successful retry. If a click was queued behind a failed mutation, AUM first
refreshes SMAppService status, then applies the queued target only when the
confirmed state differs and app control is still allowed. The controller and completion listener outlive the Settings
panel, so closing the panel does not cancel the native operation. Windows
continues using its existing synchronous HKCU or packaged StartupTask paths;
no Windows files or behavior changed.

Focused regression coverage verifies normal-style immediate switch movement,
latest-target serialization, no redundant request when the confirmed state
already matches, and no override when the OS controls registration. Full
validation and the rebuilt isolated QA app results are recorded below after
completion.

**Final M7.2 latency validation (2026-12-04).** The focused immediate-switch,
serialization/reconciliation tests passed **2/2**. `cargo fmt --all -- --check`,
`cargo check --workspace --all-targets --locked --offline`,
`cargo test --workspace --locked --offline` (**427 passed, 0 failed**: 57 Core,
3 bridge, 367 UI; one interactive WindowServer lifecycle test is ignored by
default), and `git diff --check` all pass. The explicit WindowServer lifecycle
command also passed 1/1; its unbundled test process reports native notifications
unavailable as expected because it has no app bundle identity. The release packaging workflow completed and
its retained production bundle passed `validate-app.sh` for x86_64 / Team
K9XMA8AGM9, including main/helper architecture checks, nested signature and
bundle structure validation. The app signature reports the expected stable
bundle identity and Team ID.

The final corrected signed release is left running detached as PID 77917 (PPID 1)
from `rust/target/macos/Agent Usage Monitor.app`, using the prior isolated
synthetic profile at `rust/target/macos-m72-autostart-latency.Yybj8W`. Its
Settings file remains mode 0600, with Codex, Claude, Claude CLI refresh,
bridge, and alerts disabled; launch-at-startup remains false. AppKit reports
the configured Dark appearance, and the visible demo window reports
“Monitoring disabled.” No real provider account, owner settings, or login-item
state was accessed or changed. The owner can now review the immediate switch
movement and native completion behavior in the isolated demo.

### M7.2 · Owner QA results and final independent audit (2026-12-04)

**Owner QA: 11/11 PASS.** Original autostart functionality **6/6 PASS**; final optimistic toggle UX **5/5 PASS**. Measured native completion from the owner's own toggles: ON ≈ **858 ms**, OFF ≈ **953 ms** (stage table above). Actual logout/login launch is **deferred to final installed-app QA** and is not claimed here.

**Final independent audit (baseline `fcd750b`, uncommitted M7.2 working tree).** Reviewed SMAppService register/unregister, OS-state reconciliation, optimistic switch and rapid-click coalescing, serialized native operations, error recovery and external changes, completion after Settings closes, Windows EXE/MSIX paths, QA isolation and localization. Re-run on Intel macOS 15.8.1: `cargo fmt --all -- --check`, `cargo test --workspace --offline` (**427 passed**: 57 Core, 3 bridge, 367 UI; 1 interactive ignored by default) and `git diff --check` pass. Host-target macOS Clippy remains non-clean with pre-existing target-conditional lints (CI runs Clippy on Windows only); Windows was not compiled on this host (no Windows target installed), so Windows Clippy/tests rely on CI after push. Code reading confirms the non-macOS paths are unchanged in effect: the shared `startup_controller()` returns the MSIX controller only when packaged, the EXE `Run` path, launch read and `toggle_request` are as before, and all macOS state is `cfg`-gated.

Confirmed defect (low, latent, non-blocking): in `apply_packaged_startup_result`, the error branch re-queues a pending user target and submits `Refresh` regardless of whether the failed request was `Set` or `Refresh`. If `SMAppService.status` failed persistently (only possible today through an unknown future status value or a missing `mainAppService`) while a click was queued behind a failed mutation, the `Refresh` → error → `Refresh` cycle would not terminate. It cannot occur on macOS 14–15, whose status is always 0–3. Minimal fix: re-queue only when the failed request was `Set`, and clear the optimistic target on a failed `Refresh`.

Not changed by the audit: no code, owner settings, login-item state or notification permission. Nothing was committed or pushed; M7.3 not started.

### M7.2 · Final Low finding remediation and closure (2026-12-04)

**Audit finding resolved.** `apply_packaged_startup_result` now schedules the
queued-target status refresh only when a `Set` failed and there is a queued
user target. A failed `Refresh` clears that target and stops automatic retries.
Successful status reads retain the last confirmed `StartupStatus`; after a
Refresh failure the optimistic switch is restored from that confirmed state,
respecting whether the OS had locked control. Error feedback remains visible.
The focused regression simulates a failed Set, its one permitted Refresh, and
repeated Refresh failures; it proves that the failure transition returns no
follow-up request and clears the queue. Instant switch movement and rapid-click
coalescing remain covered by their existing regressions.

**Acceptance evidence.** Owner QA is **11/11 PASS** and the independent Claude
audit is **PASS**. The full workspace suite passes **428 tests** (427 accepted
baseline + 1 retry-loop regression: 57 Core, 3 bridge, 368 UI; one interactive
WindowServer test is ignored by default). Formatting, locked all-target check,
and `git diff --check` pass. `packaging/macos/build-app.sh` rebuilt the
release with Apple Development identity SHA-1
`071C613044B367B5D821BFD8C5BF9597F70716FD`. The retained production bundle
passed `validate-app.sh` for x86_64 and Team K9XMA8AGM9; main and helper
architectures, nested signatures, bundle structure, identifier and Team ID
were verified. Actual logout/login launch remains explicitly **deferred to final
installed-app QA**; it is not claimed as tested here.

**Synthetic QA cleanup.** Verified PID 77917 was the detached demo at the
production bundle path, using only the isolated `rust/target` profile. The
profile's mode-0600 Settings had providers, bridge, alerts and startup launch
all disabled; the final SMAppService read was `enabled: false`. The process
exited on SIGTERM, and only that isolated profile and its path marker were
removed. No temporary ServiceManagement login registration remains; owner
settings, production bundle, notification permission and unrelated files were
preserved.

### M7.3 · Intel and Apple Silicon application bundles (in progress)

**Baseline.** Started from accepted baseline `a754ede5ebef2e87b2d34466becdff4e81825fe0` on `feat/macos`; working tree was clean. The existing macOS packager, bundle template, app identity, version derivation, icon source and app structure are retained.

**Implementation.** `packaging/macos/build-app.sh` accepts `--arch x86_64|arm64` (also `aarch64`), selects `x86_64-apple-darwin` or `aarch64-apple-darwin`, and builds the workspace main app plus Claude Bridge helper from that target. Both link against the existing macOS 14.0 minimum, and the same bundle validator checks architecture parity, Mach-O deployment target, bundle identity/structure and nested signatures. Intel production output remains at the compatibility path `rust/target/macos/Agent Usage Monitor.app`; ARM64 defaults to the separate `rust/target/macos-arm64/Agent Usage Monitor Apple Silicon.app`. QA scripts, LaunchServices identity and login-item path compatibility therefore remain attached to the original Intel bundle. The manual GitHub Actions ARM64 job fetches locked dependencies before its offline package build and uploads the validated bundle artifact; it does not publish a release or make a DMG.

**Validation on Intel macOS 15.8.1.** Formatting, `cargo check --workspace --all-targets --locked --offline`, `cargo test --workspace --locked --offline` (428 passed, 0 failed; the interactive WindowServer test is ignored in the default suite), shell syntax checks, and `git diff --check` passed. The signed Intel bundle was rebuilt at `rust/target/macos/Agent Usage Monitor.app`: x86_64 main and helper, version 0.3.0, bundle ID `com.valenticus.agent-usage-monitor`, minimum 14.0, icon and expected structure. Prior to replacement, its identity and valid Apple Development signature (Team `K9XMA8AGM9`) were verified, and its own startup status read reported `enabled: false`; strict nested code signature validation passed after rebuild. The bundle is 22 MiB. The explicit WindowServer lifecycle test passed 1/1 and handled SIGTERM. Existing host-specific dead-code warnings remain during Rust builds.

**ARM64 build and downloaded artifact.** Workflow run [47504888707](https://github.com/valenticus/agent-usage-monitor/actions/runs/47504888707), dispatched at branch commit `109e2b6f1a7be5fb1579bea6c016eb43f9a82fd9`, passed the ARM64 fetch, formatting, release build, bundle validation and artifact upload steps. The actual artifact `agent-usage-monitor-macos-arm64-109e2b6f1a7be5fb1579bea6c016eb43f9a82fd9` was downloaded and independently validated at `rust/target/macos-arm64/Agent Usage Monitor Apple Silicon.app`. It is 22,244 KiB; main and helper are arm64; bundle ID is `com.valenticus.agent-usage-monitor`; version is 0.3.0; minimum OS is 14.0; nested signatures verify as ad-hoc (`TeamIdentifier=not set`). The hosted job built and validated the artifact but did not launch the GUI application. ARM64 runtime is therefore **unverified** pending execution on Apple Silicon hardware. Developer ID signing and notarization remain deferred; local Intel validation used Apple Development signing.

**CI and publication.** The same dispatched run passed the Windows job: formatting, static MSIX manifest/identity validation, Clippy, workspace tests, application build and artifact staging/upload. GitHub's default-branch workflow contains `workflow_dispatch`, so dispatching with `--ref feat/macos` worked and did not modify `main`. Commit `109e2b6` is signed and pushed to `feat/macos`; the follow-up state record is also to be signed and pushed. No PR, release or DMG was created.

**M7.3 Claude audit remediation.** Resolved all three targeted findings: the ARM64 job now runs `cargo fetch --locked` from `rust/` before offline packaging and explicitly installs `rustfmt`; the Intel production bundle path is restored to `rust/target/macos/Agent Usage Monitor.app`, with ARM64 in `rust/target/macos-arm64/Agent Usage Monitor Apple Silicon.app`; and workflow dispatch availability was checked against the default-branch workflow. Before rebuilding the Intel app, the existing bundle ID, executable architecture, Apple Development team signature and strict signature validity were checked, and launching it in demo mode reported login item `enabled: false`. QA scripts continue resolving the original production location. Application functionality was not changed.

**Next.** Run the ARM64 launch/lifecycle smoke on Apple Silicon hardware, request targeted independent Claude review, and close this milestone. No PR, release or DMG was created.

### M7.4 · Final macOS DMG packaging (awaiting targeted review)

**Baseline and scope.** Started from accepted `332509a5446c7a15f3bca185e26a960ee9610c9c` on `feat/macos`; working tree was clean. No Rust application functionality changed. Packaging consumes the validated Intel and Apple Silicon app bundles and keeps their separate builds intact.

**Packaging.** Added `packaging/macos/build-dmgs.sh` and `dmg-arrow.swift`, using native `ditto`, Finder AppleScript, `hdiutil`, `codesign`, `shasum` and Swift/AppKit. Each source bundle is validated, copied with `ditto` under the common installed name `Agent Usage Monitor.app`, and validated again before image creation; the mounted compressed DMG is verified with `hdiutil`, mounted read-only and checked again. Finder metadata stores icon positions, the arrow background and icon view; `Applications` is a symlink to `/Applications`. Output directory is `rust/target/macos-dmg/`; stable release-style filenames are `Agent-Usage-Monitor-0.3.0-macOS-Intel.dmg` and `Agent-Usage-Monitor-0.3.0-macOS-Apple-Silicon.dmg`, with portable basename-based `.sha256` sidecars. The compressed UDZO image is generated from a fresh staging image on each run. The layout and naming are repeatable; hdiutil/HFS metadata varies between runs, so byte-for-byte identical DMG hashes are not promised.

**Final artifacts.**

| Artifact | Size | SHA-256 | App architecture / app signature |
|---|---:|---|---|
| `rust/target/macos-dmg/Agent-Usage-Monitor-0.3.0-macOS-Intel.dmg` | 8,472,225 bytes (8.08 MiB) | `d56133e2c8d58095640441dbc25fae0ca444c696b31a5a601f1fc188bf15fe85` | x86_64; Apple Development Team K9XMA8AGM9 |
| `rust/target/macos-dmg/Agent-Usage-Monitor-0.3.0-macOS-Apple-Silicon.dmg` | 8,101,902 bytes (7.72 MiB) | `ed4962f337b625dc34a1656c675a6a63cdcc3ecdb1d6ddd8880acd2efbd74bf7` | arm64; ad-hoc, no Team ID |

Both checksum sidecars pass `shasum -a 256 -c`. Both images pass `hdiutil verify`. Mounted contents were inspected: the common app name is present, `.background/arrow.png` and Finder `.DS_Store` are present, and `Applications` resolves to `/Applications`. The app copy and helper inside each final image independently pass `validate-app.sh` for their architecture; bundle ID, version 0.3.0, icon and minimum OS 14.0 are preserved. Nested app signatures verify. The DMG containers themselves are not code signed; Developer ID DMG signing/notarization remains deferred.

**Validation and Intel smoke.** `cargo fmt --all -- --check`, locked offline workspace check, locked offline workspace tests (**428 passed, 0 failed**; one interactive lifecycle test remains ignored by default), shell syntax checks and `git diff --check` pass. For smoke QA, the Intel image was mounted read-only and its app was copied into `rust/target/macos-dmg-qa/Applications/Agent Usage Monitor.app`; this was not the owner's `/Applications` directory. The copied app passed signature validation, launched in demo mode with a synthetic HOME, rendered its native appearance/provider marks, reported login item `enabled: false`, and exited cleanly on SIGINT. No real providers were used and no login-item state was changed.

**First-launch/Gatekeeper limitation.** The local DMG has no `com.apple.quarantine` attribute. `spctl --assess --type execute` on the isolated Intel copy returned `rejected`; direct launch from this locally created, non-quarantined test copy nevertheless succeeded. This does not verify the exact first-open alert for a downloaded quarantined DMG. Gatekeeper was not disabled and no quarantine attribute was removed. Because Developer ID signing/notarization is deferred, downloaded first launch may require the user to respond to macOS security controls; that path remains unverified. Apple Silicon runtime remains unverified because no Apple Silicon hardware was used.

**M7.4 checksum audit remediation.** The checksum sidecar writer now uses Python's securely created temporary regular file in the output directory, flushes it, then atomically replaces the sidecar with `os.replace`; an existing symlink is replaced as a directory entry and its target is not opened. A focused regression test creates a sidecar symlink to a protected file and verifies that the target content remains unchanged, the sidecar is no longer a symlink, and its digest is correct. The two previously generated DMGs were not rebuilt or changed. Both sidecars still verify against their DMGs, and both images pass `hdiutil verify`. Re-mounted validation confirms x86_64 Intel and arm64 Apple Silicon app/helper architectures, macOS 14.0 minimum, bundle metadata and nested signatures; both images retain the common installed app name and Finder drag layout. The Intel DMG is mounted read-only and open in Finder for owner visual QA at `rust/target/aum-intel-dmg-visual-qa.goqNwZ` (volume mount folder); it does not install or overwrite an app in `/Applications`.

**Remediation validation.** The checksum regression passes. `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `cargo test --workspace --locked --offline` (428 passed, 0 failed; one interactive lifecycle test ignored by default), shell syntax checks and `git diff --check` pass. Apple Silicon runtime and downloaded first-launch behavior remain unverified as recorded above.

**Review gate.** The M7.4 audit's confirmed checksum-sidecar symlink finding is resolved locally; no commit, push, PR, `main` change, release publication or Homebrew work was performed.

**M7.4 final DMGs (dmgbuild, opaque white background; owner visual QA passed for the Intel layout).** Finder UI automation is gone. `build-dmgs.sh` drives `dmgbuild` 1.6.5 (with `ds-store` 1.3.1 and `mac-alias` 2.2.2, pinned in `dmg-requirements.txt`, installed into the throwaway `rust/target/dmgbuild-venv` on first run; network only then). `dmg-settings.py` writes the layout directly into `.DS_Store`: 520×280 pt window, icon view, 96 pt icons, App center (140,130), `Applications` symlink to `/Applications` center (380,130), 12 pt labels, no Finder preference touched (`ShowStatusBar`/`ShowPathbar` re-read unchanged). The bundle filename stays `Agent Usage Monitor.app`; the bundle root has no extended attributes.

**Background.** `dmg-arrow.swift` renders an opaque white 1200×800 pt canvas (larger than the window so enlarging it stays white in Dark Mode) with a gray arrow, visible width 76 pt including round caps, centered at (260,130). `test_dmg_background.py` decodes the PNG before packaging (size, opaque white corners, arrow bbox x 222–298, y 103–157). Icons and background share Finder's content-area origin, so alignment does not depend on title-bar height.

**Finder rendering root cause (owner visual QA).** The first dmgbuild images showed Finder's default dark background although the PNG was correct. The Firefox DMG (reference, mounted only) rendered, so the local Finder was fine. Finder-written DS_Stores split a long bookmark into `pBBk` (first 1500 bytes) + `pBB0` (remainder), with a path from the boot volume (`Volumes/<mount>/.background/...`) and a matching file-ID chain; dmgbuild writes a short `pBBk` with a volume-relative path and a single file ID. One-change disposable Intel variants: **A** (alias only, no `pBBk`) PASS; **B** (Finder-style absolute bookmark path) PASS; **C** (file in `.background/` folder, dmgbuild bookmark) FAIL; **D** (dmgbuild bookmark without synthetic user keys) FAIL. So a volume-relative `pBBk` overrides the valid `icvp` alias and makes Finder ignore the background; folder placement and `pBB0` were not the cause (`pBB0` is only bookmark overflow). The minimal fix, variant A, is integrated: `dmg-settings.py` replaces dmgbuild's `Bookmark.for_file` with a no-op so only the standard `icvp` alias (built by mac_alias for the real file on the real volume) is written; the single 1x PNG is used (the HiDPI TIFF path is not used or tested). `verify-dmg-layout.py` asserts that no `pBBk`/`pBB0` exists and that the alias volume name, mount path, target name and file ID match the mounted file. The 1x PNG is drawn at 1 px per point on Retina displays; a 2x asset is a possible later refinement, untested with the alias-only layout.

**Final artifacts** (`rust/target/macos-dmg/`, built by one `build-dmgs.sh` run; the Intel layout was approved by the owner, ARM64 uses the identical settings and code path): Intel `Agent-Usage-Monitor-0.3.0-macOS-Intel.dmg` (8.7 MB, SHA-256 `aac38b2ed9ef1cf5381aa087747b5e700661f66a02dc1a07ab618297b52915bf`) and Apple Silicon `Agent-Usage-Monitor-0.3.0-macOS-Apple-Silicon.dmg` (8.4 MB, SHA-256 `19fcc586294256284a1bbe26f2eddc75f212601e48f465ecf07b613135c68f45`). Both: sidecar passes `shasum -c` (secure atomic writer unchanged); `hdiutil verify` passes; after read-only remount `verify-dmg-layout.py` passes (window, icon view, 96 pt icons on one row at x=140/380 y=130, alias bound to the mounted volume and file ID, no `pBBk`/`pBB0`); strict `validate-app.sh` passes on the actual mounted app (Intel x86_64 Team K9XMA8AGM9; Apple Silicon arm64 ad-hoc, no Team ID; both minimum 14.0, no extended attributes on the bundle root); `Applications` links to `/Applications`; no `.fseventsd`. Intel was additionally checked across three Finder relaunch + remount cycles with identical hashes. Apple Silicon runtime is unverified (no Apple Silicon hardware) and the DMG containers are not Developer ID signed or notarized (deferred). ARM64 image visual rendering was not separately inspected by the owner.

**Transparent-background experiment: rejected.** A fully transparent PNG (same arrow) rendered white in Dark Mode in Finder, not the system dark colour, so transparency cannot give an adaptive appearance. The experimental code was removed; the opaque white variant stays: in Dark Mode Finder shows the white canvas, with the arrow and labels (Finder draws labels per theme) approved by the owner. Disposable QA images, the Firefox reference download and earlier Finder-automation test outputs were deleted from `rust/target`; `dmgbuild-venv` is kept as the build-tool cache.

**M7.4 validation.** `cargo fmt --all -- --check` clean; `cargo test --workspace --locked --offline`: 428 passed, 0 failed, 1 interactive lifecycle test ignored by default; packaging checks (`test_dmg_background.py` inside the build, `test_dmg_checksum.py`, shell syntax, `git diff --check`) pass; global Finder preferences unchanged. M7.5 not started.

## M7.5 · Final installed macOS application QA (in progress; automated part done, owner QA pending)

**Baseline.** Accepted Intel DMG built from commit `461b96b` (`Agent-Usage-Monitor-0.3.0-macOS-Intel.dmg`, SHA-256 `aac38b2e…2915bf` per the M7.4 record). Nothing was installed, replaced, registered or deleted by the agent in `/Applications` or in the owner's login items; no commit, push, PR or release.

**Automated results (Intel macOS 15.8.1).**
- *Integrity:* sidecar passes `shasum -c`; `hdiutil verify` passes; read-only mount shows `Applications -> /Applications`. Strict `validate-app.sh` on the mounted bundle passes: `com.valenticus.agent-usage-monitor`, 0.3.0, x86_64 main app and Claude Bridge helper, minimum 14.0, `LSUIElement=true`, Apple Development signature, Team `K9XMA8AGM9`.
- *Existing installation:* no AUM bundle in `/Applications` and no running AUM process. Owner data exists in `~/Library/Application Support/Agent Usage Monitor/` (`settings.json`, `alert-state.json`; short SHA-256 prefixes `7fae628a…` and `d83083fb…`); both were unchanged after all agent checks. The owner settings have Codex, Claude, the Claude CLI refresh and macOS bridge **enabled**, so a normal launch will perform the opted-in live provider retrievals (see checklist).
- *Gatekeeper:* `spctl --assess --type execute` on the bundle reports `rejected` (origin Apple Development) and `--type open` on the DMG reports `no usable signature`; Gatekeeper was not disabled and no quarantine attribute was added or removed. The local DMG carries no `com.apple.quarantine`, so drag-install and launch here is local QA only; the first-open experience of a downloaded, quarantined DMG is **unverified** and will require Developer ID signing and notarization (deferred).
- *Isolated installed-copy smoke* (copy of the DMG app at `rust/target/macos-m75-qa/Applications`, synthetic HOME seeded from the owner settings with the Claude refresh, bridge listener and launch-at-startup flags forced off, `PATH=/usr/bin:/bin`, `--demo`, no live requests; removed afterwards): launches and runs; LaunchServices reports `ApplicationType=UIElement` (Menu Bar app, no Dock icon); Claude Bridge helper present at `Contents/Helpers`; clean exit on SIGINT and on SIGTERM; a second launch after shutdown works; the seeded settings file hash is identical after two launch/shutdown cycles (no unrequested rewrite); only `Library/Application Support/Agent Usage Monitor/settings.json` exists in the synthetic home (no LaunchAgent, no other files). Unit test `bundled_claude_bridge_resolves_from_contents_helpers` passes.
- *Regression:* `cargo fmt --all -- --check` clean; `cargo test --workspace --locked --offline`: **428 passed, 0 failed**, 1 interactive lifecycle test ignored by default.

**Not automatable (owner QA required).** Menu Bar icon presence, hover preview, Main Usage, Settings and theme switching, notification delivery (the synthetic notification sequence is unavailable in release builds), Codex/Claude display with the owner's existing data, login item registration/persistence and the logout/login test all need physical interaction; screen capture cannot see windows on this Mac. Apple Silicon runtime remains unverified.

**Uninstall design.** AUM ships no uninstaller: removing the app is dragging `Agent Usage Monitor.app` to the Trash. Owner data in Application Support is never touched by the app bundle, so it survives removal and reinstall; delete it manually only for a clean slate. Turn **Launch at login** off in Settings before removing the app so the macOS login item (public `SMAppService.mainApp`, no LaunchAgent plist) is unregistered cleanly.

### M7.5 · Owner QA checklist
1. In the open DMG window drag **Agent Usage Monitor** onto **Applications** (no existing copy to replace). Eject the DMG.
2. First launch from `/Applications` (Finder double-click or Launchpad). Locally dragged non-quarantined copy: expect no Gatekeeper prompt. Record any prompt text. *If you want to avoid live provider requests on this first launch, start it from Terminal with `open -a "Agent Usage Monitor" --args --demo` instead.*
3. Menu Bar icon visible, no Dock icon; hover preview opens; Main Usage opens and shows Codex/Claude data.
4. Settings opens; switch themes and appearance; language and thresholds persist after quit and relaunch.
5. Notifications: confirm macOS notification permission state for AUM and that an alert appears when a threshold is crossed (or note that none occurred).
6. Quit via the menu and relaunch; settings preserved.
7. Turn **Launch at login** on; confirm it appears under System Settings > General > Login Items; turn it off again unless testing persistence.
8. Logout/login (owner-controlled; the agent never logs out or restarts): with Launch at login on, log out and back in; AUM should start in the Menu Bar with no Dock icon. Then record the result and decide whether to leave the setting on.
9. Uninstall check (optional, last): turn Launch at login off, quit AUM, drag the app to the Trash; confirm `~/Library/Application Support/Agent Usage Monitor/` is untouched.

## M7.5 remediation · notifications, fresh-install defaults (implemented; owner QA pending; uncommitted)

**Notification root cause (confirmed from system logs before any delivery code was touched).** The installed AUM schedules test and automatic notifications correctly and macOS accepts them. `usernoted` then logs `Presenting … as banner` followed by `muted by display state`, with Do Not Disturb `resolutionReason: display shared` and `dndMirrored = True` in `com.apple.ncprefs`; no Focus was active. macOS suppresses banners while the display is considered shared (a remote-control session was running). The earlier Dec 4 QA passed because no sharing session was active. So this was **not** an AUM delivery defect: authorization, bundle identity, signature, delegate lifecycle and scheduling were all healthy. Stale LaunchServices registrations (26 dead paths) were unregistered earlier without touching permissions. The delivery code is unchanged; the gap was that AUM reported "accepted" silently and gave no guidance.

**Implemented.**
- *Notification UX (macOS Settings only):* turning **Notifications** on is now the explicit moment that asks macOS for permission (`notifications::request_enable_macos`, prompts only from that action and from the test button; nothing at startup, nothing scheduled). Turning it off clears the guidance. Denied, banners-off and banners-and-Notification-Center-off states show localized text plus an **Notification Settings** button that opens the macOS Notification pane (`/usr/bin/open x-apple.systempreferences:com.apple.Notifications-Settings.extension`). A no-prompt refresh (`refresh_macos_authorization`) runs when Settings opens or is brought forward and when the app becomes active again (`NSApplicationDidBecomeActiveNotification`, only while Settings is visible), so returning from System Settings updates the text. The **Show test** result is never silent: Accepted shows "handed to macOS; if you do not see it check Focus, screen sharing and banner style" (accepted scheduling is explicitly not visible delivery) with the settings button; a second click during delivery shows "already being sent"; rejection and scheduling errors keep their existing error texts. macOS notification preferences are only read, never changed. Strings added in uk/en/pl/ru.
- *Fresh-install defaults:* new `AppSettings::factory_defaults()` is used only when no settings file exists (or the profile cannot be read). On macOS it sets **Notifications off** and the language from `NSLocale.preferredLanguages` (uk/en/pl/ru, otherwise English); every other default is unchanged: Appearance System, Codex and Claude enabled, Claude CLI refresh off, bridge off, launch at login off. `AppSettings::default()` is unchanged, so fields missing from an existing file keep their historical values and Windows EXE/MSIX are byte-for-byte unchanged (factory defaults equal the defaults there; covered by a test).
- *First window appearance:* already correct by construction (`macos_sync_appearance` runs before any window is created). Verified with an isolated empty profile and the per-process override `-AppleInterfaceStyle Dark` (system appearance untouched): log shows `resolved Dark from AppKit` at startup before any window exists, and the empty profile wrote no files. A seeded profile with explicit `light` resolves Light under the same Dark override.
- *Preservation:* a seeded isolated profile (`macos_appearance=light, language=polish, alerts_enabled=true`) is byte-identical after launch and shutdown (same SHA-256). Owner settings in the real profile were not touched.

**Validation (automated, Intel macOS 15.8.1).** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline` and `git diff --check` pass. `cargo test --workspace --locked --offline`: **433 passed, 0 failed** (428 preserved + 5 new: preferred-language selection, macOS factory defaults, existing-settings preservation, notification state feedback, settings-button offer rule; plus a non-macOS equality test compiled out here). The interactive WindowServer lifecycle regression passes 1/1. Release build `packaging/macos/build-app.sh --arch x86_64 --sign-identity <Apple Development>` and `validate-app.sh … x86_64 K9XMA8AGM9` pass (strict deep signature, helper, `com.valenticus.agent-usage-monitor`, minimum 14.0). Release-candidate app (not installed, `/Applications` untouched): `rust/target/m75-rc/Agent Usage Monitor.app`. DMGs were **not** rebuilt; layout and arrow untouched.

**Not verified by the agent (owner QA).** Whether the permission prompt, the settings button, the "sent" text and the dedicated banners actually look right and appear on screen; real banner visibility once screen sharing is off; the first window in a genuinely Dark system (verified only by log and override); logout/login (still untested); Apple Silicon runtime.

### M7.5 remediation · owner checklist (use the isolated profile, not the production one)
Launch with a fresh synthetic profile so the production settings stay untouched (add `-AppleInterfaceStyle Dark` to try Dark without changing the system):
`HOME=/tmp/aum-rc-home "/Users/macbook/Projects/agent-usage-monitor/rust/target/m75-rc/Agent Usage Monitor.app/Contents/MacOS/agent-usage-monitor" --demo`
(`--demo` contacts no provider. A different HOME means macOS may treat notification permission per bundle ID, which is shared with the installed app, so the existing permission applies.) Quit with Ctrl-C in the terminal.
1. First window uses the system appearance with no light flash (try with the system in Dark Mode).
2. Settings defaults: Appearance System, language = system language (or English), Codex and Claude on, Claude refresh off, live bridge off, Notifications **off**, Launch at login off.
3. Turn Notifications on: the macOS permission prompt appears only now (if you already allowed AUM it just turns on). Deny or disable banners in System Settings and check the text plus **Notification Settings** button; return to AUM and confirm the text refreshes.
4. **Show test**: the result text appears; the banner appears when the display is not shared (stop screen sharing first), otherwise the text explains where to look.
5. Automatic alerts: lower the thresholds in the isolated profile with `--demo` data and confirm alerts appear and are not repeated.
6. Real profile untouched after the run; the installed `/Applications` app is unchanged until you approve replacing it.

## M7.5 remediation · remote QA results (agent-driven, Intel macOS 15.8.1; uncommitted)

Method: the signed RC was driven through System Events and synthetic mouse events (the Slint UI exposes no controls to accessibility and windows cannot be screen-captured, so clicks used coordinates derived from the layout and every step was confirmed in unified-log lines, never by sight). Disposable bundles were copies of the RC with their own bundle IDs (`…agent-usage-monitor.qa-m75tmp`, `…qa-m75two`, display names "AUM QA Tmp/Two"), re-signed with the same Apple Development identity (Team K9XMA8AGM9), placed under `rust/target` and an isolated HOME; they were unregistered and deleted afterwards. The production bundle ID, signature and notification permission were not touched.

**Independently verified.**
- *Fresh isolated profile:* the RC run for owner QA used `HOME=/tmp/aum-rc-home` (confirmed from the process environment) and its own data folder, created empty by that launch; the owner's real profile hash was unchanged. Its `settings.json` later shows `alerts_enabled: true`, written at 17:03 after an owner action in the UI, so that file cannot prove the default.
- *Factory defaults (end to end):* a fresh disposable profile run with demo data that crosses thresholds produced no `NOTIFY` lines and no `alert-state.json` (so Notifications start off), language `english` for the system list `en-PL, pl-PL, uk-PL`, appearance resolved from AppKit (System, Dark), Launch at login off, Claude refresh and bridge off.
- *No startup prompt / refresh without prompt:* no authorization request occurred at launch; opening Settings produced only `getNotificationSettings` reads.
- *First-time authorization on explicit action:* toggling Notifications on in a fresh bundle ID logged `Requesting authorization with options 6` and macOS showed its "“AUM QA Tmp” Notifications" permission banner (`com.apple.notificationcenter.askpermissions`). Nothing was scheduled by the toggle.
- *Delivery vs presentation (production bundle, RC owner session, 17:02:39):* usernoted logged `Delivering … aum.claude.five-hour.warning` and `…weekly.exhausted … shouldDeliver: true`, NotificationCenter added both to history (`visibility: [history, alert, muted, lockscreen, allowsScreenWake]`) and logged `muted by display state` / `Not playing sound … isMuted: true`. So delivery to Notification Center is confirmed; visible banner presentation was suppressed by macOS (display sharing, TeamViewer still connected), consistent with the earlier root cause. Delivered records are in history.
- *Environment finding:* a never-registered bundle ID launched by direct exec gets `Requested authorization [didGrant: 0 hasError: 1]` within ~3 ms with no prompt, with no usernoted activity; after `lsregister -f` on the bundle the prompt appears. This affects only synthetic QA bundles (a Finder-launched or installed app is registered) and is not an AUM defect, but AUM maps that error to "denied".

**Not verified (limits of remote control).**
- *Granted path with a first-time bundle:* I could not press **Allow** on the permission banner (its buttons are not exposed to accessibility and my two coordinate clicks hit the banner body, which declined the request and opened System Settings). So no QA-bundle notification was scheduled or delivered after a grant; delivery evidence above comes from the production-bundle automatic alerts.
- *AUM's own "Notification Settings" button:* not exercised; a coordinate scan did not find it. (The System Settings window seen came from my banner click, not from AUM.) Visible text, the button and its visibility rule remain owner-visual items (the visibility rule has unit tests).
- *Banner visibility* while TeamViewer stays connected (not disconnected by instruction); Apple Silicon; logout/login.

The owner's RC demo session (`HOME=/tmp/aum-rc-home`, `--demo`) was stopped for the single-instance guard during the QA and relaunched afterwards with the same profile.

## M7.5 final notification UX correction (implemented; uncommitted)

- **Error vs denial.** A permission request that does not grant access is now classified from the authorization state macOS reports afterwards (`mac_status_after_unsuccessful_request`): only a recorded denial is `Denied`; an error with nothing decided is the new `RequestFailed` ("macOS could not complete the notification permission request. Try again or check Notification Settings."), shown as an error with the Notification Settings button; Unavailable and an unexpected grant pass through unchanged. Applies to both the notifications switch and the test button. Strings added in uk/en/pl/ru. This is the case seen in remote QA (unregistered bundle ID, or a dismissed permission banner: `didGrant: 0 hasError: 1`).
- **Settings button.** The callback is wired through `wire_open_notification_settings`; a regression test invokes the Slint callback and checks the wired opener runs. The opener runs `/usr/bin/open x-apple.systempreferences:com.apple.Notifications-Settings.extension` and logs `NOTIFY: opened/could not open macOS Notification Settings`. Verified against the real system: that exact command exited 0 and System Settings came to the front on its **Notifications** pane (window title read through accessibility), then the window was closed. The button's on-screen click itself is still owner-visual (the Slint UI is not exposed to accessibility).
- **Cleanup confirmed.** Both disposable bundles are deleted from `rust/target` and the scratchpad, no AUM QA process is running, and LaunchServices holds no `qa-m75` path or identifier record (one stale scratchpad registration found and unregistered). Production notification permissions, the production bundle ID/signature and the owner's settings were not touched; TeamViewer was not disconnected.
- **Validation.** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline` and `git diff --check` pass. `cargo test --workspace --locked --offline`: **436 passed, 0 failed** (433 preserved + 3 new: request-failure classifier, request-failure feedback distinct from denial, settings-button callback); lifecycle regression 1/1. The release-candidate app was rebuilt from this code (`rust/target/m75-rc/Agent Usage Monitor.app`, strict `validate-app.sh` passes, signed with the production identity, not installed). DMGs not rebuilt; nothing committed or pushed. The owner's RC demo session was relaunched on the new build with the same isolated profile.

## M7.5 · Finalization (coordinator accepted the technical remediation)

**Commits.** `98915bf` (signed, `feat/macos`): macOS notification permission UX, error-vs-denial feedback, Settings button, quiet fresh-install defaults, strings in four languages and 8 new regression tests. This documentation commit follows it and changes no source. `main` was not modified, no PR, no release.

**Source review.** Diff reviewed in full before commit: 7 source files (`Cargo.toml` adds only the `NSLocale` feature of an existing crate; no new crates), no screenshots or design changes, no unrelated refactoring. One review fix: `language_from_preferred` is compiled only for macOS and tests so Windows `clippy -D warnings` cannot flag it as dead code.

**Validation at `98915bf`.** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked --offline`, `git diff --check`: pass. `cargo test --workspace --locked --offline`: **436 passed, 0 failed** (57 Core + 3 bridge + 376 UI; 1 interactive lifecycle test ignored by default, passes 1/1 when run explicitly). Windows CI: push run [47545991124](https://github.com/valenticus/agent-usage-monitor/actions/runs/47545991124) success. ARM64 workflow dispatched at `98915bf` after that run finished (the workflow's concurrency group would otherwise cancel it): run [47546391302](https://github.com/valenticus/agent-usage-monitor/actions/runs/47546391302), `windows` success, `macos-arm64` success.

**Final applications (built from the updated source, not cached binaries).**
- *Intel:* release artifacts of this workspace were cleaned first, then `build-app.sh --arch x86_64` with the Apple Development identity: x86_64 main and Claude Bridge helper, minimum macOS 14.0 (Mach-O `minos` 14.0), `com.valenticus.agent-usage-monitor`, 0.3.0, `LSUIElement=true`, Team `K9XMA8AGM9`, strict deep signature valid; the binary contains the new strings.
- *Apple Silicon:* built by the native ARM64 runner (no aarch64 Rust target exists locally), artifact `agent-usage-monitor-macos-arm64-98915bf4971b6e3ad2da17639b8d792546e893e4` downloaded and validated: arm64 main and helper, `minos` 14.0, same bundle ID and version, ad-hoc signature (`TeamIdentifier=not set`), strict deep signature valid; contains the new strings.

**DMGs** (accepted white 1200×800 background, centered 76 pt arrow, 520×280 window, 96 pt icons at x=140/380, built with the unchanged `build-dmgs.sh`; global Finder preferences untouched). Both pass `hdiutil verify`, `shasum -c`, and read-only remount checks: `Applications` link present, no extended attributes on the bundle, `verify-dmg-layout.py` (window, icon positions, background alias to the right volume, no `pBBk`), and strict `validate-app.sh` on the actual app inside each DMG (Intel: Apple Development, Team `K9XMA8AGM9`; Apple Silicon: ad-hoc). The packaging unit tests pass.

| Artifact | SHA-256 |
|---|---|
| `Agent-Usage-Monitor-0.3.0-macOS-Intel.dmg` (9,168,353 B) | `4e36b0cdb16ce80313b73d5f8003b6090eeb88e186eaa6789cb49f9ac7293240` |
| `Agent-Usage-Monitor-0.3.0-macOS-Apple-Silicon.dmg` (8,780,766 B) | `9c34cdb456cf9875b59b7deb572a73c96af6e31521a29eddfb1003fb8789d490` |

DMGs and app bundles live under `rust/target/` and are not committed. The DMG of the previous commit was detached before the rebuild; nothing was installed over `/Applications`.

**Remaining limitations (not verified, documented honestly).**
1. *Visible notification banners without screen sharing:* delivery to Notification Center is confirmed from system logs, but macOS muted the banner while the display was shared (`muted by display state`); banner visibility with sharing off has not been observed.
2. *Physical notification settings button:* the callback and the system call are verified (regression test; the exact `open` command brought System Settings to Notifications), but a real click on the button inside the Slint window was not exercised (the UI is not exposed to accessibility, windows cannot be screen-captured).
3. *Actual logout/login persistence* of Launch at login is untested.
4. *Apple Silicon GUI runtime:* built and validated on a hosted runner only; never launched on Apple Silicon hardware.
5. *Downloaded first-launch Gatekeeper behavior:* local DMGs carry no quarantine attribute; the first-open experience of a downloaded, quarantined DMG is unverified (`spctl` rejects Apple Development signatures).
6. *Developer ID signing and notarization* are deferred; the Intel app is Apple Development signed and the ARM64 app is ad-hoc signed.
Also not observed visually: the permission prompt flow with a granted first-time bundle, and the first window in a genuinely Dark system beyond the log/override check.
