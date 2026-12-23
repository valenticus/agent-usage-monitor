# Scenarios of the F9.5f native Windows Portable QA (dot-sourced by Run-NativeQa.ps1).
#
# Everything runs on the ISOLATED lab identity (AUMLab, throw-away keys, a lab build with
# the Portable adapter of v0.6.0), in portable folders below <lab root>\portable (or the folder a scenario
# names). The real AUM is never touched. The scenarios need `-Scenarios p1,p2,...` and Windows
# PowerShell 5.1 on an interactive desktop; run them one scenario per process.

$script:PBase = Join-Path $Lab.Root 'portable'
$script:PDir = Join-Path $PBase 'AUM Portable'
$script:BridgeName = 'agent-usage-monitor-claude-bridge.exe'

function Sha([string]$path) { (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() }
function Canonical-PathKey([string]$path) {
    $plain = $path -replace '^\\\\\?\\', ''
    ([IO.Path]::GetFullPath($plain).TrimEnd('\')).ToUpperInvariant()
}
function Update-Dir { Join-Path $Lab.Data 'update' }
function Hidden-Dir([string]$dir) { Join-Path $dir '_aum-update' }
function Tx-Folders([string]$dir) { @(Get-ChildItem -LiteralPath (Hidden-Dir $dir) -Directory -Force -ErrorAction SilentlyContinue) }
function Sidecars { @(Get-ChildItem -LiteralPath (Update-Dir) -Filter 'target-*.json' -ErrorAction SilentlyContinue) }
function Auth-Trace-Path { if ($Lab.Evidence) { Join-Path $Lab.Evidence 'helper-authorization.log' } else { Join-Path (Update-Dir) 'qa-auth-recheck.log' } }
function Test-HelperAuthorizationTrace([string]$Path, [string]$Channel, [ValidateSet('authorized', 'KeyRevoked')][string]$Outcome) {
    $resultPattern = if ($Outcome -eq 'authorized') { 'authorized' } else { 'refused: staged package re-authorization failed: Check(Trust(KeyRevoked))' }
    $pattern = '^pid=\d+ channel=' + [regex]::Escape($Channel) + ' ' + [regex]::Escape($resultPattern) + '$'
    foreach ($line in (Get-Content -LiteralPath $Path -ErrorAction SilentlyContinue)) {
        if ($line -cmatch $pattern) { return $true }
    }
    return $false
}
function Journal-StagedPackage {
    $journal = Update-Journal
    if (-not $journal -or -not $journal.staged) { throw 'the transaction journal has no staged package name' }
    $name = [string]$journal.staged
    if ([IO.Path]::GetFileName($name) -cne $name -or $name -notmatch '^staged-windows_portable-[0-9]+\.[0-9]+\.[0-9]+-[0-9a-f]{32}$') {
        throw "the transaction journal has an invalid Portable staged name: $name"
    }
    $path = Join-Path (Join-Path (Update-Dir) 'staging') $name
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "the journal-owned staged package is missing: $name" }
    [pscustomobject]@{ Name = $name; FullName = $path }
}
function Plant-Extras([string]$dir) {
    [IO.File]::WriteAllText((Join-Path $dir 'my-notes.txt'), 'mine')
    New-Item -ItemType Directory -Force -Path (Join-Path $dir 'profiles') | Out-Null
    [IO.File]::WriteAllText((Join-Path $dir 'profiles\a.json'), '{}')
}
function Extras-Intact([string]$dir) {
    (Test-Path -LiteralPath (Join-Path $dir 'my-notes.txt')) -and ([IO.File]::ReadAllText((Join-Path $dir 'my-notes.txt')) -eq 'mine') -and (Test-Path -LiteralPath (Join-Path $dir 'profiles\a.json'))
}
# Both executables, the licence files and the marker belong to ONE version, and the marker tells the truth.
function Test-PortableConsistent([string]$dir, [string]$version, $f, [string]$label) {
    $stage = Join-Path $Lab.Root "out\stage-$version"
    $markerPath = Join-Path $dir 'aum-portable.json'
    if (-not (Test-Path -LiteralPath $markerPath)) { Check $false "$label : the marker exists" $f; return }
    $m = Get-Content -LiteralPath $markerPath -Raw | ConvertFrom-Json
    Check ($m.version -eq $version) "$label : the marker says $version (got $($m.version))" $f
    foreach ($e in $m.files) {
        $path = Join-Path $dir $e.name
        $ok = (Test-Path -LiteralPath $path) -and ((Get-Item -LiteralPath $path).Length -eq $e.size) -and ((Sha $path) -eq $e.sha256)
        Check $ok "$label : $($e.name) matches the marker (size and SHA-256)" $f
    }
    foreach ($name in 'agent-usage-monitor.exe', $BridgeName, 'LICENSE', 'README.md') {
        Check ((Test-Path -LiteralPath (Join-Path $dir $name)) -and (Sha (Join-Path $dir $name)) -eq (Sha (Join-Path $stage $name))) "$label : $name is the $version file" $f
    }
}
function Portable-Old-Restored($o, $f, [string]$label = 'rolled back') {
    Check ((Installed-Version) -eq '0.6.0') "$label : the marker is back at 0.6.0 (got $(Installed-Version))" $f
    Check ((Exe-Hash) -eq $o.OldHash) "$label : the application is byte-identical to the old one" $f
    Check ((Tree-Hash $Lab.AppDir) -eq $o.OldTree) "$label : every file of the folder is byte-identical to before" $f
    Test-PortableConsistent $Lab.AppDir '0.6.0' $f $label
}
function Settings-Kept($f) {
    $settings = Get-Content (Join-Path $Lab.Data 'settings.json') -Raw -ErrorAction SilentlyContinue
    Check ($settings -match '"warning_threshold":\s*37' -and $settings -match 'english') 'the user settings survived' $f
}
function Start-Bridge([string]$dir) {
    $psi = New-Object Diagnostics.ProcessStartInfo (Join-Path $dir $BridgeName)
    $psi.UseShellExecute = $false; $psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true; $psi.CreateNoWindow = $true
    [Diagnostics.Process]::Start($psi)   # stdin stays open: the process keeps running from its image
}
function Wait-Terminal { Wait-Until { (Phase-Now) -in @('healthy', 'rolledback', 'failed') } 120 500 }
function Restart-And-Settle([int]$seconds = 120) {
    # The start gate refuses for HELPER_START_GRACE_SECONDS (20 s) after the last journal update
    # of a blocking phase (a helper may still be starting). That is by design, so the first
    # start is made after the grace and repeated while no application and no helper is alive.
    if ((Phase-Now) -in @('waitingforexit', 'installing', 'rollingback')) { Write-Host '   waiting out the 20 s helper-start grace'; Start-Sleep 22 }
    $second = Start-Lab; Write-Host '   application started again'
    $clock = [Diagnostics.Stopwatch]::StartNew(); $beat = -1
    $done = Wait-Until {
        $t = [int]($clock.Elapsed.TotalSeconds / 5)
        if ($t -ne $beat) { $beat = $t; Write-Host ("   +{0,3}s phase={1} marker={2} apps={3} helpers={4}" -f [int]$clock.Elapsed.TotalSeconds, (Phase-Now), (Installed-Version), @(Lab-App).Count, @(Lab-Helper).Count) }
        (Phase-Now) -in @('healthy', 'rolledback', 'failed')
    } $seconds 500
    Start-Sleep 6
    $done
}

# ------------------------------------------------------------------------------------------ P1: the full cycle
function Scenario-p1 {
    Set-Mode 'portable' $PDir
    $o = Invoke-Cycle 'p1' 'none' 150 0 @{
        PortableDir = $PDir; Args = @('--enable-claude-bridge')
        Prepare = { Plant-Extras $PDir }
    }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Write-Host "   available: $($o.AvailableText)"
    Check ($o.AvailableText -match '0\.6\.1') 'the new version is detected from the signed documents' $f
    Check ($o.AvailableText -match 'Portable') "the Updates tab names the Portable distribution ($($o.AvailableText))" $f
    Check ([bool]($o.States | Where-Object { $_ -match 'Downloading \d+%' })) 'real download progress was shown' $f
    Check ($o.Wizards -eq 0) 'no Setup window (nothing is installed by an installer)' $f
    Check ($o.Uac -eq 0) 'no UAC/consent prompt' $f
    # waitingforexit / installing last well under a second on a fast disk, so the poller may miss
    # them; the phases that must be seen are the long ones and the end.
    Check ($o.Phases -contains 'downloading' -and $o.Phases -contains 'installed' -and $o.Phases[-1] -eq 'healthy') "the journal went through the phases ($($o.Phases -join '>'))" $f
    Check ($o.Final.Version -eq '0.6.1') "the marker says 0.6.1 (got $($o.Final.Version))" $f
    Test-PortableConsistent $PDir '0.6.1' $f 'after the update'
    Check ($o.Final.AppPids.Count -eq 1 -and $o.Final.AppPids -notcontains $o.OldPid) 'the new version was started automatically (old process gone, one process)' $f
    $cmd = (Lab-App | Select-Object -First 1).CommandLine
    Write-Host "   command line of the restarted application: $cmd"
    Check ($cmd -match '--enable-claude-bridge\s*$' -and ($cmd -split '--').Count -eq 2) 'only the explicit --enable-claude-bridge was carried to the restarted application' $f
    Settings-Kept $f
    Check (Extras-Intact $PDir) 'files of the user in the folder were not touched' $f
    Start-Sleep 3
    $hiddenAtTerminal = Test-Path -LiteralPath (Hidden-Dir $PDir)
    $sidecarsAtTerminal = (Sidecars).Count
    Write-Host "   cleanup at terminal transaction observation: hidden=$hiddenAtTerminal sidecars=$sidecarsAtTerminal"
    $cleanupAtTerminal = -not $hiddenAtTerminal -and $sidecarsAtTerminal -eq 0
    if ($cleanupAtTerminal) {
        Check $true 'transaction cleanup was complete by the terminal healthy observation' $f
    } else {
        Check $true 'cleanup is deferred for the next application startup' $f
        Stop-Lab; Start-Sleep 1; [void](Start-Lab)
        $restarted = Wait-Until { Lab-App | Select-Object -First 1 } 20 200
        Check ([bool]$restarted) 'the updated application starts for deferred terminal cleanup' $f
        $cleanedOnStart = Wait-Until { -not (Test-Path -LiteralPath (Hidden-Dir $PDir)) -and (Sidecars).Count -eq 0 } 20 200
        Check ([bool]$cleanedOnStart) 'deferred transaction artifacts are removed during the next application startup' $f
    }
    $newPid = (Lab-App | Select-Object -First 1).ProcessId
    $newWindow = if ($newPid) { Open-Settings-Updates $newPid } else { $null }
    Check ([bool]$newWindow) 'the updated application opens its Updates page for a subsequent check' $f
    if ($newWindow) {
        $checkClick = Ui-Child 'click' $newPid 'Check for updates'
        Check ($checkClick -in @('invoke', 'mouse')) "the subsequent check was activated ($checkClick)" $f
        $latestText = Wait-Until { $t = Updates-Text $newPid; if ($t -match 'up to date') { $t } } 25 100
        Check ([bool]$latestText) "the subsequent signed-feed check reports up to date ($latestText)" $f
        Check ((Ui-Child 'button' $newPid 'Update') -ne 'YES') 'no Update action is offered after reaching the latest signed version' $f
        [void](Shot 'p1-up-to-date' $newWindow.Handle)
    }
    # A later start of the updated application, whether or not cleanup had needed one.
    Stop-Lab; Start-Sleep 2
    [void](Start-Lab)
    Check ([bool](Wait-Until { Lab-App } 20 200)) 'the updated application starts again' $f
    Start-Sleep 5
    $apps = @(Lab-App); $helpers = @(Lab-Helper).Count
    Write-Host "   second start: apps=$($apps.Count) helpers=$helpers version=$(Installed-Version) phase=$(Phase-Now) hidden=$(Test-Path -LiteralPath (Hidden-Dir $PDir)) sidecars=$((Sidecars).Count)"
    Check ($apps.Count -eq 1 -and $helpers -eq 0) 'after the second start: one application, no helper' $f
    Check ((Installed-Version) -eq '0.6.1' -and (Exe-Hash) -eq $o.NewHash) 'after the second start: still the new version' $f
    Test-PortableConsistent $PDir '0.6.1' $f 'after the second start'
    Check ((Phase-Now) -in @($null, 'healthy')) "after the second start: the transaction is closed as healthy ($(Phase-Now))" $f
    Check (-not (Test-Path -LiteralPath (Hidden-Dir $PDir)) -and (Sidecars).Count -eq 0) 'after the second start: no transaction artifacts' $f
    Check (Extras-Intact $PDir) 'after the second start: the files of the user are still there' $f
    $againWindow = if ($apps.Count) { Open-Settings-Updates $apps[0].ProcessId }
    Check ([bool]$againWindow) 'after the second start: the Updates page opens' $f
    if ($againWindow) {
        $text = Updates-Text $apps[0].ProcessId
        Write-Host "   Updates page after the second start: $text"
        Check ($text -match 'Portable' -and $text -notmatch 'could not|not installed|did not finish|corrupted') 'after the second start: no failure is reported' $f
        [void](Shot 'p1-second-start' $againWindow.Handle)
    }
    Record 'P1' 'Portable: full cycle, cleanup, and subsequent up-to-date check' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phases: $($o.Phases -join '>') | $($o.Elapsed)s")
}

# ----------------------------------------------- P1b: a RUNNING bridge is replaced; cleanup is retried at the next start
function Scenario-p1b {
    Set-Mode 'portable' $PDir
    $script:bridge = $null
    $o = Invoke-Cycle 'p1b' 'none' 150 0 @{
        PortableDir = $PDir
        Prepare = { Plant-Extras $PDir }
        BeforeClick = { param($o, $app) $script:bridge = Start-Bridge $PDir; Write-Host "   a lab bridge ($($script:bridge.Id)) runs from its image" }
    }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Check ($o.Final.Version -eq '0.6.1') "the update completed while the bridge ran (marker $($o.Final.Version))" $f
    Test-PortableConsistent $PDir '0.6.1' $f 'running bridge replaced'
    Check ([bool](Get-Process -Id $script:bridge.Id -ErrorAction SilentlyContinue)) 'the old bridge process is still running (from the renamed old image)' $f
    $leftover = Test-Path -LiteralPath (Hidden-Dir $PDir)
    Write-Host "   hidden folder still present while the old bridge runs: $leftover"
    Check $leftover 'the old image could not be deleted yet: the cleanup is pending, not forced' $f
    Check ((Sidecars).Count -eq 1) 'the sidecar stays so that the next start retries the cleanup' $f
    Check (Extras-Intact $PDir) 'files of the user were not touched' $f
    # The old bridge ends; the next start of the application finishes the cleanup.
    $script:bridge.StandardInput.Close(); [void]$script:bridge.WaitForExit(10000); if (-not $script:bridge.HasExited) { $script:bridge.Kill() }
    Stop-Lab; Start-Sleep 2
    [void](Start-Lab); [void](Wait-Until { Lab-App } 15)
    $gone = Wait-Until { -not (Test-Path -LiteralPath (Hidden-Dir $PDir)) } 30 500
    Check ([bool]$gone) 'after the bridge ended, the next start removed the transaction folder' $f
    Check ((Sidecars).Count -eq 0) 'and the sidecar' $f
    Test-PortableConsistent $PDir '0.6.1' $f 'after the repeated cleanup'
    Record 'P1b' 'Portable: a running Claude Bridge is replaced; the pending cleanup is retried at the next start' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phases: $($o.Phases -join '>')")
}

# --------------------------------------------------------------------- P2: helper killed at critical phases
function Scenario-p2 {
    param([string]$where = 'installing')
    Set-Mode 'portable' $PDir
    $hooks = @{}
    $kill = {
        param($o, $app)
        $h = Wait-Until { Lab-Helper | Select-Object -First 1 } 15 20
        if ($h) { Stop-Process -Id $h.ProcessId -Force -ErrorAction SilentlyContinue; Mark "helper $($h.ProcessId) killed at phase $where" } else { Mark 'no helper to kill' }
    }
    if ($where -eq 'installing') {
        $hooks['installing'] = {
            param($o, $app)
            $dir = $Lab.AppDir
            $mixed = Wait-Until {
                $tx = Get-ChildItem -LiteralPath (Hidden-Dir $dir) -Directory -Force -ErrorAction SilentlyContinue | Select-Object -First 1
                if ($tx) { $old = Join-Path $tx.FullName 'old'; (Test-Path -LiteralPath (Join-Path $old $BridgeName)) -and -not (Test-Path -LiteralPath (Join-Path $old 'agent-usage-monitor.exe')) }
            } 25 15
            $h = Lab-Helper | Select-Object -First 1
            $o.MixedState = "bridge=$(if (Test-Path (Join-Path $dir $BridgeName)) { (Sha (Join-Path $dir $BridgeName)).Substring(0,8) } else { 'absent' }) app=$(if (Test-Path (Join-Path $dir 'agent-usage-monitor.exe')) { (Sha (Join-Path $dir 'agent-usage-monitor.exe')).Substring(0,8) } else { 'absent' })"
            if ($mixed -and $h) { Stop-Process -Id $h.ProcessId -Force -ErrorAction SilentlyContinue; Mark "helper killed with a MIXED pair on disk ($($o.MixedState))"; $o.MixedKill = $true } else { Mark "mixed state not caught (mixed=$([bool]$mixed))" }
        }
    } else { $hooks[$where] = $kill }
    $o = Invoke-Cycle "p2-$where" 'none' 30 0 @{
        PortableDir = $PDir; Env = @{ AUM_LAB_POINT_MS = '500' }
        Prepare = { Plant-Extras $PDir }
        OnPhase = $hooks
    }
    if ($o.Error) { Write-Host "   update-cycle precondition: $($o.Error)" }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    if ($where -eq 'installing') { Check ([bool]$o.MixedKill) "the helper was killed with a mixed pair on disk ($($o.MixedState))" $f }
    $phaseAtCrash = Phase-Now
    Write-Host "   after the crash: phase=$phaseAtCrash marker=$(Installed-Version) apps=$(@(Lab-App).Count) helpers=$(@(Lab-Helper).Count)"
    $done = Restart-And-Settle 150
    Write-Host "   after the restart: phase=$(Phase-Now) marker=$(Installed-Version)"
    $v = Installed-Version
    Check ($v -in @('0.6.0', '0.6.1')) "the marker is of one definite version ($v)" $f
    if ($v -eq '0.6.0') { Portable-Old-Restored $o $f "recovered ($where)" } else { Test-PortableConsistent $PDir '0.6.1' $f "recovered ($where)" }
    Check ((Phase-Now) -in @('healthy', 'rolledback')) "the transaction is closed (phase $(Phase-Now))" $f
    Check ([bool](Wait-Until { Lab-App } 40)) 'an application is running at the end' $f
    Check (@(Lab-Helper).Count -eq 0) 'no helper is left running' $f
    Check (Extras-Intact $PDir) 'files of the user were not touched' $f
    Settings-Kept $f
    # One more start: the cleanup of a finished transaction is finished there.
    Stop-Lab; Start-Sleep 2; [void](Start-Lab); Start-Sleep 8
    Check (-not (Test-Path -LiteralPath (Hidden-Dir $PDir))) 'the hidden folder is gone after the next start' $f
    Check ((Sidecars).Count -eq 0) 'the sidecar is gone' $f
    Record "P2-$where" "Portable: helper killed at phase '$where', then start-up recovery" $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | before restart: $phaseAtCrash | final marker $v | phase $(Phase-Now)")
}

# ----------------------------------------------------------------------- P3: health timeout, P4: locked file
function Scenario-p3 {
    Set-Mode 'portable' $PDir
    $o = Invoke-Cycle 'p3' 'bad-health' 150 0 @{ PortableDir = $PDir; Prepare = { Plant-Extras $PDir } }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Portable-Old-Restored $o $f 'after the health failure'
    Check ((Phase-Now) -eq 'rolledback') "the journal is terminal RolledBack ($(Phase-Now))" $f
    Check (@(Lab-Helper).Count -eq 0) 'no update helper remains after rollback' $f
    Check ([bool](Wait-Until { Lab-App } 40)) 'the old version runs again' $f
    Settings-Kept $f
    Check (Extras-Intact $PDir) 'files of the user were not touched' $f
    Start-Sleep 5
    Check (-not (Test-Path -LiteralPath (Hidden-Dir $PDir))) 'nothing is left in the folder' $f
    # What the user sees in the relaunched old version: the Reverted outcome.
    $np = (Lab-App | Select-Object -First 1).ProcessId
    $win = Open-Settings-Updates $np
    $text = if ($win) { Updates-Text $np } else { '' }
    if ($win) { [void](Shot 'p3-reverted-updates-tab' $win.Handle) }
    Write-Host "   Updates tab after the rollback: $text"
    Check ($text -match 'could not be installed|previous version|restored|reverted') "the Updates tab reports the reverted update ($text)" $f
    Record 'P3' 'Portable: the new version never reports health: rolled back (pair and marker of the old version)' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phases: $($o.Phases -join '>')")
}
function Scenario-p4 {
    Set-Mode 'portable' $PDir
    $o = Invoke-Cycle 'p4' 'lock' 150 0 @{ PortableDir = $PDir; Prepare = { Plant-Extras $PDir } }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Portable-Old-Restored $o $f 'after the locked file'
    Check ([bool](Wait-Until { Lab-App } 40)) 'the old version runs again' $f
    Check (Extras-Intact $PDir) 'files of the user were not touched' $f
    Start-Sleep 4
    Check (-not (Test-Path -LiteralPath (Hidden-Dir $PDir))) 'nothing is left in the folder' $f
    # What the user sees: the rolled-back outcome in the Updates tab of the relaunched application.
    $np = (Lab-App | Select-Object -First 1).ProcessId
    $win = Open-Settings-Updates $np
    $text = if ($win) { Updates-Text $np } else { '' }
    if ($win) { [void](Shot 'p4-reverted-updates-tab' $win.Handle) }
    Write-Host "   Updates tab after the rollback: $text"
    Check ($text -match 'Try again' -and $text -match 'not available|previous version|Reverted|reverted|restored') "the Updates tab shows the refused update as an error state with Try again, not as installed ($text)" $f
    Record 'P4' 'Portable: a locked file: refused at the preflight, nothing changed, error state with Try again' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phases: $($o.Phases -join '>')")
}

# ----------------------------------------------- P5: files substituted between prepare and swap
function Scenario-p5 {
    Set-Mode 'portable' $PDir
    $o = Invoke-Cycle 'p5' 'hold-app' 150 12 @{
        PortableDir = $PDir; Prepare = { Plant-Extras $PDir }
        OnPhase = @{ waitingforexit = {
            param($o, $app)
            $tx = Tx-Folders $Lab.AppDir | Select-Object -First 1
            if ($tx) {
                $target = Join-Path $tx.FullName 'new\agent-usage-monitor.exe'
                $o.EvilHash = $null
                [IO.File]::WriteAllBytes($target, [byte[]](1..4096 | ForEach-Object { 0x41 }))
                $o.EvilHash = Sha $target
                Mark 'the staged new application was REPLACED by other bytes while the application was held'
            } else { Mark 'no transaction folder found to tamper with' }
        } }
    }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Check ([bool]$o.EvilHash) 'a staged file was substituted' $f
    Start-Sleep 3
    Check ((Installed-Version) -eq '0.6.0') "the marker is still 0.6.0 (got $(Installed-Version))" $f
    Check ((Exe-Hash) -eq $o.OldHash) 'the old application is untouched' $f
    Check ((Sha (Join-Path $Lab.AppDir $BridgeName)) -ne $o.EvilHash -and (Exe-Hash) -ne $o.EvilHash) 'the substituted bytes were never installed' $f
    Check ((Tree-Hash $Lab.AppDir) -eq $o.OldTree) 'every file of the folder is byte-identical to before' $f
    Check ((Phase-Now) -in @('failed', 'rolledback')) "the transaction ended as a confirmed failure ($(Phase-Now))" $f
    Check (Extras-Intact $PDir) 'files of the user were not touched' $f
    Record 'P5' 'Portable: a staged file substituted after prepare is never installed' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phases: $($o.Phases -join '>')")
}

# ----------------------------------- P6: junction in place of the update folder; P7: foreign leftovers (DP-6)
function Scenario-p6 {
    Set-Mode 'portable' $PDir
    $decoy = Join-Path $PBase 'decoy'
    Remove-Item -LiteralPath $decoy -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force -Path $decoy | Out-Null
    [IO.File]::WriteAllText((Join-Path $decoy 'keep.txt'), 'keep')
    $o = Invoke-Cycle 'p6' 'none' 60 0 @{
        PortableDir = $PDir
        Prepare = { Plant-Extras $PDir; & cmd.exe /c "mklink /J `"$(Join-Path $PDir '_aum-update')`" `"$decoy`"" | Out-Null }
    }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Check ((Get-ChildItem -LiteralPath $decoy -Force).Count -eq 1 -and ([IO.File]::ReadAllText((Join-Path $decoy 'keep.txt')) -eq 'keep')) 'nothing was written through the junction' $f
    Check ((Installed-Version) -eq '0.6.0' -and (Exe-Hash) -eq $o.OldHash) 'the old version is untouched' $f
    Check ((Phase-Now) -in @('failed', 'rolledback')) "the update failed safely ($(Phase-Now))" $f
    Check ([bool](Wait-Until { Lab-App } 20)) 'the application still runs' $f
    # remove the junction itself (not its target)
    & cmd.exe /c "rmdir `"$(Join-Path $PDir '_aum-update')`"" | Out-Null
    Record 'P6' 'Portable: a junction in place of _aum-update is never followed' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phases: $($o.Phases -join '>')")
}
function Scenario-p7 {
    Set-Mode 'portable' $PDir
    $foreign = '00000000000000000000000000000abc'
    $script:p7ForeignBefore = @{}
    $o = Invoke-Cycle 'p7' 'none' 60 0 @{
        PortableDir = $PDir
        Prepare = {
            Plant-Extras $PDir
            $h = Join-Path $PDir "_aum-update\$foreign\old"
            New-Item -ItemType Directory -Force -Path $h | Out-Null
            $foreignExe = Join-Path $h 'agent-usage-monitor.exe'
            $stray = Join-Path $PDir '_aum-update\stray.bin'
            [IO.File]::WriteAllText($foreignExe, 'foreign old image')
            [IO.File]::WriteAllText($stray, 'stray')
            $script:p7ForeignBefore = @{ exe = Sha $foreignExe; stray = Sha $stray }
            & attrib +h (Join-Path $PDir '_aum-update') | Out-Null
        }
    }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Check ((Phase-Now) -in @('failed', 'rolledback')) "the update was refused ($(Phase-Now))" $f
    $text = Updates-Text $o.OldPid
    Check ($text -match 'was not installed: the _aum-update folder') "the refusal names the foreign files in _aum-update ($text)" $f
    Check ((Installed-Version) -eq '0.6.0' -and (Exe-Hash) -eq $o.OldHash) 'the old version is untouched' $f
    $foreignExe = Join-Path $PDir "_aum-update\$foreign\old\agent-usage-monitor.exe"
    $stray = Join-Path $PDir '_aum-update\stray.bin'
    $kept = (Test-Path -LiteralPath $foreignExe) -and (Test-Path -LiteralPath $stray) -and
        (Sha $foreignExe) -eq $script:p7ForeignBefore.exe -and (Sha $stray) -eq $script:p7ForeignBefore.stray
    Check $kept 'foreign leftovers retain their original SHA-256; none was deleted, restored or overwritten' $f
    # a restart changes nothing either
    Stop-Lab; Start-Sleep 2; [void](Start-Lab); $p7restart = Wait-Until { Lab-App } 20
    Check ([bool]$p7restart) 'the application starts after foreign leftovers are reported' $f
    $kept2 = (Test-Path -LiteralPath $foreignExe) -and (Test-Path -LiteralPath $stray) -and
        (Sha $foreignExe) -eq $script:p7ForeignBefore.exe -and (Sha $stray) -eq $script:p7ForeignBefore.stray
    Check $kept2 'foreign leftovers retain the same SHA-256 after restart' $f
    Check ((Installed-Version) -eq '0.6.0' -and (Exe-Hash) -eq $o.OldHash) 'and the live files are still the old ones' $f
    Record 'P7' 'Portable DP-6: foreign leftovers without a journal are not deleted, restored or overwritten' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phases: $($o.Phases -join '>')")
}

# ---------------------------------------- P8: concurrent transactions and repeated start (helper hangs)
function Scenario-p8 {
    Set-Mode 'portable' $PDir
    # The lab build sleeps AUM_LAB_POINT_MS at every numbered crash point, so the helper stays in its
    # transaction for a long, deterministic time (no race with a suspend).
    $o = $null
    # The check runs inside the OnPhase hook, which only fires when the poller sees the phase. A run in
    # which it never fired proves nothing (the second start was not made): it is repeated once and,
    # if it happens again, reported as such instead of as a product failure.
    foreach ($attempt in 1, 2) {
    $script:p8 = @{ Alive = $false; Refused = $false; Untouched = $false; Fired = $false }
    $o = Invoke-Cycle 'p8' 'none' 150 0 @{
        PortableDir = $PDir; Env = @{ AUM_LAB_POINT_MS = '3000' }; Prepare = { Plant-Extras $PDir }
        OnPhase = @{ installing = {
            param($o, $app)
            $script:p8.Fired = $true
            $script:p8.Alive = [bool](Lab-Helper | Select-Object -First 1)
            $before = @(Lab-App).Count
            $env:AUM_LAB_DIR = $Lab.Feed; $second = Start-Lab; Start-Sleep 10
            $script:p8.Refused = (@(Lab-App).Count -le $before) -and (Phase-Now) -in @('installing', 'waitingforexit', 'installed')
            $script:p8.Phase = Phase-Now
            Write-Host "   second start made while the helper works: apps $before -> $(@(Lab-App).Count), phase $(Phase-Now)"
        } }
    }
    if ($script:p8.Fired) { break }
    Write-Host "   attempt $attempt INCONCLUSIVE: the poller never saw the installing phase, the second start was not made"
    Get-Process | Where-Object { $_.Path -like "$($Lab.Root)\*" -or $_.Path -like "$PDir\*" } | Stop-Process -Force -ErrorAction SilentlyContinue
    }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Check $script:p8.Fired 'the second start was made while the helper held the transaction (not inconclusive)' $f
    Check $script:p8.Alive 'the helper was alive and holding the transaction' $f
    Check $script:p8.Refused "a second start is refused while the transaction is active: no second instance, no second update (phase $($script:p8.Phase))" $f
    [void](Wait-Until { (Phase-Now) -in @('healthy', 'rolledback', 'failed') } 150 500); Start-Sleep 6
    Check ((Installed-Version) -in @('0.6.0', '0.6.1')) "ends in a definite version ($(Installed-Version))" $f
    if ((Installed-Version) -eq '0.6.1') { Test-PortableConsistent $PDir '0.6.1' $f 'after the transaction' }
    Check ([bool](Wait-Until { Lab-App } 40)) 'an application runs afterwards' $f
    Record 'P8' 'Portable: second start refused while the helper holds the transaction; it completes' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | final $(Installed-Version) / $(Phase-Now) | phases: $($o.Phases -join '>')")
}
# ------------------------------------------- P9: write refused, P10: free space refused
function Scenario-p9 {
    Set-Mode 'portable' $PDir
    $who = "$env:USERDOMAIN\$env:USERNAME"
    $denied = $false
    try {
        $o = Invoke-Cycle 'p9' 'none' 60 0 @{
            PortableDir = $PDir
            Prepare = { Plant-Extras $PDir; & icacls $PDir /deny "${who}:(WD,AD)" | Out-Null; $script:denied = $true }
        }
        Show-Timeline $o
    } finally { & icacls $PDir /remove:d $who | Out-Null }
    $f = New-Object System.Collections.Generic.List[string]
    Check ([string]::IsNullOrEmpty((Phase-Now)) -or (Phase-Now) -in @('failed', 'rolledback')) "writing was refused: no transaction started (or it failed safely); phase '$(Phase-Now)'" $f
    Check (-not ($o.Phases -contains 'waitingforexit' -or $o.Phases -contains 'installing')) 'the swap never started' $f
    Check ((Installed-Version) -eq '0.6.0' -and (Exe-Hash) -eq $o.OldHash) 'the old version is untouched' $f
    Check (-not (Test-Path -LiteralPath (Hidden-Dir $PDir))) 'no partial folder was left' $f
    Check ([bool](Wait-Until { Lab-App } 20)) 'the application still runs' $f
    Record 'P9' 'Portable: write permission refused in the folder: not offered or failed safely, nothing changed' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phases: $($o.Phases -join '>')")
}
function Scenario-p10 {
    Set-Mode 'portable' $PDir
    $o = Invoke-Cycle 'p10' 'none' 60 0 @{ PortableDir = $PDir; Env = @{ AUM_LAB_FREE_BYTES = '1000000' }; Prepare = { Plant-Extras $PDir } }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Check ((Phase-Now) -in @('failed', 'rolledback')) "the update was refused for lack of space ($(Phase-Now))" $f
    Check ((Installed-Version) -eq '0.6.0' -and (Exe-Hash) -eq $o.OldHash) 'the old version is untouched' $f
    Check (-not (Test-Path -LiteralPath (Hidden-Dir $PDir))) 'nothing was written' $f
    Record 'P10' 'Portable: insufficient free space (measurement injected in the lab build; a real full disk is NOT TESTED)' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phases: $($o.Phases -join '>')")
}

# ---------------------------------------------------------------------- P11: unbroken Unconfirmed
# A swap that cannot be rolled back exactly: the helper is paused mid-swap, an unknown file takes the
# place of a not yet swapped one and the application is held, so the restore meets a file that is
# neither old nor new. The transaction must end Broken (Unconfirmed), nothing may be deleted.
function Scenario-p11 {
    Set-Mode 'portable' $PDir
    $held = $null
    $o = Invoke-Cycle 'p11' 'none' 90 0 @{
        PortableDir = $PDir; Env = @{ AUM_LAB_POINT_MS = '600' }
        Prepare = { Plant-Extras $PDir }
        OnPhase = @{ installing = {
            param($o, $app)
            $dir = $Lab.AppDir
            [void](Wait-Until {
                $tx = Get-ChildItem -LiteralPath (Hidden-Dir $dir) -Directory -Force -ErrorAction SilentlyContinue | Select-Object -First 1
                if ($tx) { Test-Path -LiteralPath (Join-Path $tx.FullName "old\$BridgeName") }
            } 25 15)
            # bridge swapped; the application and LICENSE are not yet: an unknown LICENSE, and the application locked
            [IO.File]::WriteAllText((Join-Path $dir 'LICENSE'), 'a file the update does not know')
            $script:p11lock = [IO.File]::Open((Join-Path $dir 'agent-usage-monitor.exe'), 'Open', 'Read', 'Read')
            Mark 'LICENSE replaced by an unknown file and the application image locked, mid-swap'
        } }
    }
    Show-Timeline $o
    if ($script:p11lock) { $script:p11lock.Close() }
    $f = New-Object System.Collections.Generic.List[string]
    [void](Wait-Until { (Phase-Now) -in @('rollingback', 'rolledback', 'failed') } 60 500)
    Start-Sleep 6
    $text = ''
    $np = (Lab-App | Select-Object -First 1).ProcessId
    Write-Host "   phase=$(Phase-Now) marker=$(Installed-Version) apps=$(@(Lab-App).Count)"
    $license = [IO.File]::ReadAllText((Join-Path $Lab.AppDir 'LICENSE'))
    Check ($license -eq 'a file the update does not know') 'the unknown file was neither overwritten nor deleted' $f
    $leftover = Tx-Folders $Lab.AppDir
    Check ($leftover.Count -ge 1) 'the transaction folder (with the old files) is kept for a human decision, not deleted' $f
    Write-Host "   the update area recovery marker: $(Get-ChildItem (Update-Dir) -Filter 'recovery-*.json' -ErrorAction SilentlyContinue | ForEach-Object { Get-Content $_.FullName -Raw })"
    # The next start must not repeat or clean up anything automatically (DP-6): same state, and the interface says Unconfirmed.
    Stop-Lab; Start-Sleep 2
    $a = Start-Lab; Start-Sleep 8
    $np = (Lab-App | Select-Object -First 1).ProcessId
    if ($np) {
        $win = Open-Settings-Updates $np
        if ($win) { $text = Updates-Text $np; [void](Shot 'p11-unconfirmed-updates-tab' $win.Handle) }
    }
    Write-Host "   Updates tab: $text"
    Check ((Tx-Folders $Lab.AppDir).Count -ge 1) 'still not deleted after a restart' $f
    Check ([IO.File]::ReadAllText((Join-Path $Lab.AppDir 'LICENSE')) -eq 'a file the update does not know') 'the unknown file is still untouched after a restart' $f
    Check ($text -match 'could not be confirmed|Unconfirmed|not confirmed|cannot confirm|verify') "the Updates tab reports that the state could not be confirmed ($text)" $f
    Record 'P11' 'Portable: a restore that cannot be exact: Unconfirmed, no automatic delete or overwrite' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phase $(Phase-Now), marker $(Installed-Version)")
}

# ---------------------------------------------------------------------- P12: cancel during the download
function Scenario-p12 {
    Set-Mode 'portable' $PDir
    $o = Invoke-Cycle 'p12' 'none' 40 0 @{
        PortableDir = $PDir; Prepare = { Plant-Extras $PDir }
        OnPhase = @{ downloading = { param($o, $app) Start-Sleep -Milliseconds 2500; $r = Ui-Child 'click' $app.Id 'Cancel'; Mark "clicked Cancel ($r)"; $o.CancelClicked = $r } }
    }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Start-Sleep 3
    Check ($o.CancelClicked -and $o.CancelClicked -ne 'NOBUTTON') 'the Cancel button was found and clicked during the download' $f
    Check ((Installed-Version) -eq '0.6.0' -and (Exe-Hash) -eq $o.OldHash -and (Tree-Hash $Lab.AppDir) -eq $o.OldTree) 'the folder is byte-identical to before' $f
    Check (-not (Test-Path -LiteralPath (Hidden-Dir $PDir))) 'nothing was extracted' $f
    $staging = @(Get-ChildItem (Join-Path (Update-Dir) 'staging') -File -ErrorAction SilentlyContinue).Count
    Check ($staging -eq 0) "no partial download is left ($staging files)" $f
    Check ([bool](Wait-Until { Lab-App } 10)) 'the application keeps running (a cancel is not a failure)' $f
    $text = Updates-Text $o.OldPid
    Write-Host "   Updates tab after Cancel: $text"
    Record 'P12' 'Portable: Cancel during the download leaves nothing behind' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phases: $($o.Phases -join '>')")
}

# ------------------------------------------ P13: paths (Cyrillic and spaces, long, OneDrive) and gate refusals
function Scenario-pathcase {
    param([string]$id, [string]$dir, [string]$label)
    Set-Mode 'portable' $dir
    $o = Invoke-Cycle "p13-$id" 'none' 150 0 @{
        PortableDir = $dir; Env = @{ AUM_LAB_POINT_MS = '2000' }; Prepare = { Plant-Extras $dir }
        OnPhase = @{ waitingforexit = {
            param($o, $app)
            $sidecar = Sidecars | Select-Object -First 1
            if ($sidecar) {
                try {
                    $targetJson = [IO.File]::ReadAllText($sidecar.FullName, [Text.Encoding]::UTF8)
                    $target = $targetJson | ConvertFrom-Json
                    # Read the explicit active target from the lab context rather than
                    # relying on dynamic scope for Scenario-pathcase's local parameter.
                    $expected = (Resolve-Path -LiteralPath $Lab.AppDir).ProviderPath
                    $o.CanonicalSidecarPath = [string]$target.dir
                    $targetKey = Canonical-PathKey $target.dir
                    $expectedKey = Canonical-PathKey $expected
                    $o.CanonicalPathDiagnostics = [ordered]@{
                        Rooted = [IO.Path]::IsPathRooted($target.dir)
                        Expected = $expected
                        TargetKey = $targetKey
                        ExpectedKey = $expectedKey
                    }
                    $o.CanonicalPathCheck = [IO.Path]::IsPathRooted($target.dir) -and $targetKey -ceq $expectedKey
                    if ($id -eq 'long') {
                        $o.ExecutablePathLength = (Join-Path $dir 'agent-usage-monitor.exe').Length
                        $o.DeepTransactionPathLength = (Join-Path $dir "_aum-update\$($target.tx)\new\agent-usage-monitor.exe").Length
                    }
                } catch { $o.CanonicalPathCheck = $false; $o.CanonicalPathError = $_.Exception.Message }
            } else { $o.CanonicalPathCheck = $false; $o.CanonicalPathError = 'target sidecar was not present at WaitingForExit' }
        } }
    }
    Show-Timeline $o
    if ($o.CanonicalPathDiagnostics) { Write-Host ('   canonical path diagnostics: ' + ($o.CanonicalPathDiagnostics | ConvertTo-Json -Compress)) }
    $f = New-Object System.Collections.Generic.List[string]
    Check ([bool]$o.CanonicalPathCheck) "the sidecar target is the canonicalized existing folder ($($o.CanonicalSidecarPath))" $f
    if ($id -eq 'long') {
        Check ($o.ExecutablePathLength -lt 260 -and $o.DeepTransactionPathLength -ge 260) "the executable path stays below MAX_PATH while transaction files exceed it (exe=$($o.ExecutablePathLength), transaction=$($o.DeepTransactionPathLength))" $f
    }
    Check ($o.AvailableText -match '0\.6\.1') "the update is offered ($($o.AvailableText))" $f
    Check ($o.Final.Version -eq '0.6.1') "completed: the marker says 0.6.1 (got $($o.Final.Version))" $f
    if ($o.Final.Version -eq '0.6.1') { Test-PortableConsistent $dir '0.6.1' $f $label }
    $o.PayloadEvidence = @('aum-portable.json', 'agent-usage-monitor.exe', $BridgeName, 'LICENSE', 'README.md') | ForEach-Object {
        $path = Join-Path $dir $_
        if (Test-Path -LiteralPath $path -PathType Leaf) {
            $item = Get-Item -LiteralPath $path
            [pscustomobject]@{ Name = $_; Length = $item.Length; Sha256 = Sha $path }
        }
    }
    Write-Host ('   installed payload SHA-256: ' + ($o.PayloadEvidence | ConvertTo-Json -Compress))
    Check (Extras-Intact $dir) 'files of the user were not touched' $f
    $hidden = Hidden-Dir $dir
    $cleaned = Wait-Until { -not (Test-Path -LiteralPath $hidden) } 30 500
    if (-not $cleaned -and (Test-Path -LiteralPath $hidden)) {
        $o.HiddenLeftovers = @(Get-ChildItem -LiteralPath $hidden -Force -Recurse -ErrorAction SilentlyContinue | ForEach-Object {
            [pscustomobject]@{
                RelativePath = $_.FullName.Substring($hidden.Length).TrimStart('\')
                Length = if ($_.PSIsContainer) { $null } else { $_.Length }
                Sha256 = if ($_.PSIsContainer) { $null } else { Sha $_.FullName }
            }
        })
        Write-Host ('   staged cleanup leftovers: ' + ($o.HiddenLeftovers | ConvertTo-Json -Compress))
    }
    Check ([bool]$cleaned) 'the hidden folder was cleaned up within 30 seconds' $f
    Record "P13-$id" "Portable path: $label ($($dir.Length) chars)" $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phases: $($o.Phases -join '>') | $($o.Elapsed)s")
}
function Scenario-p13a {
    # Windows PowerShell 5.1 decodes UTF-8 scripts without a BOM as the ANSI
    # code page. Build the actual Unicode test path explicitly so the native
    # harness never silently substitutes mojibake folder names.
    $name = -join @(
        [char]0x041F, [char]0x043E, [char]0x0440, [char]0x0442, [char]0x0430,
        [char]0x0442, [char]0x0438, [char]0x0432, [char]0x043D, [char]0x0430,
        ' AUM (', [char]0x0442, [char]0x0435, [char]0x0441, [char]0x0442, ') 1'
    )
    Scenario-pathcase 'cyrillic' (Join-Path $PBase $name) 'Cyrillic name with spaces and parentheses'
}
function Scenario-p13b {
    $long = $PBase; $i = 0
    while ($long.Length -lt 190) { $i++; $long = Join-Path $long ('segment-number-{0:D2}-of-a-long-path' -f $i) }
    Scenario-pathcase 'long' (Join-Path $long 'AUM') 'long path (exe path under 260, files inside the update folder beyond it)'
}
function Scenario-p13c {
    if (-not (Test-Path $env:OneDrive)) { Record 'P13-onedrive' 'OneDrive folder' 'NOT TESTED' 'no OneDrive folder'; return }
    $root = Join-Path $env:OneDrive 'AUMLab-QA-temp'
    if (Test-Path -LiteralPath $root) { throw "refusing to use pre-existing OneDrive QA path: $root" }
    $dir = Join-Path $root 'AUM Portable'
    try { Scenario-pathcase 'onedrive' $dir 'a folder inside OneDrive (files-on-demand client)' }
    finally {
        $result = @($Results | Where-Object { $_.Id -eq 'P13-onedrive' } | Select-Object -Last 1)
        if ($result.Count -and $result[0].Verdict -ne 'PASS') {
            # Retain a failed OneDrive tree for lock/cleanup-retry diagnostics.
            # It is removed only after the owner has captured the pending state.
            Write-Host "   preserved failed OneDrive QA target for diagnostics: $dir"
        } else {
            Remove-Portable $dir
            Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

# --------------------------------------------------- P14: DP-5 / gate: folders that must NOT self-update
function Scenario-p14 {
    Set-Mode 'portable' $PDir
    $f = New-Object System.Collections.Generic.List[string]
    $cases = [ordered]@{}
    $cases['read-only application'] = { & attrib +r (Join-Path $PDir 'agent-usage-monitor.exe') | Out-Null }
    $cases['no marker'] = { Remove-Item -LiteralPath (Join-Path $PDir 'aum-portable.json') -Force }
    $cases['marker of another version'] = { $m = Join-Path $PDir 'aum-portable.json'; [IO.File]::WriteAllText($m, ([IO.File]::ReadAllText($m).Replace('"version":"0.6.0"', '"version":"0.9.9"'))) }
    $cases['application modified after packaging'] = { $e = Join-Path $PDir 'agent-usage-monitor.exe'; $fs = [IO.File]::Open($e, 'Append'); $fs.WriteByte(0); $fs.Close() }
    $cases['started through a junction'] = { $script:via = Join-Path $PBase 'jlink'; & cmd.exe /c "rmdir `"$via`" 2>nul"; & cmd.exe /c "mklink /J `"$via`" `"$PDir`"" | Out-Null }
    foreach ($name in $cases.Keys) {
        Reset-Lab; Plant-Settings; Feed-Reset; Remove-Portable $PDir; Install-Portable '0.6.0' $PDir; Publish-Feed '0.6.1'
        $script:via = $null
        & $cases[$name]
        $exeDir = if ($script:via) { $script:via } else { $PDir }
        if ($script:via) { $Lab.AppDir = $script:via; [void]$Lab.Extra.Add($script:via) }
        $env:AUM_LAB_DIR = $Lab.Feed
        $exe = Join-Path $exeDir 'agent-usage-monitor.exe'
        $app = Start-Process -FilePath $exe -PassThru -WorkingDirectory $exeDir
        # Open-Settings-Updates waits (with a deadline) for this PID's own tray
        # window; no fixed startup delay and no global class-only window lookup.
        $win = Open-Settings-Updates $app.Id
        $text = if ($win) { Updates-Text $app.Id } else { 'NO WINDOW' }
        [void](Ui-Child 'click' $app.Id 'Check for updates'); Start-Sleep 4
        $btn = Ui-Child 'button' $app.Id 'Update'
        if ($win) { [void](Shot ('p14-' + ($name -replace '[^a-z]', '-')) $win.Handle) }
        Write-Host "   [$name] Updates tab: $text | Update button: $btn"
        Check ($btn -ne 'YES') "no Update is offered for: $name" $f
        Check ($text -match 'Open release' -and $text -notmatch 'Preparing the installation|Downloading \d|\| Cancel \|') "the tab only offers the release page (manual update), no self-update flow: $name" $f
        Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue; Start-Sleep 1
        & attrib -r (Join-Path $PDir 'agent-usage-monitor.exe') 2>$null | Out-Null
        $Lab.AppDir = $PDir
    }
    & cmd.exe /c "rmdir `"$(Join-Path $PBase 'jlink')`" 2>nul" | Out-Null
    Record 'P14' 'Portable gate: read-only, no marker, wrong marker, modified EXE and a junction in the path are not offered an update' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) ($f -join '; ')
}

function Scenario-p2a { Scenario-p2 'waitingforexit' }
function Scenario-p2b { Scenario-p2 'installing' }
function Scenario-p2c { Scenario-p2 'installed' }

# ---------------------------------------------------------- N1 failure/restart probes
function Revoke-LabReleaseKey {
    $statusPath = Join-Path $Lab.Feed 'key-status.json'
    $manifestPath = Join-Path $Lab.Feed 'release-manifest.json'
    $status = Get-Content -LiteralPath $statusPath -Raw | ConvertFrom-Json
    $manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
    $nextStatement = [int]$status.statement_id + 1
    $status.statement_id = $nextStatement
    $status.revoked_key_ids = @($status.revoked_key_ids) + [string]$Pub.relid
    $random = [Security.Cryptography.RandomNumberGenerator]::Create()
    $seedBytes = New-Object byte[] 32
    try { $random.GetBytes($seedBytes) } finally { $random.Dispose() }
    $newSeed = [BitConverter]::ToString($seedBytes).Replace('-', '').ToLowerInvariant()
    $newKey = @(Tool pub $newSeed)
    if ($LASTEXITCODE -ne 0 -or $newKey.Count -ne 2 -or $newKey[0] -notmatch '^[0-9a-f]{64}$' -or $newKey[1] -notmatch '^[0-9a-f]{16}$') {
        throw 'cannot create the ephemeral rotated lab release key'
    }
    $status.release_keys = @(@{ key_id = $newKey[1]; public_key = $newKey[0]; not_before = [int64]$status.issued_at })
    $manifest.key_status_id = $nextStatement
    Write-Bytes $statusPath (Json $status)
    Write-Bytes $manifestPath (Json $manifest)
    Tool sign status $Seeds.root $statusPath (Join-Path $Lab.Feed 'key-status.json.sig')
    Tool sign manifest $Seeds.release $manifestPath (Join-Path $Lab.Feed 'release-manifest.json.sig')

    # The helper rechecks the signed bundle saved beside this transaction's ZIP,
    # not the live feed. Replace those exact staged documents with the newly
    # signed revocation statement and matching manifest.
    $staged = Journal-StagedPackage
    Copy-Item -LiteralPath $statusPath -Destination ($staged.FullName + '.status') -Force
    Copy-Item -LiteralPath (Join-Path $Lab.Feed 'key-status.json.sig') -Destination ($staged.FullName + '.status.sig') -Force
    Copy-Item -LiteralPath $manifestPath -Destination ($staged.FullName + '.manifest') -Force
    Copy-Item -LiteralPath (Join-Path $Lab.Feed 'release-manifest.json.sig') -Destination ($staged.FullName + '.manifest.sig') -Force
}

function Wait-For-MixedPortablePair([string]$dir) {
    Wait-Until {
        $tx = Get-ChildItem -LiteralPath (Hidden-Dir $dir) -Directory -Force -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($tx) {
            (Test-Path -LiteralPath (Join-Path $tx.FullName "old\$BridgeName")) -and
                -not (Test-Path -LiteralPath (Join-Path $dir $BridgeName))
        }
    } 30 15
}

function Start-Second-N1Restart($f, [string]$treeHash, [string]$expectedPhase) {
    Stop-Lab; Start-Sleep 2; [void](Start-Lab)
    $app = Wait-Until { Lab-App | Select-Object -First 1 } 20 200
    Start-Sleep 3
    Check ([bool]$app) 'AUM starts on the second consecutive restart' $f
    Check ((Phase-Now) -eq $expectedPhase) "the journal stays at the same terminal/unconfirmed phase ($expectedPhase)" $f
    Check ((Tree-Hash $Lab.AppDir) -eq $treeHash) 'the second restart does not change installation files' $f
    Check (@(Lab-Helper).Count -eq 0) 'no helper recovery loop starts on the second restart' $f
}

function Scenario-n1trustwaiting {
    Set-Mode 'portable' $PDir
    $script:N1WaitingRevoked = $false
    $o = Invoke-Cycle 'n1-trust-waiting' 'hold-app' 100 30 @{
        PortableDir = $PDir; Env = @{ AUM_LAB_POINT_MS = '250' }
        Prepare = { Plant-Extras $PDir }
        OnPhase = @{ waitingforexit = {
            param($o, $app)
            Revoke-LabReleaseKey
            $script:N1WaitingRevoked = $true
            Mark 'release key revoked while journal was WaitingForExit and AUM was held open'
        } }
    }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Check ($script:N1WaitingRevoked -and $o.Phases -contains 'waitingforexit') 'trust was revoked at WaitingForExit' $f
    $authTrace = Auth-Trace-Path
    Check (Test-HelperAuthorizationTrace $authTrace 'WindowsPortable' 'KeyRevoked') 'the helper process actually refused authorization for the revoked release key' $f
    Check ((Phase-Now) -eq 'failed') "authorization refusal closed the transaction as Failed ($(Phase-Now))" $f
    Check ((Installed-Version) -eq '0.6.0' -and (Exe-Hash) -eq $o.OldHash -and (Tree-Hash $PDir) -eq $o.OldTree) 'no installation file changed before the authorization refusal' $f
    [void](Start-Lab)
    $restartedApp = Wait-Until { Lab-App | Select-Object -First 1 } 30
    Check ([bool]$restartedApp) 'AUM starts on the first restart after the early refusal' $f
    Check (@(Lab-Helper).Count -eq 0) 'the failed transaction has no helper left' $f
    Check ((Installed-Version) -eq '0.6.0' -and (Exe-Hash) -eq $o.OldHash) 'the original application remains installed and launches after rejection' $f
    Settings-Kept $f
    if ($restartedApp) {
        $updatesWin = Open-Settings-Updates $restartedApp.ProcessId
        $rejectionText = if ($updatesWin) { Updates-Text $restartedApp.ProcessId } else { '' }
        Check ([bool]$updatesWin) 'the original app opens Updates after the authorization refusal' $f
        Check ($rejectionText -match 'could not|failed|Try again|previous version|restored|unconfirmed') "the UI reports the rejected update state ($rejectionText)" $f
        if ($updatesWin) { [void](Shot 'authorization-rejected-updates' $updatesWin.Handle) }
    }
    $tree = Tree-Hash $PDir
    Start-Second-N1Restart $f $tree 'failed'
    Record 'N1-trust-waiting' 'N1: revoked release trust at WaitingForExit closes safely and survives two starts' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) ($f -join '; ')
}

function Scenario-n1trustinstalling {
    Set-Mode 'portable' $PDir
    $script:N1InstallingRevoked = $false
    $hooks = @{ installing = {
        param($o, $app)
        $mixed = Wait-For-MixedPortablePair $Lab.AppDir
        $helper = Lab-Helper | Select-Object -First 1
        if ($mixed -and $helper) {
            Revoke-LabReleaseKey
            $script:N1InstallingRevoked = $true
            Stop-Process -Id $helper.ProcessId -Force -ErrorAction SilentlyContinue
            Mark 'release key revoked in Installing; helper killed after a live/backup pair was split'
        }
    } }
    $o = Invoke-Cycle 'n1-trust-installing' 'none' 35 0 @{
        PortableDir = $PDir; Env = @{ AUM_LAB_POINT_MS = '500' }
        Prepare = { Plant-Extras $PDir }; OnPhase = $hooks
    }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Check ([bool]$script:N1InstallingRevoked) 'trust was revoked while the journal was Installing and files were mixed' $f
    $authTrace = Auth-Trace-Path
    Check (Test-HelperAuthorizationTrace $authTrace 'WindowsPortable' 'authorized') 'the helper had authorized the package before recovery testing revoked it' $f
    $before = Phase-Now
    $settled = Restart-And-Settle 150
    Check ([bool]$settled) "startup recovery reached a terminal phase (started at $before)" $f
    Check ((Phase-Now) -eq 'rolledback') "revoked package recovery rolled back safely ($(Phase-Now))" $f
    Portable-Old-Restored $o $f 'after revoked trust recovery'
    Check ([bool](Wait-Until { Lab-App } 40)) 'AUM runs after the rollback' $f
    Check (@(Lab-Helper).Count -eq 0) 'the recovery helper exited' $f
    $tree = Tree-Hash $PDir
    Start-Second-N1Restart $f $tree 'rolledback'
    Record 'N1-trust-installing' 'N1: revoked release trust during Installing does not block verified rollback' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) ($f -join '; ')
}

