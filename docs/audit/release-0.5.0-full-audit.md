# Release 0.5.0 full audit (feat/v0.5.0-updater)

Auditor: independent principal-engineer review, 2026-12-12. Read-only except for this file. Nothing was committed, pushed, merged or implemented. No F2 work was started.

## Document status and terminology (reconciled 2026-12-12)

This report has three parts written on different days. **Part III section 11 supersedes every earlier statement that 0.5.0 is a 'foundation release'**; those statements in Parts I and II are kept as the record of the time they were written and are marked where they occur.

**Terminology (reconciled 2026-12-12).** *Application version* = `0.4.1` (workspace `Cargo.toml`; unchanged until the activation gate G). *Target release* = `0.5.0` = the complete one-click updater for Windows and macOS (owner decision of 2026-12-12; it supersedes the earlier 'foundation release' decision). The branch name `feat/v0.5.0-updater` names the target release, not the current version. The PR #33 title is preserved exactly as it is, `feat(update): F9.2 updater foundation (draft)`; the PR is a Draft that carries F9.2 to F9.6 work; retitling it is an owner decision and none is made here.

**Evidence classes (used for every F1 statement from here on).** **W = Windows runtime test**: executed on the Windows host; it covers only platform-independent code and `cfg(windows)` code (for F1: the 13 `macos_recovery::tests` and the shared Engine tests; full UI suite 522 passed, 4 ignored). **X = Apple cross-compilation**: `cargo check` and `cargo clippy -D warnings` for `x86_64-apple-darwin` and `aarch64-apple-darwin` run from the Windows host; type and lint checking only, **nothing is executed**, and it must never be reported as native testing. **N = native macOS test**: executed on the GitHub `macos-intel` and `macos-arm64` runners (or a physical Mac). Status of F1 and the Round 7 work as of the frozen baseline: W = yes; X = yes (all four checks exit 0); **N = none**. The last native macOS run is CI on committed `ca01c0e`, which does not contain the uncommitted F1 changes. The foreign-owner fixture prints a skip when `chown` is unavailable; a skip is not evidence.

Round chronology: see the table in `docs/f9-6-macos-plan.md` ('F9.6-F1 audit chronology'); the Round 6 audit verdict is **unconfirmed**.

## 0. Scope, method and honest coverage

**What the release is.** 61 commits since merge base `6cf697d` (`main`), 268 files, +63,031/-1,475 lines, plus an uncommitted working tree (F1 Rounds 3-7). PR #33 is a Draft titled "feat(update): F9.2 updater foundation (draft)", with 0 review comments, 0 reviews and 0 issue comments (checked through the GitHub API).

**Coverage by depth.** This is not equal across areas, and the report does not pretend otherwise.

| Area | Depth of this audit |
|---|---|
| macOS adapter `macos_runtime.rs` (cleanup, quarantine, ditto, ledger, restore, process handling) | Production code read line by line in the relevant regions, twice, including the post-audit changes in the working tree |
| `macos_recovery.rs`, shared `engine.rs` and `setup_runner.rs` diffs, `main.rs` wiring | Working-tree diffs read; the authorization matrix was checked against the plan |
| Release flags and wiring (`channel.rs`, `update_checker.rs`, `adapter.rs`, `macos_publisher.rs`) | Verified by grep and reading |
| F9.2 core trust/transport/store, F9.3 UI, F9.4 Windows Installer, F9.5 Portable ZIP and ops | **Not re-read line by line** (about 55k lines). Evidence is: commit history, the plan and state documents, prior audit acceptances recorded there, and my independent Windows test run (section 6). These areas are classified "relied-on, sampled", not "audited". |
| CI | `gh run list`: `ca01c0e` (committed HEAD) is green on Rust CI (2 runs), macOS DMGs and Homebrew Cask validation. This says nothing about the uncommitted tree. |

**Independent test run.** `cargo test -p agent-usage-monitor-ui --locked` on this Windows host gave **522 passed, 0 failed, 4 ignored**. This matches the state document. It executes no macOS-only code.

**Unavailable source material (not invented).**
- Original text of the F1 audit rounds 2-6 reports. Only the remediation-side summaries in `docs/f9-6-macos-plan.md` and the state document exist.
- The Round 6 audit verdict. The plan records Round 5 as FAIL and Round 6 as remediation, but no Round 6 result.
- The IDs **R1-R6, D1-D4, T1-T6 and C1-C4** were assigned in *my* previous audit message in this session (the "Round 7" re-audit). They are not an external source. The plan states these IDs "were not present in the repository"; that is the reason, and their exact wording is in my previous message. The wording is reproduced in section 3.2.
- The original H1-H3/M1-M3/L1-L3 audit text. The plan contains a controlling table (N-H1, N-H2, H2, H3, M1, M2, M3, L1, L2, L3) with descriptions and acceptance criteria. This contradicts the state document, which still says the text is "awaiting" (section 7).
- No physical Mac, native macOS execution of F1 or Round 7, or Developer ID/notarization material exists in this environment.

## 1. Project history reconstructed

Phases recovered from `git log` and the documents.

| Phase | Commits | Recorded outcome |
|---|---|---|
| F9.2 foundation, trust, transport, store | `9b97def`..`9e89e66` | Two audit remediation rounds (`8f65381`, `9ac5e5f`); trust, TTL, binding and download hardening; OS file lock remediation accepted |
| F9.3 UI and notifications, five-tab Settings | `3613d53`..`5a4ce94` | Geometry gates; some small work areas still scroll (approved exception) |
| F9.4 Windows Installer (a-d) | `476c97c`..`ca05620` | F9.4c audit PASS WITH CONDITIONS, P2 closed; F9.4d native QA accepted at `57be57a` |
| F9.5 Windows Portable (a-f) | `3faaac2`..`64390d2` | 5c accepted `a69004b`; 5d accepted `9c00e66`; 5e accepted with conditions `c4174d3`; 5f native QA package accepted by the owner |
| F9.6-A..E macOS contracts, shared engine, release checker, Homebrew, FS adapter | `cdfccf8`..`c6a7f5f` | A, B, E accepted; Homebrew CI native on Intel and ARM64 |
| F9.6-F0 shared handoff orchestration | `ca01c0e` | PASS WITH CONDITIONS; C2 (Windows equivalence) and C3 (native CI) recorded as passed on `ca01c0e` |
| F9.6-F1 recovery context and recovery hardening | **uncommitted** (Rounds 1-7) | Round 1 audit PASS WITH CONDITIONS (3H/3M/3L) -> Round 2 re-audit FAIL (NF-1..NF-4) -> Round 3 audit FAIL -> Round 4 audit FAIL (reverse-swap, Healthy cleanup) -> Round 5 audit FAIL (restore root) -> Round 6 audit **verdict unconfirmed (not recorded anywhere; not inferred)** -> Round 7 independent audit PASS WITH CONDITIONS (conditions C1-C4) |
| F2-F8, G (handoff, lifecycle, M3, health, startup gate, Assisted, fault matrix, activation) | none | Planned only |

**Pattern.** The F1 cycle ran six rounds. Each round found a real defect in the one before. This is a symptom of one underlying cause (section 5, root cause RC-1), not of bad luck.

## 2. Release readiness at a glance

| Fact (verified in code) | Value |
|---|---|
| Workspace version | `0.4.1` (`agent-monitor-ui/Cargo.toml`), not 0.5.0 |
| `APP_UPDATES_ENABLED` | `false` (`update_checker.rs:10`) |
| `WINDOWS_ADAPTER_READY` | `false` (`update_helper/adapter.rs:45`) |
| `NATIVE_MACOS_SELF_UPDATE` | `false` (`agent-monitor-core/src/update/channel.rs:142`) |
| `PRODUCTION_PUBLISHERS` | empty (`macos_publisher.rs:28`) |
| Production trust anchors | empty (state document; not re-derived by me) |
| `MacChannelOps::for_recovery_scoped` callers outside its own file | none |
| macOS helper process, launch, health, startup recovery wiring | not implemented (F2-F7) |

**Conclusion of this section.** The branch contains foundations and two Windows implementations, all gated off. As it stands, **0.5.0 cannot deliver a working one-click updater on any platform.** That is a scope decision for the owner (RB-1), not a code defect.

## 3. Findings

Severity scale: Critical = exploitable data loss or code execution by a lower-privileged actor; High = release cannot ship; Medium = required fix before activation; Low = should fix.
Status: **Confirmed** = I read the code and the defect follows from it. **Unverified risk** = plausible, needs native evidence.

### 3.1 Release blockers

**RB-1 (High, confirmed scope gap): the release has no activatable updater.** *[Remains valid; the 'foundation release' option below was superseded by Part III section 11, which reopened RB-1 as the complete-updater requirement.]*
Evidence: section 2. F2-F8 and G are unimplemented, and the macOS recovery API has no production caller.
Regression test: the const-assert tests in `main.rs:7472`, `update_service.rs:1416` and `integration.rs:616` pin the flags *off* (intended).
Remediation: the owner decides one of two scopes. (a) 0.5.0 is a foundation release with the updater flagged off; rename or retitle the PR and release notes accordingly. (b) 0.5.0 includes macOS and Windows one-click updates, which requires batch B6 and B7.
Acceptance: a written owner decision in the state document, and release notes consistent with the flags.

**RB-2 (High, confirmed): F1 has never been committed, reviewed by CI, or executed natively.**
Evidence: `git status`: `macos_recovery.rs` untracked; `macos_runtime.rs` (+7.3k/-1.8k), `engine.rs`, `setup_runner.rs`, `main.rs` modified. The last green CI is `ca01c0e`, which predates all of it. Every F1 and Round 3-7 test is `cfg(target_os = "macos")`, or `cfg(any(macos, test))` for the platform-independent `macos_recovery` tests.
The plan itself says "none of those macOS-only tests executed natively".
Required remediation: commit (owner action), then green `macos-intel` and `macos-arm64` Rust CI jobs plus Windows jobs.
Acceptance: CI run on the exact commit, all four required jobs green, including `clippy -D warnings`.

