# feat/macos branch state

Milestone 1 builds the shared Rust workspace on macOS and restores Windows-specific regression coverage. The branch is based on `v0.3.0` (`ddf88741824f953154d99cdcd69b0006358ea6ae`). AUM uses one Core crate, one Slint application, one provider model, one settings schema, and shared localization. Native integration remains platform-specific.

## M3 · macOS Settings geometry

**Implemented in Milestone 1.** The shared Slint Settings view measures content and chooses a logical size. The macOS tests exercise content growth, layout stability, and scrolling with fixtures whose overflow does not depend on font widths. They use the Slint testing backend and do not verify actual on-screen window geometry.

**Current macOS limitations.** Screen work-area clamping and native DPI/display scaling integration are not implemented. The `center` parameter is unused on macOS. The monitor-fit timer remains Windows-only.

**Planned.** On macOS, resolve the active display and usable bounds, center the first Settings window within those bounds, and handle scale-factor changes when the window moves between displays. Verify that native resizing respects the content minimum and preserves a user-selected size. Test mixed-scale displays, changes in usable work area, and a window reopened after its original display disconnects.

## M4 · macOS application lifecycle

**Implemented in Milestone 2.** A normal macOS executable launch shows the shared usage window with a native frame. Refresh and Settings use their existing shared callbacks. Closing the usage window quits the event loop, then cancels and joins the provider worker. SIGTERM, SIGINT (Ctrl+C), and SIGHUP cancel the worker and queue an event-loop exit through the same asynchronous signal listener. Native Quit (Cmd+Q) joins that same worker before AppKit terminates the process. Closing the secondary Settings window leaves the usage window running.

The `--qa-isolated --empty` path remains debug-only. On macOS it opens Settings without starting providers or writing persistent data. Closing that Settings window exits the QA process.

Provider-side cleanup uses bounded async waits after signalling the dedicated process groups. The app joins the worker so it does not exit while the worker still owns provider processes. The join has no hard deadline. It still depends on the worker returning from synchronous OS calls such as process startup or filesystem I/O.

**Shutdown limits.** SIGKILL and process crashes can bypass cleanup. An unresponsive event loop can delay exit even after signal-driven worker cancellation, and native window or Quit events may not be dispatched. Cleanup covers descendants that stay in the dedicated process group. Descendants that move to a different group or session can survive.

**Follow-up.** macOS single-instance enforcement, native activation and reopen policy, and a Menu Bar entry remain separate work. The initial standalone lifecycle uses close-to-quit.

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

**Tray menu.** `TrayMenu` is created only under `cfg(windows)`; it and its `menu-*` tokens are unreachable on macOS and keep their Windows appearance. The future macOS Menu Bar is not part of this milestone.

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

## Approved macOS design direction

- Exactly two visual appearances, native macOS Light and Dark; System is an automatic preference, not a third theme. Implemented in Milestone 3.
- Semantic `NSColor` values resolved against the effective appearance, no custom HEX or RGB palettes, system accent colour, native typography, reaction to appearance changes. Implemented in Milestone 3 as described above.
- Future Menu Bar icons must be monochrome native template images. Menu Bar work remains a separate milestone.
- Preserve all existing Windows themes and Windows visual behavior. Retain one shared Rust Core and Slint application.
- Full structural macOS redesign of Usage and Settings is Milestone 4. Finder-launched CLI discovery remains a known follow-up.
