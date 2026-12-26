# Self-test of the process ownership rules (Lab-Tree.ps1, Wizard-Step.ps1). No lab build needed:
# own and "foreign" processes are throw-away test processes started here. Run with Windows
# PowerShell 5.1 on an interactive desktop; small windows appear for a few seconds. It calls
# Stop-Lab, so do not run it during a lab session.
$ErrorActionPreference = 'Stop'
$env:AUM_LAB_ROOT = Join-Path $env:TEMP ('aum-tree-test-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $env:AUM_LAB_ROOT | Out-Null
# Lab.ps1 reads these at load; no key is used here.
'keys.txt', 'pub.txt' | ForEach-Object { New-Item -ItemType File -Path (Join-Path $env:AUM_LAB_ROOT $_) | Out-Null }
. (Join-Path $PSScriptRoot 'Lab.ps1')

$script:failed = 0
$script:mine = New-Object System.Collections.Generic.List[object]   # everything this test started
function Assert([bool]$ok, [string]$what) { if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; $script:failed++ } }
function Throws([scriptblock]$action, [string]$like) { try { & $action | Out-Null; $false } catch { $_.Exception.Message -like $like } }
function Keep($p) { [void]$p.Handle; $script:mine.Add($p); $p }
function Ping-Args { '-n', '90', '127.0.0.1' }
function Hidden-Ping([string]$exe = "$env:SystemRoot\System32\PING.EXE") { Keep (Start-Process $exe -ArgumentList (Ping-Args) -WindowStyle Hidden -PassThru) }
function Shell([string]$script, [string]$style = 'Hidden') {
    Keep (Start-Process powershell.exe -ArgumentList '-NoProfile', '-EncodedCommand', ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($script))) -WindowStyle $style -PassThru)
}
function Dialog { Shell "Add-Type -AssemblyName System.Windows.Forms; [void][System.Windows.Forms.MessageBox]::Show('lab tree test text', 'AUMLab tree test')" 'Normal' }
function Dialog-Window($p) { Wait-Until { Lab-Windows @($p.Id) | Where-Object { $_.Class -eq '#32770' } | Select-Object -First 1 } 20 }
function Alive($p) { $p.Refresh(); -not $p.HasExited }

