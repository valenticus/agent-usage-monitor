# F9.5a: spike results S1 to S5, reuse check, DP-6 and DP-8

Date: 2026-12-08. Status: **historical spike results retained for evidence; no spike source is kept in the repository.**
Subsequent F9.5 work is tracked in the updater state and QA documents.
Unchanged: `APP_UPDATES_ENABLED=false`, Windows Installer adapter inactive, empty production
anchors, version 0.4.1, F9.2 to F9.4 guarantees, the approved UI and buttons. `zip 7.3.0` is not
used. Workspace MSRV stays 1.85.

How the spikes were run (all disposable, outside the repository): a copy of the tracked tree in
`C:\aumlab\spike\src` with the spike tests appended to `fsx.rs` (so they use the **real**
`PinnedDir` and `nt` primitives), the isolated AUMLab 0.5.0 / 0.5.1 executables from F9.4d as the
"running images", and an external scratch crate for the ZIP work. The inert reference copies were
removed after their dependency and experiment results were recorded here. The session is **not elevated**: anything needing an
administrator (VHD/exFAT, network shares, symlink creation, real disk-full) is NOT TESTED and
listed as such. The real AUM (Store build) was not touched.

## S1: renaming running images (PASS, decisive for the design)

Folder with `agent-usage-monitor.exe` and `agent-usage-monitor-claude-bridge.exe` **both running**
(the bridge with an open stdin, as Claude Code would hold it). Operations: handle-relative, through
`NtSetInformationFile(FileRenameInformation)` on a handle opened with `DELETE | FILE_READ_ATTRIBUTES`
and full sharing.

