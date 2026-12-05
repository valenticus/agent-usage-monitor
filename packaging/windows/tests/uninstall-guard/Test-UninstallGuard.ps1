<#
.SYNOPSIS
  Regression test for the AUM uninstaller's single-instance guard.

.DESCRIPTION
  Builds throwaway Inno Setup packages from UninstallGuardHarness.iss and the
  guard functions extracted from packaging\windows\AgentUsageMonitor.iss, then
  installs and uninstalls them in a temporary folder.

  Isolation: every package uses a fresh AppId and a fresh Local\ mutex name,
  installs one text file, and sets CreateUninstallRegKey=no. Nothing is
  written to AUM's folders, AUM's registry keys, the Run key, the Start menu or
  any Microsoft Store package. The test never touches AUM's own mutex.

  Scenarios:
    1 reproduce  An install that began as v0.1.0-v0.2.0 (AppMutex record) and
                 was upgraded to the released guard (-AffectedRef) cannot be
                 uninstalled while AUM is stopped: Inno reports it running.
    2 recover    Installing the fixed guard over that install, then
                 uninstalling, succeeds.
    3 fresh      A fresh install of the fixed guard uninstalls.
    4 running    With the mutex held (AUM running), the fixed uninstaller
                 refuses and removes nothing; after release a repeated
                 uninstall succeeds.
    5 gap        AUM starting right after the usAppMutexCheck release makes
                 the fixed uninstaller abort at usUninstall, removing nothing.
    6 ui-cancel  Interactive: Cancel at Inno's confirmation keeps the files
                 and releases the reservation.
    7 ui-legacy  Interactive: the exact reported case (legacy record, AUM
                 stopped): the released guard shows Inno's "currently running"
                 dialog while only the uninstaller holds the mutex; the fixed
                 guard uninstalls without that dialog.

  Scenarios 6 and 7 run only with -Interactive. They click the test
  uninstaller's own message boxes through UI Automation. Those boxes take the
  keyboard focus, so keep the keyboard and mouse idle while they run.

.PARAMETER Interactive
  Also run the interactive scenarios 6 and 7.

.PARAMETER AffectedRef
  Git ref whose AgentUsageMonitor.iss supplies the released (affected) guard.

.PARAMETER Iscc
  Path to ISCC.exe (Inno Setup 6.7.3+). Found automatically when omitted.
