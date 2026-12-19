# R2 physical QA protocol: macOS Intel (one session)

Branch `feat/v0.6.0-optimization`, code under test: the commit printed by `git rev-parse HEAD` at the start of the session (R1 slot rollback + transitional v0.5.x copy). Status: **prepared, not run**. The commands below were written without access to a Mac and are unverified; adapt them and record every deviation. Nothing here may touch `/Applications/Agent Usage Monitor.app`, the daily AUM profile, production settings, notification permissions or login items. Stop only processes you started (by PID).

## 0. What is and is not being proven

| Already proven by native CI (do not repeat) | Proven only here |
| --- | --- |
| Slot rollback, reverse-exchange crash points 1-3, tamper/substitution refusal, Homebrew guard, legacy-copy creation, cleanup, d1 fence, legacy abandoned-ditto fence: tests on `macos-intel` and `macos-arm64`, run 50467543936 (`f1406c5`) and the follow-up run for `2f8d542` | Real app replacement on a real APFS volume, a real v0.5.0-derived binary recovering and relaunching, orphaned ditto behaviour (E4), cleanup-rename behaviour seen by a v0.5.0 gate (E5), Gate X items |

Not claimed by this protocol, listed as limitations in the state file: Apple Silicon GUI runtime, downloaded-app Gatekeeper/notarization, Windows and Store runtime, visible notification banners.

## 1. Which build is which (never mix the labels)

| Label | Source | Trust root | May be called "v0.5.0"? |
| --- | --- | --- | --- |
| **REL-0.5.0** | The published, unmodified v0.5.0 release DMG | Production `B` only | Yes. It cannot accept any test feed. Use it only for observation (see S6) |
| **QA-0.5.0** | Scratch checkout of tag `v0.5.0` (commit `6c9d586`), `macos-qa` feature, exactly one change: the 32-byte `MACOS_QA_ROOT_KEYS` value replaced by the session's disposable public key (section 2) | Disposable QA root | **No.** Always write "QA build derived from v0.5.0 with a test trust root"; record the one-line patch and the resulting source/binary hashes |
| **QA-0.6.0 / QA-0.6.1** | HEAD of this branch, `macos-qa` feature, `--qa-version 0.6.0` / `0.6.1`, same disposable root | Disposable QA root | They are candidate builds, not releases |

A pass of a QA-0.5.0 scenario proves behaviour of the v0.5.0 *code* plus a swapped trust key, not of the released binary. REL-0.5.0 is the only thing that proves the released bytes, and it is limited to what needs no feed.

## 2. QA signer: safe way to remove the blocker (owner approval needed)

Blocker: the QA root public key compiled into `macos-qa` builds (present identically in v0.5.0 and HEAD) has no seed available in this repository or on the development machine, so no test feed can be signed. Production `B`/`P` and any pre-existing seed files stay untouched.

Proposed minimal solution:
1. On the Mac, create a **disposable** seed per session, outside the repository: `umask 077; mkdir -p "$AUM_QA_KEYS"; head -c 32 /dev/urandom > "$AUM_QA_KEYS/qa-root.seed"; head -c 32 /dev/urandom > "$AUM_QA_KEYS/qa-release.seed"`. Derive public keys with `release_signer public-key <seed> <out.pub>` (feature `offline-signer`, `--offline --locked`). Delete the seeds at the end of the session; never copy them into the repo, CI or chat.
2. Sign with the existing tool on channel `test`: `release_signer key-status bootstrap test ...` then `release_signer manifest test ...` (arguments as printed by `release_signer` without arguments). No change to the tool.
3. Put the disposable root public key into the builds:
   * QA-0.6.x (HEAD): needs a small code change for owner approval. Under `#[cfg(feature = "macos-qa")]` only, `MACOS_QA_ROOT_KEYS` is taken from the build-time environment variable `AUM_MACOS_QA_ROOT_PUBLIC_HEX` (via `option_env!`; if unset, the current fixed key stays). The default and production builds are unchanged and the production root list is not touched. Alternative with no code change: patch the 32 bytes in a scratch checkout exactly as for QA-0.5.0.
   * QA-0.5.0: patch the 32 bytes in the scratch checkout of the tag (no seam exists there).
4. Evidence that production trust is untouched: `git diff v0.5.0 -- rust/agent-monitor-core/src/update/trust.rs` shows no change to `PRODUCTION_ROOT_KEYS`; QA binaries carry `TrustChannel::Test` only; REL-0.5.0 hash is recorded separately.

Decision requested from the owner: approve the disposable-seed procedure and choose between the `option_env!` seam (reusable, one small reviewed change) and per-session byte patching (no repository change).

## 3. Session setup

```sh
export AUM_QA_ROOT="$PWD/rust/target/r2-intel-qa"; export AUM_QA_KEYS="$HOME/aum-r2-qa-keys"   # keys outside the repo
export AUM_QA_EVID="$HOME/Documents/aum-r2-qa-evidence"; mkdir -p "$AUM_QA_ROOT" "$AUM_QA_EVID"
git rev-parse HEAD; git status --short; uname -m; sw_vers      # must be x86_64, clean tree
S="$HOME/Library/Application Support/AUM macOS Updater QA"; [ -e "$S" ] && mv "$S" "$S.backup-$(date +%Y%m%d%H%M%S)"
```