**RB-3 (High, unverified risk): native-only behaviour that Round 7 depends on has never run.**
- `fcopyfile(dir_fd, dir_fd, COPYFILE_METADATA)` on directory descriptors (`macos_runtime.rs`, `copy_bundle_into_registered_root`). If the call returns ENOTSUP, every restore fails and rollback is broken.
- That `ditto` honours its cwd and does not canonicalize `.` into an absolute path (D2).
- `renameatx_np(RENAME_EXCL)` quarantine semantics.
- Universal-binary CDHash slice selection and Rosetta.
Acceptance: native Intel and ARM64 runs of the full macOS test target pass; the specific tests are in batch B3.

### 3.2 Findings carried from my previous (Round 7) audit, re-verified against the current tree

The working tree changed after that audit. Status below is from re-reading the current code.

| ID | Original wording (summary of my report) | Severity | Current status and evidence |
|---|---|---|---|
| R1 | `restore_backup` read the ledger and resumed quarantine without validating `tx_id` and directory identity | Medium | **Closed in code, not executed.** `ledger_read_bound` at `macos_runtime.rs:1874`, used at ~1890, 1977, 2068, 2148, 2159, 2302, 2325, 2633, 2670, 2710, 4324, 5244. Needs native execution. Test: fixture `ledger_add` rejection described in the plan; I did not verify its assertions. |
| R2 | `remove_recorded_entry` picks the *first* `root_owned` variant, not the one matching the on-disk inode; stale variants never pruned | Low | **Open, confirmed.** `macos_runtime.rs:2157` `recorded.variants.iter().find(|variant| variant.root_owned)`; also `:2183`. |
| R3 | `clear_registered_root` has no depth bound (recursion plus one fd per level); read-only or immutable directories give a permanent `Kept` | Low | **Open, confirmed.** No depth constant in the file (grep for `depth` finds nothing). |
| R4 | Orphan `.aum-tmp-*` files from a crashed `write_file_at` are never removed, so the transaction directory stays `Kept`; `fsync` is not `F_FULLFSYNC` | Low | **Open, confirmed.** `macos_runtime.rs:463` creates the temp name; no sweep; no `F_FULLFSYNC` in the file. |
| R5 | Quarantine rename adds only a name-to-inode binding (informational) | Info | Unchanged. |
| R6 | `safe_remove_bundle` does a path-based `remove_dir_all` outside the ledger | Low | **Open, confirmed.** `macos_runtime.rs:4875-4891`; used on the failed-preparation path (`remove_backup`). |
| D1 | Orphaned ditto after helper death is not fenced; recovery can clear a root a live writer is using | Medium | **Partially addressed.** `spawn_isolated_child` / `terminate_child_group` (`:3016-3110`) put the child in its own process group and kill the group on timeout or test interruption, while the helper is alive. If the helper dies, nothing records the child's pid/pgid or kills it on recovery, so the original scenario remains. |
| D2 | Fd-binding of Apple's `ditto` is assumed (it may canonicalize `.`) | Low (assumption) | **Unverified.** The new negative-control test (`:8314`) is the right proof once it runs natively. |
| D3 | `copy_bundle` (backup) and staging copy still resolve the destination by path after a `symlink_metadata` check | Low | **Open, confirmed.** `macos_runtime.rs:4895-4910`, staging at `:1421`. The parent is the private 0700 directory and a digest/signature check follows. |
| D4 | `fcopyfile` on directory fds never run natively | Medium | **Unverified**; see RB-3. |
| T1 | The fd-bound ditto test could not fail if `fchdir` were removed (`current_dir` set to the displaced path) | Medium | **Closed in code, not executed.** `current_dir` no longer appears in `macos_runtime.rs`. The test at `:8314` has a pathname-only negative control and a sentinel assertion. |
| T2 | "real partial ditto" test used a synthetic fault | Medium | **Closed in code, not executed.** `FaultMode::InterruptDittoChild` now drives the recovery fixture (`:8063`). |
| T3 | The rename-race test never asserts ledger state or repeated cleanup | Low | **Open.** The test body (`~:8225-8260`) asserts the moved original inode, `restore.is_dir()` and absence of the quarantine, not the leftover ledger quarantine entry or a second cleanup. |
| T4-T6 | Pass in my previous audit | - | No change. |
| C1-C4 | Conditions: native CI; fix T1/T2; fence orphan ditto; unify ledger validation | - | C4 closed in code; C2 closed in code; C3 partial; C1 (native CI) open (RB-2). |

### 3.3 New findings from this audit

**RA-1 (Medium, unverified risk): Windows regression evidence predates the shared-engine changes.**
The shared engine is used by Windows Installer and Portable. `engine.rs` changed in F9.6-B (`cdfccf8`), F0 (`ca01c0e`) and the uncommitted tree (new trait method `remove_backup_checked`, Healthy-cleanup now `if self.ops.remove_backup_checked(&journal)? { backup = None; save }`). The documented evidence is the 522-test Windows suite and the F0 C2 equivalence gate. The native Windows QA (F9.4d, F9.5f) ran before those commits and has not been re-run. The default implementation (`Ok(true)` after best-effort removal) preserves the Windows behaviour by inspection, and a test covers it (`windows_default_checked_cleanup_keeps_best_effort_and_clears_metadata`).
Scenario: a refactor-induced change in a Healthy/crash window on Windows shows up only on a real install cycle.
Existing test: unit and integration tests only.
Remediation and acceptance: batch B4.

**RA-2 (Medium, confirmed process gap): an unbounded audit loop with no frozen acceptance contract.**
Evidence: six F1 rounds; the IDs in section 3.2 have no durable source; the plan and the state document contradict each other (section 7). Root cause: RC-1 in section 5.

**RA-3 (Low, confirmed): non-ledger cleanup for recovery metadata.**
Failure-path cleanup uses `safe_remove_bundle` (R6) while the rest of the adapter is ledger-bound. Listed here only as the repository-wide inconsistency; remediation is R6's.

**RA-4 (Low, confirmed): repository hygiene.**
`docs/qa/f9-5f/n1-final-package-3/*.log` add about 6,300 lines of trace logs. `AGENTS.md` says never commit local build output. They are text, not binaries; I did not scan them for personal or machine data.

**RA-5 (Low, confirmed): unused diagnostic fields.**
`ChildProcessIdentity.launched_at` and `generation` are written and read only into discarded locals (`terminate_child_group`: `let _elapsed`, `let _generation`). They imply PID-reuse protection that is not implemented beyond keeping the leader unreaped. The comment says so accurately; the fields should be removed or used.

### 3.4 Items I checked and found sound

- Cleanup deletion is descriptor-relative, uses `AT_SYMLINK_NOFOLLOW`, checks the device at each level, never follows links, and refuses special files.
- A substituted root is never deleted; a substituted quarantine is never deleted; an unregistered `restore.app` is never adopted.
- `ledger_register` replaces a `root_owned` marker with a full tree snapshot when the copy has been verified, so ownership moves from "everything under this root" to "exactly these recorded nodes".
- Child processes are no longer left running on timeout (group termination with the leader unreaped).
- Rollback does not depend on the mutable consent setting; `run_install` returns failure under a recovery context; `pair_is_unswapped` blocks a repeated forward exchange.
- No tests were deleted in the F1 work; the macOS runtime test count went from 55 to 94 and only one helper function was removed (corrected from 92: 92 was counted before the Round 7 remediation tests were added; 94 is the count at the frozen baseline, hash `3a6f5064fa888fe2`; no test was removed or renamed). The tests are macOS-only and none has been executed natively.

## 4. Security assessment

- **Cross-user attacker:** no exploitable path found in the reviewed code. Private 0700 transaction directories, no-follow descriptor traversal and ownership checks hold.
- **Same-UID attacker:** unchanged by design, and not defended. A same-UID process can rewrite the unkeyed ledger and records, race POSIX name-to-inode operations, and replace content between verification and swap. This is documented in the plan. It must stay documented as an accepted limitation and must never be described as authentication.
- **Trust and supply chain (F9.2):** relied-on and sampled only. Anchors and publisher policy are empty, so no production trust decision is exercised.
- **Crash windows:** the root-owned restore design, with quarantine rename and ledger-before-rename, has no unrecoverable window that I could construct by reading, apart from R4 (permanent `Kept` after a crash during a ledger write) and D1 (orphan copier).
- **Power loss:** not covered on macOS (R4: `fsync`, not `F_FULLFSYNC`).

## 5. Architecture assessment

- **Strength:** one shared Engine owns the state machine; platform adapters implement `ChannelOps`. Windows and macOS differ only in the adapter.
- **RC-1 (root cause of the F1 audit cycle):** the macOS adapter combines (a) a path-and-inode ledger, (b) a bundle-swap protocol, (c) a helper-provenance model, (d) an external copier and (e) process control in one 10.7k-line file with no single stated invariant list. Each round fixed one invariant and exposed the neighbour. A frozen invariant list with one acceptance test per invariant, executed natively, is what ends the cycle.
- `macos_runtime.rs` should be split (ledger/cleanup, copier/process, swap/recovery) before F2 adds more code. This is a non-blocking improvement.
- The `cfg(test)` seams (running-identity evidence, ditto/command faults) are acceptable but must never be reachable in release builds; this is enforced by `cfg(test)` and I saw no leak.

## 6. Windows regression assessment

- Windows unit and integration suite: 522 pass (independent run).
- Native Windows QA evidence (Installer F9.4d; Portable F9.5f) is real and recorded, but predates F9.6-B/F0/F1 shared-engine changes (RA-1).
- No Windows behaviour change is claimed by the F1 work and none was found in the diff I read; the evidence for "unchanged" is inspection plus tests, not a native re-run.

## 7. Documentation inconsistencies (items 1-6 reconciled 2026-12-12; see the resolution after each item)

