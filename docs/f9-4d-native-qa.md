# F9.4d: native QA of the Windows installer updater

Date of the run: 2026-12-08. Machine: one Windows 11 desktop (build 26300, Ukrainian
system language, the AUM interface forced to English through the planted settings),
interactive session, one display. Nothing here is a CI result: CI cannot do any of it.

## What was run (and what it is not)

The updater cannot be driven with the shipped binary: production anchors are empty, the
two production switches are off, version is 0.4.1, and the core forbids test keys in a
non-test build. So the QA runs a **lab build**: a disposable *copy* of the tracked tree,
patched by `packaging/windows/tests/native-qa/New-LabBuild.ps1` (every patch is asserted,
drift fails the build), compiled in release mode, with the **real** installer script
compiled by the **real** Inno Setup 6.7.3.

| Changed in the copy only | How |
| --- | --- |
| Identity | mutexes, Inno AppId and uninstall key, migration key, Run value, Start-menu shortcut, AppUserModelID, data folder (`AUM-Lab`), install folder (`...\Programs\AUMLab`), installer name: all `AUMLab`. The real AUM (here the Store/MSIX build, running during the whole QA) was never touched; processes are stopped only by image path. |
| Versions | 0.5.0 and 0.5.1 (two real executables, so the health check compares different binaries). |
| Trust | one **throw-away** root key and one release key generated for this run (kept outside the repository, deleted with the lab), anchors on the `test` channel: a lab document cannot verify in a production build and the other way round. Key status, manifest, signatures, rollback floor, SHA-256 and channel checks all run **unchanged** in the application. No production key exists or was generated. |
| Transport | the one-hop transport answers from a local folder (`AUM_LAB_DIR`), optionally slowed (`AUM_LAB_KBPS`) so every state of a download is visible. TLS and WinHTTP were therefore **not** exercised. |
| Switches | `APP_UPDATES_ENABLED` and `WINDOWS_ADAPTER_READY` on, so the real adapter runs. |

The repository keeps `APP_UPDATES_ENABLED=false`, `WINDOWS_ADAPTER_READY=false`, empty
production anchors and version 0.4.1 (the lab never writes into the repository).

The runner (`Run-NativeQa.ps1`, `Scenarios.ps1`, `Lab.ps1`) uses Windows PowerShell 5.1: the click on
**Update** is a real mouse click on the real Settings window (the Slint buttons expose no
Invoke pattern, so the harness clicks the centre of the element found through UI
Automation); faults are injected from outside. UI Automation runs in short child processes
(`Lab-Ui.ps1`) because in-process UIA calls crash the runner when the application exits
mid-update. Interactive wizards are driven by `Wizard-Step.ps1`. The lab folder is
`C:\aumlab` (outside the repository). Reproduce: build both versions with
`New-LabBuild.ps1`, then `Run-NativeQa.ps1 -Scenarios n1,l1,k1,k2,b1,h1,x1,i1,u1`.

## Results

PASS = observed on this machine. NOT TESTED = not done here, with the reason.

### 3. Full cycle (scenario N1, one run, 19 to 20 s with a 9 s throttled download)

| Step | Result | Evidence |
| --- | --- | --- |
| Detection of the new version from signed documents | PASS | About "A new version is available: v0.5.0 → v0.5.1" and the **Update** button; verification is the application's own code against the lab anchor |
| Notification (toast, tray item) | NOT TESTED | a visible banner cannot be asserted by this harness; `update-notified.json` was written, nothing more is claimed |
| One click on "Update" | PASS | one mouse click; no further confirmation until the end |
| Download and verification | PASS | `Downloading 9 % … 93 %`, journal `downloading → verified` |
| Backup | PASS | journal carries `backup … complete` (seen in the X1 journal); restored byte-for-byte in L1, K1, K2, B1 |
| Application exit | PASS | old process gone before Setup starts, nothing holds the mutex |
| Visible Setup progress | PASS | exactly one window class `TWizardForm` (496 x 221, progress bar), screenshot `04-inno-setup-progress.png` |
| Automatic start of the new version | PASS | new process, executable byte-identical to the 0.5.1 stage file |
| Health check | PASS | journal `installed → healthy` about 5.5 s after Setup |
| Settings preserved | PASS | planted non-default values (`warning_threshold` 37, language, update choice) intact |
| No UAC | PASS | `consent.exe` polled about every 150 ms during every cycle: never seen. Sampling, not a proof of absence |
| No extra dialog | PASS (limited) | the Updates window showed only the states listed below and the only Setup window class seen was `TWizardForm`; a general enumeration of every top-level window during the run was not made |

### 4. Rollback and recovery (every scenario starts from a fresh install of 0.5.0)

