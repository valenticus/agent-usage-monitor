# Extra scenarios (dot-sourced by Run-NativeQa.ps1): c1/c2 a corrupted package is rejected
# (Installer, Portable); x1r a shown failure is not repeated after a restart.
function Corrupt-FeedPackage([string]$name) {
    $p = Join-Path $Lab.Feed $name; $b = [IO.File]::ReadAllBytes($p); $i = [int]($b.Length / 2)
    $b[$i] = $b[$i] -bxor 0x5A; [IO.File]::WriteAllBytes($p, $b)
}
function Test-Corrupt([string]$id, [hashtable]$opt, [string]$package, [string]$label) {
    $opt.Prepare = [scriptblock]::Create("Corrupt-FeedPackage '$package'")
    $o = Invoke-Cycle $id 'none' 40 0 $opt
    Show-Timeline $o
    Start-Sleep 3
    $f = New-Object System.Collections.Generic.List[string]
    Check ((Installed-Version) -eq '0.6.0' -and (Exe-Hash) -eq $o.OldHash -and (Tree-Hash $Lab.AppDir) -eq $o.OldTree) 'the installation is byte-identical to before' $f
    Check (-not ($o.Phases -contains 'installing' -or $o.Phases -contains 'waitingforexit')) 'the package never reached the hand-over' $f
    $left = @(Get-ChildItem (Join-Path $Lab.Data 'update\staging') -File -Recurse -ErrorAction SilentlyContinue)
    Check ($left.Count -eq 0) "no rejected package is left in staging ($($left.Count))" $f
    Check ([bool](Lab-App)) 'the application keeps running' $f
    $text = Updates-Text $o.OldPid
    Write-Host "   Updates tab: $text"
    Check ($text -match 'Try again|could not|failed|verif') "the rejection is shown ($text)" $f
    $w = Lab-Windows @($o.OldPid) | Where-Object { $_.W -gt 500 } | Select-Object -First 1
    if ($w) { [void](Shot "$id-rejected" $w.Handle) }
    Record $id.ToUpper() "$label : a corrupted package is rejected" $(if ($f.Count) { 'FAIL' } else { 'PASS' }) (($f -join '; ') + " | phases: $($o.Phases -join '>')")
}
function Scenario-c1 { Set-Mode 'installer'; Test-Corrupt 'c1' @{} 'AUMLab-0.6.1-setup.exe' 'Installer' }
function Scenario-c2 { Set-Mode 'portable' $PDir; Test-Corrupt 'c2' @{ PortableDir = $PDir } 'AUMLab-0.6.1-portable.zip' 'Portable' }
function Scenario-x1r {
    Scenario-x1
    $f = New-Object System.Collections.Generic.List[string]
    $pattern = 'could not be installed|could not|failed|Try again|previous version|reverted|confirmed'
    $first = Lab-App | Select-Object -First 1
    $w = Open-Settings-Updates $first.ProcessId
    $before = if ($w) { Updates-Text $first.ProcessId } else { '' }
    if ($w) { [void](Shot 'x1r-before-restart' $w.Handle) }
    Write-Host "   before the restart: $before"
    Check ($before -match $pattern) "the failure was shown in the process that started the update ($before)" $f
    foreach ($n in 1, 2) {
        Stop-Lab; Start-Sleep 2; [void](Start-Lab); [void](Wait-Until { Lab-App } 20)
        $app = Lab-App | Select-Object -First 1
        Start-Sleep 4
        $w = Open-Settings-Updates $app.ProcessId
        $text = if ($w) { Updates-Text $app.ProcessId } else { '' }
        if ($w) { [void](Shot "x1r-restart-$n" $w.Handle) }
        Write-Host "   restart $n : $text"
        Check ([bool]$w -and $text -match 'Distribution:') "restart $n : the Updates tab is readable" $f
        Check ($text -notmatch $pattern) "restart $n : the failure is not reported again ($text)" $f
    }
    Record 'X1R' 'X1 follow-up: the shown failure is not repeated after two restarts' $(if ($f.Count) { 'FAIL' } else { 'PASS' }) ($f -join '; ')
}
