# R2 physical QA protocol: macOS Intel (one session)

Branch `feat/v0.6.0-optimization`. Code under test: the commit printed by `git rev-parse HEAD` at the start of the session (R1 slot rollback, transitional v0.5.x copy, build-time QA trust seam). Status: **prepared, NOT RUN**. The commands were written without access to a Mac and are unverified; adapt them and record every deviation. Nothing here may touch `/Applications/Agent Usage Monitor.app`, the daily AUM profile, production settings, notification permissions or login items. Stop only processes you started (by PID).

## 0. Result vocabulary (mandatory)

Every scenario ends as exactly one of: **PASS** (all criteria observed and evidence saved), **FAIL**, **NOT RUN** (not attempted), **BLOCKED** (attempted or planned but a named obstacle prevents it). A scenario that was not executed is never PASS; a partly executed one is FAIL or BLOCKED with the reason. The result table at the end of the session lists all of S0-S7 whatever happened.

## 1. What is and is not being proven

| Already proven by native CI (do not repeat) | Proven only here |
| --- | --- |
| Slot rollback, reverse-exchange crash points 1-3, tamper/substitution refusal, Homebrew guard, legacy-copy creation and version selection, cleanup, d1 fence, legacy abandoned-ditto fence, QA-root override parsing (production key untouched): CI runs 50467543936, 50470203504 and the run of the QA-seam commit, `macos-intel` and `macos-arm64` | Real app replacement on a real APFS volume, an admin-owned install, a v0.5.0-derived binary recovering and relaunching, orphaned ditto behaviour (E4), cleanup-rename seen by a v0.5.0 gate (E5), Gate X items |

Not claimed (state-file limitations): Apple Silicon GUI runtime, downloaded-app Gatekeeper/notarization, Windows and Store runtime, visible notification banners, logout/login.

## 2. Builds and what each result means (never mix the labels)

| Label | Source | Trust root | What a PASS proves |
| --- | --- | --- | --- |
| **REL-0.5.0** | Published v0.5.0 DMG, bytes unchanged | Production `B` only; cannot take any test feed | Only observations that need no feed (S7) |
| **QA-0.5.0** | Scratch copy of the exact tag `v0.5.0` (commit `6c9d586`), `macos-qa`, **one source-only change**: the 32-byte `MACOS_QA_ROOT_KEYS` constant replaced by this session's disposable public key | Disposable QA root | Behaviour of the v0.5.0 **recovery code** with a test trust root. It is **not** the byte-identical published release; always write "QA build derived from v0.5.0 with a test trust root" |
| **QA-0.6.0 / QA-0.6.1** | HEAD of this branch, `macos-qa`, `--qa-version`, root injected through the build-time seam | Disposable QA root | Behaviour of the candidate; they are not releases |

The tag, `main`, the version and the production release are never modified. No binary is byte-patched.

## 3. QA signer (approved: build-time seam, disposable keys)

Seam (in the repository, `trust.rs`): with the `macos-qa` feature, `option_env!("AUM_MACOS_QA_ROOT_PUBLIC_HEX")` (64 hex digits, a compile-time value) replaces the fixed QA root. Anything that is not exactly one valid, non-weak key, or that equals the production root, makes the anchors fail closed. There is no run-time override, the variable is not read without the feature, and production roots are not touched.

Per session, on the Mac, keys outside the repository (never commit, paste or log a seed):

```sh
umask 077; export AUM_QA_KEYS="$HOME/aum-r2-qa-keys"; mkdir -p "$AUM_QA_KEYS"
head -c 32 /dev/urandom > "$AUM_QA_KEYS/qa-root.seed"; head -c 32 /dev/urandom > "$AUM_QA_KEYS/qa-release.seed"
R="cargo run --offline --locked --manifest-path rust/Cargo.toml -p agent-usage-monitor-core --features offline-signer --bin release_signer --"
$R public-key "$AUM_QA_KEYS/qa-root.seed" "$AUM_QA_KEYS/qa-root.pub" | tee "$AUM_QA_KEYS/root.txt"     # prints public_key=<hex>, key_id=...
$R public-key "$AUM_QA_KEYS/qa-release.seed" "$AUM_QA_KEYS/qa-release.pub"
export AUM_MACOS_QA_ROOT_PUBLIC_HEX="$(sed -n 's/^public_key=//p' "$AUM_QA_KEYS/root.txt")"             # public value only
```

Sign the feed with the existing tool on channel `test` (`$R key-status bootstrap test ...`, then `$R manifest test ...`; run `$R` without arguments for the exact argument lists; key files are raw 32 bytes). Seeds are deleted at the end (section 8). Drill first: verify a throwaway document with the built QA app's trust before relying on the feed.

QA-0.5.0 source change, in a scratch copy (not a worktree, not the repository checkout):

