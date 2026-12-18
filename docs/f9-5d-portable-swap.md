# F9.5d: transactional file replacement for Windows Portable

Status: implemented and tested in the UI crate; **not wired** into the adapter (`#![allow(dead_code)]`
in `portable_ops.rs`). `APP_UPDATES_ENABLED=false`, installer and portable adapters inactive, production
anchors empty, version 0.4.1. Integration (adapter, helper target sidecar, launch-flag carry, startup
recovery) is F9.5e; native QA is F9.5f. Neither is started.

## 1. The `ChannelOps` seam (separate commit `6657588`, behaviour preserving)

The transaction engine keeps the order of the steps, the journal under `update.lock`, the helper lock,
the exit wait, the health window and the bounded recovery (`MAX_RESTORE_RUNS`). Everything that depends
on the channel moved behind `ChannelOps`; the Inno code became `InnoOps` without a change in behaviour.
The F9.4 test suite, the race tests and the native lab regression (section 6) run on top of it.

## 2. Design: swap by rename, never overwrite

From spike S1: a running image can be renamed but not overwritten or deleted. The portable folder `P` is
therefore only changed by handle-relative renames inside a pinned folder (`PinnedDir`, no path is
re-resolved, symlinks and reparse points are never followed).

| Step | Who | What |
| --- | --- | --- |
| prepare | application | preflight, then the verified package is written to `P\_aum-update\<tx>\new\` (hidden folder, DP-7) with `manifest.json` (size and SHA-256 of every old and new file, tx, from, to) |
| install | helper, app gone | for bridge, app, `LICENSE`, `README.md`, marker: rename live to `old\`, rename new into place; **marker last** |
| restore | rollback and recovery | the same renames in reverse, one file at a time, from what is on disk and the manifest |
| cleanup | after healthy | remove the transaction's own folder (bounded retries; a still running old bridge blocks only the cleanup) |

Installed version is read from the marker, so it is the new version only after every file has been swapped.
Files with unchanged content are skipped. Files not in the package are never touched.

## 3. Checks before anything is replaced

1. current F9.2 authorization (`ProductionAuthorizer` now also accepts `WindowsPortable`, but only when it
   equals the channel the transaction was started for);
2. signed manifest and package SHA-256 (unchanged F9.2 path; the marker never replaces them);
3. positive Portable channel (`portable_channel::check_folder`: marker, version, sizes, link-free chain,
   local NTFS/ReFS, DELETE-open and not read-only);
4. hashes of both live executables against the marker (bounded wait, OneDrive safe);
5. free space (`required_free_bytes`) and write and rename rights;
6. strict ZIP reader result (F9.5c, all-or-nothing in memory);
7. no leftovers: an existing `_aum-update` without an authoritative journal blocks the transaction (DP-6).

Any failure ends as `Failed(Prepare)` with the live folder byte-identical; the partial hidden folder
created by this transaction is removed.

## 4. Failure behaviour

- Any failure during install restores the pair; the bridge and the application are never left mixed.
- A restore is resumable and idempotent. Each file is classified Absent / Old / New / Other; an `Other`
  (unknown) file is never overwritten or deleted and the transaction ends `Broken` (reported as
  Unconfirmed, a new automatic update is blocked until resolved; DP-6).
- The portable swap is never retried (`install_retry_allowed() == false`): a second attempt would run on an
  unknown state.
- Disk full during extraction removes the partial folder and changes nothing.
- No automatic delete, restore or replace of leftovers without an authoritative journal.

## 5. New low-level API (`fsx.rs`)

Handle-relative on `PinnedDir`: hidden subdirectory creation (`FILE_ATTRIBUTE_HIDDEN` at create time),
no-replace rename between pinned directories, bounded-depth `remove_tree` that does not follow reparse
points, streaming write through a sibling temporary file (`StreamFill`).

## 6. Tests

`portable_ops/tests.rs` (19 tests): a full transaction and no trace left; every preflight refusal; leftovers
block and stay untouched; junction in place of the hidden folder or a transaction folder is never followed;
disk full at several points; locked executable (each of app, bridge, LICENSE, marker) rolls the pair back;
a new version that never reports health is rolled back; files substituted after prepare are never installed;
helper killed at every fault point, recovery repeated until quiet and idempotent; prepare killed at every
point leaves the live folder unchanged; restore killed at every step resumes; unknown live file never
touched; a running old bridge blocks only cleanup; undeletable file retried and reported; two helpers at once
run exactly one transaction; a second transaction cannot prepare over an unfinished one; the marker is last.
Plus an authorizer test for the channel rule. Windows-only (they use real files, junctions and locks).

Native F9.4 regression of the refactored Installer path in the AUMLab lab: see the state document.

## 7. Limitations (not verified)

- Real removable, exFAT, FAT and network media are refused by the gate and not tested (DP-5).
- Not wired: adapter, helper target sidecar, launch-argument carry (DP-8), startup recovery and cleanup retry
  after restart belong to F9.5e. Portable native QA belongs to F9.5f.
- macOS is not affected (all new code is `cfg(windows)` or platform independent and does not change macOS
  behaviour); CI covers the macOS jobs.

## 8. Native F9.4 regression of the refactored Installer path (lab AUMLab, isolated)

N1, L1, K1, K2, B1, H1, X1, I1, U1: all PASS (run one scenario per process, lab processes cleaned between
runs; earlier "Settings did not open" failures came from leftover lab processes of a previous run). I1 needed
a test-driver fix: `Wizard-Step.ps1` did not know the localized "Accept and install" button (Ukrainian
"Прийняти та встановити" etc.); no product change. The lab installers were built from the tracked tree before
the F9.5d additions; the installer code path they exercise is the `InnoOps` seam.