| Scenario | Result | Observed |
| --- | --- | --- |
| L1 locked file (the bridge EXE opened without delete sharing) | PASS | Setup failed, journal `rolledback`; version 0.5.0, **whole install folder byte-identical**, old version started again; 25 s |
| K1 Setup interrupted (process tree killed 0.9 s after its window appeared) | PASS | `installing → rollingback → rolledback`; folder byte-identical; old version started again; 22 s |
| K2 helper killed while Setup runs, then the application started again | PASS | after the crash: 0.5.0 files, phase `installing`, no application; the next start performed the recovery: `rolledback`, folder byte-identical, application running, no helper left. (A first run killed the helper 0.7 s too late, in the health wait; the transaction then ended `healthy` by itself, which is the F9.4c design. The kill was moved to the instant the Setup window appears.) |
| H1 helper hangs (process suspended) | PASS | the hung helper keeps the transaction; a second start of the application is **refused** (no second instance); after the helper resumes the update completes (0.5.1, `healthy`). Note: the suspend landed at the `waitingforexit → installing` transition, so the hang itself was short-lived in the file state; the refusal was observed while the helper was suspended |
| X1 the application does not exit after the hand-over (UI thread frozen, the process stays alive, its worker runs) | PASS | helper waited its bounded 60 s (journal `waitingforexit` for 60 s), then `failed` (`prepare`), Setup never started next to the application, files byte-identical, verdict recorded as shown (`update-reported.json`); nothing waits forever. See finding F-1 |
| B1 the new version never reports health (killed right after it starts) | PASS | `installed → rollingback → rolledback`; folder byte-identical; old version started again; 22 s |
| Restart after an interruption | PASS | covered by K2 |

### 5. Interactive installer, update, uninstall (real wizard, real clicks)

| Scenario | Result | Observed |
| --- | --- | --- |
| I1 interactive install of 0.5.0 | PASS | language dialog, license page with "Accept and install", progress page; no UAC; settings kept |
| I1 interactive update to 0.5.1 (application stopped) | PASS | same pages; version 0.5.1 |
| U1 interactive uninstall | PASS | confirmation dialog, progress, the question "also delete saved data?" (answered **No**: settings kept; an earlier run answered Yes and the data folder was removed, as intended), success dialog; uninstall key and executable gone |
| Uninstall guard | PASS | `Test-UninstallGuard.ps1`: 19 non-interactive and, with `-Interactive`, 29 of 29 checks |
| Silent install, upgrade, same version, locked file, held mutex (CI test, with the real stage files) | PASS | `Test-SilentUpdate.ps1` |

### 6. GUI states, dialogs, screenshots

Screenshots (window rectangle only, 10 px edge cropped) are in `docs/qa/f9-4d/`.

| Item | Result |
| --- | --- |
| Settings, Updates tab: available, `Downloading n %` with the real progress bar and **Cancel**, `Preparing the installation…`, `Installing…` | PASS (`01`, `02`, `03`) |
| Inno Setup window and the interactive wizard pages | PASS (`04`, `05`, `06`, `07`) |
| `Restarting` | NOT TESTED: shown for a fraction of a second before the process exits |
| `Reverted` and `Unconfirmed` as text in the interface | NOT TESTED natively: after a rollback the old version is started by the helper, and the one-time report at the next start was not read; the logic is covered by the integration tests (`p2_*`) and the journal and `update-reported.json` were checked here |
| Tray menu item and toast banner | NOT TESTED |
| Screen reader, high contrast | NOT TESTED |
| 125, 150, 200 % scaling of the Setup window and the Settings window | NOT TESTED (one display at one scale) |

### Not covered at all

Defender, SmartScreen and other antivirus locks; OneDrive-redirected `%APPDATA%`;
non-ASCII user names and long paths; real power loss; Setup in languages other than
Ukrainian; the real GitHub transport (TLS, redirect, proxy); real signing keys (empty by
design); the MSIX build; macOS. `is_ready` stays false until the owner decides.

## Findings

* **F-1 (P3): FIXED in the follow-up below, native X1 repeated.** Original text: in X1 the application
  asks to exit through `slint::quit_event_loop` while its UI thread cannot process it.
  When the thread is released after the helper has already given up, the queued quit is
  executed (seen in the first X1 run: no lab process was left) and nothing relaunches the
  application until the next start. A late quit after an abandoned update is the
  consequence. Suggested fix, not done because it touches the application wiring of
  F9.4c and the owner asked for QA only: make the exit request conditional (an
  `AtomicBool` cleared by the adapter when it reports `Reverted` or `Unconfirmed`, checked
  inside the event-loop closure). The final X1 run did not re-check the process after
  releasing the thread.
* **F-2 (harness).** In-process UI Automation crashes Windows PowerShell when the target exits
  during the call; solved by child processes. `GetClassNameW` needs `CharSet.Unicode`.
  Not product defects.

## Follow-up after acceptance (F-1, button geometry, native UI QA)

Same lab, rebuilt from the tree that contains the fixes (0.5.0 and 0.5.1). Scripts:
`Run-NativeQa.ps1 -Scenarios x1` and the new `Run-UiQa.ps1 -Scenarios themes,toast,reverted`.

### F-1 fix (P3): a late quit cannot close AUM after the helper gave up