1. State document says the H1-L3 text is "awaiting" and "unavailable"; the plan contains the controlling table (N-H1 ... L3). One is stale. **Resolution:** the state document now points to the plan table; both agree.
2. The plan states R2, R3, R4, R6, D3 and T3 are "missing source data". They come from my previous report in this session; the wording is in section 3.2. **Resolution:** the plan and state document now record the Round 7 findings and their OPEN/PARTIAL status.
3. State document and plan describe Rounds 3-7 as remediation "records", but the verdict of Round 6 is absent and Round numbering differs between the two ("Round 3 independent audit returned FAIL" appears under the Round 4 record). **Resolution:** the actual Round 1-7 chronology is now one table in the plan and state document (and summarized in section 1); the Round 6 audit verdict is recorded as unconfirmed, not inferred. The numbering is consistent: each remediation round N is followed by the audit that is recorded under the next round heading.
4. PR #33 title is `feat(update): F9.2 updater foundation (draft)` while it carries F9.2-F9.6. **Resolution:** the title is preserved as it is (an earlier version of this report quoted it inaccurately and proposed retitling; no retitle is planned or made); the mismatch is documented in the terminology block.
5. Release is named 0.5.0 while the workspace version is 0.4.1 and every update flag is off. **Resolution:** the terminology block defines *application version* 0.4.1 and *target release* 0.5.0; the flags stay off until G.
6. Both documents mix "implemented", "compiled for Apple targets" and "executed natively"; the latest records separate them, the earlier F1 records do not. **Resolution:** evidence classes W, X and N are defined at the top of the plan, the state document and this report; older records are kept as written.

## 8. Classification summary

| Class | Items |
|---|---|
| Release blockers | RB-1 (scope decision), RB-2 (uncommitted, never natively run), RB-3 (native-only dependencies) |
| Required fixes (before activation) | D1 (persist and fence the copier), D4/D2 (native proof), RA-1 (Windows native re-baseline), RA-2 (frozen acceptance list) |
| Should fix | R2, R3, R4, R6, D3, T3, RA-4, RA-5 |
| Accepted security limitations (must stay documented) | Same-UID attacker; unkeyed records and ledger; Security.framework path-based verification and its swap-out/swap-back race; fsync durability without `F_FULLFSYNC` unless R4 is fixed; ad-hoc CI signing is not production trust |
| Non-blocking improvements | Split `macos_runtime.rs`; remove or use unused diagnostic fields; commit hygiene for QA logs |

## 9. Missing acceptance tests

- Native execution of the entire macOS test target on Intel and ARM64 (none for F1).
- Helper killed during `ditto`, then recovery: must show the orphan is dead or fenced before `clear_registered_root` (D1).
- Deep directory tree under a registered root: bounded failure, no crash (R3).
- Crash between temp-file create and rename in the ledger write, then cleanup completes (R4).
- Rename-race test asserting ledger state and a second cleanup converge (T3).
- `fcopyfile` on directories on APFS, including a root with ACLs and extended attributes (D4).
- Universal binary: per-slice CDHash on Intel, ARM64 and Rosetta.
- Native Windows regression re-run of Installer and Portable on the lab (RA-1).

## 10. Production integration gaps

F2 (forward authorization, handoff), F3 (independent helper lifecycle), F4 (M3 boundary), F5 (health, settings preservation), F6 (startup gate, B5 recovery), F7 (Assisted Update, UI pending owner decision), F8 (exact outcome/journal fault matrix) and G (activation) are planned and not started. The macOS recovery API is unreachable from production. Production signing, notarization, publisher identity and trust anchors are undecided (plan "Open technical decisions" 2 and 4).

## 11. Consolidated remediation plan (one ordered plan; approval required before any step)

**B0 - Baseline (owner action, no code).**
Scope: commit the F1 tree as logical commits, push, run CI. Files: working tree. Dependencies: none. Tests: full Rust CI. Acceptance: all four required jobs green on the exact commit; the plan and state documents record the commit. Native macOS mandatory: yes (CI).

**B1 - Freeze the invariant list and acceptance contract (RA-2, doc items 1-3, 6).**
Scope: one document listing each cleanup, ledger and copier invariant with its single acceptance test; reconcile the plan and the state document; record Round 6 as "result not recorded". Files: `docs/f9-6-macos-plan.md`, state doc. Dependencies: B0. Tests: none (doc review). Acceptance: every future audit finding must cite an invariant ID; no finding without one is in scope. Native: no.

**B2 - Ledger and cleanup robustness (R2, R3, R4, R6, T3).**
Scope: select variants by inode and prune stale ones; bound depth and policy for read-only directories; sweep own `.aum-tmp-*` files and use `F_FULLFSYNC` for the ledger; route `safe_remove_bundle` through the ledger-bound removal; strengthen the rename-race test. Files: `macos_runtime.rs`. Dependencies: B0. Tests: the five items in section 9. Acceptance: each new test fails when its guard is removed (mutation check); CI green. Native: mandatory.

**B3 - Copier containment and native proof (D1, D3, D2, D4, RB-3).**
Scope: persist the child's process-group identity before it runs; on recovery kill and wait for it or hold a lock before clearing; use the fd-bound helper for backup and staging copies; native proof for `fcopyfile`, `ditto` cwd, `RENAME_EXCL`, universal CDHash. Files: `macos_runtime.rs`, `macos_recovery.rs`. Dependencies: B0, B2 (same file). Tests: helper-killed-mid-ditto test, negative-control fd test, native Intel and ARM64 runs. Acceptance: orphan copier cannot write after recovery starts; all macOS tests green on both architectures. Native: mandatory, plus physical Mac for Rosetta and GUI behaviour.

**B4 - Windows regression re-baseline (RA-1).**
Scope: rebuild installers and Portable packages from the release candidate; re-run the F9.4d and F9.5f scenario sets on the isolated lab. Files: none (QA evidence under `docs/qa/`). Dependencies: B0 (to freeze the shared engine). Tests: existing native QA scripts. Acceptance: every scenario that passed before passes again; evidence recorded. Native: Windows native mandatory; macOS not needed.

**B5 - Owner scope decision (RB-1).**
Decide foundation-only versus full one-click release. If foundation-only: rename the PR, retitle release notes, keep flags off, stop here after B6. If full: continue to B7.

**B6 - Hygiene (RA-3, RA-4, RA-5, doc items 4-5).**
Scope: remove or use unused fields; decide whether QA logs belong in the repository; keep the PR #33 title as it is (owner decision, 2026-12-12); document version terminology. Native: no.

**B7 - Production integration (F2-F8, G), only if B5 chooses the full release.**
Scope: as in the plan. Dependencies: B0-B4. Tests: the F8 fault matrix, executed natively on both architectures and on physical Macs. Acceptance: the plan's F2-F8 acceptance lists plus owner approval of the signing and activation decision. Native: mandatory, including physical Intel and Apple Silicon Macs.

**Ordering rationale.** B0 first because nothing else can be evidenced without a green native run. B1 before any further code so the audit cycle has an end. B2 and B3 share `macos_runtime.rs`; do them as two batches in that order rather than one finding at a time. B4 is independent of B2/B3 and can run in parallel after B0. B5 is an owner decision that can be taken now.

## 12. Final assessment

- **Release 0.5.0 readiness: NOT READY** as a shippable updater (RB-1, RB-2, RB-3).
- **Quality of what exists:** the Windows paths have native evidence and a passing suite; the macOS recovery design is sound in the parts I read, with Medium and Low defects listed above and no Critical finding.
- **No Critical findings. Three High release blockers, all about scope and evidence, none about an exploitable flaw.**
- The audit cycle ends when B0 (native CI on a commit) and B1 (a frozen invariant list) are done. Without them, further rounds will keep finding neighbouring defects.

Waiting for approval before any implementation.

---

# Part II - B0 preparation (decisions of 2026-12-12 applied)

> **Superseded in part:** statements here that 0.5.0 is a 'foundation release', that RB-1 is resolved, or that PR/release notes are retitled are superseded by Part III section 11 (0.5.0 is the complete one-click updater). The frozen file inventory, invariants (as amended in Part III section 12) and traceability matrix remain valid.

Owner decisions applied: 0.5.0 is a **foundation release** (all production update flags stay off, `PRODUCTION_PUBLISHERS` stays empty, F2-F8 not started, so RB-1 is resolved as a scope decision). B0 is authorized as *preparation only*. Nothing was committed, pushed, merged or released, and no source or documentation file other than this report was modified. R2, R3, R4, R6, D3 and T3 remain OPEN; R1, T1 and T2 are implemented and await native verification; D1 is partially addressed.

## 4. Frozen F1 scope (exact inventory)

Baseline: HEAD `ca01c0ea8905a1f0951e8cc61536ac855a6ddead` (CI green on this commit, 2 Rust CI runs, macOS DMGs, Homebrew Cask validation). Hashes are the first 16 hex digits of SHA-256, taken 2026-12-12. Any change after this point must be re-inventoried.

| # | File | State | Lines | SHA-256 (16) | Change vs HEAD | Part of F1? |
|---|---|---|---|---|---|---|
| 1 | `rust/agent-monitor-ui/src/update_helper/macos_runtime.rs` | modified | 11,065 | `3a6f5064fa888fe2` | +4,846/-417 total diff (this file ~4.9k) ; recovery ledger, quarantine, ditto binding, process group, scoped recovery, fixtures | yes |
| 2 | `rust/agent-monitor-ui/src/update_helper/macos_recovery.rs` | **untracked** | 898 | `c4381aa185a11823` | new file: recovery context, authorization matrix, persisted vs verified identity | yes |
| 3 | `rust/agent-monitor-ui/src/main.rs` | modified | 10,876 | `15ab3be42f7e15f8` | +3: `#[cfg(any(target_os = "macos", test))] #[path = ...] mod macos_recovery;` | yes (declares file 2) |
| 4 | `rust/agent-monitor-ui/src/update_helper/engine.rs` | modified | 2,102 | `14df5a2012cc2ec9` | +39: `ChannelOps::remove_backup_checked` (default best-effort, `Ok(true)`), Healthy cleanup clears `backup` only when it returns true, one Windows-default test | yes (**shared with Windows**) |
| 5 | `rust/agent-monitor-ui/src/update_helper/setup_runner.rs` | modified | 525 | `8cd4fcc88050e24e` | +30, **test code only** (`Rig` field order, `Rig::close`, one teardown test). No production line changed | **no** (Windows test-fixture fix) |
| 6 | `docs/f9-6-macos-plan.md` | modified | 408 | `9debf2e4b3088816` | Round 3-7 records | docs |
| 7 | `docs/state/feat-v0.5.0-updater.md` | modified | 769 | `e8c45c3b0c8cd8ee` | F1 reports | docs |
| 8 | `docs/audit/release-0.5.0-full-audit.md` | **untracked, new** | this file | changes with each edit | this report | docs |