| Operation | Result |
| --- | --- |
| V1 rename the **running** EXE into `_aum-update\tx1\old\` | **OK** |
| V2 rename the **running** bridge into `old\` | **OK** |
| rename the staged new EXE / bridge into the freed live names | **OK** |
| V8 rename the new EXE **over** the running one in place (replace) | denied, `ERROR_ACCESS_DENIED` (5): the two-step swap is mandatory |
| V5 delete `old\<running image>` | denied (5) while the process runs; deletable after it exits |
| V6 rollback (new aside, `old\` back into the live names, with the new image not running) | **OK**, live EXE hash equals the original again |
| V3 file held by another process **without** delete sharing (`FileShare.Read`) | `ERROR_SHARING_VIOLATION` (32) at the open-for-rename; file unchanged. The same open with DELETE access and no write is a **non-destructive preflight probe** |

Conclusions: the rename swap works while AUM and the bridge run; a locked file fails **before
any change**; the pair can be rolled back by renames. Design consequences: (1) a still-running old
bridge keeps `old\bridge` undeletable, so cleanup of `old\` is best-effort and retried at the next
start; (2) rollback must stop the new image first (as `Relauncher::stop` already does); (3) the
preflight can prove "rename is permitted" without changing anything.

## S2: locations (PARTIAL; the rest NOT TESTED)

`PinnedDir::open` plus a mini transaction (create sub-folder, atomic write, hash, rename into a
sibling folder, rename back with replace, DELETE-access probe, remove) on each location:

| Location | Result |
| --- | --- |
| Plain local folder (NTFS) | supported |
| Cyrillic, spaces and `ü` in the path | supported |
| Path longer than 260 characters (passed as `\\?\C:\...`) | supported; a plain over-long path is a Windows limit, not ours |
| OneDrive-redirected Desktop (this machine) | supported (the folder carries the `UNPINNED` attribute, no reparse point) |
| `%TEMP%`, `Downloads` | supported |
| `subst X:` pointing at a local folder | supported; `GetDriveType` reports FIXED, the volume serial and file index equal the real folder (harmless: it is a local NTFS folder) |
| Junction as the folder or as an ancestor | **refused** (`Escaped`), nothing written |
| UNC path (`\\localhost\C$\...`) | **refused** (`Escaped`): `PinnedDir::open` accepts only drive letters |
| Protected folder (`Program Files`, folder with a deny ACL) | opens, `create_subdir` fails with access denied, nothing created: preflight fails cleanly |
| Symlink | NOT TESTED (needs privilege; it is the same reparse-point refusal as the junction) |
| Removable drive, exFAT/FAT volume, mapped network drive | **NOT TESTED** (needs an administrator for a VHD, or hardware). The volume facts the preflight will use are read by the same test: `GetDriveType`, file-system name and flags (`FILE_PERSISTENT_ACLS`, reparse support), volume serial, file index |

**OneDrive Files On-Demand (S1c).** With both files online-only (`RECALL_ON_DATA_ACCESS`) the swap
still worked (rename, rename-in, rollback), but hashing the 16.6 MB EXE hydrated it in **174 s**
on this connection. After the run the folders could not be deleted for a few seconds (the sync
client held them). Consequences: the EXE that is running is always local, but the bridge may be a
placeholder; every read of live files before the swap needs a **time budget** (fail with the
existing "could not be installed" state, nothing changed) and cleanup of the update folder must
be retried, never assumed. The existing `is_reparse` check did not reject placeholders.

Finding on names: `plain_name` / `TxName` reject a leading dot, so `.aum-update` (DP-7 as
written) is not a valid name for the existing primitives. Proposed refinement of DP-7: the folder
`_aum-update`, hidden by an attribute set through the pinned handle, validator unchanged.

DP-5 status: NTFS on a fixed local volume (including `subst`, OneDrive, non-ASCII and long paths)
is **supported by evidence**; junction and UNC are **refused by evidence**; removable, exFAT/FAT and
network volumes stay undecided until the owner runs the S2 test on real media (command in
an external reproduction of the recorded S2 method), or accepts "refused unless the capability
probe passes". Recommendation: refuse `DRIVE_REMOTE`; allow `DRIVE_REMOVABLE` and exFAT only if
the probe passes **and** the native QA on a real stick passes (F9.5f); otherwise `Unmanaged`.

## S3: ZIP reader, `zip 9.9.0` against an in-tree strict reader

Both were run on the same 34 fixtures (33 hostile, 1 valid) (built byte by byte) and on a 400 000-mutant
differential fuzz. The "zip 9.9.0 wrapper" is the best integration available to a careful caller:
`ZipArchive::new`, `by_index_raw` (name allow-list, kind, method, size caps), `by_index` (bounded
read, CRC checked by the library); **never** `extract` or `ZipStreamReader`.

| Dimension | In-tree strict reader (prototype, 125 lines) | `zip 9.9.0` as a library |
| --- | --- | --- |
| Fixtures (33 hostile, 1 valid) | 33 of 33 rejected, valid accepted | 23 rejected; **accepted 10 hostile**: duplicate name, directory attribute, reparse attribute, data descriptor, extra field, archive comment, trailing garbage, junk before the archive, gap between entries, **local header name different from the central name (cloaking)** |
| Fairness | The fixtures encode my strictness: descriptor, extra field, comment are legal ZIP features that the library is entitled to accept. The structural ones are not policy: duplicate names, cloaking, gaps and junk are properties a caller **cannot** test through the library's public reading API, which exposes only the central directory | Same |
| Fuzz, 400 000 mutants of a valid package | accepted 8 205 (2.1 %), **0 panics, 0 different content** | accepted 31 197 (7.8 %), **0 panics, 0 different content**; accepted 23 134 mutants the strict reader rejected |
| Divergence worth knowing | strict-only acceptances (142): the strict reader ignored unix mode bits when the host is NTFS, while the library interprets them for every host. Fix in the real reader: reject symlink/dir mode bits whatever the host | the library's `enforce_header_consistency` is **off by default** in 9.9.0 (`extract.rs`), and it is not reachable from the reading API |
| Memory and time | largest single allocation 64 KB in the fuzz and 42 KB on all fixtures including a 64 MiB inflate bomb (rejected by the 32 MiB cap and by the declared size); slowest parse 1 ms | same figures |
| Shared risk | inflate is `flate2` (miniz_oxide) in both | same |
| Code and `unsafe` | 125 lines, `#![forbid(unsafe_code)]` possible | 27 835 lines in the crate, about 100 `unsafe` sites (most in `extract.rs`, which we would not call) |
| Dependencies | none new (`flate2`, `crc32fast`, already in the lock file) | **four crates not in `Cargo.lock`**: `zip`, `typed-path`, `constant_time_eq`, `zeroize_derive`; `getrandom` and `zeroize` are compiled even with `default-features = false, features = ["deflate-flate2"]` |
| MSRV | none | 1.89 (against the workspace 1.85, owner decision needed) |
| Maintenance | ours: about a day per change, stable format subset, no upstream churn | 161 releases; the 9.x line went from 9.0 to 9.9 in about two months; six advisories since March 2025 (RUSTSEC-2025-0168 and CVE-2026-115905 to 115909, the last being RUSTSEC-2026-0546); we would police "unreachable" on each bump |
| Review burden | owner and auditors must review our parser | an auditor must trust 27 k lines we do not use and still review our integration |

