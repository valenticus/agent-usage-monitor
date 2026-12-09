
### F9.5f final native regression — second package (2026-12-09)

P1 and P5 were accepted by the owner before this continuation and were not rerun. Static review covered the selected Portable harness paths, exact journal-named staged artifacts, signed-document sources and trust rechecks, journal phase hooks, staged cleanup, sidecar corruption handling, restart checks, P7 assertions, and P13 path/canonicalization assertions. Existing AUMLab 0.5.0/0.5.1 builds were used; no rebuild was needed.

The harness now validates the lab executable path by PID and restricts window selection/UIA queries to that PID and HWND. It uses UIA Invoke/Selection patterns when exposed; Slint does not expose them on these controls, so the fallback activates the validated HWND, confirms it owns the foreground, then clicks only the UIA element bounds. The selector avoids Unicode string literals for Windows PowerShell 5.1 compatibility, waits for the first Settings render and verifies Updates/Distribution content. The P13 sidecar reader explicitly decodes UTF-8. A lab-only 2000 ms helper-point pause makes the WaitingForExit sidecar observation deterministic. Windows PowerShell 5.1 parser, focused opener, and UTF-8 canonicalization checks passed. Assertions and cryptographic checks were not changed or weakened.

| Scenario | Result | Summary |
|---|---|---|
| P1 | PASS — accepted earlier; not rerun | Full Portable update 0.5.0→0.5.1, marker/payload integrity and `--enable-claude-bridge` propagation remain as recorded in `p1-raw.log`. |
| P5 | PASS — accepted earlier; not rerun | Staged substitution was rejected and rollback preserved the byte-identical 0.5.0 tree, as recorded in `p5-raw.log`. |
| P7 | PASS | Transaction refused with `Unconfirmed`; marker and executable remained 0.5.0; foreign leftovers retained the same SHA-256 before/after and after restart; app started again. |
| P13a — Cyrillic path | PASS | UTF-8 sidecar canonicalized to the actual Cyrillic folder; update reached Healthy, payload marker/hashes matched 0.5.1, extras survived, and `_aum-update` was removed. |
| P13b — long path | PASS | Canonical sidecar matched; executable path 244 chars (<260), transaction executable path 293 chars (≥260); update reached Healthy with verified payload/extras and cleanup. |
| P13c — OneDrive | PASS WITH CONDITIONS | Update reached Healthy; `_aum-update/<tx>/old` remained after the initial 30 second cleanup wait. The original FAIL is retained; a diagnostic run preserved journal, sidecar and leftover hashes, then confirmed deferred cleanup after restart. Exact delay cause remains unknown. |

Raw logs, P7 foreign SHA-256, P13 payload SHA-256, OneDrive cleanup leftovers, opener/canonicalization probes, and structured results are retained under `docs/qa/f9-5f/n1-final-package-2/`. P13c was accepted by the owner with conditions: the update reached Healthy, the initial 30-second cleanup assertion failed, deferred cleanup after restart was confirmed, and the exact delay cause remains undetermined. Thus package 2 is **PASS WITH CONDITIONS**; its original FAIL log and assertions remain preserved. P2a/P2b/P2c/P3 were not repeated; no Installer regression or workspace test was run. System-level cleanup error diagnosis is tracked for F9.8. Production code/UI/architecture/version/invariants were not changed. F9.6 was not started; no commit, push, merge or release was made.

### P13c targeted diagnosis (2026-12-09; no rerun)

The retained OneDrive run reached `Healthy` at 53.72 seconds. The 30-second post-health assertion then failed with `_aum-update/<tx>/old` still containing the old bridge, app EXE and marker. Transaction `2538312350dddc1f9fcc2250022d79e6` remained authoritative in the terminal `healthy` journal; target sidecar `target-2538312350dddc1f9fcc2250022d79e6.json` remained present with SHA-256 `82c8be6616100aa015eecadf73997794cc52dfc8734a822092183a5ac0172a54`, bound to `\\?\C:\Users\fetis\OneDrive\AUMLab-QA-temp\AUM Portable`.

Before the next AUM launch, Restart Manager reported no lock owners for any old file, and exclusive-read probes succeeded. OneDrive.exe was running. All three old files had `Archive, ReparsePoint` attributes; `fsutil reparsepoint query` reported tag `0x9000601a` (Microsoft/Directory). Their hashes matched the post-install inventory. Thus this was not evidence of a live process holding the files open; the files were OneDrive reparse entries. The exact native deletion error is not exposed by the current best-effort cleanup path, so no NTSTATUS is claimed.

One subsequent launch of the same lab AUM completed startup with the same `healthy` journal, sidecar and old entries still present in the captured result (`p13c-next-start.json`, `CleanupCompletedOnNextStart=false`). A later read-only inspection found `_aum-update` absent, indicating cleanup completed after that capture during the same launch/stop window; this means the next-start retry eventually succeeded, but not before the startup check's bounded observation. No manual cleanup occurred. Per owner acceptance, P13c is accepted with conditions: update Healthy; initial 30-second assertion not met; deferred cleanup after restart confirmed; exact delay cause not determined. Track diagnosis of native cleanup errors and delay in F9.8. No timeout was raised.


Static preflight review: `startup::recover_at_start` retries cleanup for terminal journals; `portable_adapter::cleanup` keeps the sidecar while `cleanup_pending` is true. The same transaction is excluded from `has_foreign_leftovers`, but `PortableOps::create_backup` refuses to proceed if `_aum-update` contains any entry (`leftovers of an earlier update are still there`). Therefore a pending same-transaction cleanup can block a subsequent update until cleanup succeeds; after the later observed removal, that specific blocker was gone. No new update was run. Evidence includes `p13c-diagnostic-run.log`, lock snapshots before/after, next-start result, OneDrive tag output, and the earlier transaction/sidecar snapshots in this directory.

### F9.5f final native regression — third package (2026-12-09)

The harness was statically checked with Windows PowerShell 5.1. Before the run, K1 was corrected to fail closed: if its Setup-log `Dest filename:` marker or isolated Setup process is absent, it stops without injecting the fault. It does not change a product assertion. Fresh lab-only AUMLab 0.5.0/0.5.1 EXEs and Inno installers were built from the current working tree using the existing ephemeral lab trust and disposable work/target directories; production tree, UI, version and invariants were untouched. Initial stale lab artifacts produced an N1 assertion mismatch and were preserved as `n1-stale-artifacts-fail.log`, `n1-results.json` and `n1-trace.log`; no assertion was weakened. The run was repeated once with current artifacts.

| Scenario | Result | Summary |
|---|---|---|
| Installer N1 | PASS | Full 0.5.0→0.5.1 update reached Healthy; signed offer, Setup window, installed executable SHA-256, automatic relaunch and preserved settings all passed. |
| L1 | PASS | Locked bridge file caused rollback; install folder and EXE were byte-identical to 0.5.0; old AUM relaunched; no UAC. |
| K1 | PASS | Setup log showed `Dest filename:` before Setup process tree was frozen and terminated; rollback restored byte-identical 0.5.0 and relaunched old AUM. |

Raw per-run stdout, structured results, trace, K1 Setup log and SHA-256 inventories are in `docs/qa/f9-5f/n1-final-package-3/`. Captured `.log` and `.txt` evidence is exempted from Git whitespace checks only so original tool output remains byte-for-byte intact. A credential and personal-data scan found no private-key/secret/token fields or human email addresses in retained QA text. Scenarios ran in separate foreground PowerShell processes. Portable cases were not repeated; no full workspace test, Installer suite beyond N1/L1/K1, or F9.6 work was run. No commit, push, merge or release was made.
