# F9.5 Windows Portable: audit of the existing package and implementation plan

Status: **audit and plan only, no code, awaiting owner approval.** F9.4 is accepted at
`55c9fa1` (independent audit PASS, 742 tests, 0 failed, 3 ignored, all 8 CI jobs green; F-1,
F-3 and earlier findings closed). Unchanged by this step: `APP_UPDATES_ENABLED=false`, the
Windows installer adapter inactive (`WINDOWS_ADAPTER_READY=false`, `is_ready` false), empty
production anchors, version 0.4.1, F9.2 core frozen, the approved five-tab design, buttons,
colours and every updater state. No merge, no release, PR #33 stays Draft.

Date of the audit: 2026-12-08. Sources: the repository at `55c9fa1` plus the F9.5 plan edits,
the local Cargo registry cache, RustSec/crates.io pages read today (see section 3).

## 1. Audit of the existing Portable package

### 1.1 What the package is today

| Item | Finding | Consequence |
| --- | --- | --- |
| Build | `packaging/windows/build-installer.ps1` line 110: `Compress-Archive -Path stage\*.exe, LICENSE, README.md` | The ZIP is whatever PowerShell produces. |
| Content | `agent-usage-monitor.exe`, `agent-usage-monitor-claude-bridge.exe`, `LICENSE`, `README.md` (flat, no folders, no icon, no marker, no per-file hashes) | Architecture section 6.6 names the bridge `claude_status_line_bridge.exe`: stale, the real name is `agent-usage-monitor-claude-bridge.exe`. Fix in the same docs commit as the acceptance record. |
| Reproducibility | `Compress-Archive` stamps current times, entry order and separators depend on the PowerShell edition (Windows PowerShell 5.1 can write `\` in names), compression and flags are not controlled | An extractor cannot rely on the producer. The producer must become deterministic and strictly checkable (section 4.2). |
| Marker / identity | none | See 1.2. |
| Name | `AgentUsageMonitor-<version>-win-x64-portable.zip`; core `artifact.rs` already requires the `.zip` extension and the exact release URL for `distribution: portable` | The signed manifest side is ready (F9.2). |
| Where settings live | `%APPDATA%\Agent Usage Monitor` (`settings.rs` `UNPACKAGED_FOLDER`), shared with the Installer edition; nothing is stored next to the EXE | Settings, alert state, provider icons, trust state and the `update` folder are never inside the replaced folder: "preserve user data" is satisfied by construction as long as only the four known names are touched. |
| Claude bridge opt-in | EXE builds: per launch by `--enable-claude-bridge`, or the persisted Settings toggle (AGENTS.md). A launch flag is **not** persisted. | After an update the relaunch must carry the same flag (and only that flag), or an opted-in user is silently switched off; and it must never be invented (section 4.7). |
| The bridge EXE | Started by Claude Code's status line from the user's configuration, so it may be **running or open at any moment** and may sit in the portable folder | It can be renamed but not deleted while running; an old running bridge next to a new AUM is a mixed pair (section 4.5, spike S1). |

### 1.2 Channel definition today is negative

`core/update/channel.rs`: `(Fact::No, Fact::No) => Channel::WindowsPortable`, i.e. Portable is
*"unpackaged, no Inno evidence, name `agent-usage-monitor.exe`, not under `target`/`WindowsApps`/
protected roots, directory writable"*. Any copy of the EXE in any writable folder is Portable,
including a developer's copy, a half-deleted installer folder or a renamed build output. A swap
updater must not run on a guess, so a **positive** definition is required (section 4.1). Because
core is frozen, the positive gate is added in the UI crate (`update_channel::detect`), which can
only turn `WindowsPortable` into `Unmanaged`, never the other way round; core stays untouched.

### 1.3 What already exists and is reused

| Mechanism | Where | F9.5 use |
| --- | --- | --- |
| Signed documents, trust, anti-replay, revocation, channel-to-artifact selection (`Portable` selects the `.zip`) | core `trust`, `manifest`, `artifact`, `authorization` | reuse as is |
| Streaming download with caps, cancel, real progress, `.part` handling, SHA-256 and size check of the package | core `download`, `package` (`PackageVerifier`) | reuse as is: the ZIP is verified **before** anything parses it |
| Journal, phases, forward-only transitions, failure kinds, `validate_for_channel`, `TxName` (`expected_staged_name` / `expected_backup_name` already exist for `WindowsPortable`), `TransactionRoot::resolve_checked` | core `journal`, `paths`, `recovery`, `rollback` | reuse as is |
| `FileLock`, `update.lock` + `helper.lock`, the race-free start gate | `update_helper::lock` | reuse as is |
| Handle-relative, no-follow `PinnedDir` (`open_subdir`, `create_subdir`, `copy_in`, `rename_into`, `remove`, `hash`) | `update_helper::fsx` | the only file API of the portable adapter |
| `WindowsStaging` (begin / verified / failed, `cleanup_transaction`), the four signed documents next to the package, the helper copy and its hash check, `spawn_helper`, `ProcessLauncher` | `staging`, `apply` | parametrise the channel constant, no copy |
| `Authorizer` (channel re-classified from the **installed** EXE, trust recheck, hash of the held package through its handle) | `authorizer` | reuse with `expected_channel = WindowsPortable` and the positive gate |
| Hand-over and exit: `ExitRequest` bound to the transaction, bounded waits with `WaitClock`, `EXIT_WAIT` 60 s, health wait 30 s, `report_health_in`, `recover_at_start`, `unreported_outcome` | `adapter`, `engine`, `startup` | reuse as is |
| `Engine` ordering, bounded restore loops (`MAX_RESTORE_RUNS`), `RecoveryState`, broken-marking, `Faults` crash points | `engine` | reuse after one behaviour-preserving seam (section 4.4) |
| UI: five tabs, buttons, `InstallEvent` stages, the states Preparing / Installing / Restarting / Reverted / Unconfirmed / Failed, localisation | `update_service`, `update_ui` | **no UI change** |

Inno-specific code that must not be copied: `backup.rs` (registry keys, shortcut, Run value,
`Layout`), `setup_runner.rs`, `registry.rs`, the `_is1` checks in `apply.rs`/`engine.rs`. In
`engine.rs` the coupling is eight call sites (`layout.app_dir`, `uninstall_key`, `backup::create /
verify / load / restore / differences`, `setup.run`), which is what the seam in 4.4 abstracts.

### 1.4 Gaps found

1. No positive Portable marker; channel by exclusion (1.2).
2. The ZIP producer is not deterministic and has no inner hashes (1.1).
3. No ZIP reader exists in the repository and the `zip` crate is **not** in `Cargo.lock`.
4. The target directory of a portable install cannot be in the journal (it stores no free
   paths, by design) and cannot come from the registry like the installer's `InstallLocation`.
5. Portable folders are user-chosen: OneDrive-redirected Desktop, USB sticks (exFAT), network
   shares, `subst` drives, junction targets, folders with spaces and non-ASCII names.
6. The relaunch does not carry launch arguments (not needed for the installer; needed here).
7. Rename of a running EXE and of an in-use bridge through the handle-relative primitive has
   not been measured (spike S1).

## 2. Spikes before any code (F9.5a)

| Spike | Question | Method | Pass criterion |
| --- | --- | --- | --- |
| S1 | Can `PinnedDir::rename_into` (NtSetInformationFile with a DELETE-access handle) rename a **running** `agent-usage-monitor.exe` and a bridge EXE that Claude Code is running, and replace by renaming a new file into the freed name? What happens with a file opened without delete sharing? | Lab on the isolated AUMLab build, real processes | Renames of running images succeed, a non-sharing handle fails **before any change** with a clean error |
| S2 | `PinnedDir::open` on the portable folder in: OneDrive-redirected Desktop (this machine), a junction, a symlink, `subst`, a mapped network drive, a UNC path, a removable exFAT volume (VHD in the lab, a real stick when available), long and non-ASCII paths | script plus small test binary | each case classified (supported / refused with a precise reason); nothing silently follows a link |
| S3 | ZIP reader decision (section 3): probe `zip` 9.9.0 in a scratch crate outside the repository (features, transitive crates, licences, `cargo tree`, clippy, MSRV) against a minimal in-tree reader on the same fixtures | scratch crate, size and complexity estimate | owner decision DP-2 |
| S4 | What exactly does `Compress-Archive` write (flags, data descriptors, separators, extra fields, timestamps) in Windows PowerShell 5.1 and in the pwsh used by CI | read the real output byte by byte | list for the strict reader, basis of the deterministic packager |
| S5 | Free-space and quota APIs on both volumes (`GetDiskFreeSpaceExW`, per-user quota) and behaviour at disk-full during extraction | lab with a small VHD | clean `Failed` before the swap, nothing left behind |

Output: a short results section in this document and the decision list answered by the owner.
No product code in this sub-step.

## 3. `zip` dependency review (D1 re-check)

| Fact | Value | Source |
| --- | --- | --- |
| D1 approved | `zip 7.3.0`, `default-features = false, features = ["deflate-flate2"]`, pinned `=`, behind the Core crate | architecture section 10 |
| Present in the repository | no: not in `Cargo.lock`; the 7.3.0 sources are only in the local registry cache | `Cargo.lock`, `~/.cargo/registry` |
| 7.3.0 features | confirmed offline: default pulls `aes-crypto`, `bzip2`, `deflate64`, `lzma`, `ppmd`, `time`, `zstd`, `xz`; D1's feature set avoids all of them; `rust-version` 1.83; always-on dependencies `crc32fast`, `indexmap`, `memchr`, `typed-path` (+ `flate2` for deflate) | `zip-7.3.0/Cargo.toml` |
| Advisory A | **RUSTSEC-2026-0546 / CVE-2026-115908 / GHSA-hjqx-j4rw-g7xv**: `ZipArchive::extract` and `extract_unwrapped_root_dir` can write outside the destination through absolute or chained symlink targets (lexical check). Unaffected `<7.2.0`, **patched `>=9.0.0`**, so **7.3.0 is in the affected range**. CVSS 7.4 | [RustSec](https://rustsec.org/advisories/RUSTSEC-2026-0546.html) |
| Advisory B | RUSTSEC-2025-0168 / CVE-2025-29787: same class in `extract`, affected `1.3.0` to `<2.3.0`; **7.3.0 is not affected** | [RustSec](https://rustsec.org/advisories/RUSTSEC-2025-0168.html) |
| Advisory C | CVE-2026-115905 "zip cloaking": central directory and local headers may disagree on names; affects `ZipStreamReader` (`zip::unstable::stream`), fixed options appeared in 9.0.5, **default still off** per the write-up (third-party, status of 9.9.0 not verified) | [write-up](https://lilting.ch/en/articles/rust-zip-cve-2026-115905-zip-cloaking) |
| Advisories D | CVE-2026-115906 (AES HMAC), CVE-2026-115907 (memory pre-allocation in legacy decoders), CVE-2026-115909 (unbounded symlink-target allocation): all fixed in 9.0.0; AES and the legacy decoders are not compiled with D1's features, the symlink-target one concerns entries we would reject by attributes before reading data | search results (secondary sources) |
| Current | `zip 9.9.0`, `rust_version` 1.89 (9.6 to 9.7.x: 1.88); 9.x needs a newer MSRV than the workspace's `rust-version = "1.85"`; CI uses `dtolnay/rust-toolchain@stable` | crates.io API |

What is reachable in our use: none of A to D if the code never calls `extract*`,
`ZipStreamReader`, AES or legacy methods. That makes 7.3.0 *technically* tolerable but
unacceptable as a **pinned, audited** dependency: every future `cargo audit`/auditor run lists
RUSTSEC-2026-0546 against it, and "unreachable" is a claim that must then be policed forever.

Options:

* **A. Keep 7.3.0**, call only `ZipArchive::new` / `by_index_raw`, add a CI source guard that
  forbids `extract`, `ZipStreamReader` and any feature other than `deflate-flate2`, and add an
  advisory exception with a written reason. Smallest change; leaves a known-vulnerable pin.
* **B. Move to `zip 9.9.0`** (pinned `=`, same feature set, re-probed). Requires raising the
  workspace `rust-version` to 1.89 (AGENTS.md: "preserve the package metadata", so this is an
  owner decision) and re-running the D1 review for the new transitive crates.
* **C. No `zip` crate.** An in-tree strict reader for the one ZIP shape we produce:
  end-of-central-directory, central directory, local headers; `STORE` and `DEFLATE` only
  (`flate2` is already in the lock file through the PNG stack); everything else rejected
  (zip64, encryption, data descriptors, multi-disk, comments, extra fields, symlink and
  directory entries); central and local headers must agree on name, sizes and CRC
  (cloaking cannot exist); at most `N` entries and exact sizes. About 400 lines plus fixtures
  and a corpus fuzz test; no new crate, no advisory surface, no MSRV change.

**Recommendation: C**, with B as the fallback if the owner prefers a maintained library. A is
not recommended. C needs the owner to supersede D1 for `zip` explicitly (decision DP-2); S3
produces the evidence for both sides before the owner decides.

## 4. Design

### 4.1 Positive Portable channel

A Portable install is positively defined by **all** of:

1. the signed-in-ZIP marker `aum-portable.json` next to the EXE (schema 1, `channel`
   `windows-portable`, `version`, and `files[]` with `name`, `size`, `sha256` for the EXE and the
   bridge), parsed strictly (size cap, typed, `deny_unknown_fields`);
2. the running EXE name is `agent-usage-monitor.exe`; the marker's `version` equals the running
   version; the on-disk EXE and bridge match the marker's hashes (checked at update start, not at
   every launch);
3. core classification is `WindowsPortable` (no Inno evidence, not a dev/QA/demo run, not under
   `target`, `WindowsApps` or protected roots);
4. the folder is reached with no reparse point in the chain (`PinnedDir::open` succeeds), is on
   a **local fixed or removable** volume (not UNC/network, not `subst` unless S2 shows it is
   safe), and passes the write/rename probes of 4.3.

Anything else is `Unmanaged` (release link, no self-update, nothing written). A marker alone is
not trusted: it is evidence, and every item above must also hold. A copy of the whole folder
elsewhere is a legitimate second Portable install with its own folder; updating one never
touches the other. A bare EXE copied out of the ZIP has no marker and stays `Unmanaged`.

### 4.2 Package

`build-installer.ps1` gets a deterministic ZIP step (replacing `Compress-Archive` only for the
ZIP): fixed entry order, fixed timestamp, `/` separators, no directory entries, no extra fields,
no data descriptors, STORE or DEFLATE, plus `aum-portable.json` generated from the staged files.
A CI check reads the produced ZIP with the strict reader and compares the entry list, sizes and
hashes with the stage folder. The marker inside the ZIP is authenticated transitively: the
signed manifest covers the ZIP's SHA-256, the ZIP covers the marker, the marker covers the files.

### 4.3 Preflight (application side, before the helper exists)

All through `PinnedDir`; nothing outside the transaction areas is created.

* **Free space** on both volumes (`GetDiskFreeSpaceExW`, quota aware): the AppData volume needs
  the ZIP plus a margin; the portable volume needs the extracted files plus the backup plus 20 %
  and a fixed floor. Fail with the existing "could not be installed" state before the swap.
* **Write rights**: create/rename/delete a probe **and** open each of the two files with DELETE
  access (no change) to prove the rename is permitted; no read-only attribute, no ACL denial.
* **Reparse points**: the portable folder chain and every target name must be plain files;
  a symlinked EXE, a junctioned `.aum-update` or any unexpected link means `Unmanaged`/`Failed`.
* **Unknown files** in the folder are never touched; only the four known names are managed.

### 4.4 Engine seam (reuse without duplication)

`engine.rs` keeps the order of steps, journal writes under `update.lock`, bounded recovery,
health and relaunch. The eight Inno-specific call sites move behind one trait,
`ChannelOps` (backup create/verify/load, restore, differences, installed version, `apply`),
implemented by the existing code as `InnoOps` (a **behaviour-preserving** move: the 742 tests and
the native X1/N1/L1/K2 scenarios must pass unchanged) and by the new `PortableOps`.
`SetupRunner`, `Authorizer`, `Relauncher` and `Host` stay as they are. No change to core.

### 4.5 Swap by rename, never overwrite

Windows lets a running image be renamed, not deleted or overwritten, so the swap is renames
only, all handle-relative inside the pinned portable folder:

1. App side: parse the verified ZIP through the strict reader into
   `.aum-update\<tx>\new\` (created with `create_subdir`, files created `CREATE_NEW`, no-follow,
   sizes and CRC exact), re-hash every extracted file, compare with the marker.
2. Backup: record a hash manifest of the live files (written to the journal's backup area) and
   keep the old files by **renaming** them into `.aum-update\<tx>\old\` during the swap (instant,
   atomic per file, preserves a running image). Whether to additionally keep a *copy* is
   decision DP-4.
3. Helper (after the application exited and the single-instance mutex is gone, same hand-over as
   F9.4): re-pin the folder, verify its identity against the target record (4.6), re-hash `new\`
   through handles held open with write/delete sharing denied, then for each of bridge and
   application: rename live to `old\`, rename `new\` into place; marker last. Any failure at any
   step restores in reverse order, hash-verified, idempotent and resumable (same property as
   `backup::restore`). The pair is all-or-nothing, so a locked bridge rolls the application back
   too: no mixed pair is left by the updater.
4. Relaunch the new EXE (4.7), wait for the health report (existing 30 s), then delete
   `.aum-update\<tx>` best-effort; an old bridge still running from `old\` blocks only that
   delete, which is retried at the next start (the leftover is inside the hidden folder, never
   `*.old` in the user's folder: this deliberately replaces the sketch in architecture 6.6).

### 4.6 Target of the helper

The helper cannot take the folder from the journal (no free paths) nor from the registry.
The application writes a typed `portable-target-<tx>.json` into the update area under
`update.lock` before the hand-over: canonical path, volume serial, file index of the folder and
of the EXE, marker SHA-256, bound to the tx id. The helper trusts nothing in it: it opens the
folder, compares identity and marker to the live filesystem, and re-classifies the channel from
the **installed** EXE (as `ProductionAuthorizer` already does). A mismatch ends the transaction
as `Failed` before any change. Decision DP-3: sidecar versus a journal schema field (a journal
change would touch frozen core, so the sidecar is recommended).

### 4.7 Relaunch and launch arguments

The new process is started with the **sanitised** arguments of the old one: only
`--enable-claude-bridge`, only if it was present, never `--demo`, `--qa-*` or any other value;
the persisted Settings toggle is read by the new process itself. The explicit opt-in is carried,
never inferred from Claude being enabled. Recorded in the target sidecar, validated on read.

### 4.8 Interruption matrix (every phase, expected outcome)

| Phase / point | Interruption | Expected |
| --- | --- | --- |
| Downloading | cancel, network loss, app killed | `.part` removed, journal closed, nothing else changed |
| Verified | app killed, power loss | recovery at next start closes it, staged files removed |
| Extract (`new\` partly written) | kill, disk full, AV delete | `Failed` before the swap; `.aum-update\<tx>` removed; live files untouched |
| Prepared (backup manifest written) | kill | closed like Verified |
| WaitingForExit | AUM never exits; helper dies; helper hangs | bounded waits as in F9.4 (`failed(prepare)` after 60 s; start gate holds while the helper lives) |
| Installing, between the two renames | helper killed, power loss | next start (helper from a verified copy) restores `old\` in reverse, bounded by `MAX_RESTORE_RUNS`, then relaunch of the old version |
| Installing, rename fails (locked, AV, ACL) | injected | immediate restore, `Reverted` |
| Installed, new version never reports health | killed / crashes | rollback to `old\`, relaunch old |
| RollingBack | killed again | resumable, idempotent; after the bound the transaction is marked broken and **nothing more is touched**, UI shows the existing `Unconfirmed` |
| Folder or USB stick removed mid-transaction | unplug | the journal stays in AppData; at the next start on this PC the identity check fails closed (`Unconfirmed`); on another PC no journal exists and the leftover is only reported (decision DP-6) |

## 5. Sub-stages and acceptance gates

Each sub-stage ends with the full local regression, a commit with named paths, a push and all
four CI gates green. Production invariants hold throughout (`PORTABLE_ADAPTER_READY` is a new
const, `false` in the repository, switched on only in the disposable lab build).

| Sub-stage | Content | Acceptance gate |
| --- | --- | --- |
| **F9.5a** spikes and decisions | S1 to S5, results recorded, owner answers DP-1 to DP-8 | written results; no repository code change except docs |
| **F9.5b** package and positive channel | deterministic ZIP builder, `aum-portable.json`, strict package check in `windows-packaging`, UI-side positive gate in `detect()`, docs fix of the bridge name | CI builds and validates the ZIP; table-driven channel tests (marker missing/forged/old version/hash mismatch/Inno present/network/junction); installer and MSIX jobs unchanged |
| **F9.5c** strict ZIP reader and safe extraction | reader per DP-2, extractor on `PinnedDir`, fixtures and fuzz corpus | every hostile fixture rejected with a typed error and **no file created outside** `new\`; TOCTOU tests (swap the target for a junction/symlink mid-extract, hold handles); CRC/size/ratio caps; no panic on any input |
| **F9.5d** transaction seam and `PortableOps` | `ChannelOps` refactor (behaviour-preserving), preflight, backup manifest, rename swap, restore, health | **first commit moves Inno code only: all 742 tests and F9.4 native QA subset unchanged**; then crash-point sweep: every `Faults` step of the portable swap restores to a byte-identical folder |
| **F9.5e** adapter, helper, recovery, UI wiring | `PortableAdapter` behind `InstallerAdapter`, helper branch, target sidecar, launch-argument carry, start-up recovery, real progress through the existing `InstallEvent` stages | integration tests with fake runner (all phases, all outcomes, `ExitRequest` void paths); no new UI state or string; the five tabs and all existing states untouched |
| **F9.5f** native QA and acceptance | isolated lab (`AUMLab` portable ZIP of 0.5.0 and 0.5.1), report PASS / FAIL / NOT TESTED | see 6.2; screenshots in three themes only where the interface actually changed (it should not) |

## 6. Test matrix

### 6.1 Automated (CI, on `windows-x64`; macOS jobs only compile-check shared code)

| Area | Cases |
| --- | --- |
| ZIP hostile input | `..`, absolute, drive letter, UNC, `\` separators, `:` alternate data streams, trailing dot/space, device names (`CON`, `NUL`), 8.3 aliases, case-duplicates, duplicate entries, entries beyond the marker list, missing entries, symlink and junction attributes, directory entries, zip64, encryption, data descriptors, multi-disk, comments, truncated, central/local mismatch (cloaking), CRC mismatch, size bombs and ratio, huge entry counts |
| Filesystem | target is a symlink/junction/reparse, `.aum-update` pre-existing or a link, read-only file, ACL deny on delete, locked file without delete sharing, folder renamed or replaced mid-run, disk full, long path |
| Transaction | crash at every `Faults` point, every phase, helper killed, helper hung, exit never happens, health never reported, restore interrupted, restore bound reached, stale transaction, two transactions, foreign tx id, journal tampering, marker tampering |
| Channel | positive definition table (4.1), dev/QA/demo, Installer coexistence, MSIX, macOS targets compile |
| Preserved | `settings.json`, trust state, alert state, bridge opt-in flag carried, no other file in the folder touched, second copy elsewhere untouched |
| UI | existing preview-state gates (no-scroll, geometry, equal button widths, themes, 4 languages) unchanged and green; no new strings |
| Invariants | `APP_UPDATES_ENABLED=false`, `PORTABLE_ADAPTER_READY=false`, `WINDOWS_ADAPTER_READY=false`, empty anchors, 0.4.1 asserted by tests |

### 6.2 Native, isolated lab only (not CI)

Full cycle from a real portable folder (one click, no UAC, no extra dialog); folders: plain,
spaces and non-ASCII, OneDrive-redirected Desktop, a removable volume (VHD exFAT; real stick
when available), a read-only folder (expect `Unmanaged`), a junctioned folder (expect refusal);
locked bridge, running bridge, AV-style delay; kill at every phase; unplug during the swap;
`--enable-claude-bridge` carried; a second copy untouched; interactive observation of
Restarting / Reverted / Unconfirmed where reachable. Recorded as PASS / FAIL / NOT TESTED;
CI-unverifiable items stay explicit limitations for F9.8.

## 7. Decisions required from the owner

| Id | Decision | Recommendation |
| --- | --- | --- |
| DP-1 | Positive channel by the in-ZIP marker plus the other conditions of 4.1; core untouched, gate in the UI crate | approve |
| DP-2 | ZIP reader: A keep `zip 7.3.0`, B `zip 9.9.0` with `rust-version` 1.89, C in-tree strict reader (supersedes D1 for `zip`) | **C**, fallback B; not A |
| DP-3 | Helper target carried by a sidecar bound to the tx id, not by a journal schema change | sidecar |
| DP-4 | Backup by rename into `.aum-update\<tx>\old\` only, or also a copy (disk cost 2x, survives a deleted `old\`) | rename only; copy for the bridge and EXE only if S1 shows renames of running images are unreliable |
| DP-5 | Supported volumes: NTFS and ReFS fixed or removable; exFAT/FAT only if S2 proves handle-relative rename and identity work; UNC/network refused | decide after S2 |
| DP-6 | Leftovers found without a journal (USB moved to another PC): report only, never auto-restore | report only |
| DP-7 | Leftover location `.aum-update\` hidden inside the portable folder instead of `*.old` beside the files (supersedes architecture 6.6) | approve |
| DP-8 | Launch-argument carry (`--enable-claude-bridge` only) as in 4.7 | approve |

## 8. Risks

OneDrive/Known Folder Move placeholders and Defender scans around fresh EXEs (spikes S1/S2,
native QA); a running old bridge after a swap (mixed pair for as long as Claude Code keeps it
open); USB removal; behaviour-preserving refactor of accepted F9.4 code (mitigated by the
unchanged-tests gate and the native subset); `zip` advisories if A is chosen; a deterministic
packager changing the ZIP bytes of every release (intended, and covered by the CI ZIP check).
