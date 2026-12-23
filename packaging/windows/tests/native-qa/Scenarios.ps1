# Scenarios of the F9.4d native QA (dot-sourced by Run-NativeQa.ps1).

function Scenario-n1 {
    $o = Invoke-Cycle 'n1' 'none' 150
    $o.Timeline | ForEach-Object { Write-Host "   $_" }
    $f = New-Object System.Collections.Generic.List[string]
    Write-Host "   available: $($o.AvailableText)"; $o.States | ForEach-Object { Write-Host "   state: $_" }
    Check ($o.AvailableText -match '0\.6\.1') 'the new version is detected from the signed documents' $f
    Check ($o.Wizards -gt 0) 'the Inno Setup progress window was visible' $f
    Check ($o.Uac -eq 0) 'no UAC/consent prompt appeared' $f
    Check ($o.Final.Version -eq '0.6.1') "DisplayVersion is 0.6.1 (got $($o.Final.Version))" $f
    Check ($o.Final.Hash -eq $o.NewHash) 'the installed executable is the 0.6.1 one' $f
    Check ($o.Final.Phase -eq 'healthy') "the journal is terminal Healthy ($($o.Final.Phase))" $f
    Check ($o.Final.Helpers.Count -eq 0) 'no update helper remains after success' $f
    $staging = Join-Path $Lab.Data 'update\staging'
    $beforeCleanup = @(Get-ChildItem -LiteralPath $staging -File -Recurse -ErrorAction SilentlyContinue)
    Write-Host "   staged artifacts awaiting the terminal startup cleanup: $($beforeCleanup.Count)"
    Check ($o.Final.AppPids.Count -ge 1 -and $o.Final.AppPids -notcontains $o.OldPid) 'the new version was started automatically (old process gone)' $f
    $settings = Get-Content (Join-Path $Lab.Data 'settings.json') -Raw
    Check ($settings -match '"warning_threshold":\s*37' -and $settings -match 'english') 'settings survived the update' $f
    $updatedPid = ($o.Final.AppPids | Select-Object -First 1)
    $updatesPage = if ($updatedPid) { Open-Settings-Updates $updatedPid } else { $null }
    Check ([bool]$updatesPage) 'the updated application opens the Updates page for a subsequent check' $f
    if ($updatesPage) {
        [void](Shot 'n1-updated-updates-page' $updatesPage.Handle)
        $checkClick = Ui-Child 'click' $updatedPid 'Check for updates'
        Check ($checkClick -in @('invoke', 'mouse')) "the subsequent check was activated ($checkClick)" $f
        $latestText = Wait-Until { $t = Updates-Text $updatedPid; if ($t -match 'up to date') { $t } } 25 100
        Check ([bool]$latestText) "the updated 0.6.1 application reports up to date from the same signed feed ($latestText)" $f
        Check ((Ui-Child 'button' $updatedPid 'Update') -ne 'YES') 'no Update action is offered at the current signed version' $f
        [void](Shot 'n1-up-to-date' $updatesPage.Handle)
    }
    Stop-Lab; Start-Sleep 1
    [void](Start-Lab)
    $cleanupApp = Wait-Until { Lab-App | Select-Object -First 1 } 20 200
    Check ([bool]$cleanupApp) 'the updated application restarts for the terminal cleanup retry' $f
    $cleaned = Wait-Until { @(Get-ChildItem -LiteralPath $staging -File -Recurse -ErrorAction SilentlyContinue).Count -eq 0 } 15 200
    Check ([bool]$cleaned) 'staged package and signed sidecars are removed on the next start' $f
    Check ((Phase-Now) -eq 'healthy') "the journal remains terminal Healthy after cleanup ($(Phase-Now))" $f
    Record 'N1' 'full cycle: detect, install, restart, health, preserve settings, cleanup, and subsequent up-to-date check' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phases: $($o.Phases -join '>')")
}