Honest reading: the in-tree reader is **not** safer by being ours. Its advantage here is narrower
and measurable: it can enforce the *structure* (exact name set, central equals local, no gaps, no
overlap, no extras, exact sizes) that a general library neither enforces nor lets a caller check,
and it removes four new crates plus an MSRV bump. Its risk is that it is new code: it passed 33 hostile
fixtures and 400 000 mutants, which is evidence, not proof, and the fixtures were written by the
same hand as the parser. Using the library **and** a strict pre-validator would cost both: the
pre-validator is the reader, so that combination is dominated.

Recommendation for DP-2 (unchanged, with gates): the in-tree reader (C), accepted only if F9.5c
delivers (a) the 34 fixtures plus new ones as committed tests, (b) the deterministic mutation test
(100 000 iterations, fixed seed) in CI, (c) a differential run against `zip` and .NET `ZipArchive`
as **scratch-only** oracles (never in the repository or the lock file), (d) `forbid(unsafe_code)`
and hard caps, (e) the symlink-bit tightening above. Fallback if the owner prefers a maintained
library: `zip 9.9.0` with the MSRV decision, **plus** the same pre-validator.

## S4: what `Compress-Archive` writes

| Producer | Result |
| --- | --- |
| Windows PowerShell 5.1 `Compress-Archive` (as `build-installer.ps1`) and pwsh 7 | made-by 0x14 (host MS-DOS), flags 0, DEFLATE, no extra field, no comment, no data descriptor, flat names, attributes 0; entry order is the directory enumeration order (the bridge comes before the EXE) and times are the files' modification times; 7.09 MB (5.1) against 7.29 MB (pwsh 7) for the same files: the compressed bytes differ per runtime |
| .NET `ZipArchive` in 5.1 and in 7 | same structure; with a fixed `LastWriteTime` and an explicit entry order the output is stable **within one runtime** |

Conclusions: the strict reader accepts today's `Compress-Archive` output unchanged, so the reader
does not force a packager change. The packager change (fixed order and time, plus
`aum-portable.json`) is still wanted for reproducibility inside CI's one runtime; bit-identical
output across runtimes is not required because the manifest hashes the produced file. The
executable is 16.6 MB, the ZIP about 7 MB.

## S5: space and failure behaviour (PARTIAL)

`GetDiskFreeSpaceExW` reports the caller's quota-aware free space (162 660 MB here). An injected
`StorageFull` in the middle of `copy_in` returned the error and left **no file** behind (the
temporary file is removed by the existing cleanup). A real disk-full cannot be produced without
an administrator (NOT TESTED; the fault is covered by injection). Space model for the rename
swap: no second copy of the old files is needed (they are renamed), so the portable volume needs
the extracted new files (about 17 MB) plus a margin, and the AppData volume the ZIP (about 7 MB).

## Reuse check (what carries over, what must be added)