The exit request is now an `ExitRequest` bound to one transaction (`adapter.rs`). The adapter
hands it out at the hand-over and cancels it itself when the wait fails. The closure that the
UI queues onto the event loop re-checks `still_wanted()` **on the UI thread at execution
time**: it is void when it was cancelled, when the journal is unreadable, belongs to another
transaction or is in `Failed`/`RolledBack`/any phase before `WaitingForExit`. Only
`WaitingForExit`, `Installing`, `Installed`, `RollingBack` and `Healthy` still want the exit
(the race protection of F9.4c is unchanged: a healthy hand-over still ends the process).
After `Healthy` the request is unconditional. Tests (deterministic, no timing):
`f1_an_exit_request_is_void_for_every_outcome_that_is_not_a_success`,
`f1_an_exit_request_belongs_to_one_transaction_and_to_the_live_phases`, plus assertions in the
three `p2_*` tests (exit not honoured, helper died mid Setup, normal exit still wanted).

**Native X1 repeated: PASS.** UI thread frozen right after the click (the process cannot exit),
helper waited 61 s, journal `waitingforexit` -> `failed(prepare)`, whole install folder
byte-identical, verdict recorded. After the UI thread was released (78.9 s) the same process
(14020) was **still alive 8 s later**, exactly one application process, version 0.5.0, UI
answering and showing "The update could not be installed. The previous version was restored
and is unchanged." with **Try again** and **Open release**. The late quit was void.

### Updates tab buttons

The row is a `HorizontalLayout` whose width is divided equally among the visible buttons
(`update-button-row.button-width`); a single button takes the whole row. Height 32, text and paddings are unchanged. Final design (owner, after
review of the three themes): the grey-blue accent fill of **Update** / **Try again** is removed, all
update buttons use the standard AUM button style and theme tokens (`button-bg`, `input-border`,
`text-primary`); `primary: true` is no longer used (the source guard asserts its absence). Test
`update_actions_have_equal_widths_and_fill_the_row`: 4 languages x 3 themes x all 20 preview
states, button height 32, equal widths, row filled (sum plus gaps = width of the row).
Natively checked in the lab in the three themes (screenshots 10 to 16): Update and Open release
have equal width, Try again and Open release too.

### Native UI QA

| Item | Result | Evidence |
| --- | --- | --- |
| Real notification about an available update | PASS | a real system banner "AUM update available / New version v0.5.1. Open Settings, Updates." appeared above the tray after the automatic check (`08`, re-taken after F-3; cropped to the banner only; the full screen frames are private and not stored) |
| Tray menu item | PASS | context menu (WM_CONTEXTMENU to the tray window) shows **Update available v0.5.1** between Settings and Exit (`09`) |
| Tray item opens the update | PASS | a real click on the item opened Settings on the **Updates** tab |
| Visible installation progress | PASS | `Downloading 39% (3.2 of 8.3 MB)` with **Cancel**, three themes (`13`, `14`, `15`); Setup window as in N1 |
| Reverted (interface text after a rollback) | PASS | lab lock scenario: after `rolled_back` the old version restarts and shows "The update could not be installed. The previous version was restored and is unchanged." with Try again / Open release (`16`) |
| Accessibility after a failed update | PASS (UI Automation only) | the window and its buttons/texts are reachable through UI Automation after a failure (X1 and the rollback above); the buttons stay named and enabled. A real screen reader was **not** used |
| Updates tab after the button fix, three themes | PASS | `10`, `11`, `12` (available), `13` to `15` (downloading) |
| `Restarting` as live text | NOT TESTED | shown for a fraction of a second before the process exits; covered by the QA preview states and tests |
| `Unconfirmed` as live text | NOT TESTED natively | needs a rollback that cannot be verified; covered by the `p2_*` integration tests and the preview states |

Screenshots: `docs/qa/f9-4d-followup/`.

* **F-3 (P3): FIXED.** The banner text pointed to "About" although the update controls are on the
  **Updates** tab. The four texts (`update_ui.rs`, `toast_body`) now name the Updates tab:
  uk "розділ «Оновлення»", en "Open Settings, Updates.", pl "sekcja „Aktualizacje”",
  ru "раздел «Обновления»". Seen natively in the real banner (`08`).

### Still NOT TESTED (for F9.8 and the relevant stages)

Screen reader and high contrast; 125/150/200 % scaling; keyboard-only operation of the Updates
tab; live `Restarting` and `Unconfirmed`; Defender/SmartScreen; OneDrive and non-ASCII
profiles; power loss; Setup in other languages; real GitHub transport (TLS, redirect, proxy);
real signing keys; MSIX; macOS. The toast depends on the user's Focus assist/notification
settings and was observed on one machine.

## Regression test hardened (item 1)

`WaitPolicy` now carries a `WaitClock`; production uses the real clock (the production
timeout is unchanged: helper exit wait plus 30 s). The hang test
`p2_a_helper_that_hangs_cannot_keep_restarting_forever` runs on a virtual clock that moves only when the
wait pauses: it asserts the exact bound (90 s configured, 360 polls of 250 ms, never one
poll more) and that the transaction stays active, with no dependence on runner speed.
