# Windows clean-machine QA: no Visual C++ Redistributable (v0.5.1 hotfix)

Context: WinGet validation of v0.5.0 failed (`Validation-Executable-Error`): both EXEs exited
with `0xC0000135` (`STATUS_DLL_NOT_FOUND`) because they imported `VCRUNTIME140.dll` and
`api-ms-win-crt-*` (dynamic CRT). The fix links the CRT statically (`+crt-static`,
`.cargo/config.toml`, `x86_64-pc-windows-msvc` only).

## Environment
Clean Windows 10/11 x64 VM or Windows Sandbox, never opened on a developer machine, with no
VC++ Redistributable (check *Apps*: no "Microsoft Visual C++ 2015-2022 Redistributable") and
no Visual Studio. Use a throwaway profile; never touch real settings or provider accounts.

## Steps
1. Static check (any machine): `dumpbin /dependents` on `agent-usage-monitor.exe` and
   `agent-usage-monitor-claude-bridge.exe` must list no `VCRUNTIME140*`, `MSVCP140*`,
   `api-ms-win-crt-*`, `ucrtbase.dll`. Only base-Windows DLLs may remain.
2. Portable: unzip, run `agent-usage-monitor.exe --demo`; the window and tray icon appear.
3. Installer: `AgentUsageMonitor-0.5.1-win-x64-setup.exe /VERYSILENT`, then run both EXEs
   from `%LOCALAPPDATA%\Programs\AgentUsageMonitor` (this is what Microsoft's validator does):
   `agent-usage-monitor-claude-bridge.exe < NUL` must exit `2` (invalid input), not `0xC0000135`.
4. Bridge: with the bridge opt-in enabled in an isolated profile, pipe a status-line JSON into
   the bridge and confirm the AUM window shows the values.
5. Uninstall via ARP; confirm nothing is left behind.
6. MSIX: `build-msix.ps1` guard passes; sideload on the clean VM, launch, bridge works.
7. Updater: install 0.5.0 (on a machine with the redistributable), update to 0.5.1 through
   the in-app updater; the signed manifest hashes cover the new EXE.

## Result log
Record each step as PASS / FAIL / NOT RUN with the VM image and date. A step that was not
executed on a real clean machine must stay NOT RUN.