| Mechanism | Verdict | Evidence and the exact additions |
| --- | --- | --- |
| **`PinnedDir`** | reuse, with three small additions | works on every supported location above and refuses junction/UNC. Missing: (1) `rename_to(name, other_dir, new_name)`: the primitive exists (`nt::rename_into` takes any directory handle) and was exercised by the spikes through a 12-line wrapper; (2) a bounded-depth `remove_tree` (the existing `remove_subdir` is flat and fails with `NotAFile` on a nested folder: the swap folder has `tx\old` and `tx\new`); (3) the folder name `_aum-update` (a leading dot is rejected by `plain_name`) and a hidden attribute set through the handle |
| **Journal** (`core`) | reuse unchanged | phases, forward-only transitions, failure kinds, `validate_for_channel` and `expected_staged_name` / `expected_backup_name` already exist for `WindowsPortable`. No schema change: the target travels in a sidecar (DP-3) |
| **Locks** (`update.lock`, `helper.lock`, start gate) | reuse unchanged | per user, not per install: one update at a time, a second AUM cannot start during `Installing` |
| **Hand-over** (`ExitRequest`, `WaitPolicy`, `WaitClock`, helper copy, `spawn_helper`) | reuse with the channel as a parameter | `adapter.rs` and `apply.rs` compare against `Channel::WindowsInstaller` in two places (`adapter.rs:163`, `apply.rs:255`) and `ProductionAuthorizer` expects the installer channel; they become the expected channel of the adapter |
| **Health check** (`report_health_in`, 30 s window, `health_file`) | reuse unchanged | it only needs the new process to call `report_health_if_pending` |
| **Recovery** (`recover_journal`, `recover_on_start`, `RecoveryState`, `MAX_RESTORE_RUNS`, broken-marking, `startup::recover_at_start`) | reuse behind the seam | its decisions are journal-driven; only the file effects are channel-specific |
| **`ChannelOps` seam** | feasible, medium risk | `engine.rs` touches the Inno specifics at **eight** sites only: `installed_version` (registry `DisplayVersion`), `app_present`, `preflight`, `backup::create / verify / load / restore / differences`, `setup.run` and `snapshot_of`. The order of steps, locks, bounded waits, health and relaunch are already channel-neutral and sit behind the existing traits `SetupRunner`, `Authorizer`, `Relauncher`, `Host`. The seam moves those eight sites behind one trait implemented by the existing code (`InnoOps`, behaviour-preserving) and by `PortableOps`. Gate: the first commit moves Inno code only, with all 742 tests and the F9.4 native subset unchanged |
| **Inno-specific** (`backup.rs` `Layout`, registry, shortcut, Run value, `setup_runner`) | not reused | by design |
| **UI and states** | untouched | the existing `InstallEvent` stages, texts and states cover Portable: Preparing (extract), Installing (swap), Restarting, Reverted, Unconfirmed, Failed |

## DP-6: leftovers found without a journal

