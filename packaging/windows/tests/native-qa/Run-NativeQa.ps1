<#
.SYNOPSIS
  F9.4d native QA of the Windows installer updater on an ISOLATED lab identity.

.DESCRIPTION
  Drives the REAL lab AUM 0.6.0 (built by New-LabBuild.ps1) through the REAL
  update to 0.6.1 with the REAL Inno Setup: signed documents are verified by the
  application's own, unchanged verification code against a throw-away key; the
  click on "Update" is a real UI Automation / mouse click on the real Settings
  window; faults are injected from outside (lock a file, kill Setup or the
  helper, hold the application so it cannot exit, kill the new version).

  Needs Windows PowerShell 5.1 (UI Automation), an interactive desktop and
  C:\aumlab prepared by New-LabBuild.ps1 (two versions) with keys.txt / pub.txt.
  The real AUM installation is never touched; see Lab.ps1.

  Usage:  powershell.exe -File Run-NativeQa.ps1 [-Scenarios n1,l1,...]
#>
param(
    [string[]]$Scenarios = @('n1'),
    [string]$EvidenceDir
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'Lab.ps1')
if (-not $EvidenceDir) { $EvidenceDir = Join-Path $Lab.Root ("evidence\{0}-{1}" -f ($Scenarios -join '-'), [DateTime]::Now.ToString('yyyyMMdd-HHmmss')) }
$EvidenceDir = [IO.Path]::GetFullPath($EvidenceDir)
if (Test-Path -LiteralPath $EvidenceDir) { throw "Evidence directory already exists; refusing to overwrite: $EvidenceDir" }
New-Item -ItemType Directory -Force -Path $EvidenceDir | Out-Null
$Lab.Evidence = $EvidenceDir
$Lab.Shots = Join-Path $EvidenceDir 'screenshots'
Start-Transcript -Path (Join-Path $EvidenceDir 'run-transcript.txt') | Out-Null
Add-Type -MemberDefinition '[DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);' -Name Win -Namespace Qa

function Trace([string]$m) { Add-Content (Join-Path $Lab.Evidence 'trace.log') ("{0} {1}" -f [DateTime]::Now.ToString('HH:mm:ss.fff'), $m) }

