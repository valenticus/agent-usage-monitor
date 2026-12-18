# F9.5f Native QA — Windows Installer regression

Date: 2026-12-09 (Europe/Warsaw)
Branch: `feat/v0.5.0-updater`
Lab: existing isolated `C:\aumlab` / AUMLab identity with throw-away signing keys.
Builds: current-tree lab installers 0.5.0 and 0.5.1; no rebuild was needed for this run.

The requested Installer scenarios ran sequentially in the foreground, one scenario per PowerShell process. K1 synchronized on the actual Setup installation stage by waiting for `Dest filename:` in its Inno Setup log, then froze and killed the Setup process tree. The scenarios used only the AUMLab registry identity, folders and app processes. The real AUM MSIX was not controlled or modified.

| Scenario | Result | Summary |
|---|---|---|
| N1 | PASS | Full update to 0.5.1; no UAC; settings preserved; new app healthy. |
| L1 | PASS | Locked file caused rollback; old executable and install tree were byte-identical; old app restarted. |
| K1 | PASS | Setup was killed after its log confirmed file installation had begun; rollback restored the byte-identical 0.5.0 tree and restarted the old app. |
| K2 | PASS | Helper killed during Setup; subsequent app start recovered to a consistent 0.5.0 install with no helper left running. |
| B1 | PASS | New app killed before health report; rollback restored the byte-identical old install and restarted it. |
| H1 | PASS | Hung helper held the transaction; a second app start was refused; update completed to 0.5.1 after helper resumed. |
| X1 | PASS | Delayed app exit reached the bounded helper wait; update failed safely, leaving the byte-identical 0.5.0 install and live app. |
| I1 | PASS | Interactive Inno install, update and uninstall completed with real clicks; install reached 0.5.1 and uninstall removed the executable/key. |
| U1 | PASS | Interactive uninstall removed the program and uninstall key while preserving the user's settings. |
| P14 | PASS | Accepted by owner: 5/5 cases (read-only, missing marker, wrong marker version, modified EXE, junction); only manual release action was offered. Not repeated here. |

Portable scenarios were not repeated, as requested. Their earlier recorded results remain in the branch state. The initial N1 attempt after the PID-scoped harness change was inconclusive: its new path guard allowed only `C:\aumlab`, but the isolated Inno installation lives under `%LOCALAPPDATA%\Programs\AUMLab`. The guard was corrected to accept only the configured AUMLab program/root/extra paths, and the complete N1 scenario then passed. This was a harness issue; it did not touch the production installation.

| Additional coverage / limitation | Result | Notes |
|---|---|---|
| Portable P1–P14 | PASS | Previously completed targeted lab scenarios, including P8 4/4 after diagnosis, P13a/b/c, and accepted P14 5/5. Not repeated during this Installer regression. |
| Real full-disk behavior | NOT TESTED | P10 used an injected low-space measurement; no real disk was filled. |
| Physical removable/FAT/exFAT, UNC/network media | NOT TESTED | Gate behavior is covered by unit tests; media runtime was not exercised. |
| OneDrive files-on-demand hydration timing, antivirus interference | NOT TESTED | P13c used a OneDrive folder but did not force hydration; antivirus behavior was not measured. |
| Windows Store/MSIX runtime, macOS runtime | NOT TESTED | Outside this Installer lab run. |

After the scenarios, no AUMLab or helper process remained. The only matching `agent-usage-monitor.exe` process was the pre-existing production MSIX process under `C:\Program Files\WindowsApps`; it was left running and untouched. No product code was changed for this QA continuation, no workspace test was run, version 0.4.1 remains unchanged, and no commit, push, merge or release was made. `git diff --check` passed.

## P3-2 evidence review

This review inventories the records available on 2026-12-09. Owner-accepted scenario results are retained as results; where the final per-run output is absent, this is called out and is not replaced with a reconstructed log.