#>
[CmdletBinding()]
param(
    [string]$AffectedRef = 'v0.4.0',
    [string]$Iscc,
    [switch]$Interactive,
    [switch]$KeepWorkDir
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$here = $PSScriptRoot
$repo = (Resolve-Path (Join-Path $here '..\..\..\..')).Path
$productScript = Join-Path $repo 'packaging\windows\AgentUsageMonitor.iss'
$harness = Join-Path $here 'UninstallGuardHarness.iss'

if (-not $Iscc) {
    $Iscc = @(
        (Get-Command 'ISCC.exe' -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -First 1),
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
    ) | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
}
if (-not $Iscc) { throw 'ISCC.exe (Inno Setup 6.7.3+) was not found.' }

$runId = [guid]::NewGuid().ToString('N').Substring(0, 12)
$work = Join-Path ([IO.Path]::GetTempPath()) "aum-uninstall-guard-$runId"
New-Item -ItemType Directory -Path $work | Out-Null
$payload = Join-Path $work 'payload.txt'
Set-Content -LiteralPath $payload -Value 'AUM uninstall guard test payload' -Encoding ascii

$script:Failures = New-Object System.Collections.Generic.List[string]
$script:Passes = 0
function Assert-That([bool]$Condition, [string]$Message) {
    if ($Condition) { $script:Passes++; Write-Host "  PASS $Message" }
    else { $script:Failures.Add($Message); Write-Host "  FAIL $Message" -ForegroundColor Red }
}

# --- Guard extraction --------------------------------------------------------

function Get-Region([string]$Text, [string]$Start, [string]$End) {
    $i = $Text.IndexOf($Start)
    if ($i -lt 0) { throw "Marker not found: $Start" }
    $j = $Text.IndexOf($End, $i)
    if ($j -lt 0) { throw "Marker not found: $End" }
    $Text.Substring($i, $j - $i)
}

function Export-Guard([string]$Text, [string]$Path) {
    $parts = @(
        (Get-Region $Text 'function CreateMutexW' 'function SetTimer'),
        (Get-Region $Text 'function TryReserveAumMutex' 'function FailPreparation'),
        (Get-Region $Text 'function InitializeUninstall()' '{ Compact uninstall window')
    )
    Set-Content -LiteralPath $Path -Value ($parts -join "`r`n") -Encoding utf8
}

$fixedGuard = Join-Path $work 'guard-fixed.iss'
$affectedGuard = Join-Path $work 'guard-affected.iss'
Export-Guard ([IO.File]::ReadAllText($productScript)) $fixedGuard
$affectedText = (& git -C $repo show "${AffectedRef}:packaging/windows/AgentUsageMonitor.iss") -join "`n"
if ($LASTEXITCODE -ne 0) { throw "git show $AffectedRef failed" }
if ($affectedText.Contains('GuardAumUninstallStep')) { throw "$AffectedRef already contains the fix; choose a released ref." }
Export-Guard $affectedText $affectedGuard

# --- Build -------------------------------------------------------------------

$out = Join-Path $work 'out'
function Build-Package([string]$Name, [string]$Variant, [string]$AppId, [string]$Mutex, [string]$Dir, [switch]$Gap) {
    $guard = if ($Variant -eq 'affected') { $affectedGuard } else { $fixedGuard }
    $defs = @(
        "/DVariant=$Variant", "/DTestAppId={{$AppId}", "/DAppMutexName=$Mutex",
        "/DTestDir=$Dir", "/DPayloadFile=$payload", "/DGuardFile=$guard",
        "/DOutputDir=$out", "/DOutputName=$Name"
    )
    if ($Gap) { $defs += '/DSimulateStartInGap' }
    $log = & $Iscc '/Q' @defs $harness 2>&1
    if ($LASTEXITCODE -ne 0) { throw "ISCC failed for ${Name}:`n$($log -join "`n")" }
    Join-Path $out "$Name.exe"
}

function New-Case([string]$Name) {
    [pscustomobject]@{
        Name  = $Name
        AppId = [guid]::NewGuid().ToString().ToUpperInvariant()
        Mutex = "Local\AUM.UninstallGuardTest.$runId.$Name"
        Dir   = Join-Path $work "app-$Name"
    }
}

# --- Run ---------------------------------------------------------------------

function Wait-Tree([System.Diagnostics.Process]$Root, [int]$TimeoutSec = 60) {
    # The uninstaller's first phase starts a second phase from %TEMP% and may
    # exit before it; wait for both.
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    $children = @()
    while ((Get-Date) -lt $deadline) {
        $children += @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($Root.Id)" |
            ForEach-Object { $_.ProcessId })
        $children = @($children | Select-Object -Unique)
        $alive = @($children | Where-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue })
        if ($Root.HasExited -and $alive.Count -eq 0) { return }
        Start-Sleep -Milliseconds 200
    }
    throw "Timed out waiting for process $($Root.Id) and its children."
}

function Install-Package([string]$Exe, [string]$Dir, [string]$Log) {
    $p = Start-Process -FilePath $Exe -PassThru -ArgumentList @(
        '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/DIR=`"$Dir`"", "/LOG=`"$Log`"")
    Wait-Tree $p
    if ($p.ExitCode -ne 0) { throw "Setup $Exe exited with $($p.ExitCode); see $Log" }
}

function Uninstall-Silent($Case, [string]$Log) {
    $p = Start-Process -FilePath (Join-Path $Case.Dir 'unins000.exe') -PassThru -ArgumentList @(
        '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=`"$Log`"")
    Wait-Tree $p
    if (Test-Path -LiteralPath $Log) { [IO.File]::ReadAllText($Log) } else { '' }
}

function Test-MutexFree([string]$Name) {
    $created = $false
    $m = New-Object System.Threading.Mutex($false, $Name, [ref]$created)
    $m.Dispose()
    $created
}

function Test-Installed($Case) { Test-Path -LiteralPath (Join-Path $Case.Dir 'payload.txt') }

$runningText = 'is currently running'

Write-Host "Work folder: $work"
Write-Host "Affected guard from: $AffectedRef"

try {
    # 1 + 2: reproduce, then recover by installing the fix over it.
    Write-Host "`n[1] reproduce: legacy AppMutex record + released guard, AUM stopped"
    $c = New-Case 'recover'
    Install-Package (Build-Package 'recover-legacy' 'legacy' $c.AppId $c.Mutex $c.Dir) $c.Dir (Join-Path $work '1-setup-legacy.log')
    Install-Package (Build-Package 'recover-affected' 'affected' $c.AppId $c.Mutex $c.Dir) $c.Dir (Join-Path $work '1-setup-affected.log')
    $log = Uninstall-Silent $c (Join-Path $work '1-uninstall-affected.log')
    Assert-That ($log.Contains($runningText)) 'released guard: Inno reports the app running although nothing runs'
    Assert-That (Test-Installed $c) 'released guard: uninstall aborted, files kept'
    Assert-That (Test-MutexFree $c.Mutex) 'released guard: mutex released after the aborted uninstaller exits'

    Write-Host "`n[2] recover: install the fixed guard over the affected install, then uninstall"
    Install-Package (Build-Package 'recover-fixed' 'fixed' $c.AppId $c.Mutex $c.Dir) $c.Dir (Join-Path $work '2-setup-fixed.log')
    Assert-That (Test-Installed $c) 'upgrade over the affected install succeeded'
    $log = Uninstall-Silent $c (Join-Path $work '2-uninstall-fixed.log')
    Assert-That (-not $log.Contains($runningText)) 'fixed guard: no false "running" report'
    Assert-That (-not (Test-Installed $c)) 'fixed guard: payload removed'
    Assert-That (-not (Test-Path -LiteralPath (Join-Path $c.Dir 'unins000.exe'))) 'fixed guard: uninstaller removed'
    Assert-That (Test-MutexFree $c.Mutex) 'fixed guard: mutex released'

    # 3: fresh install of the fixed guard.
    Write-Host "`n[3] fresh: fixed guard, no legacy record, AUM stopped"
    $c = New-Case 'fresh'
    Install-Package (Build-Package 'fresh-fixed' 'fixed' $c.AppId $c.Mutex $c.Dir) $c.Dir (Join-Path $work '3-setup.log')
    $log = Uninstall-Silent $c (Join-Path $work '3-uninstall.log')
    Assert-That (-not (Test-Installed $c)) 'fresh: uninstalled'
    Assert-That (Test-MutexFree $c.Mutex) 'fresh: mutex released'

    # 4: AUM running blocks; repeated attempt after exit succeeds.
    Write-Host "`n[4] running: fixed guard with legacy record, mutex held, then released"
    $c = New-Case 'running'
    Install-Package (Build-Package 'running-legacy' 'legacy' $c.AppId $c.Mutex $c.Dir) $c.Dir (Join-Path $work '4-setup-legacy.log')
    Install-Package (Build-Package 'running-fixed' 'fixed' $c.AppId $c.Mutex $c.Dir) $c.Dir (Join-Path $work '4-setup-fixed.log')
    $held = New-Object System.Threading.Mutex($false, $c.Mutex)
    try {
        $log = Uninstall-Silent $c (Join-Path $work '4-uninstall-running.log')
        Assert-That ($log.Contains('InitializeUninstall returned False')) 'running: refused in InitializeUninstall'
        Assert-That (Test-Installed $c) 'running: files kept'
        $log = Uninstall-Silent $c (Join-Path $work '4-uninstall-running-again.log')
        Assert-That ((Test-Installed $c) -and $log.Contains('InitializeUninstall returned False')) 'running: repeated attempt still refused, files kept'
    } finally { $held.Dispose() }
    $log = Uninstall-Silent $c (Join-Path $work '4-uninstall-after-exit.log')
    Assert-That (-not (Test-Installed $c)) 'running: uninstall succeeds after AUM exits'
    Assert-That (Test-MutexFree $c.Mutex) 'running: mutex released'

    # 5: AUM starts in the window between release and re-reservation.
    Write-Host "`n[5] gap: AUM starts right after the usAppMutexCheck release"
    $c = New-Case 'gap'
    Install-Package (Build-Package 'gap-fixed' 'fixed' $c.AppId $c.Mutex $c.Dir -Gap) $c.Dir (Join-Path $work '5-setup.log')
    $log = Uninstall-Silent $c (Join-Path $work '5-uninstall.log')
    Assert-That ($log.Contains('could not be taken again at usUninstall')) 'gap: re-reservation refused'
    Assert-That (Test-Installed $c) 'gap: aborted before any file was removed'
    Assert-That (Test-MutexFree $c.Mutex) 'gap: all handles released on exit'
    # Clean up with a normal fixed package over it.
    Install-Package (Build-Package 'gap-cleanup' 'fixed' $c.AppId $c.Mutex $c.Dir) $c.Dir (Join-Path $work '5-setup-cleanup.log')
    $null = Uninstall-Silent $c (Join-Path $work '5-uninstall-cleanup.log')
    Assert-That (-not (Test-Installed $c)) 'gap: later normal uninstall succeeds'

    if ($Interactive) {
        . (Join-Path $here 'UiDialogs.ps1')
        # 6: cancel at Inno's confirmation.
        Write-Host "`n[6] ui-cancel: No at the confirmation"
        $c = New-Case 'uicancel'
        Install-Package (Build-Package 'uicancel-legacy' 'legacy' $c.AppId $c.Mutex $c.Dir) $c.Dir (Join-Path $work '6-setup-legacy.log')
        Install-Package (Build-Package 'uicancel-fixed' 'fixed' $c.AppId $c.Mutex $c.Dir) $c.Dir (Join-Path $work '6-setup-fixed.log')
        $p = Start-Process -FilePath (Join-Path $c.Dir 'unins000.exe') -PassThru -ArgumentList "/LOG=`"$(Join-Path $work '6-uninstall.log')`""
        $d = Wait-Dialog $p 'Are you sure'
        Assert-That (-not (Test-MutexFree $c.Mutex)) 'ui-cancel: reserved while the confirmation is shown'
        Invoke-DialogButton $d 'No'
        Wait-Tree $p
        Assert-That (Test-Installed $c) 'ui-cancel: files kept'
        Assert-That (Test-MutexFree $c.Mutex) 'ui-cancel: reservation released'

        # 7: the reported case, interactively, released vs fixed.
        Write-Host "`n[7] ui-legacy: legacy record, AUM stopped, interactive"
        $c = New-Case 'uilegacy'
        Install-Package (Build-Package 'uilegacy-legacy' 'legacy' $c.AppId $c.Mutex $c.Dir) $c.Dir (Join-Path $work '7-setup-legacy.log')
        Install-Package (Build-Package 'uilegacy-affected' 'affected' $c.AppId $c.Mutex $c.Dir) $c.Dir (Join-Path $work '7-setup-affected.log')
        $p = Start-Process -FilePath (Join-Path $c.Dir 'unins000.exe') -PassThru -ArgumentList "/LOG=`"$(Join-Path $work '7-uninstall-affected.log')`""
        Invoke-DialogButton (Wait-Dialog $p 'Are you sure') 'Yes'
        $d = Wait-Dialog $p $runningText
        Assert-That (-not (Test-MutexFree $c.Mutex)) 'released guard: the mutex exists while the false "running" dialog is shown (held by the uninstaller)'
        Invoke-DialogButton $d 'OK'
        $d = Wait-Dialog $p $runningText
        Assert-That ($null -ne $d) 'released guard: OK only shows the same dialog again'
        Invoke-DialogButton $d 'Cancel'
        Wait-Tree $p
        Assert-That (Test-Installed $c) 'released guard: Cancel keeps the files'
        Assert-That (Test-MutexFree $c.Mutex) 'released guard: mutex released after exit'

        Install-Package (Build-Package 'uilegacy-fixed' 'fixed' $c.AppId $c.Mutex $c.Dir) $c.Dir (Join-Path $work '7-setup-fixed.log')
        $p = Start-Process -FilePath (Join-Path $c.Dir 'unins000.exe') -PassThru -ArgumentList "/LOG=`"$(Join-Path $work '7-uninstall-fixed.log')`""
        Invoke-DialogButton (Wait-Dialog $p 'Are you sure') 'Yes'
        $d = Wait-Dialog $p 'successfully removed'
        Invoke-DialogButton $d 'OK'
        Wait-Tree $p
        $log = [IO.File]::ReadAllText((Join-Path $work '7-uninstall-fixed.log'))
        Assert-That (-not $log.Contains($runningText)) 'fixed guard: no "running" dialog'
        Assert-That (-not (Test-Installed $c)) 'fixed guard: uninstalled interactively'
        Assert-That (Test-MutexFree $c.Mutex) 'fixed guard: mutex released'
    }
}
finally {
    # A failed interactive step can leave a test uninstaller waiting at a
    # dialog. Only processes started from this run's own folder match.
    Get-CimInstance Win32_Process |
        Where-Object { $_.CommandLine -and $_.CommandLine.Contains($work) } |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    Write-Host ''
    Write-Host "Passed: $script:Passes  Failed: $($script:Failures.Count)"
    if ($script:Failures.Count -eq 0 -and -not $KeepWorkDir) {
        Remove-Item -LiteralPath $work -Recurse -Force
    } else {
        Write-Host "Logs kept in $work"
    }
}
if ($script:Failures.Count -gt 0) { exit 1 }