# The settings window of the lab application on the Updates tab. All UI
# Automation goes through Ui-Child (see Lab-Ui.ps1).
function Open-Settings-Updates([int]$appPid) {
    # Never address a window by class alone: the production MSIX and the isolated
    # lab build share this class name. First prove the PID is the lab executable,
    # then wait (bounded) for that process's own tray window to exist.
    $process = Get-CimInstance Win32_Process -Filter "ProcessId = $appPid" -ErrorAction SilentlyContinue
    $exePath = if ($process) { [string]$process.ExecutablePath } else { '' }
    $isLabPath = $exePath.StartsWith(($Lab.Root + '\'), [StringComparison]::OrdinalIgnoreCase) -or
        $exePath.StartsWith(($Lab.Programs + '\'), [StringComparison]::OrdinalIgnoreCase) -or
        (Test-ExtraPath $exePath)
    if (-not $process -or $process.Name -ne 'agent-usage-monitor.exe' -or -not $exePath -or -not $isLabPath) {
        Write-Host "   refusing UI automation: PID $appPid is not an AUMLab executable"
        return $null
    }
    $script:QaFindPid = [uint32]$appPid
    $script:QaFoundWindow = [IntPtr]::Zero
    $findTray = [LabNative+EnumProc] {
        param($hwnd, $lparam)
        $ownerPid = [uint32]0
        [void][LabNative]::GetWindowThreadProcessId($hwnd, [ref]$ownerPid)
        if ($ownerPid -eq $script:QaFindPid) {
            $className = New-Object System.Text.StringBuilder 256
            [void][LabNative]::GetClassNameW($hwnd, $className, 256)
            if ($className.ToString() -eq 'AgentUsageMonitor.TrayWindow') {
                $script:QaFoundWindow = $hwnd
                return $false
            }
        }
        return $true
    }
    $h = Wait-Until {
        $script:QaFoundWindow = [IntPtr]::Zero
        [void][LabNative]::EnumWindows($findTray, [IntPtr]::Zero)
        if ($script:QaFoundWindow -ne [IntPtr]::Zero) { $script:QaFoundWindow }
    } 15 100
    if (-not $h) {
        Write-Host "   tray window for AUMLab PID $appPid did not become ready within 15 s"
        return $null
    }
    Write-Host "   using tray HWND $h owned by AUMLab PID $appPid"
    [void][Qa.Win]::PostMessageW($h, 0x8042, [IntPtr]1, [IntPtr]0x203)   # tray double click: the panel
    # Settings may already be open from a prior diagnostic or native QA run.
    # Select the actual compact panel by title so we never try to find the
    # Settings button inside the Settings window itself.
    $panel = Wait-Until {
        Lab-Windows @($appPid) | Where-Object { $_.Title -eq 'AgentUsageMonitor' -and $_.W -gt 100 }
    } 10
    if (-not $panel) { return $null }
    $win = Lab-Windows @($appPid) | Where-Object { $_.Title -like '*Settings*' -and $_.W -gt 500 } | Select-Object -First 1
    if (-not $win) {
        $settingsClick = Ui-Child 'click' $appPid 'Settings' $panel.Handle
        if ($settingsClick -notin @('invoke', 'mouse')) {
            Write-Host "   PID-scoped Settings activation failed: $settingsClick"
            return $null
        }
        $win = Wait-Until {
            Lab-Windows @($appPid) | Where-Object { $_.Title -like '*Settings*' -and $_.W -gt 500 } | Select-Object -First 1
        } 20 100
    }
    if (-not $win) { return $null }
    $settingsReady = Wait-Until {
        (Ui-Child 'text' $appPid '_' $win.Handle) -match 'APPEARANCE|Distribution:'
    } 15 150
    if (-not $settingsReady) { Write-Host "   Settings UIA tree did not become ready for lab PID $appPid"; return $null }
    # The window title and initial General tab become visible before Slint has
    # finished its first layout. Let that first render settle before selecting a tab.
    Start-Sleep -Seconds 2
    $updatesReady = $false
    for ($attempt = 1; $attempt -le 2 -and -not $updatesReady; $attempt++) {
        $tabSelect = Ui-Child 'tab' $appPid 'Updates' $win.Handle
        if ($tabSelect -notin @('select', 'mouse')) { Write-Host "   PID-scoped Updates tab activation failed: $tabSelect"; return $null }
        $updatesReady = Wait-Until { (Ui-Child 'text' $appPid '_' $win.Handle) -match 'Distribution:' } 3 150
        if (-not $updatesReady -and $attempt -lt 2) { Start-Sleep -Milliseconds 600 }
    }
    if (-not $updatesReady) { Write-Host "   Updates tab content was not exposed by lab PID $appPid after two UIA-scoped selections"; return $null }
    Start-Sleep -Milliseconds 200
    $win
}
function Updates-Text([int]$appPid) {
    $settings = Lab-Windows @($appPid) | Where-Object { $_.Title -like '*Settings*' -and $_.W -gt 500 } | Select-Object -First 1
    if ($settings) { Ui-Child 'text' $appPid '_' $settings.Handle } else { Ui-Child 'text' $appPid }
}
function Journal-File { Get-ChildItem (Join-Path $Lab.Data 'update') -Filter '*journal*.json' -ErrorAction SilentlyContinue | Select-Object -First 1 }
function Phase-Now {
    $f = Journal-File
    if (-not $f) { return $null }
    try { ([string](Get-Content $f.FullName -Raw | ConvertFrom-Json).phase).ToLowerInvariant().Replace('_', '') } catch { '?' }
}
# The Setup the lab helper has just launched, as a confirmed tree; $null while there is none.
function Find-SetupTree($helpers) {
    foreach ($helper in $helpers) {
        $snapshot = @(Get-ProcessSnapshot "ParentProcessId = $($helper.ProcessId)")
        $setup = Find-HelperSetup @($helper) $snapshot @($Lab.Data, $Lab.Root)
        $process = if ($setup) { Open-Member $setup.ProcessId $setup.Created }
        if ($process) { return (New-Tree $process) }
    }
}
# The progress window of the Setup that the lab helper launched; no other TWizardForm counts.
function Wizard-Window($tree) {
    $w = Lab-Windows @(Get-TreePids $tree) | Where-Object { $_.Class -eq 'TWizardForm' } | Select-Object -First 1
    if ($w) { $w.Handle } else { [IntPtr]::Zero }
}

# One update cycle on a fresh lab. Returns the observation record.
# `$opt` (F9.5f): Portable lab and hooks. PortableDir (use the Portable lab in that folder), Args (start
# arguments of the first start), Env (environment of the first start), Prepare (run after the
# baseline is installed and the feed published), BeforeClick (after the Update button appeared),
# OnPhase (hashtable: journal phase -> scriptblock run once when the phase is first seen).
function Invoke-Cycle([string]$tag, [string]$fault = 'none', [int]$timeout = 150, [int]$holdSeconds = 0, [hashtable]$opt = @{}) {
    $o = [ordered]@{ Tag = $tag; Fault = $fault; Timeline = (New-Object System.Collections.Generic.List[string]); Shots = @(); Uac = 0; Wizards = 0; Phases = @(); States = @() }
    Reset-Lab; Plant-Settings; Feed-Reset
    if ($opt.PortableDir) {
        Remove-Portable $opt.PortableDir
        Set-Mode 'portable' $opt.PortableDir
        Install-Portable '0.6.0' $opt.PortableDir
    } else {
        Set-Mode 'installer'
        if ((Run-Setup '0.6.0') -ne 0) { throw 'baseline install failed' }
    }
    Publish-Feed '0.6.1'
    if ($opt.Prepare) { & $opt.Prepare }
    $o.OldHash = Exe-Hash
    $o.OldTree = Tree-Hash $Lab.AppDir
    $o.NewHash = (Get-FileHash (Join-Path $Lab.Root 'out\stage-0.6.1\agent-usage-monitor.exe') -Algorithm SHA256).Hash
    $env:AUM_LAB_KBPS = '900'   # an 8 MB package takes about 9 s: every state is visible
    if ($opt.Env) { foreach ($k in $opt.Env.Keys) { Set-Item -Path "Env:$k" -Value $opt.Env[$k] } }
    $app = if ($opt.Args) { Start-Lab $opt.Args } else { Start-Lab }
    if ($opt.Env) { foreach ($k in $opt.Env.Keys) { Remove-Item -Path "Env:$k" -ErrorAction SilentlyContinue } }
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
        $held = [IO.File]::Open((Join-Path $Lab.AppDir 'agent-usage-monitor-claude-bridge.exe'), 'Open', 'Read', 'Read')
    }
    if ($opt.BeforeClick) { & $opt.BeforeClick $o $app }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    function Mark([string]$text) { $line = ('{0,7:N2}s {1}' -f $clock.Elapsed.TotalSeconds, $text); $o.Timeline.Add($line); Trace $line }
    Mark 'click Update'
    $how = Ui-Child 'click' $app.Id 'Update'; Mark "clicked ($how)"
    $lastPhase = $null; $lastText = $null; $shotN = 2; $wizShot = $false; $suspended = $null
    $killedSetup = $false; $killedHelper = $false; $killedNew = $false; $heldApp = $null; $resumeAt = $null
    $setupTree = $null
    if ($fault -eq 'hold-app') {
        # Only the UI thread is frozen right after the click: the application cannot
        # exit, while its worker (download, hand-over, waiting for the verdict) runs.
        Suspend-Main $app.Id; $heldApp = $app.Id; $resumeAt = $clock.Elapsed.TotalSeconds + $holdSeconds
        Mark "application ${heldApp}: UI thread frozen (the process cannot exit)"
    }    $uiAlive = $true; $lastBeat = -1
    while ($clock.Elapsed.TotalSeconds -lt $timeout) {
        $phase = Phase-Now
        if ($phase -ne $lastPhase) {
            Mark "journal phase: $phase"; $o.Phases += "$phase"; $lastPhase = $phase
            if ($opt.OnPhase -and $opt.OnPhase.ContainsKey("$phase")) { & $opt.OnPhase["$phase"] $o $app }
        }
        if (@(Get-Process consent -ErrorAction SilentlyContinue).Count) { $o.Uac++ }
        if (-not $setupTree) {
            $helpers = @(Lab-Helper)
            # K1 has to catch a silent Setup within its first second: poll the fast list until the helper has a child.
            if ($fault -eq 'kill-setup' -and $helpers.Count -and $phase -in @('waitingforexit', 'installing')) {
                $until = [DateTime]::UtcNow.AddSeconds(30); $helperIds = @($helpers | ForEach-Object { [int]$_.ProcessId })
                while (-not $setupTree -and [DateTime]::UtcNow -lt $until) {
                    if ([LabProcessList]::Read() | Where-Object { $helperIds -contains $_.ParentProcessId }) { $setupTree = Find-SetupTree $helpers }
                    if (-not $setupTree) { Start-Sleep -Milliseconds 10 }
                }
            } elseif ($helpers.Count) { $setupTree = Find-SetupTree $helpers }
            if ($setupTree) { Mark "Setup $(@(Get-TreePids $setupTree)[0]) confirmed as a child of the lab helper" }
        }
        if ($setupTree) { Update-Tree $setupTree }
        $wiz = Wizard-Window $setupTree
        if ($wiz -ne [IntPtr]::Zero) {
            $o.Wizards++
            if (-not $wizShot) { $wizShot = $true; Mark 'Inno Setup window visible'; $o.Shots += (Shot "$tag-wizard" $wiz) }
        }
        if ($fault -eq 'kill-setup' -and -not $killedSetup -and $setupTree) {
            $killedSetup = $true
            # Synchronise with the REAL Setup stage, not with a delay: the Inno log (/LOG, flushed per
            # line) shows "Dest filename:" once the first file of the installation is being written.
            # Setup is then frozen first and killed afterwards, so it cannot finish in between.
            $log = Wait-Until { Get-ChildItem (Join-Path $Lab.Data 'update') -Filter 'setup-*.log' -ErrorAction SilentlyContinue | Select-Object -First 1 } 15 10
            $stage = $null
            if ($log) {
                $stage = Wait-Until { try { $fs = [IO.File]::Open($log.FullName, 'Open', 'Read', 'ReadWrite'); $sr = New-Object IO.StreamReader $fs; $t = $sr.ReadToEnd(); $sr.Close(); if ($t -match 'Dest filename:') { 'files' } } catch { $null } } 30 5
            }
            if (-not $stage) {
                $o.InjectionError = 'Setup file-write marker was not observed in the setup log; K1 was not injected'
                Mark $o.InjectionError
                throw $o.InjectionError
            }
            Update-Tree $setupTree
            # The file-writing Setup is the .tmp child in %TEMP%: without it in the tree nothing is killed.
            $inner = @(Get-TreePids $setupTree | Where-Object { $setupTree.Members[$_].ExecutablePath -like "$env:TEMP\is-*" })
            if (-not $inner.Count) {
                $o.InjectionError = 'Setup reached the file-write marker, but its process tree is not confirmed; nothing was terminated'
                Mark $o.InjectionError
                throw $o.InjectionError
            }
            Stop-Tree $setupTree
            $o.SetupStage = $stage
            Mark 'Setup reached the file installation stage (log); process tree frozen and killed'
        }
        $helper = Lab-Helper | Select-Object -First 1
        if ($fault -eq 'kill-helper' -and $helper -and -not $killedHelper -and $wiz -ne [IntPtr]::Zero) {
            $killedHelper = $true
            # Evidence of ownership: the tree hangs under exactly the helper that is about to be killed.
            Update-Tree $setupTree
            $members = @(Get-TreePids $setupTree)
            $top = @([LabProcessList]::Read() | Where-Object { $members -contains $_.ProcessId -and $members -notcontains $_.ParentProcessId })
            $o.SetupUnderHelper = $top.Count -eq 1 -and $top[0].ParentProcessId -eq [int]$helper.ProcessId
            $o.SetupInner = @($members | Where-Object { $setupTree.Members[$_].ExecutablePath -like "$env:TEMP\is-*" }).Count
            $o.SetupTree = $setupTree
            foreach ($id in $members) { Mark "lab tree member $id (helper $($helper.ProcessId)): $($setupTree.Members[$id].ExecutablePath)" }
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
. (Join-Path $PSScriptRoot 'ScenariosPortable.ps1')
. (Join-Path $PSScriptRoot 'ScenariosExtra.ps1')
foreach ($s in ($Scenarios | ForEach-Object { $_ -split ',' })) { & "Scenario-$s" }
Write-Host "`n==== RESULTS ===="
$Results | ForEach-Object { "{0,-10} {1,-10} {2}" -f $_.Verdict, $_.Id, $_.Title }
foreach ($result in $Results) {
    $result | Add-Member -NotePropertyName evidence_directory -NotePropertyValue $EvidenceDir -Force
    $result | Add-Member -NotePropertyName tested_versions -NotePropertyValue @('0.6.0', '0.6.1') -Force
    $result | Add-Member -NotePropertyName terminal_journal_state -NotePropertyValue (Phase-Now) -Force
    $result | Add-Member -NotePropertyName running_application_pids -NotePropertyValue @((Lab-App | ForEach-Object { $_.ProcessId })) -Force
    $result | Add-Member -NotePropertyName tested_install_version -NotePropertyValue (Installed-Version) -Force
    $result | Add-Member -NotePropertyName application_running -NotePropertyValue ([bool](Lab-App)) -Force
    $result | Add-Member -NotePropertyName cleanup_remaining_count -NotePropertyValue $(if ($Lab.Mode -eq 'portable') { @(Get-ChildItem (Join-Path $Lab.AppDir '_aum-update') -Force -ErrorAction SilentlyContinue).Count + @(Get-ChildItem (Join-Path $Lab.Data 'update') -Filter 'target-*.json' -ErrorAction SilentlyContinue).Count } else { @(Get-ChildItem (Join-Path $Lab.Data 'update\staging') -File -Recurse -ErrorAction SilentlyContinue).Count }) -Force
    $authEvidence = Join-Path $EvidenceDir 'helper-authorization.log'
    $result | Add-Member -NotePropertyName helper_authorization_trace -NotePropertyValue $(if (Test-Path -LiteralPath $authEvidence) { $authEvidence } else { $null }) -Force
    $result | Add-Member -NotePropertyName installer_0_6_0_sha256 -NotePropertyValue ((Get-FileHash (Join-Path $Lab.Root 'out\AUMLab-0.6.0-setup.exe') -Algorithm SHA256).Hash) -Force
    $result | Add-Member -NotePropertyName installer_0_6_1_sha256 -NotePropertyValue ((Get-FileHash (Join-Path $Lab.Root 'out\AUMLab-0.6.1-setup.exe') -Algorithm SHA256).Hash) -Force
    $result | Add-Member -NotePropertyName portable_0_6_0_sha256 -NotePropertyValue ((Get-FileHash (Join-Path $Lab.Root 'out\AUMLab-0.6.0-portable.zip') -Algorithm SHA256).Hash) -Force
    $result | Add-Member -NotePropertyName portable_0_6_1_sha256 -NotePropertyValue ((Get-FileHash (Join-Path $Lab.Root 'out\AUMLab-0.6.1-portable.zip') -Algorithm SHA256).Hash) -Force
    $result | Add-Member -NotePropertyName screenshots -NotePropertyValue @((Get-ChildItem (Join-Path $EvidenceDir 'screenshots') -File -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })) -Force
}
$Results | ConvertTo-Json -Depth 6 | Set-Content -Encoding UTF8 (Join-Path $EvidenceDir 'qa-results.json')
Stop-Transcript | Out-Null








