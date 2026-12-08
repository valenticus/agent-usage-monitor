<#
.SYNOPSIS
  F9.4d native QA of the Windows installer updater on an ISOLATED lab identity.

.DESCRIPTION
  Drives the REAL lab AUM 0.5.0 (built by New-LabBuild.ps1) through the REAL
  update to 0.5.1 with the REAL Inno Setup: signed documents are verified by the
  application's own, unchanged verification code against a throw-away key; the
  click on "Update" is a real UI Automation / mouse click on the real Settings
  window; faults are injected from outside (lock a file, kill Setup or the
  helper, hold the application so it cannot exit, kill the new version).

  Needs Windows PowerShell 5.1 (UI Automation), an interactive desktop and
  C:\aumlab prepared by New-LabBuild.ps1 (two versions) with keys.txt / pub.txt.
  The real AUM installation is never touched; see Lab.ps1.

  Usage:  powershell.exe -File Run-NativeQa.ps1 [-Scenarios n1,l1,...]
#>
param([string[]]$Scenarios = @('n1'))
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'Lab.ps1')
Add-Type -MemberDefinition '[DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t); [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);' -Name Win -Namespace Qa

function Trace([string]$m) { Add-Content (Join-Path $Lab.Root 'trace.log') ("{0} {1}" -f [DateTime]::Now.ToString('HH:mm:ss.fff'), $m) }

# The settings window of the lab application on the Updates tab. All UI
# Automation goes through Ui-Child (see Lab-Ui.ps1).
function Open-Settings-Updates([int]$appPid) {
    $h = [Qa.Win]::FindWindowW('AgentUsageMonitor.TrayWindow', $null)
    [void][Qa.Win]::PostMessageW($h, 0x8042, [IntPtr]1, [IntPtr]0x203)   # tray double click: the panel
    $panel = Wait-Until { Lab-Windows @($appPid) | Where-Object { $_.W -gt 100 } | Select-Object -First 1 } 10
    if (-not $panel) { return $null }
    [void](Ui-Child 'click' $appPid 'Settings')
    $win = Wait-Until { Lab-Windows @($appPid) | Sort-Object W -Descending | Where-Object { $_.W -gt 500 } | Select-Object -First 1 } 10
    if (-not $win) { return $null }
    Start-Sleep -Milliseconds 400
    [void](Ui-Child 'tab' $appPid 'Updates')
    Start-Sleep -Milliseconds 500
    $win
}
function Updates-Text([int]$appPid) { Ui-Child 'text' $appPid }
function Journal-File { Get-ChildItem (Join-Path $Lab.Data 'update') -Filter '*journal*.json' -ErrorAction SilentlyContinue | Select-Object -First 1 }
function Phase-Now {
    $f = Journal-File
    if (-not $f) { return $null }
    try { ([string](Get-Content $f.FullName -Raw | ConvertFrom-Json).phase).ToLowerInvariant().Replace('_', '') } catch { '?' }
}
function Wizard-Window { [LabNative]::FindVisibleByClass('TWizardForm') }