| Scenario | Accepted final result | Retained evidence and limits |
|---|---|---|
| P1 | PASS | Owner/state records a successful rerun after the phase assertion correction. `docs/qa/f9-5f/final-pass-partial.log` contains the earlier failing assertion runs, not the corrected successful run; the final per-run PASS output is missing. `portable-p1-04-ui.png` is a UI image, not a full-cycle log. |
| P1b | PASS | PASS entry in `final-pass-partial.log`; state describes running-bridge replacement and cleanup retry. |
| P2a / P2b / P2c | PASS | PASS entries in `final-pass-partial.log` for `waitingforexit`, `installing`, and `installed`, with recovery outcomes. |
| P3 | PASS | PASS entry in `final-pass-partial.log`; rollback/UI screenshot `portable-p3-reverted-updates-tab.png`. |
| P4 | PASS | PASS entry in `final-pass-partial.log`; `portable-p4-reverted-updates-tab.png`. |
| P5 | PASS | PASS entry in `final-pass-partial.log`. |
| P6 | PASS | PASS entry in `final-pass-partial.log`. |
| P7 | PASS | PASS entry in `final-pass-partial.log`; its scenario asserts foreign leftovers remain unchanged across restart. |
| P8 | PASS (4/4 after diagnosis) | State records four passes after the harness fix. The retained `final-pass-partial.log` has one earlier FAIL with an empty phase: its hook never fired, so the second start was never attempted. Successful rerun per-attempt output is not retained. The earlier record is inconclusive, not product failure evidence. |
| P9 | PASS | PASS entry in `final-pass-partial.log`. |
| P10 | PASS (injected) | PASS entry in `final-pass-partial.log`; low-space measurement was injected. Real full-disk behavior is NOT TESTED. |
| P11 | PASS | PASS entry in `final-pass-partial.log`; `portable-p11-unconfirmed-updates-tab.png`. |
| P12 | PASS | PASS entry in `final-pass-partial.log`. |
| P13a / P13b / P13c | PASS | Final run text `docs/qa/f9-5f/final-p13-p14.txt` and `final-p13[a-c]-*.png`; OneDrive files-on-demand hydration was not forced or timed. |
| P14 | PASS (5/5) | Corrected final run `docs/qa/f9-5f/final2-p14.txt`, `final2-p14-qa-results.json`, and five `final2-p14-*.png`. The older `final-p14-qa-results.json` records the superseded harness failure (`NO WINDOW`); it is not the final verdict. |
| Installer N1, L1, K1, K2, B1, H1, X1, I1, U1 | PASS | Scenario summaries are in this report and the accepted state entry. The raw foreground trace `C:\aumlab\trace.log` and single last-scenario `qa-results.json` exist only in the lab, outside the repository; they were not copied into the repo. K1's trace records Setup reaching the file-install stage before termination. The first N1 attempt was inconclusive due to a harness path guard and is superseded by the successful complete N1 run. |

### P1 phase assertion review

The P1 runner observes journal phases by polling. `waitingforexit`, `installing`, and `verified` may be shorter than a polling interval, so requiring every sampled phase made the assertion depend on observation timing. The corrected assertion still requires observed `downloading`, `installed`, and terminal `healthy`; separate checks verify version 0.5.1, both executable hashes and sizes against the package marker/stage, the single restarted process, the explicit bridge flag, preserved settings/user files, and transaction/sidecar cleanup. This makes removing `verified` and other transient observed phases reasonable for the polling assertion. It does not establish a separately retained raw log for the corrected P1 rerun; that evidence gap remains open above.

## N1 acceptance and final regression package

Independent audit result: **PASS WITH CONDITIONS; N1 accepted**. This is acceptance of N1 only; it does not accept F9.5 as a whole.

For unfinished Portable transactions, a verified rollback may restore only the authenticated original files after checking their recorded identity and hashes through the held target directory. If those checks fail, recovery stops without restoring or deleting unverified files and reports `Unconfirmed` through the existing Broken marker. The unfinished journal and transaction evidence remain authoritative, so another update is blocked until safe resolution; startup does not repeat helper hand-off, and AUM can launch to report the state. A failure before installation begins is journaled `Failed(Prepare)` when the state is known and unchanged.

Final regression package 1 (backup substitution, selected native recovery scenarios and evidence) is pending execution on a freshly built isolated AUMLab tree. No remaining Portable QA, Installer regression, or full workspace test is in scope.

### Package 1 execution (2026-12-09)

| Check | Result | Evidence / notes |
|---|---|---|
| EXE backup substitution before rollback | PASS | Focused Rust regression refuses restore, leaves the live new pair unchanged, and leaves substituted backup bytes in place. |
| Claude Bridge backup substitution before rollback | PASS | Same regression exercises the bridge backup independently. |
| Targeted test / static checks | PASS | Backup substitution test 1/1; `cargo clippy -p agent-usage-monitor-ui --all-targets --locked -- -D warnings`; `cargo fmt --all --check`; `git diff --check`. |
| AUMLab current-tree Portable builds 0.5.0 and 0.5.1 | PASS | Isolated `New-LabBuild.ps1 -PortableOnly`; source copies were made from the current worktree. The repository and production version remain 0.4.1. |
| P2a helper interruption at WaitingForExit | PASS after lab configuration fix | The first attempt did not offer Update because the lab build embedded `relpub` as the root anchor. The corrected build used `rootpub`; P2a then killed the helper at `WaitingForExit`, and restart recovery rolled back to byte-identical 0.5.0, closed the journal as RolledBack, relaunched AUM, and left no helper. |
| Trust revocation in WaitingForExit / Installing; missing staged ZIP; P2b/P2c; P3 health timeout/rollback; missing/corrupt unfinished sidecar; two sequential N1 restarts | NOT TESTED | This diagnostic authorized a single P2a rerun only. |

