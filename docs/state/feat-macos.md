# feat/macos branch state

Milestone 1 builds the shared Rust workspace on macOS and restores Windows-specific regression coverage. The branch is based on `v0.3.0` (`ddf88741824f953154d99cdcd69b0006358ea6ae`). AUM uses one Core crate, one Slint application, one provider model, one settings schema, and shared localization. Native integration remains platform-specific.

## M3 · macOS Settings geometry

**Implemented in Milestone 1.** The shared Slint Settings view measures content and chooses a logical size. The macOS tests exercise content growth, layout stability, and scrolling with fixtures whose overflow does not depend on font widths. They use the Slint testing backend and do not verify actual on-screen window geometry.

**Current macOS limitations.** Screen work-area clamping and native DPI/display scaling integration are not implemented. The `center` parameter is unused on macOS. The monitor-fit timer remains Windows-only.

**Planned.** On macOS, resolve the active display and usable bounds, center the first Settings window within those bounds, and handle scale-factor changes when the window moves between displays. Verify that native resizing respects the content minimum and preserves a user-selected size. Test mixed-scale displays, changes in usable work area, and a window reopened after its original display disconnects.

## M4 · macOS application lifecycle

**Implemented in Milestone 1.** The isolated QA path can open the shared Settings window only in builds with `debug_assertions` enabled. When the Slint event loop returns, the shared shutdown path cancels and joins its worker.

**Current macOS release limitations.** An ordinary release build can start without a visible UI. It has no visible application window, tray or Menu Bar entry, Quit action, or single-instance mechanism.

**Planned for Milestone 2 and subsequent lifecycle work.** Provide a visible normal launch and define show, hide, close, and reopen behavior for the shared windows. Wire an explicit Quit action to the existing event-loop exit path, and verify clean worker shutdown during an in-flight refresh. Define macOS single-instance behavior, including what happens when the user launches the app again. Keep Windows tray startup and shutdown behavior intact. Menu Bar implementation is outside Milestone 1.

## M5 · Claude integration on macOS

**Implemented in Milestone 1.** The shared Claude usage and status-line parsing remain available. The live bridge uses a Windows named pipe, and non-Windows transport stubs return unsupported. Portable tests exercise snippet serialization and classification. They do not establish macOS bridge delivery.

**Planned.** Select and test a local, per-user macOS transport in Core, with a matching helper and clean listener shutdown. Keep Claude integration off by default. Require explicit user opt-in for the live listener and separate explicit consent for optional background CLI refresh. Provider enablement alone must never start the transport or enable background refresh. Keep opt-in state independent across macOS and the Windows EXE/MSIX distributions. Keep the official status-line JSON flow and leave the user's Claude configuration and credentials alone.