```sh
SCRATCH="$HOME/aum-r2-qa-scratch"; rm -rf "$SCRATCH"; mkdir -p "$SCRATCH"
git archive v0.5.0 | tar -x -C "$SCRATCH"
python3 - "$SCRATCH/rust/agent-monitor-core/src/update/trust.rs" "$AUM_MACOS_QA_ROOT_PUBLIC_HEX" <<'PY'
import re, sys
path, hexkey = sys.argv[1], sys.argv[2]
assert re.fullmatch(r"[0-9a-f]{64}", hexkey)
src = open(path).read()
body = ", ".join("0x%02x" % b for b in bytes.fromhex(hexkey))
new, n = re.subn(r"(const MACOS_QA_ROOT_KEYS: &\[\[u8; 32\]\] = &\[\[).*?(\]\];)", lambda m: m.group(1) + body + m.group(2), src, flags=re.S)
assert n == 1
open(path, "w").write(new)
PY
```

The saved diff must change only the `MACOS_QA_ROOT_KEYS` bytes. Record the SHA-256 of the scratch `trust.rs` next to it. Build QA-0.5.0 from the scratch copy with `--macos-update-qa --qa-version 0.5.0` (the tag already contains the `macos-qa` feature and the QA build mode).

## 4. Session setup (one Intel Mac, one sitting)

Before the first `git pull` or checkout switch on the Mac, back up the local-only agent files (they are untracked on this branch, so a pull of a history that tracked them could delete them):

```sh
B="$HOME/aum-agent-files-backup-$(date +%Y%m%d%H%M%S)"; mkdir -p "$B"
for f in AGENTS.md CLAUDE.md; do [ -e "$f" ] && cp -p "$f" "$B/"; done; ls -la "$B"
git status --short; git fetch origin feat/v0.6.0-optimization; git pull --ff-only
for f in AGENTS.md CLAUDE.md; do [ -e "$f" ] || { [ -e "$B/$f" ] && cp -p "$B/$f" "$f"; }; done   # restore if the pull removed them
```

Never `git add` these two files. Then:

```sh
export AUM_QA_ROOT="$PWD/rust/target/r2-intel-qa"; export AUM_QA_EVID="$HOME/Documents/aum-r2-qa-evidence"; mkdir -p "$AUM_QA_ROOT" "$AUM_QA_EVID"
git rev-parse HEAD; git status --short; uname -m; sw_vers          # must be x86_64, tracked tree clean
S="$HOME/Library/Application Support/AUM macOS Updater QA"; [ -e "$S" ] && mv "$S" "$S.backup-$(date +%Y%m%d%H%M%S)"
```

Create the keys and the QA-0.5.0 scratch copy (section 3), build QA-0.6.0 and QA-0.6.1 from HEAD with `AUM_MACOS_QA_ROOT_PUBLIC_HEX` exported, using `packaging/macos/build-app.sh --arch x86_64 --macos-update-qa --qa-version <v> --output-dir <dir>` (needs `AUM_MACOS_QA_CA_FILE`; feed TLS and the `aum-update-qa.local:8443` setup as in `docs/qa/macos-update-health-timeout-qa.md` section 0). Install copies under `~/Applications/AUM-r2-qa/<scenario>/`; serve a signed 0.6.0 feed (S1-S6) and a 0.6.1 feed (S2). For each app record executable SHA-256, `codesign --verify --deep --strict`, bundle inode (`stat -f %i`) and the settings hash baseline (`shasum -a 256 "$S"/*.json`). Record the exact trust root key id of each QA build. QA hooks in HEAD builds: `$(getconf DARWIN_USER_TEMP_DIR)aum-qa-suppress-health` (forces a health-timeout rollback) and the one-shot `aum-qa-crash-helper-before-install`; they act in the new app's helper, so they also work for QA-0.5.0 to QA-0.6.0 transactions.

## 5. Scenarios (execute in this order)