The task statement said "seven files": six modified plus the untracked `macos_recovery.rs`. The eighth is this report, created by the previous audit step.
Note on hashing: file 2 was hashed in a second attempt after intermittent shell fork errors on this host; its hash is `c4381aa185a11823`. Re-verify all hashes at commit time.

`git diff --check` against HEAD reports no whitespace errors. Secret scan of file 2 (grep for password, secret, API key, private key blocks): the only hit is the comment word "token" in a doc comment. Files 1-5 contain no secrets that I found; this was a grep, not a full review.

### Proposed commit contents (for the owner to execute; I will not)

1. **Code commit A, F1 macOS recovery and Engine seam**: files 1, 2, 3, 4 together. They must travel together: `main.rs` declares the module, `macos_runtime.rs` consumes it, and `engine.rs` adds the trait method the macOS adapter overrides. Splitting them breaks compilation.
2. **Code commit B, Windows test-fixture teardown**: file 5 alone. Unrelated to F1; keeping it separate keeps the F1 diff reviewable and the Windows change attributable.
3. **Docs commit**: files 6, 7, 8. Before committing, note the known stale statements in section 7 of Part I (state document still says H1-L3 text is "awaiting"; plan says R2/R3/R4/R6/D3/T3 are "missing source data" although their wording is in section 3.2 of Part I). The audit rule against editing documentation applies to this task, so I did not correct them.
4. Commit messages: `AGENTS.md` requires staged named paths and **no AI attribution**. The harness attribution reminder for this session conflicts with that; the repository rule is the user's own and should win. Use `git add <named paths>`, never `-A`.

## 5. F1 invariant inventory (frozen list)

Derived from the code and the plan, not from speculation. Each future finding must cite one of these IDs or be treated as out of scope.

| ID | Invariant | Where enforced |
|---|---|---|
| INV-1 | Recovery operations are authorized by (operation, phase, caller version); retry install is never authorized; rollback does not depend on mutable consent | `macos_recovery.rs` matrix; `run_install` returns failure under a recovery context; `authorize_recovery_operation` |
| INV-2 | A recovery context is bound to stable journal fields, transaction directory device/inode, installation identity and helper identity; mutable fields (timestamps, backup record only on valid Healthy clear) do not break the binding | `macos_recovery.rs` fingerprint, `read_recovery_identity` |
| INV-3 | Helper identity: running-code CDHash selects the verified old or new helper record; static capture binds signature, plist, architecture, descriptor identity and SHA-256; persisted records are untrusted and distinct from verified identities | `capture_recovery_helper`, `derive_running_helper_slot`, `VerifiedHelperIdentity` |
| INV-4 | Slot topology comes from stable object identities and the swap state (pre-swap, forward-swapped, reverse-swapped); a swapped pair is never exchanged again | `pair_is_unswapped`, `validate_recorded_bundle_pair`, `swap_pair_is_unswapped` |
| INV-5 | The cleanup ledger is read only when its transaction id and directory identity match the caller's authority | `ledger_read_bound` (R1) |
| INV-6 | Removal is limited to ledger-recorded objects with matching kind and inode; a `root_owned` root may be cleared only through a descriptor pinned to the recorded inode, never following links, never crossing devices, refusing special files | `remove_recorded_entry`, `clear_registered_root`, `unlink_matching`, `remove_recorded_children` |
| INV-7 | Root quarantine: ledger entry persisted before the rename; `RENAME_EXCL` same-parent; identity re-checked after; a substituted object is restored and never deleted; interrupted quarantine resumes by inode | `remove_recorded_entry`, `resume_root_quarantine` |
| INV-8 | Copy-root crash safety: stage, backup and restore roots are exclusive; a root marker is durable before ditto; a crash before the marker leaves an unowned root that is never adopted; verified copy replaces the marker with a full snapshot | `copy_bundle_to_registered_root`, `restore_backup`, `ledger_register_root_marker` |
| INV-9 | Copier containment: every copy uses a pinned destination descriptor and `fchdir` to `.`, source validation is specific to mounted-stage versus private backup/restore roots, recovery fences same-user `/usr/bin/ditto` processes before clearing a registered root, and post-copy root identity/signature/digest checks remain required | `run_ditto_into_directory`, `copy_bundle_to_registered_root`, `copy_private_bundle_into_registered_root`, `fence_orphan_copiers`, `terminate_child_group` |
| INV-10 | Healthy cleanup: the journal clears `backup` only after cleanup is proven (macOS) or best-effort (Windows default); deferral is diagnosed and leaves state intact | `remove_backup_checked`, `engine.rs` |
| INV-11 | Ledger writes are crash-consistent and leave no unreclaimable debris | `write_file_at` (**open: R4**) |
| INV-12 | Cleanup uses bounded resources on hostile or deep trees | `clear_registered_root` (**open: R3**) |
| INV-13 | Windows behaviour is unchanged by the shared Engine changes | default `remove_backup_checked`; Windows regression (section 8) |
| INV-14 | Production remains inactive: flags off, empty publisher policy, no production caller of scoped recovery | const asserts; grep (section 2 of Part I) |

## 6. Findings traceability matrix

Root-cause groups: **RC-A** recovery identity/authorization; **RC-B** ledger-bounded cleanup; **RC-C** copier containment; **RC-D** evidence and documentation discipline; **RC-E** scope and release gating; **RC-F** Windows regression/shared engine.

"Source" gives where the original wording lives. Acceptance criteria for items whose original wording is *my own report* are **proposed by me and need owner approval**; for items with controlling text in the plan, the criteria are the plan's, summarized and not reinterpreted. "Native" = needs real macOS execution to close.

### 6.1 Earlier F1 findings (controlling text: `docs/f9-6-macos-plan.md`)

| ID | Source | RC | Invariant | Status (evidence) | Acceptance criterion (plan) | Native |
|---|---|---|---|---|---|---|
| N-H1 | plan "F1 independent audit findings" table | A | INV-3, INV-4 | Implemented; pure tests pass on Windows; macOS execution pending | Slots derived from verified transaction and swap state, after forward and reverse swaps | yes |
| N-H2 | same | A | INV-1 | Implemented; Engine outcome test not executed natively | Prepared-phase Inspect allowed; resulting Engine outcome verified | yes |
| H2 | same | A | INV-3 | Implemented; native pending; universal-slice/Rosetta unproven | Running CDHash bound to static identity and provenance | yes |
| H3 | same | A | INV-2 | Implemented with stated same-user limit | Schema/ownership/bounds/consistency, rollback independent of consent | yes |
| M1 | same | A | INV-3 | Implemented; residual Security.framework path race (accepted limitation) | No-follow/canonical handling, post-swap identity, documented race | partly |
| M2 | same | A | INV-4 | Implemented; native alias execution pending | `/var` vs `/private/var` handled without weakening no-follow | yes |
| M3 | same | A/D | all | **Incomplete** by the plan's own words: cross-product matrix not complete or executed | Native tests across phases, callers, swaps, substitutions, consent states, byte/journal invariance | yes |
| L1 | same | A | INV-2 | Preserved | Valid `backup=None` after cleanup allowed; unauthorized identity changes rejected | yes |
| L2 | same | A | INV-3 | Implemented at module boundary | Persisted records distinct from verified identity | no |
| L3 | same | D | - | Updated; this report finds remaining inconsistencies (Part I section 7) | Docs describe only implemented guarantees | no |
| NF-1..NF-4 | plan, "Round 2 re-audit result: FAIL" and Round 3 table | A | INV-1, INV-3, INV-4, INV-10 | Implemented; native pending | As written in the plan's Round 3 table | yes |
| R3-1, R3-2 (Round 4 table) | plan Round 4 record | A/B | INV-4, INV-10 | Implemented; native pending | Reverse-topology recognition by stable IDs; checked Healthy cleanup | yes |
| R4-1, R4-2 (Round 5 table) | plan Round 5 record | A/B | INV-4, INV-10 | Implemented; native pending | Full topology validated before any deletion; `remove_backup_checked` contract | yes |
| R5-1, R5-2 (Round 6 record) | plan Round 6 record | B/C | INV-8, INV-10 | Implemented; native pending. Round 6 verdict not recorded anywhere | Restore root registered before the copier; deferral reason codes | yes |
| C1 (F0) | plan F0 section | F | - | **Separate open task**: Core cancellation test unstable under parallel execution (recorded). Passed in my runs (core 330/330) | Stable under grouped runs on all CI jobs | no |
| C2, C3 (F0) | plan F0 section | F | INV-13 | Recorded as passed on `ca01c0e` | Windows equivalence; native journal assertions | done on `ca01c0e` only |
| N1 (F0) | plan | - | - | Non-blocking observation | - | no |
| B-M1, B-L2, B-L3, B-M2 (F9.6-B follow-up) | plan "F9.6-B audit follow-up" | F | - | Accepted | As written | done |

### 6.2 Round 7 findings (source: my audit message in this conversation; criteria are proposals)