function Scenario-n1stagedmissing {
    Set-Mode 'portable' $PDir
    $script:N1MissingZipKilled = $false
    $hooks = @{ installing = {
        param($o, $app)
        $mixed = Wait-For-MixedPortablePair $Lab.AppDir
        $helper = Lab-Helper | Select-Object -First 1
        if ($mixed -and $helper) {
            Stop-Process -Id $helper.ProcessId -Force -ErrorAction SilentlyContinue
            $script:N1MissingZipKilled = $true
            Mark 'helper killed in Installing after a split live/backup pair'
        }
    } }
    $o = Invoke-Cycle 'n1-staged-missing' 'none' 35 0 @{
        PortableDir = $PDir; Env = @{ AUM_LAB_POINT_MS = '500' }
        Prepare = { Plant-Extras $PDir }; OnPhase = $hooks
    }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Check ([bool]$script:N1MissingZipKilled) 'helper interruption left an unfinished Installing transaction' $f
    $staged = $null
    try { $staged = Journal-StagedPackage } catch { Check $false "journal-owned staged package resolves before removal: $($_.Exception.Message)" $f }
    if ($staged) { [IO.File]::Delete($staged.FullName) }
    Check ($staged -and -not (Test-Path -LiteralPath $staged.FullName -PathType Leaf)) 'the exact journal-owned staged package is absent before recovery' $f
    $settled = Restart-And-Settle 150
    Check ([bool]$settled -and (Phase-Now) -eq 'rolledback') "missing-package recovery closed as RolledBack ($(Phase-Now))" $f
    Portable-Old-Restored $o $f 'after recovery without staged ZIP'
    Check ([bool](Wait-Until { Lab-App } 40)) 'AUM runs after recovery without the ZIP' $f
    Check (@(Lab-Helper).Count -eq 0) 'the missing-ZIP recovery helper exited' $f
    $tree = Tree-Hash $PDir
    Start-Second-N1Restart $f $tree 'rolledback'
    Record 'N1-staged-missing' 'N1: missing staged ZIP during Installing permits safe rollback and stable restart' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) ($f -join '; ')
}