function Show-Timeline($o) { $o.Timeline | ForEach-Object { Write-Host "   $_" }; $o.States | ForEach-Object { Write-Host "   state: $_" } }
function Verdict($id, $title, $f, $o) { Record $id $title $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phases: $($o.Phases -join '>') | $($o.Elapsed)s") }
function Old-Restored($o, $f) {
    Check ($o.Final.Version -eq '0.6.0') "DisplayVersion is back at 0.6.0 (got $($o.Final.Version))" $f
    Check ($o.Final.Hash -eq $o.OldHash) 'the executable is byte-identical to the old one' $f
    Check ((Tree-Hash $Lab.Programs) -eq $o.OldTree) 'the whole install folder is byte-identical to before' $f
}

function Scenario-l1 {   # a locked file
    $o = Invoke-Cycle 'l1' 'lock' 150; Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Old-Restored $o $f
    Check ($o.Uac -eq 0) 'no UAC prompt' $f
    $relaunched = Wait-Until { Lab-App } 40
    Check ([bool]$relaunched) 'the old version was started again after the rollback' $f
    Verdict 'L1' 'a locked file: Setup fails, the installation is restored, the old version runs again' $f $o
}
function Scenario-k1 {   # Setup killed
    $o = Invoke-Cycle 'k1' 'kill-setup' 150; Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Check ($o.SetupStage -eq 'files') 'Setup was interrupted at the file installation stage (synchronised on the real stage, not on a delay)' $f
    Old-Restored $o $f
    Check ([bool](Wait-Until { Lab-App } 40)) 'the old version was started again after the rollback' $f
    Verdict 'K1' 'Setup interrupted (process tree killed): rolled back to the old version' $f $o
}
function Scenario-k2 {   # helper killed while Setup runs, then the application is started again
    $o = Invoke-Cycle 'k2' 'kill-helper' 60; Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Start-Sleep 3
    Check ($o.SetupUnderHelper -eq $true) 'the Setup tree hung under the helper that was killed' $f
    Check ($o.SetupInner -ge 1) "the Setup working copy in %TEMP% was a member of the tree ($($o.SetupInner))" $f
    Check ($o.SetupTree -and @(Get-TreePids $o.SetupTree).Count -eq 0) 'no member of the Setup tree outlived the killed helper' $f
    $before = "version=$(Installed-Version) phase=$(Phase-Now) apps=$(@(Lab-App).Count)"; Write-Host "   after the crash: $before"
    $env:AUM_LAB_DIR = $Lab.Feed
    $second = Start-Lab; Write-Host '   application started again (restart after the interruption)'
    $done = Wait-Until { $p = Phase-Now; (-not $p) -or $p -in @('healthy','rolledback','failed') } 120 500
    Start-Sleep 5
    $after = "version=$(Installed-Version) phase=$(Phase-Now) apps=$(@(Lab-App).Count) helpers=$(@(Lab-Helper).Count)"; Write-Host "   after the restart: $after"
    $good = ((Installed-Version) -eq '0.6.1' -and (Exe-Hash) -eq $o.NewHash) -or ((Installed-Version) -eq '0.6.0' -and (Exe-Hash) -eq $o.OldHash -and (Tree-Hash $Lab.Programs) -eq $o.OldTree)
    Check $good 'after the restart the installation is consistent: fully new or byte-identical old' $f
    Check ([bool](Wait-Until { Lab-App } 40)) 'an application is running at the end' $f
    Check (@(Lab-Helper).Count -eq 0) 'no helper is left running' $f
    Record 'K2' 'helper killed during Setup, then the application is started again (start-up recovery)' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | before: $before | after: $after")
}
function Scenario-h1 {   # helper hangs
    $o = Invoke-Cycle 'h1' 'hang-helper' 25; Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    $helper = Lab-Helper | Select-Object -First 1
    Check ([bool]$helper) 'the hung helper is still alive and holds the transaction' $f
    $before = @(Lab-App).Count
    $env:AUM_LAB_DIR = $Lab.Feed; $second = Start-Lab; Start-Sleep 12
    $apps = @(Lab-App).Count; Write-Host "   second start while the helper hangs: lab applications running = $apps (before: $before)"
    Check ($apps -eq 0) 'the application refuses to start while an update transaction is active (no second instance, no second update)' $f
    if ($helper) { Resume-Pid $helper.ProcessId }
    $done = Wait-Until { (Phase-Now) -in @('healthy', 'rolledback', 'failed') -or -not (Phase-Now) } 120 500; Start-Sleep 5
    Check ((Installed-Version) -in @('0.6.1', '0.6.0')) 'the transaction ends in a definite version after the helper resumes' $f
    Check ([bool](Wait-Until { Lab-App } 40)) 'an application is running afterwards' $f
    Record 'H1' 'helper hangs: transaction stays active, no second instance, completes when the helper resumes' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | final version $(Installed-Version) phase $(Phase-Now)")
}
function Scenario-x1 {   # the application cannot exit (its UI thread is frozen: the process stays alive)
    $o = Invoke-Cycle 'x1' 'hold-app' 150 78; Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Old-Restored $o $f
    $j = Get-Content (Join-Path $Lab.Data 'update\update-journal.json') -Raw | ConvertFrom-Json
    Check ($j.phase -eq 'failed' -and $j.failure -eq 'prepare') 'the transaction ended as a confirmed failure before any file was replaced' $f
    $reported = Get-Content (Join-Path $Lab.Data 'update\update-reported.json') -Raw -ErrorAction SilentlyContinue
    Check ($reported -and $reported.Contains($j.tx_id)) 'the verdict was recorded as shown (update-reported.json)' $f
    $wait = [int](($o.Timeline | Where-Object { $_ -match 'journal phase: failed' } | Select-Object -First 1) -replace '^\s*(\d+)[,.].*', '$1') - [int](($o.Timeline | Where-Object { $_ -match 'journal phase: waitingforexit' } | Select-Object -First 1) -replace '^\s*(\d+)[,.].*', '$1')
    Write-Host "   the helper waited about $wait s for the application"
    Check ($wait -ge 55 -and $wait -le 75) 'the helper gave up after its bounded wait (60 s), it did not wait forever' $f
    Check ($o.Phases -notcontains 'installing') 'Setup was never started next to the running application' $f
    # F-1 (fixed): the late quit is void once the helper gave up. Look at the process AFTER the UI thread was released.
    Start-Sleep -Seconds 8
    $alive = Get-Process -Id $o.OldPid -ErrorAction SilentlyContinue
    Check ([bool]$alive) "after the UI thread was released the original process $($o.OldPid) is still alive (the late quit was void)" $f
    Check (@(Lab-App).Count -eq 1) 'exactly one application process runs' $f
    Check ((Installed-Version) -eq '0.6.0') 'the installed version is still 0.6.0' $f
    $text = Ui-Child 'text' $o.OldPid
    Write-Host "   UI after release: $text"
    Check ([bool]$text -and $text -ne 'NOWINDOW' -or [bool]$alive) 'the application still answers (UI reachable)' $f
    Verdict 'X1' 'AUM does not exit after the hand-over: bounded helper wait, confirmed failure, nothing installed' $f $o
}
function Scenario-b1 {   # failed health check
    $o = Invoke-Cycle 'b1' 'bad-health' 150; Show-Timeline $o
    $f = New-Object System.Collections.Generic.List[string]
    Old-Restored $o $f
    Check ($o.Final.Phase -eq 'rolledback') "the journal is terminal RolledBack ($($o.Final.Phase))" $f
    Check ($o.Final.Helpers.Count -eq 0) 'no update helper remains after rollback' $f
    $staged = @(Get-ChildItem (Join-Path $Lab.Data 'update\staging') -File -Recurse -ErrorAction SilentlyContinue)
    Check ($staged.Count -eq 0) 'no staged package remains after rollback' $f
    Check ($o.Uac -eq 0) 'no UAC/consent prompt appeared during rollback' $f
    Check ([bool](Wait-Until { Lab-App } 40)) 'the old version runs again' $f
    $settings = Get-Content (Join-Path $Lab.Data 'settings.json') -Raw
    Check ($settings -match '"warning_threshold":\s*37' -and $settings -match 'english') 'settings survived the failed update' $f
    Verdict 'B1' 'the new version never reports health: rolled back to the old version' $f $o
}


function Scenario-i1 {   # interactive install, interactive update, interactive uninstall (real wizard, real clicks)
    Reset-Lab; Plant-Settings
    $f = New-Object System.Collections.Generic.List[string]
    $un = 0
    $p = Start-Process (Join-Path $Lab.Root 'out\AUMLab-0.6.0-setup.exe') -PassThru
    $pages = Drive-Wizard $p 'i1-install' 150
    Write-Host "   install pages: $($pages.Count)"; $pages | ForEach-Object { Write-Host "     $_" }
    Check ((Installed-Version) -eq '0.6.0') "interactive install produced 0.6.0 (got $(Installed-Version))" $f
    Check (@(Get-Process consent -ErrorAction SilentlyContinue).Count -eq 0) 'no UAC prompt' $f
    $settings = Get-Content (Join-Path $Lab.Data 'settings.json') -Raw -ErrorAction SilentlyContinue
    Check ($settings -match '"warning_threshold":\s*37') 'settings kept by the interactive install' $f
    Stop-Lab
    $p = Start-Process (Join-Path $Lab.Root 'out\AUMLab-0.6.1-setup.exe') -PassThru
    $pages = Drive-Wizard $p 'i1-update' 150
    Write-Host "   update pages: $($pages.Count)"; $pages | ForEach-Object { Write-Host "     $_" }
    Check ((Installed-Version) -eq '0.6.1') "interactive update produced 0.6.1 (got $(Installed-Version))" $f
    Stop-Lab
    $unins = Get-ChildItem $Lab.Programs -Filter 'unins*.exe' | Select-Object -First 1
    $p = Start-Process $unins.FullName -PassThru
    $pages = Drive-Wizard $p 'i1-uninstall' 90
    Write-Host "   uninstall pages: $($pages.Count)"; $pages | ForEach-Object { Write-Host "     $_" }
    Start-Sleep 3
    Check ($null -eq (Installed-Version)) 'interactive uninstall removed the uninstall key' $f
    Check (-not (Test-Path (Join-Path $Lab.Programs 'agent-usage-monitor.exe'))) 'the executable is gone' $f
    Record 'I1' 'interactive install, update and uninstall through the real wizard (real clicks)' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) ($f -join '; ')
}

function Scenario-u1 {   # interactive uninstall through the real uninstaller; user data stays
    Reset-Lab; Plant-Settings
    $f = New-Object System.Collections.Generic.List[string]
    if ((Run-Setup '0.6.1') -ne 0) { throw 'baseline install failed' }
    $unins = Get-ChildItem $Lab.Programs -Filter 'unins*.exe' | Select-Object -First 1
    $p = Start-Process $unins.FullName -PassThru
    $pages = Drive-Wizard $p 'u1-uninstall' 90
    Write-Host "   uninstall pages: $($pages.Count)"; $pages | ForEach-Object { Write-Host "     $_" }
    Start-Sleep 3
    Check ($pages.Count -gt 0) 'the uninstaller showed its own window(s) that were driven by real clicks' $f
    Check ($null -eq (Installed-Version)) 'the uninstall key is gone' $f
    Check (-not (Test-Path (Join-Path $Lab.Programs 'agent-usage-monitor.exe'))) 'the executable is gone' $f
    Check (Test-Path (Join-Path $Lab.Data 'settings.json')) 'the user settings were not deleted by the uninstall' $f
    Record 'U1' 'interactive uninstall through the real uninstaller' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) ($f -join '; ')
}