### P2a offer diagnosis

The prior build invocation selected `relpub` from `C:\aumlab\pub.txt` for `-RootPublicKeyHex`. The embedded anchor consequently had key ID `ea4ed7a64667c803`, which is the release key ID. The `key-status.json.sig` signer ID is `f237d25fc8d35f82` (the root key ID), so the first build could not find a trusted root for that signature: `verify_key_status` returns `TrustError::UnknownSigner`, `check_for_update` returns a trust error, and the UI receives no offer. The release manifest signature correctly uses the release key.

The lab build was corrected to pass `rootpub`; the build script now documents that parameter. The corrected embedded root ID matches the key-status signer. Lab-only update switches and both adapter-ready switches are true. The corrected P2a UI identified `GitHub Portable`; the 0.5.0 marker and executable hashes matched, the 0.5.1 Portable manifest/package matched its SHA-256, and the offer downloaded and verified. No product defect was found. Evidence and IDs are in `n1-final-package-1/p2a-root-diagnosis.json`; the corrected P2a raw log and result are saved alongside it.

Raw first-attempt and corrected P2a console logs and result JSON are in `docs/qa/f9-5f/n1-final-package-1/`; the integrity JSON records SHA-256 and sizes for the isolated stages, ZIPs, and the restored 0.5.0 Portable installation. The remaining selected scenarios are NOT TESTED. No Installer regression, remaining Portable QA, or workspace test was run.

### Continuation on the corrected lab build (2026-12-09)

| Scenario | Result | Evidence |
|---|---|---|
| P2b — helper interrupted during Installing | PASS | Restart recovery restored byte-identical 0.5.0, journal reached RolledBack, AUM restarted, no helper remained; the next start cleaned the transaction and sidecar. |
| P2c — helper interrupted during Installed | PASS | Startup completed the verified 0.5.1 install as Healthy, AUM started, no helper remained; a second start completed cleanup. |
| P3 — no health report | PASS | New process was killed before health; rollback restored byte-identical 0.5.0, the old app ran, and UI reported the rollback. |
| N1 trust revocation in WaitingForExit | FAIL — ineffective injection | The harness changed and re-signed only the live feed. `CoreTrust` rechecks the signed manifest/status bundle stored beside the staged ZIP, so the helper still verified the original staged trust documents and completed Healthy. The test did not inject the revocation into the data actually rechecked; this is a harness defect, not evidence of a product failure or a passing trust test. Stopped at this first FAIL; no rerun. |
| Trust revocation in Installing; missing staged ZIP; sidecar absent/corrupt; two restarts after a failed N1 recovery | NOT TESTED | Stopped after the ineffective WaitingForExit injection. |

Raw logs/results for P2b, P2c, P3, and the ineffective trust attempt are saved under `docs/qa/f9-5f/n1-final-package-1/`. SHA-256 comparison evidence is in `p2a-root-fixed-integrity.json`; post-attempt installed hashes are in `after-trust-waiting-fail-integrity.json`. The last attempt completed Healthy at 0.5.1 and left its files intact; AUMLab processes were stopped afterwards.

### Selected N1 continuation (2026-12-09)

| Scenario | Result | Evidence / notes |
|---|---|---|
| Trust revocation at WaitingForExit | NOT TESTED — QA harness failed before injection | The updated harness re-signed the live and staged trust documents, but looked for `*.zip` in staging. The authoritative journal's staged artifact name is extensionless (`staged-windows_portable-…`), so the hook threw before copying the newly signed documents. The helper trace contains `authorized` from the AUM process PID; it contains no helper PID refusal and no `KeyRevoked`. Therefore no authorization denial is claimed. |
| Trust revocation during Installing | NOT TESTED | Stopped after the WaitingForExit harness failure. |
| Missing staged ZIP during Installing | NOT TESTED | Stopped after the WaitingForExit harness failure. |
| Missing/corrupt sidecar | NOT TESTED | Stopped after the WaitingForExit harness failure. |
| Two consecutive starts after N1 | NOT TESTED | The trust-refusal path was not reached; no restart-loop result is claimed. |
| Installation integrity after the harness abort | PASS for observed unchanged baseline | The journal remained `waiting_for_exit`; the extensionless staged artifact and signed siblings were inventoried with SHA-256. The installed 0.5.0 Portable files matched their marker. Lab AUM/helper processes were stopped by their verified AUMLab paths; no production process was targeted. |

The raw harness output, auth trace, and structured SHA-256/state inventory are retained as `n1-trust-waiting-harness-fail.log`, `n1-trust-waiting-auth-trace.log`, and `n1-trust-waiting-harness-fail-evidence.json` under `docs/qa/f9-5f/n1-final-package-1/`. This is a second harness failure, now localized to the extension filter; it is not product-failure evidence. No remaining scenario was run after it. P2a/P2b/P2c/P3 were not repeated in this continuation. No full workspace test or Installer regression was run.