Build the three QA apps with `packaging/macos/build-app.sh --arch x86_64 --macos-update-qa --qa-version <v> --output-dir <dir>` (needs `AUM_MACOS_QA_CA_FILE`; feed TLS and `aum-update-qa.local:8443` handling as in `docs/qa/macos-update-health-timeout-qa.md` section 0). Install QA-0.5.0 and QA-0.6.0 copies under `~/Applications/AUM-r2-qa/` (separate directories per scenario). Serve a signed feed with 0.6.0 (for S1/S3-S5) and, separately, 0.6.1 (S2). Record for every app: executable SHA-256, `codesign --verify --deep --strict`, bundle inode (`stat -f %i`), and the settings hash baseline (`shasum -a 256 "$S"/*.json`).

Hooks available in QA builds of HEAD: `$(getconf DARWIN_USER_TEMP_DIR)aum-qa-suppress-health` (no health report, forces health-timeout rollback) and the one-shot `aum-qa-crash-helper-before-install` (helper dies before touching the bundle). The tag v0.5.0 does not have them; they act in the *helper*, which is the new app, so they work for 0.5.0 to 0.6.0 transactions.

## 4. Scenarios (merged, execute in this order; each ends with the cleanup in section 6)

| # | Covers | Steps | Pass criteria |
| --- | --- | --- | --- |
| S1 | E1-complete forward, E3-R1 | QA-0.5.0 updates to QA-0.6.0 through the feed; snapshot the transaction directory `.aum-<tx>` next to the app while the helper runs (poll `ls -la`) | Result `Healthy`; during the transaction the directory held both the slot and a signed copy `<backup>.app` plus `backup.sha256` (legacy mechanism); after Healthy the directory is gone; new app reports 0.6.0; `codesign` passes; settings hash equal |
| S2 | E1-complete rollback, Gate X swap | QA-0.6.0 to QA-0.6.1 with the suppress-health marker | After the timeout the target inode equals the **original** 0.6.0 inode recorded before the update (`stat -f %i`), version 0.6.0, `codesign --verify --deep --strict` passes, the tx directory never contained a second `.app` copy, journal terminal, no 0.6.1 process, settings equal, helper exited, a later offer is possible. Negative control: remove the marker, repeat, ends `Healthy` |
| S3 | E3-R3 pre-swap crash across versions | QA-0.5.0 starts the update to QA-0.6.0 with the one-shot crash marker set. The v0.6 helper dies before the exchange. Relaunch QA-0.5.0 | The v0.5.0 code recovers from its own backup copy: journal terminal or consistent, bundle still the signed 0.5.0 (inode and hash unchanged), no stuck startup gate (the app starts or exits only with a readable reason), no orphan process |
| S4 | E3-R3 post-swap rollback then v0.5.0 relaunch | QA-0.5.0 updates to QA-0.6.0 with the suppress-health marker so the v0.6 helper rolls back through the slot. Then launch QA-0.5.0 again | Rolled back with the original inode, the legacy backup copy still present and untouched until cleanup, relaunched 0.5.0 sees a terminal journal and starts normally, a later cleanup removes the directory |
| S5 | E4 orphaned ditto | During the legacy copy of S1 (large payload makes the window visible), `SIGSTOP` the `ditto` child started by the helper, then `kill -9` the helper (PIDs from `pgrep -P`/`ps`, both yours). Optionally `SIGCONT` the ditto after the helper is gone and watch whether it still writes into the directory (`lsof -p`, file count) | Record whether an orphan writes into a directory that is renamed or removed (the E4 question). Expected with the kept fence: relaunch recovery or cleanup kills the orphan before clearing the root; nothing is left running; no foreign node is deleted |
| S6 | E5 cleanup rename | After S2 or S4 finished (terminal journal), rename `.aum-<tx>` to a name the v0.5.0 code does not look for (`mv .aum-<tx> .aum-done-<tx>`) and start QA-0.5.0 and then REL-0.5.0 (with its own isolated profile, no update attempt) | Both start normally; the v0.5.0 gate reports `NotPresent`/no pending transaction; no error dialog |
| Gate X | Physical Intel items | Covered by S1-S6 on the real volume: real `renameatx_np(RENAME_SWAP)` replacement, `codesign --verify --deep --strict` after every direction, helper identity/designated requirement (QA signature is ad-hoc: `codesign -dv --verbose=4`), settings and provider-state hashes unchanged, no change to Gatekeeper/SIP, `spctl` output recorded as informational only | All S1-S6 criteria; plus nothing outside `~/Applications/AUM-r2-qa/`, the QA profile and the evidence folder changed |

Overlaps removed on purpose: the E1 "admin install" and logout/login variants are skipped (not required for the R1 decision; list as limitations); unit-level crash points 1-3 and tamper tests are not repeated.

## 5. Stop rules and evidence

* Stop at the first FAIL; keep the whole tx directory, journal, the app logs (run executables from Terminal with stderr to `$AUM_QA_EVID`) and the settings before/after hashes. Do not "fix" state by hand.
* Never use `Open Anyway`, `spctl --master-disable`, `xattr -d`, or touch the production profile.
* Per scenario record: timeline, tx id, journal phase, inode before/after, hashes, `ps` listing before and after, and PASS/FAIL against the table.

## 6. Cleanup

Stop the feed server and any QA process you started by PID, remove the markers (`rm -f "$(getconf DARWIN_USER_TEMP_DIR)"aum-qa-*`), securely delete `$AUM_QA_KEYS` (disposable seeds), restore the QA profile backup, keep only the evidence folder.
