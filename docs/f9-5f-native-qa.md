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