# One update cycle on a fresh lab. Returns the observation record.
function Invoke-Cycle([string]$tag, [string]$fault = 'none', [int]$timeout = 150, [int]$holdSeconds = 0) {
    $o = [ordered]@{ Tag = $tag; Fault = $fault; Timeline = (New-Object System.Collections.Generic.List[string]); Shots = @(); Uac = 0; Wizards = 0; Phases = @(); States = @() }
    Reset-Lab; Plant-Settings; Feed-Reset
    if ((Run-Setup '0.5.0') -ne 0) { throw 'baseline install failed' }
    Publish-Feed '0.5.1'
    $o.OldHash = Exe-Hash
    $o.OldTree = Tree-Hash $Lab.Programs
    $o.NewHash = (Get-FileHash (Join-Path $Lab.Root 'out\stage-0.5.1\agent-usage-monitor.exe') -Algorithm SHA256).Hash
    $env:AUM_LAB_KBPS = '900'   # an 8 MB package takes about 9 s: every state is visible
    $app = Start-Lab
    [void](Wait-Until { Lab-App } 15)
    $o.OldPid = $app.Id
    $win = Open-Settings-Updates $app.Id
    if (-not $win) { throw 'Settings did not open' }
    [void](Ui-Child 'click' $app.Id 'Check for updates')
    $found = Wait-Until { (Ui-Child 'button' $app.Id 'Update') -eq 'YES' } 25 500
    if (-not $found) { $o.Error = 'no Update button: ' + (Updates-Text $app.Id); return $o }
    $o.Shots += (Shot "$tag-01-available" $win.Handle)
    $o.AvailableText = Updates-Text $app.Id
    $held = $null
    if ($fault -eq 'lock') {
        $held = [IO.File]::Open((Join-Path $Lab.Programs 'agent-usage-monitor-claude-bridge.exe'), 'Open', 'Read', 'Read')
    }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    function Mark([string]$text) { $line = ('{0,7:N2}s {1}' -f $clock.Elapsed.TotalSeconds, $text); $o.Timeline.Add($line); Trace $line }
    Mark 'click Update'
    $how = Ui-Child 'click' $app.Id 'Update'; Mark "clicked ($how)"
    $lastPhase = $null; $lastText = $null; $shotN = 2; $wizShot = $false; $suspended = $null
    $killedSetup = $false; $killedHelper = $false; $killedNew = $false; $heldApp = $null; $resumeAt = $null
    if ($fault -eq 'hold-app') {
        # Only the UI thread is frozen right after the click: the application cannot
        # exit, while its worker (download, hand-over, waiting for the verdict) runs.
        Suspend-Main $app.Id; $heldApp = $app.Id; $resumeAt = $clock.Elapsed.TotalSeconds + $holdSeconds
        Mark "application ${heldApp}: UI thread frozen (the process cannot exit)"
    }    $uiAlive = $true; $lastBeat = -1
    while ($clock.Elapsed.TotalSeconds -lt $timeout) {
        $phase = Phase-Now
        if ($phase -ne $lastPhase) { Mark "journal phase: $phase"; $o.Phases += "$phase"; $lastPhase = $phase }
        if (@(Get-Process consent -ErrorAction SilentlyContinue).Count) { $o.Uac++ }
        $wiz = Wizard-Window
        if ($wiz -ne [IntPtr]::Zero) {
            $o.Wizards++
            if (-not $wizShot) { $wizShot = $true; Mark 'Inno Setup window visible'; $o.Shots += (Shot "$tag-wizard" $wiz) }
            if ($fault -eq 'kill-setup' -and -not $killedSetup) {
                Start-Sleep -Milliseconds 900; $killedSetup = $true
                foreach ($p in (Get-CimInstance Win32_Process | Where-Object { $_.Name -like 'AUMLab-*setup*' -or $_.Name -like 'is-*.tmp' -or $_.ExecutablePath -like "$env:TEMP\is-*" })) { Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue }
                Mark 'Setup process tree killed'
            }
        }
        $helper = Lab-Helper | Select-Object -First 1
        if ($fault -eq 'kill-helper' -and $helper -and -not $killedHelper -and $wiz -ne [IntPtr]::Zero) {
            $killedHelper = $true
            Stop-Process -Id $helper.ProcessId -Force -ErrorAction SilentlyContinue; Mark "helper $($helper.ProcessId) killed while Setup ran"
        }
        if ($fault -eq 'hang-helper' -and $helper -and -not $suspended) {
            $suspended = $helper.ProcessId; Suspend-Pid $suspended; Mark "helper $suspended suspended (hang)"
        }
        if ($fault -eq 'bad-health' -and -not $killedNew) {
            $now = Lab-App | Where-Object { $_.ProcessId -ne $app.Id } | Select-Object -First 1
            if ($now) { $killedNew = $true; Start-Sleep -Milliseconds 300; Stop-Process -Id $now.ProcessId -Force -ErrorAction SilentlyContinue; Mark "new version $($now.ProcessId) killed before its health report" }
        }
        # The application's own window, only while it is certain to exist (UI Automation
        # in a child process; the phase moves to waitingforexit just before it exits).
        if ($uiAlive -and -not $heldApp -and $phase -in @($null, 'downloading', 'verified', 'prepared') -and (Get-Process -Id $app.Id -ErrorAction SilentlyContinue)) {
            $text = Updates-Text $app.Id
            if ($text -and $text -ne $lastText -and $text -ne 'NOWINDOW') {
                $lastText = $text; $o.States += $text; Mark "UI: $text"
                if ($shotN -le 6) { $o.Shots += (Shot ("$tag-{0:D2}-ui" -f $shotN) $win.Handle); $shotN++ }
            }
        } elseif ($phase -notin @($null, 'downloading', 'verified', 'prepared')) { $uiAlive = $false }
        if ($heldApp -and ([int]$clock.Elapsed.TotalSeconds) % 10 -eq 0 -and $lastBeat -ne [int]$clock.Elapsed.TotalSeconds) { $lastBeat = [int]$clock.Elapsed.TotalSeconds; Mark ('while held: helpers=' + @(Lab-Helper).Count + ' phase=' + (Phase-Now)) }
        if ($heldApp -and $clock.Elapsed.TotalSeconds -ge $resumeAt) { Resume-Main $heldApp; Mark 'application UI thread resumed'; $o.ResumedAt = [int]$clock.Elapsed.TotalSeconds; $heldApp = $null; $uiAlive = $true }
        $newApp = Lab-App | Where-Object { $_.ProcessId -ne $app.Id } | Select-Object -First 1
        if ($phase -eq 'healthy' -or (-not $phase -and $newApp -and $clock.Elapsed.TotalSeconds -gt 8)) { Mark 'finished (healthy/closed)'; Start-Sleep 3; break }
        if ($phase -in @('rolledback', 'failed') -and -not $heldApp) { Mark "finished ($phase)"; Start-Sleep 6; break }
        Start-Sleep -Milliseconds 150
    }
    if ($held) { $held.Close() }
    $o.Elapsed = [int]$clock.Elapsed.TotalSeconds
    $o.Final = [ordered]@{ Version = (Installed-Version); Hash = $(try { Exe-Hash } catch { $null }); Phase = (Phase-Now); AppPids = @(Lab-App | ForEach-Object { $_.ProcessId }); Helpers = @(Lab-Helper | ForEach-Object { $_.ProcessId }) }
    $o
}

. (Join-Path $PSScriptRoot 'Scenarios.ps1')
foreach ($s in ($Scenarios | ForEach-Object { $_ -split ',' })) { & "Scenario-$s" }
Write-Host "`n==== RESULTS ===="
$Results | ForEach-Object { "{0,-10} {1,-10} {2}" -f $_.Verdict, $_.Id, $_.Title }
$Results | ConvertTo-Json -Depth 4 | Set-Content (Join-Path $Lab.Root 'qa-results.json')