**Situation.** The journal and the update lock live in `%APPDATA%\Agent Usage Monitor\update` of
one Windows user, the files live in a portable folder that can move: a USB stick used on another
PC, a folder restored from a backup, an AppData profile that was wiped. After an interrupted
update such a folder can hold `_aum-update\<tx>\` without any journal that explains it.

Three states can be told apart by hashing against the in-folder manifest (written before the
swap): (a) the live files are all the old version and `_aum-update\<tx>` is a leftover of an
abandoned or rolled-back run: harmless; (b) the live files are all the new version and `old\` is
still there: the swap finished, cleanup did not; (c) the live files are a mix (for example the new
EXE with the old bridge): the rare, genuinely broken state. A mix needs a crash inside the swap,
a window of two renames (milliseconds), and the journal missing at the same time.

Options:

* **A. Report only.** Never touch anything without a journal; at the next start show the existing
  `Unconfirmed` text once and keep the folder as it is; the in-folder manifest makes a manual
  recovery possible (documented). Safe: AUM never acts on unverified state. Cost: a (c) folder stays
  mixed until the user acts.
* **B. Restore automatically from `old\`.** Fixes (c) without the user. Risk: the manifest and the
  files are only as trustworthy as the folder (anyone who can write there can already replace the
  EXE, so no privilege is gained, but a wrong guess can overwrite a copy the user updated by
  hand); it acts on state that no transaction owns, which is the guarantee F9.2 to F9.4 refuse to
  weaken.
* **C. Act only on provable states.** Clean up (a) and (b) automatically, restore (c) only when
  every live file matches either the old or the new hash of a manifest whose own hash is recorded
  in the folder, otherwise report. More code and more ways to be wrong, for a state that needs a
  crash inside a millisecond window plus a lost journal.

**Recommendation: A for the first release**, plus writing the in-folder manifest (`tx.json`) before
the swap and never reading it automatically. It keeps the F9.2 to F9.4 rule "nothing acts without
an owned transaction", costs nothing now and leaves C possible later on evidence from F9.8.

## DP-8: launch arguments after the restart

**Situation.** For EXE builds the Claude bridge listener is off by default and is enabled by the
explicit `--enable-claude-bridge` launch flag or by the persisted Settings toggle
(`claude_bridge_listener_enabled`). A flag is **per launch**: a Portable user who starts AUM with it
(shortcut or script) has opted in only for that process. The helper starts the new version without
the old command line, so the flag would be lost at every update and the bridge would silently turn
off. The opposite error is worse: AGENTS.md forbids inferring an opt-in or silently enabling the bridge.

Options:

* **A. Carry exactly `--enable-claude-bridge`, nothing else.** The old process records, at the
  hand-over, whether its own command line contained exactly that flag; the value is stored in the
  target sidecar (DP-3), validated when read, and the helper starts the new process with exactly
  that argument or none. Preserves an explicit opt-in, adds no other behaviour.
* **B. Carry nothing.** Simple; silently drops the opt-in of flag-only users (a regression of
  "keep all opt-in states").
* **C. Carry the whole command line except a deny list.** Wide: `--demo`, `--qa-*`, `--apply-update`
  and any future flag would need to stay on the list forever; one omission turns QA or helper modes
  into the restarted application.
* **D. Persist the flag into the settings when updating.** Turns a per-launch decision into a
  stored one that the user never made; forbidden.

**Recommendation: A.** Tests: flag present, flag absent, flag with a different case or extra
arguments (not carried), `--demo` or `--qa-*` present (nothing carried and no update, those runs
are `Unmanaged`), a tampered sidecar (nothing carried), and a new process that really receives
the argument. For the Installer channel the Inno `Run` value and the persisted migration already
carry the effective opt-in; F9.8 confirms that by test rather than by assumption.

## Updated plan and open decisions

* DP-1, DP-3, DP-4, DP-7: approved; **DP-7 refinement proposed** (`_aum-update`, hidden attribute).
* DP-2: evidence above; recommendation C with the five gates; fallback B plus the pre-validator.
* DP-5: needs the owner's real-media run, or the rule "REMOTE refused, REMOVABLE/exFAT only after the probe and a real-stick QA pass".
* DP-6: recommendation A. DP-8: recommendation A.
* New requirements found by the spikes: time budget and retry for OneDrive placeholders (S1c);
  best-effort, retried cleanup of the update folder (S1, S1c); `PinnedDir::rename_to` and
  `remove_tree`; the helper must stop the new image before a rollback rename (S1 V6).

F9.5b starts only after the owner approves these results.

## Owner decisions (F9.5a accepted with conditions)

* **DP-1, DP-3, DP-4, DP-7 approved.** DP-7: update folder `_aum-update` with the hidden attribute.
* **DP-2:** in-tree strict ZIP reader on `flate2`. MSRV stays 1.85. The `zip` crate is not added to production.
  Conditions for F9.5c: all 34 fixtures as permanent tests; a deterministic mutation test in CI; an
  independent differential check (scratch only); `forbid(unsafe_code)`; size and inflate limits; header
  consistency checks; rejection of duplicates, symlinks, reparse points and foreign entries.
* **DP-5:** REMOTE and UNC are refused. REMOVABLE, FAT and exFAT are not allowed to self-update without
  confirmed native QA. An unsupported configuration shows a message and a release link, with no self-replace.
  OneDrive: bounded read waits and safe cleanup of leftovers; the UI is never blocked indefinitely.
* **DP-6: A.** Without an authoritative journal there is no automatic restore, delete or replace. A suspicious
  mixed state is `Unconfirmed`, and no new automatic update is allowed until it is resolved safely.
* **DP-8: A.** Only a confirmed explicit `--enable-claude-bridge` is passed on. No other argument is passed
  and no persistent user setting changes.
* The marker `aum-portable.json` and its hashes never replace the cryptographic package authorization of F9.2.