function Scenario-n1sidecar([string]$mode) {
    Set-Mode 'portable' $PDir
    $script:N1SidecarKilled = $false
    $hooks = @{ installing = {
        param($o, $app)
        $mixed = Wait-For-MixedPortablePair $Lab.AppDir
        $helper = Lab-Helper | Select-Object -First 1
        if ($mixed -and $helper) {
            Stop-Process -Id $helper.ProcessId -Force -ErrorAction SilentlyContinue
            $script:N1SidecarKilled = $true
            Mark "helper killed at Installing before the $mode sidecar case"
        }
    } }
    $o = Invoke-Cycle "n1-sidecar-$mode" 'none' 35 0 @{
        PortableDir = $PDir; Env = @{ AUM_LAB_POINT_MS = '500' }
        Prepare = { Plant-Extras $PDir }; OnPhase = $hooks
    }
    Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Check ([bool]$script:N1SidecarKilled) 'an unfinished Installing transaction exists' $f
    $sidecar = Sidecars | Select-Object -First 1
    Check ([bool]$sidecar) 'the transaction sidecar exists before mutation' $f
    if ($sidecar) {
        if ($mode -eq 'missing') { [IO.File]::Delete($sidecar.FullName) }
        else { [IO.File]::WriteAllBytes($sidecar.FullName, [Text.Encoding]::UTF8.GetBytes('{"schema":999,"tampered":true}')) }
    }
    $treeBefore = Tree-Hash $PDir
    if ((Phase-Now) -in @('waitingforexit', 'installing', 'rollingback')) { Start-Sleep 22 }
    [void](Start-Lab)
    $first = Wait-Until { Lab-App | Select-Object -First 1 } 25 200
    Start-Sleep 5
    Check ([bool]$first) 'AUM launches after a sidecar refusal' $f
    Check ((Phase-Now) -eq 'installing') "authoritative unfinished journal is preserved ($(Phase-Now))" $f
    Check ((Tree-Hash $PDir) -eq $treeBefore) 'sidecar refusal leaves all mixed installation files untouched' $f
    Check (@(Lab-Helper).Count -eq 0) 'no recovery helper is handed off for an unbound transaction' $f
    Check ((Get-ChildItem -LiteralPath (Update-Dir) -Filter 'recovery-*.json' -File -ErrorAction SilentlyContinue).Count -ge 1) 'a Broken/Unconfirmed recovery marker is recorded' $f
    if ($mode -eq 'missing') { Check ((Sidecars).Count -eq 0) 'the missing sidecar remains absent' $f }
    else { Check ((Get-Content $sidecar.FullName -Raw) -eq '{"schema":999,"tampered":true}') 'the corrupt sidecar remains untouched' $f }
    $appPid = (Lab-App | Select-Object -First 1).ProcessId
    $win = if ($appPid) { Open-Settings-Updates $appPid } else { $null }
    $text = if ($win) { Updates-Text $appPid } else { '' }
    Check ($text -match 'could not be confirmed|Unconfirmed|not confirmed|cannot confirm|verify') "the UI reports Unconfirmed ($text)" $f
    $updateButton = if ($appPid) { Ui-Child 'button' $appPid 'Update' } else { 'NOAPP' }
    Check ($updateButton -ne 'YES') 'a new update is not offered while the transaction is unconfirmed' $f
    Start-Second-N1Restart $f $treeBefore 'installing'
    Check ((Tree-Hash $PDir) -eq $treeBefore) 'a second restart still leaves the files untouched' $f
    Record "N1-sidecar-$mode" "N1: $mode sidecar fails closed, reports Unconfirmed, and does not loop" $(if ($f.Count) { 'FAIL' } else { 'PASS' }) ($f -join '; ')
}

function Scenario-n1sidecarmissing { Scenario-n1sidecar 'missing' }
function Scenario-n1sidecarcorrupt { Scenario-n1sidecar 'corrupt' }