| # | Covers | Steps | Pass criteria |
| --- | --- | --- | --- |
| S0 | Trust drill | Sign a throwaway status/manifest with the disposable keys; start QA-0.6.0 against the feed with a deliberately wrong root key id build (or a feed signed by another throwaway key) and then the right one | Wrong key refused, right key accepted, production root list unchanged (`git diff v0.5.0 -- rust/agent-monitor-core/src/update/trust.rs` shows no `PRODUCTION_ROOT_KEYS` change) |
| S1 | E1-complete forward, E3-R1 | QA-0.5.0 updates to QA-0.6.0 through the feed; poll `ls -la` of the `.aum-<tx>` directory beside the app while the helper runs | `Healthy`; during the transaction the directory held the slot and a signed copy `<backup>.app` plus `backup.sha256` (legacy mechanism); after `Healthy` the directory is gone; app reports 0.6.0; `codesign` passes; settings hash equal |
| S1a | E1-complete admin install | Repeat S1 with the QA-0.5.0 test bundle installed in a **separate test directory owned by an administrator install flow** (for example `sudo ditto` into a disposable folder such as `/Users/Shared/AUM-r2-qa/` so the parent is root/admin-owned and the user needs the admin path). Never the real `/Applications` bundle | Either the update completes with the same criteria as S1, or the refusal/authorization behaviour is recorded precisely. If the admin install path cannot be reached without touching production AUM, record **BLOCKED** with the reason, not PASS |
| S2 | E1-complete rollback, Gate X swap | QA-0.6.0 to QA-0.6.1 with the suppress-health marker | Target inode after the timeout equals the **original** 0.6.0 inode recorded before the update; version 0.6.0; `codesign --verify --deep --strict` passes; the tx directory never held a second `.app` copy; journal terminal; no 0.6.1 process; settings equal; helper exited; a later offer is possible. Negative control: remove the marker, repeat, ends `Healthy` |
| S3 | E3-R3 pre-swap crash across versions | QA-0.5.0 starts the update to QA-0.6.0 with the one-shot crash marker set; the v0.6 helper dies before the exchange; relaunch QA-0.5.0 | The v0.5.0 code recovers from its copy: journal terminal or consistent, bundle unchanged (inode and hash), no stuck startup gate, no orphan process |
| S4 | E3-R3 post-swap rollback, then v0.5.0 relaunch | QA-0.5.0 updates to QA-0.6.0 with the suppress-health marker so the v0.6 helper rolls back through the slot; then launch QA-0.5.0 | Original inode restored, the legacy copy untouched until cleanup, relaunched 0.5.0 sees a terminal journal and starts, cleanup removes the directory |
| S5 | E4 orphaned ditto | During the legacy copy of S1, `SIGSTOP` the `ditto` child of your helper, then `kill -9` the helper (PIDs from `ps`, both yours); optionally `SIGCONT` the ditto afterwards and watch whether it writes into a renamed or removed directory | Record the E4 answer. Expected with the kept fence: relaunch recovery/cleanup kills the orphan before clearing the root; nothing left running; no foreign node deleted |
| S6 | E5 cleanup rename | After S2 or S4 finished (terminal journal), `mv .aum-<tx> .aum-done-<tx>`; start QA-0.5.0 | Starts normally; the v0.5.0-code gate reports no pending transaction; no error dialog. This is QA-0.5.0 evidence only |
| S7 | REL-0.5.0 observation | Start the published REL-0.5.0 in its own isolated profile with updates not triggered, after S6 left the renamed directory next to a copy of it | Starts normally. This is the only item that speaks about the **published bytes**; it cannot test an update because REL-0.5.0 rejects the test feed (mark updater scenarios for REL-0.5.0 as **BLOCKED by design**) |
| Gate X | Physical Intel items | Covered by S1-S6: real `renameatx_np(RENAME_SWAP)` replacement, `codesign --verify --deep --strict` after every direction, helper identity/designated requirement (`codesign -dv --verbose=4`, ad-hoc), settings and provider-state hashes unchanged, Gatekeeper/SIP untouched, `spctl` output informational | All S1-S6 criteria; nothing outside `~/Applications/AUM-r2-qa/`, the admin test folder, the QA profile and the evidence folder changed |

Overlaps removed on purpose: unit-level crash points 1-3 and tamper tests are not repeated; logout/login is not part of this session.

## 6. Stop rules and evidence

Stop at the first FAIL; keep the tx directory, journal, app logs (run executables from Terminal with stderr to `$AUM_QA_EVID`) and before/after hashes. Do not repair state by hand. Never use `Open Anyway`, `spctl --master-disable` or `xattr -d`, and never touch the production profile. Per scenario record: timeline, tx id, journal phase, inode before/after, hashes, `ps` before and after, and the verdict word from section 0.

## 7. Results sheet (fill in; default is NOT RUN)

| S0 | S1 | S1a | S2 | S3 | S4 | S5 | S6 | S7 | Gate X |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| NOT RUN | NOT RUN | NOT RUN | NOT RUN | NOT RUN | NOT RUN | NOT RUN | NOT RUN | NOT RUN | NOT RUN |

Cross-version compatibility may be called confirmed only if S3, S4 and S6 PASS **and** S7 PASS, with the QA-0.5.0 caveat of section 2 written next to the result.

## 8. Cleanup

Stop the feed and any QA process you started by PID, remove markers (`rm -f "$(getconf DARWIN_USER_TEMP_DIR)"aum-qa-*`), delete the disposable seeds (`rm -P "$AUM_QA_KEYS"/*.seed` then the directory; never copy them anywhere), delete the scratch copy, restore the QA profile backup, remove the admin test folder, keep only the evidence folder. Confirm `git status --short` shows no tracked change and that `AGENTS.md` and `CLAUDE.md` are still present and untracked.
