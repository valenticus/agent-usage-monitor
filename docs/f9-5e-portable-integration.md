# F9.5e: Windows Portable integration (adapter, sidecar, helper, recovery)

Status: implemented and tested; **not enabled**. `APP_UPDATES_ENABLED=false`,
`WINDOWS_ADAPTER_READY=false`, new `PORTABLE_ADAPTER_READY=false`, production anchors empty, version 0.4.1,
no production keys. Portable native QA (real EXE, real folders, real media) is F9.5f and is not started.

## 1. One architecture, two channels

Nothing here is a second updater. `PortableOps` (F9.5d) is plugged into the existing machinery through
`ChannelOps`; the adapter, journal, `update.lock`, helper lock, start gate, helper copy, exit request (F-1),
health window and bounded recovery are the ones of the Windows Installer channel.

| Piece | Change |
| --- | --- |
| `adapter.rs` | `AdapterEnv` has a `Target` (`Installer{layout, registry}` or `Portable(PortableTarget)`); `with_ops` builds the `ChannelOps` of the target; `verified_journal` checks the journal channel against the target; `production()` readiness comes from the constant of the channel |
| `staging.rs` | `WindowsStaging::for_channel` / `with_channel` (the download is staged under a Portable journal) |
| `startup.rs` | recovery and the terminal cleanup go through `with_ops` / `portable_adapter::cleanup` |
| `apply.rs` | the helper branches on the journal channel; `ProcessLauncher::with_args` |
| `portable_adapter.rs` (new) | sidecar, package source, cleanup, environments, helper entry |
| `main.rs` | picks the Portable adapter and staging when the positively detected channel is `WindowsPortable` |

Installer behaviour is unchanged (same code paths; native regression in section 7).

## 2. Transaction-bound target sidecar

`target-<tx>.json` in the update area, written by the application **before** the hand-over:
`schema`, `tx`, `from_version`, `to_version`, `dir` (absolute), `enable_claude_bridge`.

- The helper runs from a copy and has no registry key to ask, so this is how it finds the folder.
- `read_target` accepts it only when well formed (size limit, `deny_unknown_fields`, absolute folder) and bound to
  the journal's transaction id and both versions. Anything else: no helper, no recovery, nothing touched.
- It is never trusted by itself: the helper re-classifies the folder from the executable (`detect_installed`:
  marker, files, link-free chain, local NTFS/ReFS, rename right; REMOTE/UNC/REMOVABLE/FAT/exFAT stay refused, DP-5),
  and the swap compares every live file with the manifest (hashes) before any rename.

## 3. Checks directly before dangerous operations

Application side (`Engine::prepare`) and helper side (`Engine::run_helper`) both call `ProductionAuthorizer`: channel
re-classified from the installed executable, current trust state, signed manifest and key status against the compiled-in
anchors, the single artifact, SHA-256 and size computed through the handle that stays open, `ensure_current` again,
and a final rehash. With empty production anchors this can never succeed in this build. The Portable preparation reads the ZIP
through that same handle (`HeldPackage`) and refuses a package whose hash differs from the verified one. Folder gate, live
hashes, free space and rights are checked by `PortableOps` (F9.5d), file identity by pinned handles.

## 4. Helper, health, rollback, recovery

`apply::run_transaction` for a `WindowsPortable` journal calls `portable_adapter::run_helper`: sidecar, held ZIP,
production authorizer, `PortableOps`, `ProcessLauncher` with the carried arguments, `Engine::run_helper`. Health report,
30 s window, rollback, `MAX_RESTORE_RUNS` and `Broken`/Unconfirmed are the engine's. At the next start the existing
`recover_at_start` hands a dead transaction to a helper (the folder comes from the sidecar), or closes one that never left
the application. No unbounded wait exists: the adapter wait is bounded (`WaitPolicy`), a helper that never shows up ends the
transaction as confirmed `Reverted`, a transaction with unknown state is `Unconfirmed`.

## 5. Cleanup and leftovers (DP-6, DP-7)

`portable_adapter::cleanup` removes, for a **terminal** journal only, the update-area files and the transaction's own folder
`_aum-update\<tx>` (and `_aum-update` when empty). If the folder cannot go (old bridge still running) the sidecar stays and the
next start retries. Folders of other transactions and stray files are never deleted or restored; they block a new
transaction in the preflight (F9.5d). The hidden folder is `_aum-update` (DP-7).

## 6. DP-8: launch arguments

The only argument ever passed to the restarted application is an explicit `--enable-claude-bridge`, recorded in the
sidecar from the current process arguments when the update is started. No other argument, no settings change. Without the
flag nothing is passed. The Installer channel keeps passing nothing.

## 7. Tests and regression

- `portable_adapter/tests.rs` (16 tests): full cycle through staging, adapter, helper, health and cleanup on a real tree;
  only an explicit bridge flag carried (real `ProcessLauncher` with `cmd.exe`); helper that cannot start; lost authorization;
  journal of another channel never adopted; helper that never shows up (bounded, late exit request void); health timeout
  rollback; helper killed at **every** numbered point with start-up recovery repeated until the transaction closes (always the
  old, never a mixed pair); second start while the helper is alive; cleanup retry after a lock is released; leftovers without an
  authoritative journal untouched; sidecar validation (missing, other version, relative folder, unknown field, other
  transaction, oversize); not ready in this build; empty anchors; held package hash check.
- Existing F9.2-F9.5d suites unchanged and green (Installer integration, race tests, `portable_ops`).
- Native F9.4 regression of the Installer path on the AUMLab lab: see the state document.

## 8. Limitations (not verified)

- Real Portable runtime (real EXE swap while running, real OneDrive, removable, network, exFAT media), the visible UI flow of a
  Portable update, antivirus reactions: F9.5f.
- The adapter and the updater stay disabled; key ceremony and enabling belong to later steps.
- macOS: not affected (`update_helper` is `cfg(windows)`; the macOS jobs only compile the unchanged shared code).