| ID | Original wording (from my report) | RC | Invariant | Status | Proposed acceptance criterion | Native |
|---|---|---|---|---|---|---|
| R1 | `restore_backup` resumed quarantine from a ledger whose `tx_id`/directory were not validated; `remove_recorded_entry` took the `TxId` from the ledger itself | B | INV-5 | Implemented (`ledger_read_bound`); **awaits native verification** | Every ledger read that authorizes a mutation goes through `ledger_read_bound`; a test corrupts `tx_id` and directory independently and asserts no mutation | yes |
| R2 | `remove_recorded_entry` selects the first `root_owned` variant, not the variant matching the on-disk inode; stale variants are never pruned | B | INV-6, INV-7 | **OPEN** (`macos_runtime.rs:2157`, `:2183`) | Variant chosen by on-disk inode; a test with two `root_owned` variants (one stale) resumes the correct quarantine; stale variants removed once their root is gone | yes |
| R3 | `clear_registered_root` has no depth bound; a deep or read-only/immutable tree stalls or crashes cleanup | B | INV-12 | **OPEN** | Explicit depth limit with a clear error, and a stated policy for non-writable directories; tests for both; no helper crash | yes |
| R4 | `.aum-tmp-*` files left by a crashed `write_file_at` are never swept, leaving the transaction directory permanently `Kept`; ledger writes use `fsync`, not `F_FULLFSYNC` | B | INV-11 | **OPEN** (`:463`) | Own temp files swept in cleanup; ledger durability uses `F_FULLFSYNC` or the limit is documented; crash-before-rename test converges | yes |
| R5 | Quarantine rename adds only a name-to-inode binding | - | INV-7 | Informational, no action | - | no |
| R6 | `safe_remove_bundle` deletes by path with `remove_dir_all`, outside the ledger | B | INV-6 | **OPEN** (`:4875-4891`) | Removal goes through the ledger-bound path, or the owner accepts and documents it | yes |
| D1 | An orphaned `ditto` after helper death is not fenced; recovery can clear a root a live writer is using | C | INV-9 | **PARTIAL**: group termination while the helper lives (`:3016-3110`); nothing persisted for recovery | The copier's process-group identity is persisted before it runs; recovery terminates or proves it dead before `clear_registered_root`; test kills the helper mid-`ditto` | yes |
| D2 | Fd-binding of Apple's `ditto` is assumed | C | INV-9 | Unverified; negative-control test now exists (not executed) | Native run of the control: pathname-only form writes outside, fd-bound form does not | yes |
| D3 | `copy_bundle` and staging copy still resolve the destination by path after a `symlink_metadata` check | C | INV-9 | **OPEN** (`:4895-4910`, `:1421`) | Same fd-bound helper for all copies, or documented acceptance because the parent is the private 0700 directory | yes |
| D4 | `fcopyfile` on directory descriptors never run natively | C | INV-8 | Unverified | Passes on APFS Intel and ARM64, including a root with ACL/xattr | yes |
| T1 | The fd-bound ditto test could not fail if `fchdir` were removed | C | INV-9 | Implemented (negative control, no `current_dir`); awaits native | Test fails when `fchdir` is removed (mutation check) | yes |
| T2 | "real partial ditto" test used a synthetic fault | C | INV-8, INV-9 | Implemented (`InterruptDittoChild`); awaits native | Real child killed mid-copy, then clear, recopy, verify, rollback | yes |
| T3 | The rename-race test asserts neither the leftover ledger entry nor a second cleanup | B | INV-7 | **OPEN** | Test also asserts ledger consistency and that a repeated cleanup converges | yes |
| C1-C4 (Round 7 conditions) | native CI; fix T1/T2; fence orphan ditto; unify ledger validation | - | - | C4, C2 implemented; C3 partial; native CI open | see rows above | yes |

### 6.3 Release-level findings (Part I)