$lookalikeDir = Join-Path $env:TEMP ('is-AUMTREETEST' + (Get-Random) + '.tmp')
try {
    New-Item -ItemType Directory -Force -Path $lookalikeDir | Out-Null
    $lookalikeExe = Join-Path $lookalikeDir 'AUMLab-lookalike.tmp'
    Copy-Item "$env:SystemRoot\System32\PING.EXE" $lookalikeExe

    Write-Host '-- tree membership and stopping'
    $root = Shell "Start-Process '$env:SystemRoot\System32\PING.EXE' -ArgumentList '-n','90','127.0.0.1' -WindowStyle Hidden; Start-Sleep 90"
    $tree = New-Tree $root
    $foreign = Hidden-Ping
    $psi = New-Object Diagnostics.ProcessStartInfo $lookalikeExe, ((Ping-Args) -join ' ')
    $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true
    $lookalike = Keep ([Diagnostics.Process]::Start($psi))
    $child = Wait-Until { Update-Tree $tree; @(Get-TreePids $tree) | Where-Object { (Get-Process -Id $_ -ErrorAction SilentlyContinue).ProcessName -eq 'PING' } | Select-Object -First 1 } 20
    Assert ([bool]$child) 'the child of the root joins the tree'
    $ids = @(Get-TreePids $tree)
    Assert ($ids -contains $root.Id) 'the root is a member'
    Assert ($ids -notcontains $foreign.Id) 'a foreign process with the same image stays out'
    Assert ($ids -notcontains $lookalike.Id) 'a foreign %TEMP%\is-*\AUMLab* process stays out'
    $childProcess = Get-Process -Id $child; [void]$childProcess.Handle
    Stop-Lab
    Assert (-not (Alive $root) -and $childProcess.WaitForExit(5000)) 'Stop-Lab stops the whole confirmed tree'
    Assert ((Alive $foreign) -and (Alive $lookalike)) 'Stop-Lab leaves both foreign processes running'

    Write-Host '-- the installed application stays out of the installer tree'
    $programs = $Lab.Programs
    $Lab.Programs = Join-Path $Lab.Root 'programs'; New-Item -ItemType Directory -Force -Path $Lab.Programs | Out-Null
    $appExe = Join-Path $Lab.Programs 'agent-usage-monitor.exe'; Copy-Item "$env:SystemRoot\System32\PING.EXE" $appExe
    $root = Shell "Start-Process '$appExe' -ArgumentList '-n','90','127.0.0.1' -WindowStyle Hidden; Start-Process '$env:SystemRoot\System32\PING.EXE' -ArgumentList '-n','90','127.0.0.1' -WindowStyle Hidden; Start-Sleep 90"
    $tree = New-Tree $root
    $app = Wait-Until { Get-Process agent-usage-monitor -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $appExe } } 20
    [void]$app.Handle; $script:mine.Add($app)
    $other = Wait-Until { Update-Tree $tree; @(Get-TreePids $tree) | Where-Object { (Get-Process -Id $_ -ErrorAction SilentlyContinue).ProcessName -eq 'PING' } | Select-Object -First 1 } 20
    Assert ([bool]$other -and @(Get-TreePids $tree) -notcontains $app.Id) 'an app started from the install folder is not a member, another child is'
    Stop-Tree $tree
    $script:OwnedTrees.Clear(); $Lab.Programs = $programs
    Assert (Alive $app) 'stopping the tree leaves the app to the path-based lab cleanup'
    $app.Kill(); [void]$app.WaitForExit(5000)

    Write-Host '-- a root that has exited'
    $launcher = Keep (Start-Process cmd.exe -ArgumentList '/c', 'start "" /b ping -n 90 127.0.0.1 >nul' -WindowStyle Hidden -PassThru)
    $tree = New-Tree $launcher
    [void]$launcher.WaitForExit(10000); Start-Sleep -Milliseconds 500
    Update-Tree $tree
    $orphans = @(Get-TreePids $tree)
    Assert ($launcher.HasExited -and $orphans.Count -ge 1) "its child is still found ($($orphans.Count))"
    Stop-Tree $tree
    Assert (@(Get-TreePids $tree).Count -eq 0 -and (Alive $foreign) -and (Alive $lookalike)) 'and stopped, nothing else'
    $script:OwnedTrees.Clear()

    Write-Host '-- unconfirmed ownership stops'
    Assert (Throws { New-Tree $null } '*not confirmed*') 'no root process'
    Assert (Throws { Resolve-Owned '' } '*not confirmed*') 'an empty list'
    $ticks = Get-StartTicks $foreign
    Assert (Throws { Resolve-Owned "$($foreign.Id):$($ticks - 50000000)" } '*another process*') 'a PID with another start time'
    Assert (@(Resolve-Owned "$($foreign.Id):$ticks").Count -eq 1) 'the exact process is accepted'
    Assert (@(Resolve-Owned "$($launcher.Id):$(Get-StartTicks $launcher)").Count -eq 0) 'an exited member is simply gone'
    function Step([string]$owned) { (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'Wizard-Step.ps1') -Owned $owned 2>&1 | Out-String).Trim() }
    Assert ((Step 'x') -like 'UNCONFIRMED*') 'Wizard-Step: malformed list'
    Assert ((Step "$($foreign.Id):1") -like 'UNCONFIRMED*') 'Wizard-Step: wrong start time'

    Write-Host '-- the Setup launched by the lab helper'
    $now = [DateTime]::UtcNow
    $helper = [pscustomobject]@{ ProcessId = 100; CreationDate = $now }
    function Fake($id, $parent, $seconds, $path, $line) { [pscustomobject]@{ ProcessId = $id; ParentProcessId = $parent; Created = $now.AddSeconds($seconds).Ticks; ExecutablePath = $path; CommandLine = $line } }
    $good = Fake 101 100 1 'C:\lab\update\staging\setup' 'setup /SILENT /LOG=x'
    $others = @(
        (Fake 102 999 1 'C:\lab\update\staging\setup' 'setup /SILENT /LOG=x'),   # another parent
        (Fake 103 100 -5 'C:\lab\update\staging\setup' 'setup /SILENT /LOG=x'),  # older than the helper
        (Fake 104 100 1 'C:\other\setup' 'setup /SILENT /LOG=x'),                # not a lab image
        (Fake 105 100 1 'C:\lab\portable\app.exe' 'app --health'),               # not the updater switches
        (Fake 106 100 1 $null $null))                                            # unreadable
    Assert ((Find-HelperSetup @($helper) (@($good) + $others) @('C:\lab')).ProcessId -eq 101) 'only the matching child is taken'
    Assert ($null -eq (Find-HelperSetup @($helper) $others @('C:\lab'))) 'no confirmed child, nothing is taken'
    Assert (Throws { Find-HelperSetup @($helper) @($good, (Fake 107 100 1 'C:\lab\x' '/SILENT /LOG=y')) @('C:\lab') } '*not confirmed*') 'two candidates stop the scenario'

    Write-Host '-- windows: the wizard driver clicks only its own tree'
    $foreignDialog = Dialog
    Assert ([bool](Dialog-Window $foreignDialog)) 'the foreign dialog is open'
    $own = Dialog
    Assert ([bool](Dialog-Window $own)) 'the own dialog is open'
    $pages = Drive-Wizard $own 'tree-test' 30
    Assert ($pages.Count -ge 1 -and $own.WaitForExit(10000)) 'the own dialog was clicked and closed'
    Assert ([bool](Dialog-Window $foreignDialog)) 'the foreign dialog of the same class is untouched'
    $script:OwnedTrees.Clear()

    Write-Host '-- a mouse click never lands on another process'
    $own = Dialog
    $w = Dialog-Window $own
    $label = Ui-Find (Ui-Root $w.Handle) 'lab tree test text'   # static text: no InvokePattern
    Assert ((Ui-Click $label $w.Handle) -eq 'mouse') 'uncovered control: clicked'
    $cover = Shell "Add-Type -AssemblyName System.Windows.Forms, System.Drawing; `$f = New-Object System.Windows.Forms.Form; `$f.Text = 'AUMLab cover'; `$f.TopMost = `$true; `$f.StartPosition = 'Manual'; `$f.Bounds = New-Object System.Drawing.Rectangle $($w.X), $($w.Y), $($w.W), $($w.H); [void]`$f.ShowDialog()" 'Normal'
    Assert ([bool](Wait-Until { Lab-Windows @($cover.Id) | Where-Object { $_.Title -eq 'AUMLab cover' } } 20)) 'a foreign window covers the dialog'
    Start-Sleep 1
    Assert (Throws { Ui-Click $label $w.Handle } '*covered by PID*') 'covered control: refused'
} finally {
    foreach ($p in $script:mine) { if (-not $p.HasExited) { try { $p.Kill(); [void]$p.WaitForExit(5000) } catch { } } }
    Remove-Item -LiteralPath $lookalikeDir, $env:AUM_LAB_ROOT -Recurse -Force -ErrorAction SilentlyContinue
}
Write-Host "failed: $script:failed"
exit $script:failed