### Superseded and incomplete records

- `final-pass-partial.log` is explicitly a partial run: it contains P1 assertion failures and the inconclusive P8 hook miss. These are not presented as final product FAILs; later accepted outcomes are kept separate in the table.
- `final-p14-qa-results.json` is the failed pre-fix P14 run. `final2-p14-qa-results.json` is the later, PID-scoped final run and supersedes it.
- `ui-results.txt` contains earlier UI harness failures as well as later passes; it is not the P1-P14 final scenario record.
- P1 and P8 successful final per-attempt raw logs, and the Installer raw trace inside the repository, are absent. No missing records were generated for this review.

### Selected N1 residual native QA completion (2026-12-09)

The extension-based staging lookup was replaced with `Journal-StagedPackage`, which reads only `update-journal.json.staged`, validates the Portable transaction-name component, and resolves that exact file under the update staging directory. Trust injection copies all four signed documents beside that exact name; missing-package QA deletes only that exact staged package. No wildcard ZIP lookup remains in these N1 paths.

Static audit of the residual N1 scenarios:

| Concern | Static result |
|---|---|
| Paths and filenames | Injected/deleted staged paths derive from the validated journal component and fixed staging directory. Sidecar mutation is scoped to the transaction `target-*.json`; recovery markers are inspected by pattern only. |
| Signed-document sources | `CoreTrust` reads `.manifest`, `.manifest.sig`, `.status`, and `.status.sig` beside the staged package. The harness re-signs a newer status and matching manifest, rotates the old release key out of `release_keys`, adds it to `revoked_key_ids`, and copies all four fresh documents to the staged bundle. |
| Trust revocation | The status uses a fresh ephemeral release key signed by the root; the old release-signed manifest remains bound to the newer status, so the helper reaches `KeyRevoked`. No assertion or crypto check was weakened. |
| Journal phase synchronization | Hooks are keyed to observed journal phases. `WaitingForExit` holds the AUM UI thread; Installing probes wait for a live/backup split before mutation or helper termination. |
| Staged-package deletion | The scenario resolves `journal.staged`, requires that exact file to exist, deletes only it, and checks absence before recovery. |
| Sidecar damage | Separate missing and malformed paths mutate only the sidecar after helper termination; assertions require the journal and mixed install tree to remain unchanged and an Unconfirmed marker to be written. |
| Repeated starts | Failure/recovery scenarios assert the first post-outcome AUM start and a second start, stable journal phase and install tree, and no helper loop. |

Before final native execution, the PowerShell parser accepted `ScenariosPortable.ps1`, `Run-NativeQa.ps1`, and `Lab.ps1`. A separate temporary-file injection check verified the ephemeral-key rotation, regenerated signatures, and four exact-name staged sidecars without starting AUM or a helper. Initial attempts exposed harness defects (wildcard staging lookup, contradictory revocation status, then an empty active-key set); they were corrected without changing product or crypto checks. Details and superseded failures are in `n1-trust-injection-diagnostics.json` and the earlier `n1-trust-waiting-harness-fail*` evidence.

| Residual scenario | Final result | Evidence |
|---|---|---|
| Trust revocation at WaitingForExit | PASS | Helper PID trace records `KeyRevoked`; journal closes Failed; Portable files remain byte-identical; AUM starts twice and no helper loop remains. `n1-trust-waiting-pass*`. |
| Trust revocation during Installing | PASS | Revocation occurs after the live/backup split; recovery restores byte-identical 0.5.0; second start is stable. `n1-trust-installing-pass*`. |
| Exact staged package missing during Installing | PASS | Only the journal-named extensionless package is deleted; recovery rolls back to byte-identical 0.5.0; second start is stable. `n1-staged-missing-pass*`. |
| Missing sidecar | PASS | Journal remains Installing, files are untouched, recovery is Unconfirmed, UI blocks Update, and second start creates no helper. `n1-sidecar-missing-pass*`. |
| Corrupt sidecar | PASS | Same fail-closed assertions as missing sidecar; evidence includes the corrupt sidecar and backup bridge hashes. `n1-sidecar-corrupt-pass*`, `n1-sidecar-corrupt-integrity.json`. |

All native scenarios ran sequentially in AUMLab; execution stopped on initial harness failures and resumed only after static and isolated injection checks passed. AUMLab processes were stopped by verified lab paths; final process inventory is zero. P2a/P2b/P2c/P3, full workspace tests, product rebuild, and Installer regression were not run. Production code, UI, version, and invariants were not changed. F9.5 still awaits remaining independent audit/owner acceptance; F9.6 is not started. No commit, push, merge, or release.