| ID | RC | Status after the owner's decisions | Acceptance |
|---|---|---|---|
| RB-1 (no activatable updater) | E | **REOPENED**: the foundation-release decision was superseded (Part III section 11) | F2-F8 and G implemented and accepted; flags enabled only by G |
| RB-2 (F1 uncommitted, never CI'd) | D/E | Open until the owner commits; CI readiness prepared (section 9) | All required jobs green on the exact commit |
| RB-3 (native-only dependencies) | C | Open | See D2, D4 and universal-binary rows |
| RA-1 (Windows regression predates shared Engine changes) | F | **Partly addressed**: fresh Windows run (section 8). Native Windows QA of the lab still not re-run | Windows suite green; owner decides whether the native lab re-run is required for a foundation release |
| RA-2 (no frozen acceptance contract) | D | **Addressed by sections 5 and 6**, pending owner approval | Owner approves the invariant list and matrix as the only scope for further findings |
| RA-3 (non-ledger cleanup inconsistency) | B | Same as R6 | see R6 |
| RA-4 (QA logs in repository) | D | Open, low | Owner decision on `docs/qa/f9-5f/n1-final-package-3/*.log` |
| RA-5 (unused `ChildProcessIdentity` fields) | C | Open, low | Fields used or removed |

### 6.4 Root-cause grouping and what actually needs code

- **RC-B (R2, R3, R4, R6, T3)** share one file, one subsystem and one test fixture. One batch.
- **RC-C (D1, D3, plus verification of D2, D4, T1, T2, RA-5)** share the copier and process control. One batch, after RC-B (same file).
- **RC-A** needs no new code under the owner's decisions; it needs native execution and the M3 cross-product tests the plan already defines.
- **RC-D, RC-E, RC-F** need documentation, a decision, and runs, not code.

## 7. Per-batch acceptance (replaces B1-B3 of Part I)

| Batch | Scope | Acceptance (objective) | Native macOS execution |
|---|---|---|---|
| B0 | Freeze and prepare (this section). Owner commits | Inventory above matches `git status` at commit time; all four required CI jobs green on the commit | mandatory (CI) |
| B1 | Owner approves invariant list and matrix; reconcile the two stale documents | Written approval; no finding without an INV-ID is in scope | no |
| B2 | RC-B: R2, R3, R4, R6, T3 | One test per row of 6.2; each new test fails when its guard is removed; CI green | mandatory |
| B3 | RC-C: D1, D3, RA-5 (and execution of D2, D4, T1, T2) | Orphan copier fenced; control and mutation checks pass natively on Intel and ARM64 | mandatory; physical Mac only for Rosetta/GUI |
| B4 | Native Windows lab re-run, only if the owner requires it for a foundation release | Same scenarios as F9.4d and F9.5f pass | Windows native |
| B5 | Hygiene: RA-4 and doc inconsistencies | Owner decisions recorded | no |

Out of scope by decision: F2-F8, production activation, publisher policy, signing/notarization.

## 8. Windows validation (fresh run on the current working tree)

Run 2026-12-12 on this Windows host, on HEAD `ca01c0e` plus the uncommitted tree above. This tree already contains the F0 extraction (committed in `ca01c0e`) and the uncommitted shared Engine change, so the run post-dates every shared Engine change.

| Check | Command | Result |
|---|---|---|
| Format | `cargo fmt --all -- --check` | exit 0 |
| Clippy (Windows) | `cargo clippy --workspace --all-targets --locked -- -D warnings` | exit 0 |
| Tests (workspace) | `cargo test --workspace --locked` | exit 0: core 330 passed; UI 522 passed, 4 ignored; claude bridge unit 3; verify_macos_release 4; bridge process 1; doc-tests 18; 0 failed |
| Diff hygiene | `git diff --check HEAD` | no errors reported |
| **Cross-compile only** (not native) | `cargo check --workspace --all-targets --locked --target x86_64-apple-darwin` and `aarch64-apple-darwin` | exit 0 both |
| **Cross-compile only** (not native) | `cargo clippy ... -D warnings --target x86_64-apple-darwin` and `aarch64-apple-darwin` | exit 0 both |

The four cross-target results prove that the macOS code type-checks and lints for both architectures. They do **not** execute any macOS-only test and must not be cited as native evidence. No macOS-only test (including every F1 fixture) ran in any step above. The core Cancellation test (C1) passed in this grouped run.
Not run: Windows installer and portable *native lab* scenarios, `windows-packaging` (EXE, ZIP, Inno, MSIX), Python packaging tests. Those are CI jobs.

## 9. Native CI readiness

Reviewed `.github/workflows/rust.yml` (read-only).

- Triggers: push to `main`, `feat/**`, `feature/**`, `integration/**`, and PRs into `main`. A push of `feat/v0.5.0-updater` starts all required jobs; PR #33 is a Draft, which does not suppress them.
- `macos-intel` runs on `macos-15-intel` and asserts `uname -m = x86_64`; `macos-arm64` asserts the arm64 runner. Both run natively: fetch locked deps, `cargo fmt --check`, `cargo check --workspace --all-targets --locked`, `cargo clippy ... -D warnings`, **`cargo test --workspace --locked`** (this executes `macos_runtime.rs` and the F1 fixtures), Python packaging tests, then an ad-hoc-signed bundle build.
- Therefore the existing workflow already provides native Intel and Apple Silicon execution of every F1 test. **No workflow change is needed** to execute them, and I made none.
- Readiness risks to expect on the first native run (not defects found, only things the first run can reveal):
  1. The F1 fixtures have never run: expect first-run failures in fixtures that depend on `codesign`, `hdiutil`, Security.framework and tmpfs/APFS behaviour. The previous commits `7559321`, `2f7e018` and `8ff7443` show that exact class of failure was found and fixed on the runners before.
  2. `ShortTimeout` (300 ms) and the 100 ms group-termination grace are timing-sensitive on loaded runners.
  3. The new fixtures copy a 32 MiB payload with real `ditto`; the job limit is 60 minutes.
  4. The toolchain is `stable` (unpinned); a new Clippy lint on the day of the run is possible.
  5. Fixtures that need a different owner run only when the test process can change ownership (documented in the plan); on CI they are skipped rather than failing, so they will not count as evidence.
- Reporting rule for the first run: a green `macos-intel` and `macos-arm64` is native execution; the cross-target checks in section 8 are not.
- Remaining native-only gaps even after green CI (need a physical Mac): GUI behaviour, logout/login, Gatekeeper and App Translocation on a downloaded app, Rosetta, real notarized artifacts.

## 10. Remaining blockers (written under the superseded foundation-release scope; see Part III sections 11 and 17 for the current list)

1. **Owner commit and push** of the F1 tree (B0), followed by green `macos-intel` and `macos-arm64` on that commit (RB-2, RB-3). Until then every F1 claim is "implemented, cross-compiled, Windows pure tests passed", not "verified".
2. **Owner approval** of the invariant list and matrix (B1), so the audit cycle has an end.
3. **Open Round 7 findings** R2, R3, R4, R6, D3, T3 and partial D1: owner decides whether any must be fixed before a foundation release or are accepted and documented. My recommendation: R2, R3, R4, T3 and D1 should be fixed because they affect crash recovery of a path that ships, even if gated off; R6 and D3 can be accepted with documentation because they operate inside the private 0700 directory.
4. **Documentation reconciliation** before or with the commit (Part I section 7). *Reconciled 2026-12-12:* items 1 and 2 of Part I section 7 (state document 'awaiting' text; plan 'missing source data' for R2, R3, R4, R6, D3, T3) and the test count are corrected in `docs/f9-6-macos-plan.md`, `docs/state/feat-v0.5.0-updater.md` and this report. Items 3-6 of that section (round chronology and the missing Round 6 verdict, PR title, 0.5.0 naming versus version 0.4.1, evidence wording) were reconciled on 2026-12-12 (see the status block at the top of this report): chronology preserved, Round 6 verdict unconfirmed, PR #33 title preserved, version terminology and evidence classes stated.
5. **Native Windows lab re-run**: owner decision on whether a foundation release needs it (RA-1).

Stopped before commit and push. Waiting for your review.

---

# Part III - F1 acceptance baseline (frozen for approval)

Written 2026-12-12. No source file was edited; the only file changed by this step is this report. Nothing was committed or pushed; F2 is not started.

## 11. Release scope changed: this supersedes the "foundation release" decision

The latest owner instruction says release 0.5.0 **must include the complete one-click updater for Windows and macOS**. That reverses the earlier decision ("foundation release", flags stay off). I applied the newer instruction. Consequences, stated so they are not lost:

- **RB-1 is reopened.** The updater is gated off today (`APP_UPDATES_ENABLED`, `WINDOWS_ADAPTER_READY`, `NATIVE_MACOS_SELF_UPDATE` all `false`, `PRODUCTION_PUBLISHERS` empty, version 0.4.1). Delivering 0.5.0 as specified requires F2-F8 and the activation gate G, none of which exist yet.
- **INV-14 must be re-scoped.** It says "production remains inactive". That is true of the F1 baseline and must stay true until G, but it can no longer describe the release. It becomes: *F1 itself activates nothing; activation happens only in G, by a separate owner-approved change.*
- Part II statements that call 0.5.0 a foundation release (section 10, item list and batch table "Out of scope") are superseded by this section. I did not rewrite them.
- Owner-level items the complete release needs and that no code change can supply: the production publisher identity and trust anchors (key ceremony per `docs/update-key-management.md`), the macOS signing and notarization route (plan "Open technical decisions" 2 and 4, unresolved), Windows installer signing, and physical Intel and Apple Silicon Mac QA. These are decisions, not implementation.
- Each of F2-F8 needs its own frozen invariant list and acceptance tests **before** implementation, using the rule this baseline establishes. They are not defined here.

## 12. Review of INV-1 to INV-14

Result: INV-1 to INV-8 and INV-10 stand as written. Four need amendment because the code does not satisfy them yet or they are too narrow.

| ID | Verdict | Note |
|---|---|---|
| INV-1 Recovery authorization matrix | Stands | Pure matrix tests run on Windows; native Engine outcomes pending (M3). |
| INV-2 Context binding to stable journal fields, tx dir, installation, helper | Stands | Same-user forgery is outside scope by design (section 14). |
| INV-3 Helper provenance by running CDHash | Stands | Universal-slice and Rosetta correspondence unproven. Needs native Intel and ARM64. |
| INV-4 Slot topology by stable object identity | Stands | |
| INV-5 Ledger read only when `tx_id` and directory identity match | Stands | Implemented (R1). |
| INV-6 Removal only of ledger-recorded objects by kind and inode | **Amend** | **Not satisfied today**: `safe_remove_bundle` deletes by path (R6). The amended text: *every deletion under the transaction directory goes through a ledger-bound, descriptor-relative routine; `root_owned` roots only through a pinned descriptor.* |
| INV-7 Quarantine protocol | Stands | T3 is a test gap, not an invariant gap. |
| INV-8 Restore root crash safety | Stands | |
| INV-9 Copier containment | **Amend** | **Satisfied only for the restore copy.** The staging copy (`macos_runtime.rs:1421`) and the backup copy (`copy_bundle`, `:4895`) resolve the destination by path. Amended text: *every copier invocation targets a pre-created, ledger-registered root through a descriptor-bound cwd, and no copier process outlives the helper's authority over its root (fenced before any recovery clears or reuses the root).* |
| INV-10 Healthy cleanup proven before `backup=None` | Stands | |
| INV-11 Ledger writes crash-consistent | **Amend** | Wider than the ledger: `write_file_at` (19 call sites) also writes the **journal**, swap state, recovery identity and backup digest. Amended text: *every durable private-file write is atomic (temp, fsync, rename, directory fsync using `F_FULLFSYNC`) and orphaned temp files of this transaction are reclaimed.* |
| INV-12 Bounded cleanup resources | Stands (open) | R3. |
| INV-13 Windows behaviour unchanged | Stands | Fresh Windows run passed (section 8). The native lab re-run is still an owner decision; with the release scope now complete it should be treated as required (it is the only evidence of Windows runtime behaviour after the shared Engine changes). |
| INV-14 Production inactive | **Re-scope** | See section 11. |

No new invariant is needed for F1. Same-UID behaviour is a **threat-model statement** (section 14), not an invariant, because no code can enforce it.

## 13. Findings: scenario, impact, resolution, acceptance test

Common rules for all tests below: they are added to the existing macOS test module; no existing test or assertion is edited except T3, which is extended; each new test must fail when its guard is removed (the author records the mutation that was checked); all run on the native Intel and ARM64 jobs. **Native execution is mandatory for every item**, because the whole module is `cfg(target_os = "macos")` and several guards depend on macOS system calls.

### R2 - variant selection by the first `root_owned` flag (Low, latent)

- **Exact scenario.** After a recovery that cleared and quarantined restore root A and recreated it as B, the ledger entry `restore.app` holds variants `[A (root_owned, stale), B]`. `remove_recorded_entry` (`:2157`) picks the first `root_owned` variant, A. If B's quarantine directory is on disk with its ledger entry and the original name is absent, the function does not resume B's quarantine (it looks for A's) and returns `Ok(false)` at `:2183`.
- **Reachability, stated honestly.** The cleanup loop only calls this function for names that exist in the directory, and the Finished-scope branch resumes a quarantine on disk by its own name. So I could not construct a production path that fails; the defect is reachable by a direct call and is a latent wrong-selection. On APFS inode numbers are not reused, so the inode-reuse variant of the concern does not apply there. Impact: reliability/clarity only; no security impact.
- **Resolution.** Choose the variant by the inode actually present (the on-disk root, or the quarantine inode), not by flag; prune a variant when its root no longer exists anywhere in the transaction directory (after successful quarantine removal).
- **Acceptance test.** Build a ledger with variants `[A stale, B]` and B's ledgered quarantine on disk with the original name absent; `remove_recorded_entry` resumes B (returns true, quarantine gone, B's quarantine entry removed) and A is pruned. A second test with `[A stale, B]` and B present at the name quarantines and removes B. Assert the ledger afterwards contains no `root_owned` variant for a vanished inode.

### R3 - unbounded recursion and non-writable directories in `clear_registered_root` (Low)

- **Exact scenario.** `clear_registered_root` (`:2358`) recurses once per directory level and keeps one descriptor open per level. A nested tree of a few hundred levels exhausts the process descriptor limit (typically 256 for a GUI-launched process); the call returns EMFILE, every recovery attempt fails the same way, and rollback stays blocked. Separately, a directory without owner write permission (a source tree copied with such a mode) makes `unlinkat` of its children fail with EACCES, with the same stuck result. A legitimate AUM bundle is shallow and writable, so both need hostile or unusual content.
- **Impact.** Reliability (rollback can stall). Under the same UID the attacker could equally delete the app, so no security boundary is crossed (section 14).
- **Resolution.** Hard depth limit (64, well above a real bundle) returning `Ok(false)` (fail-closed, root left intact); for a directory inside the registered root that is owned by the effective user and on the root's device, grant owner write with `fchmod` on the pinned descriptor before clearing; anything else (foreign owner, immutable flags) stays fail-closed and documented. Add a packaging check that the shipped bundle contains no non-writable directory, so the legitimate case never relies on the `fchmod`.
- **Acceptance tests.** (a) 70 nested directories: returns `Ok(false)`, root identity unchanged, the process's open-descriptor count after equals before. (b) A 0555 directory with children inside a registered root: cleared; root removed. (c) A directory with a different owner or an immutable flag: `Ok(false)`, nothing outside deleted (skip where the test process cannot create such a state, and record the skip rather than counting it as a pass).

### R4 - orphaned temp files and weak durability of private-file writes (Low, covers INV-11)

- **Exact scenario.** `write_file_at` (`:461`) creates `.aum-tmp-<pid>-<ns>`, writes, `fsync`s, renames. A crash between creation and rename leaves a temp file that is not in the ledger. The cleanup loop treats an unrecorded entry as foreign (`:2021` `_ => Ok(false)`) and returns `Kept`, so that transaction directory is never removed. Separately, macOS `fsync` does not force data to stable storage; only `fcntl(F_FULLFSYNC)` does. After power loss the ledger entry that was meant to precede a rename may be lost while the rename survives, leaving a quarantine directory unknown to the ledger (the code then fails closed and keeps it). The same function writes the journal, so the journal inherits the weakness.
- **Impact.** Reliability and disk hygiene after crash; power-loss recovery weaker than the documentation suggests. No security impact.
- **Resolution.** Use `F_FULLFSYNC` for the file and the directory in `write_file_at` (falling back to `fsync` only when the filesystem returns `ENOTSUP`, and recording that); in cleanup, recognise and remove temp files that follow the exact `.aum-tmp-<pid>-<nonce>` pattern, are regular single-link files owned by the user, and are older than the helper lock epoch (so a concurrently running writer is never touched; the lock already serializes writers).
- **Acceptance tests.** (a) Create an orphan temp file in the transaction directory, run cleanup: it is removed and the directory removed (`Removed`, not `Kept`). (b) A temp file with a hardlink count above one, or a different owner, or a non-matching name: kept. (c) A test hook counts calls: every `write_file_at` issues `F_FULLFSYNC` on the file and the directory. Power loss itself cannot be tested in CI and must be listed as an explicit limitation.

### R6 - path-based, non-ledger deletion in `safe_remove_bundle` (Low, but fix)

- **Exact scenario.** On the failed-preparation path `remove_backup` calls `safe_remove_bundle(path)` (`:4875`): `symlink_metadata`, a uid/mode check, then `std::fs::remove_dir_all(path)`. The check and the removal are separate path operations, and no ledger identity is consulted, so whatever directory is at that name when the removal starts is deleted. In addition, `remove_backup` then runs `unlink_name(BACKUP_DIGEST_FILE)` **regardless of whether the bundle removal succeeded** (both results are discarded with `let _`), which can leave a backup bundle with no digest, a state the recovery code later treats as unproven.
- **Impact.** Reliability: a failed or partial removal can destroy the evidence needed to prove the backup; the deletion is not bound to what the transaction recorded.
- **Why the 0700 directory is not accepted as the closure.** See section 14: the 0700 directory protects against other users, not against code running as the same user, and it does not make a path-based check-then-delete race-free or ledger-bound. The fix is justified by INV-6 (one deletion discipline), by removing a result-ignoring sequence, and by making the audit list finite.
- **Resolution.** Replace by `remove_recorded_entry` for the backup name (the backup is already ledger-registered after verification); remove the digest file only if the bundle removal returned success; surface "kept" through the existing deferral diagnostics.
- **Acceptance tests.** (a) Failed-preparation cleanup removes exactly the recorded backup and then the digest. (b) Replace the backup directory with a different directory before cleanup: nothing deleted, digest preserved, outcome kept. (c) Make removal fail midway (a non-removable child): the digest file is still present. (d) The previous test for this path stays green unchanged.

### D1 - orphaned copier after abnormal helper death (Medium)

- **Exact scenario.** `spawn_isolated_child` / `terminate_child_group` (`:3024-3110`) kill the copier's process group on timeout or error **while the helper lives**. If the helper is killed (SIGKILL, crash), `ditto` is reparented and keeps writing into the restore root. Recovery then (1) races `clear_registered_root` against a live writer (the final directory removal fails with ENOTEMPTY and recovery returns an error), or (2) recopies concurrently with the old writer. The integrity-relevant case: if the orphan is stalled (stopped, or blocked on I/O) it can resume **after** recovery verified the copy and swapped it into place, and then writes into what is now the live application. Realistically a healthy orphan finishes in seconds, so (1) self-heals on a later retry; case (2)-after-swap is rare but is the reason this is Medium and not Low.
- **Impact.** Reliability of rollback, plus a rare integrity hole after verification.
- **Resolution (recommended).** Fence by the one fact the code already establishes: the copier's cwd is the registered root (`fchdir` in `pre_exec`). Before recovery clears, reuses or swaps a `root_owned` root, enumerate processes of the same user (`proc_listpids` + `proc_pidinfo(PROC_PIDVNODEPATHINFO)`), select those whose executable is `/usr/bin/ditto` and whose cwd inode equals the root's inode (or lies under the transaction directory), send TERM then KILL to their process groups, wait until a rescan finds none, and refuse to proceed if any remain. This needs no persisted pid (no spawn-to-record window) and no PID-reuse reasoning. Fallback if the native test shows `proc_pidinfo` unreliable for this: persist `{pid, pgid, process start time}` immediately after spawn and verify the start time before signalling.
- **Acceptance tests (native).** (a) Start a real `ditto` of a large payload into a registered root through the production function, abandon the child handle without terminating it (simulates helper death), call the recovery clear path: the fence terminates the child, a rescan shows none, the root is cleared, the recopy verifies, rollback completes. (b) A stopped (SIGSTOP) orphan is also terminated. (c) An unrelated same-user process whose cwd is outside the root is not signalled; a non-`ditto` process whose cwd is inside the root is not signalled and makes recovery refuse. (d) After the fence the process-table scan finds zero matching processes.

### D3 - path-resolved destinations for the staging and backup copies (Low, but fix)

- **Exact scenario.** Both calls first test `symlink_metadata(destination)` for absence, then run `ditto <source> <destination>` where `ditto` resolves and creates the destination by path (`:1421` staging, `:4895` backup). If a symlink or directory is planted at the destination name in the window, `ditto` writes through it. Afterwards the code **registers whatever is at that name** in the ledger (`ledger_register`), so a planted object becomes "owned". Both destinations are inside the private transaction directory.
- **Impact.** Under another user: none (0700 and ownership checks). Under the same user: writes are redirected within the user's own files, which the same user could do directly (section 14); the real defects are the inconsistent discipline (INV-9) and the post-hoc "register what is there" ownership rule.
- **Resolution.** Reuse the restore pattern for all three copies: `mkdirat` exclusive, register a `root_owned` marker with the directory's identity **before** the copier runs, run the descriptor-bound copier, copy the root metadata through descriptors, verify (signature, digest, quarantine state) and only then replace the marker with the full snapshot. One shared routine replaces three code paths. The existing digest comparison (`bundle_digest` covers root mode, xattrs, ACL) is the objective guard that the new pattern yields the same bytes and metadata as the old one.
- **Preserved guarantees.** The staging path is already native-tested and green in CI at `ca01c0e`; those tests are the regression oracle and must stay unchanged and green. The mounted source is still resolved by path by `ditto` itself (not fixable from outside Apple's tool); a swap of the source mid-copy is caught by the post-copy digest and signature checks, as today.
- **Acceptance tests.** (a) Plant a symlink or directory at the staging and backup destination names: the routine refuses (exclusive create fails) and nothing is written through it. (b) A copier failure midway leaves a `root_owned` root that cleanup removes (reuses the R3 clearing). (c) Staged and backup digests equal the source digests (existing assertions). (d) The previous staging and backup tests stay green unchanged. (e) A crash between create and marker registration leaves an unregistered root that is kept and never adopted (same rule as restore).

### T3 - the rename-race test does not check ledger state or repeat cleanup (Low)

- **Exact scenario.** `root_rename_between_identity_check_and_quarantine_is_rejected` swaps the restore name inside a hook that runs just before the rename. It asserts the moved original, that `restore.app` is a directory and that no quarantine exists. It does not assert that the stale ledger quarantine entry is consistent, that a second cleanup converges, or the case where the rename-back fails because the name was retaken.
- **Impact.** A regression in the post-race state (stale ledger entry causing a later wrong action) would not be noticed.
- **Resolution.** Extend the test; add a second hook point after the rename.
- **Acceptance test.** (a) After the race, a second call to `remove_recorded_entry` with the original entry returns `Ok(false)`, the substituted directory and the moved original are untouched, and the ledger holds no quarantine entry for the original inode (the resume step removed it). (b) New variant: the hook recreates the original name after the rename, so the rename-back (`RENAME_EXCL`) fails: the substitute stays under the quarantine name, is never deleted, and repeated cleanup returns `Ok(false)` stably.

## 14. Threat model for R6, D3 and the same-UID residue

**Assets.** The installed application bundle, the user's settings, the transaction's backup and staged bundle, and the integrity of the recovery decisions.

**Attacker classes.**
1. *Other local users* (including those in the same group): blocked by the 0700 transaction directory, owner checks (`uid == euid`, mode without group/other write) and descriptor-relative no-follow traversal. These controls are tested.
2. *Code running as the same user* (any app the user launched, a malicious script, a compromised helper-adjacent process): has the user's full authority. It can modify the installed bundle if the user owns it (the adapter requires that it does), rewrite the transaction directory, forge the unkeyed ledger and records, replace the staged bundle between verification and swap, and kill the helper. **No change to the updater can stop this.** Preventing it needs privilege separation or an OS-enforced boundary (a signed privileged helper, a sandbox), which is outside this release's design.
3. *Benign concurrent actors* (a second AUM instance, a stale helper, an orphaned copier, Spotlight or backup tools touching files): the realistic source of races. Descriptor binding, ledger binding and process fencing exist for these, and for fail-closed behaviour when something unexpected is found.

**Why R6 and D3 are fixed although the directory is 0700.** The 0700 directory defends class 1 only. Against class 2 the fix is not a security boundary and I do not claim it is. The fixes are justified because they (i) give the adapter one deletion and one copy discipline (INV-6, INV-9), (ii) stop the updater acting on whatever is at a name when a benign race changes it (class 3), (iii) remove the result-ignoring sequence in R6, and (iv) remove the "register whatever is there" ownership rule in D3.

**Same-UID risks that remain after every proposed fix (accepted limitations, must stay documented):**
- Verification-to-swap window: Security.framework verifies a path; content of the staged bundle can change after verification and before the exchange.
- `ditto` resolves its source path itself; a mid-copy source swap is detected only afterwards by the digest and signature checks.
- The ledger, journal and recovery records are unkeyed: they detect inconsistency, not forgery.
- A same-UID process can kill or stall the helper and the copier at will, and can run with the cwd trick (a decoy `ditto`) to make the D1 fence refuse; that is a denial of service only, because the fence fails closed.
- `F_FULLFSYNC` improves, but does not prove, power-loss durability on every disk.
- Replacement of the whole application by a same-UID process is outside the updater's power to prevent or detect after the fact beyond signature checks at launch.

## 15. Can the fixes be two coherent batches without weakening existing guarantees? Yes, with conditions

**Batch 1 - cleanup and durability:** R2, R3, R4, R6, T3 (and INV-11 for all private writes).
**Batch 2 - copier:** D1, D3 (and the native execution of the already-implemented D2, D4, T1, T2).

Why this split is coherent:
- All of Batch 1 changes the ledger and removal routines in one place; all of Batch 2 changes the copier and process control in another. They touch the same file but different functions, so there is no cross-edit within a batch.
- Batch 2 depends on Batch 1: the new staged and backup roots reuse `clear_registered_root` (needs the R3 bounds), the quarantine resume (needs the R2 variant selection) and the durable writes (R4). Doing D3 first would build the new copy path on the unfixed clearing code.
- R6 requires that the backup is ledger-registered when removed. It is, after verification (`create_backup` records it). The partially copied backup case becomes covered by D3's marker. This is why R6 lands in Batch 1 and its failure-path test is completed in Batch 2.

Guarantees that must not weaken, with the oracle that protects each. A batch is rejected if any of these existing tests changes or fails (new assertions may be added, existing ones not removed):

| Guarantee | Existing oracle |
|---|---|
| No deletion outside registered, identity-matched objects | `registered_root_cleanup_rejects_symlink_hardlink_and_special_files`, the `Kept`-outcome cleanup tests (`:9860`, `:10016-10137`) |
| Substituted root never deleted; quarantine ordering | `root_rename_between_identity_check_and_quarantine_is_rejected`, `registered_root_cleanup_quarantines_same_parent_and_resumes_after_rename_crash`, `scoped_recovery_denies_substituted_registered_restore_root_without_mutation` |
| Unregistered restore root never adopted | `scoped_recovery_rejects_unregistered_restore_root_and_resumes_real_partial_ditto` |
| Interrupted reverse swap and repeated recovery | the scoped Engine crash-at-each-boundary tests |
| Healthy cleanup deferral and retry | the `cleanup_deferred` reason-code tests |
| Consent-independent rollback, recovery authorization | `scoped_recovery_reconstructs_without_forward_consent` and the matrix tests |
| Staged and backup bytes equal source | the existing staging and backup digest assertions |
| Windows behaviour | `windows_default_checked_cleanup_keeps_best_effort_and_clears_metadata` and the Windows suite |

Conditions: (1) the baseline commit is green natively on both macOS jobs **before** Batch 1 starts, so any later red is attributable; (2) each batch is its own commit with its own native run; (3) no change to `engine.rs`, `macos_recovery.rs`, Windows code, flags or documentation inside either batch; (4) every new test records the mutation that was used to prove it can fail.

## 16. Final acceptance matrix

Status legend: IMPL = implemented, native execution pending; OPEN = not implemented; DONE = evidence exists. Native = mandatory native macOS execution.

| ID | Invariant | Status | Acceptance test (summary) | Batch | Native |
|---|---|---|---|---|---|
| R1 | INV-5 | IMPL | corrupt `tx_id` and directory identity independently: no mutation | baseline | mandatory |
| R2 | INV-6/7 | OPEN (latent) | variants `[A stale, B]`, B quarantine on disk: resumed; stale pruned | 1 | mandatory |
| R3 | INV-12 | OPEN | 70-deep tree `Ok(false)` and no fd leak; 0555 dir cleared; foreign owner or immutable refused | 1 | mandatory |
| R4 | INV-11 | OPEN | orphan temp swept (`Removed`); unsafe temp kept; every write issues `F_FULLFSYNC` | 1 | mandatory |
| R6 | INV-6 | OPEN | ledger-bound removal; substitute untouched; digest kept when removal fails | 1 (completed in 2) | mandatory |
| T3 | INV-7 | OPEN | repeat cleanup stable; ledger consistent; retaken-name variant | 1 | mandatory |
| D1 | INV-9 | DONE (Intel native; CI on baseline) | production ditto abandoned with partial output; recovery fences before clear/reuse, stopped orphan is killed, rescan is empty, unrelated process preserved, non-ditto cwd refused with exact reason | 2 | native Intel pass; ARM64 native CI on baseline |
| D3 | INV-8/9 | DONE (Intel native; CI on baseline) | shared descriptor-bound routine; planted destinations refused; stage/backup crash before marker leaves unowned roots; partial-copy marker enables cleanup; digests match | 2 | native Intel pass; ARM64 native CI on baseline |
| D2 | INV-9 | DONE (Intel native; CI on baseline) | pathname-only control writes outside; production fd-bound copy does not | 2 (verify) | native Intel pass; ARM64 native CI on baseline |
| D4 | INV-8 | DONE (Intel native; CI on baseline) | descriptor `fcopyfile` preserves root mode, ACL and xattr on APFS | 2 (verify) | native Intel pass; ARM64 native CI on baseline |
| T1 | INV-9 | DONE (Intel native; CI on baseline) | fd-bound test fails when production `fchdir` is removed (mutation observed) | 2 (verify) | native Intel pass; ARM64 native CI on baseline |
| T2 | INV-8/9 | DONE (Intel native; CI on baseline) | real production ditto abandoned/stopped mid-copy; recovery fences, clears, recopies, verifies, and rolls back | 2 (verify) | native Intel pass; ARM64 native CI on baseline |
| RA-5 | INV-9 | DONE (Intel compile/test; CI on baseline) | unused `launched_at` and `generation` fields removed; unreaped `Child` still pins process-group leader identity | 2 | native Intel pass; ARM64 native CI on baseline |
| M3 and plan items N-H1..L3, NF-1..4, R3-x, R4-x, R5-x | INV-1..4,8,10 | IMPL | per plan | verification | mandatory |
| RB-1 | scope | **REOPENED** | F2-F8 and G implemented and accepted | F2-F8, G | mandatory |
| RB-2 | - | BASELINE DONE; final-hardening CI pending | baseline SHA `28400c4` has four-platform Rust CI plus DMG and Homebrew Cask green; current final-hardening commits still require their post-push CI | baseline | mandatory (CI) |

### Batch 2 final audit hardening addendum (2026-12-14)

The following independent-audit follow-ups were completed after the original Batch 2 commit `28400c434f6153bf7301f70a1e9ed6752c8b9100`:

| Finding | Status | Evidence |
|---|---|---|
| L-1 | DONE | Backup and restore source descriptors again use `open_private_root`; staging retains no-follow mounted-source validation. Regression tests reject group/other-writable sources for both backup and restore. |
| M-1 | DONE | Recovery integration uses the production ditto launcher, abandons a stopped real child after partial output, then observes fencing, root cleanup, recopy, verification, and rollback. |
| D3(e) | DONE | Stage and backup crash seams stop after exclusive `mkdirat` and before marker write; both roots remain unmarked and retry refuses the existing inode. |
| L-3 | DONE | Process cwd device and registered-root device are compared after conversion to `u32`; high-bit regression covers the intended narrowing. |
| L-5 | DONE | D1(a), D1(c), D3(b), D4, and T2 mutations were run; each corresponding test failed under the mutation and passed after restoration. |
| Comment placement / D1(c) diagnostic / D4 serialization / sleep fixture cleanup | DONE | Corrected the child-reap comment, asserted the exact fail-closed diagnostic, serialized D4 native tool use, and added kill-and-reap-on-drop for the `/bin/sleep 60` process. |

The same native recovery test process retains the OS parent relationship so it can `waitpid` and reap the deliberately abandoned child; this does not emulate launchd reparenting after an actual updater-helper process exits. Process-table inspection is a snapshot of current-UID visibility; unsupported or incomplete inspection fails closed, and a same-UID decoy `ditto` can still cause denial of service. These are recorded residual limitations, not acceptance failures.

CI on baseline `28400c434f6153bf7301f70a1e9ed6752c8b9100` passed: Rust CI runs [49238011857](https://github.com/valenticus/agent-usage-monitor/actions/runs/49238011857) and [49238009384](https://github.com/valenticus/agent-usage-monitor/actions/runs/49238009384), macOS DMG run [49238011947](https://github.com/valenticus/agent-usage-monitor/actions/runs/49238011947), and Homebrew Cask run [49238011980](https://github.com/valenticus/agent-usage-monitor/actions/runs/49238011980). All four were successful. They validate the baseline commit, not the later final-hardening commit.

### F2-F4 implementation addendum (2026-12-14, awaiting independent audit)

| Item | Status | Evidence |
|---|---|---|
| M3 (F1 acceptance matrix) | IMPLEMENTED; native Intel pass, CI on ARM64 for the existing scoped fixtures | exhaustive phase x caller x operation test `authorization_is_exhaustive_over_phase_caller_and_operation` (3 mutations killed); existing scoped fixtures ran natively on Intel and ARM64 CI at `3a2ab96` |
| F2 handoff | IMPLEMENTED, awaiting audit | `macos_handoff.rs`; 26 handoff tests; mutation table in the state document |
| F3 independent lifecycle | IMPLEMENTED, awaiting audit | real SIGKILLed helper process, session independence, duplicate helper and lock contention tests |
| F4 Homebrew precedence and authorization matrix | IMPLEMENTED, awaiting audit | production-constructor wiring tests; matrix in the state document |
| Ownership findings F-2..F-9 | **OPEN** | F-2 and F-4 gate F5; F-3 gates F6; F-5..F-9 per the state document; terminal cleanup of handoff files is F6 |
| Production activation | NOT DONE | no production caller of the handoff, flags off, `PRODUCTION_PUBLISHERS` empty, version 0.4.1, PR #33 Draft |

Homebrew ARM64 remains a mandatory acceptance gate; the run was cancelled four times by GitHub runner capacity ("job was not acquired by Runner of type hosted"), without executing a step.

### F2-F4 targeted acceptance remediation (2026-12-14, after verdict FAIL)

Three blocking questions answered in `docs/state/feat-v0.5.0-updater.md` ("F2-F4 targeted acceptance remediation"): (1) F-3: entry-point ownership table; no unprotected wired path; the open items are wiring that does not exist yet (helper entry, start-up gate, launch, terminal cleanup) and the F-4 typed-gate part, which stay gates before F6; (2) M3: the existing 80-decision test already uses an independent oracle table, kept as is, plan wording aligned; (3) ME: new regression test `homebrew_taking_over_immediately_before_run_install_blocks_the_install_step`, ME now killed. F-2..F-9 remain open with their gates. No head commit has a recorded green four-job Rust CI yet.

## 17. Implementation sequence

| Step | Content | Gate to leave the step |
|---|---|---|
| 0 | Owner approves this baseline (sections 12-16) and the section 11 scope change | Written approval; stale documents reconciled in the same commit or the next |
| 1 | **Owner** commits the F1 tree (named paths, no AI attribution) and pushes; no code change | `macos-intel` and `macos-arm64` green natively on that commit, plus both Windows jobs. Any native failure is fixed here, one cause at a time, before Batch 1 |
| 2 | **Batch 1** (R2, R3, R4, R6, T3) | New tests green natively on both architectures; all oracle tests unchanged and green |
| 3 | **Batch 2** (D1, D3, plus native verification of D2, D4, T1, T2, RA-5) | Same gate; orphan-fence test green on both architectures |
| 4 | Complete the M3 cross-product matrix from the plan; native Security.framework, universal-slice and Rosetta checks | All listed fixtures executed natively |
| 5 | Re-audit of F1 against this frozen baseline only: finding must cite an INV-ID | PASS or the findings are inside this list |
| 6 | Native Windows lab re-run of Installer and Portable scenarios from the current tree | Same scenarios as F9.4d and F9.5f pass |
| 7 | F2-F8: for each, first write its invariant list and acceptance tests, get approval, then implement | Each stage accepted before the next |
| 8 | G: owner decisions (publisher identity, anchors, signing and notarization, version bump), physical Intel and Apple Silicon QA, activation | Owner approval; flags enabled only by this separate change |

Waiting for your approval before any step. I did not start Batch 1, F2, or any commit.
