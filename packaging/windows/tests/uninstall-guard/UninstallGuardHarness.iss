; Regression harness for the AUM uninstaller's single-instance guard.
;
; This is never a product installer. It installs one text file into a test
; directory and creates no uninstall registry key, shortcut, Run value or data
; folder. It uses its own AppId and its own mutex name, never AUM's, so it
; cannot interact with an installed AUM (Inno or Microsoft Store).
; Built and driven by Test-UninstallGuard.ps1, which passes:
;   Variant      legacy | affected | fixed
;   TestAppId    unique AppId for the run (with the leading "{{")
;   AppMutexName unique Local\ mutex name for the run
;   TestDir      install directory (under the run's temp folder)
;   PayloadFile  file to install
;   GuardFile    guard functions extracted from AgentUsageMonitor.iss
;   OutputDir, OutputName
;   SimulateStartInGap (optional, fixed only): open the mutex right after the
;                usAppMutexCheck release, like an AUM start in that window.
;
; legacy   = v0.1.0-v0.2.0 shape: AppMutex set, no [Code]. Writes the
;            utMutexCheck record that later installs keep (append log).
; affected = guard code of a released script used as v0.3.0/v0.4.0 do: only
;            InitializeUninstall, no step hook, no release.
; fixed    = guard code of the working tree, wired like the production script.

#ifndef Variant
  #error Define Variant=legacy, affected or fixed.
#endif

[Setup]
AppId={#TestAppId}
AppName=AUM uninstall guard test
AppVersion=1.0.0-{#Variant}
DefaultDirName={#TestDir}
UsePreviousAppDir=no
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
DisableFinishedPage=yes
DisableWelcomePage=yes
CreateUninstallRegKey=no
PrivilegesRequired=lowest
CloseApplications=no
RestartApplications=no
OutputDir={#OutputDir}
OutputBaseFilename={#OutputName}
Compression=lzma2/fast
#if Variant == "legacy"
AppMutex={#AppMutexName}
#endif

[Files]
Source: "{#PayloadFile}"; DestDir: "{app}"

#if Variant != "legacy"
[CustomMessages]
MutexFailure=TEST MutexFailure %1
RunningBlocker=TEST RunningBlocker
RunningStillBlocked=TEST RunningStillBlocked
UninstallRunningWait=TEST UninstallRunningWait
UninstallStillBlocked=TEST UninstallStillBlocked
UninstallRunningBlocker=TEST UninstallRunningBlocker
UninstallMutexFailure=TEST UninstallMutexFailure

[Code]
function GetLastError(): LongWord;
  external 'GetLastError@kernel32.dll stdcall';

var
  AppMutexHandle: THandle;
  MutexWin32Error: LongWord;
  MutexCheckFailed: Boolean;
#ifdef SimulateStartInGap
  GapHandle: THandle;
#endif

#include GuardFile

#if Variant == "fixed"
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  GuardAumUninstallStep(CurUninstallStep);
#ifdef SimulateStartInGap
  if CurUninstallStep = usAppMutexCheck then begin
    GapHandle := CreateMutexW(0, False, '{#AppMutexName}');
    Log('TEST: simulated an AUM start right after the usAppMutexCheck release.');
  end;
#endif
end;

procedure DeinitializeUninstall();
begin
  ReleaseAumReservation;
end;
#endif
#endif
