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

## Approved macOS design direction

The current shared Windows-oriented UI is transitional. Milestone 3 will implement the native design so AUM looks and behaves like an integral part of macOS.

- Expose exactly two visual appearances, native macOS Light and Dark. Graphite and Bluish Dark remain legacy Windows theme values.
- Obtain semantic background, label, secondary label, separator, control, and selection colors directly from AppKit `NSColor`. Resolve them against the effective macOS appearance.
- Respect the actual system accent color and react to system appearance and accent color changes.
- Convert native colors to Slint-compatible runtime values where needed. Custom HEX or RGB theme palettes and hardcoded approximations of Apple system colors are outside the approved design.
- Use native macOS system typography and platform-appropriate spacing, controls, focus states, and window behavior.
- Use monochrome native template images for future Menu Bar icons.
- Preserve all existing Windows themes and Windows visual behavior. Retain one shared Rust Core and Slint application.

Finder-launched CLI discovery remains a known follow-up. Menu Bar work remains a separate milestone.
