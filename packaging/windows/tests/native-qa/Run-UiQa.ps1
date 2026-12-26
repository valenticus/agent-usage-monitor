<#
.SYNOPSIS
  F9.4d follow-up: native UI QA of the updater on the ISOLATED lab identity.

.DESCRIPTION
  Real toast (system banner, captured from the screen), tray menu item and its
  click, Updates tab after the button fix in the three themes, installation
  progress, text and accessibility after a failed update, Reverted/Unconfirmed
  as interface text. Windows PowerShell 5.1, interactive desktop, the lab root of Lab.ps1.
  Usage: powershell.exe -File Run-UiQa.ps1 [-Scenarios themes,toast,failed,reverted]
#>
param([string[]]$Scenarios = @('themes'), [switch]$Portable)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'Lab.ps1')
function Update-Dir { Join-Path $Lab.Data 'update' }
Add-Type -MemberDefinition '[DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t); [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);' -Name Win -Namespace Qa
Add-Type -AssemblyName System.Drawing, System.Windows.Forms
$Out = Join-Path $Lab.Root $(if ($Portable) { 'ui-qa-portable' } else { 'ui-qa' }); New-Item -ItemType Directory -Force -Path $Out | Out-Null

function Prepare([string]$theme, [string]$lang = 'english') {
    Reset-Lab
    New-Item -ItemType Directory -Force -Path $Lab.Data | Out-Null
    $json = '{"language":"' + $lang + '","theme_mode":"' + $theme + '","warning_threshold":37,"update_checks_choice":true,"codex_enabled":false,"claude_enabled":false}'
    [IO.File]::WriteAllText((Join-Path $Lab.Data 'settings.json'), $json, (New-Object Text.UTF8Encoding($false)))
    Feed-Reset
    if ($Portable) {
        $pd = Join-Path $Lab.Root 'portable-ui\AUM Portable'
        Set-Mode 'portable' $pd; Remove-Portable $pd; Install-Portable '0.6.0' $pd
    } elseif ((Run-Setup '0.6.0') -ne 0) { throw 'baseline install failed' }
    Publish-Feed '0.6.1'
}
function Lab-Tray([int]$appPid) {
    $script:trayPid = [uint32]$appPid; $script:tray = [IntPtr]::Zero
    $cb = [LabNative+EnumProc] { param($hwnd, $l)
        $o = [uint32]0; [void][LabNative]::GetWindowThreadProcessId($hwnd, [ref]$o)
        if ($o -eq $script:trayPid) { $c = New-Object System.Text.StringBuilder 256; [void][LabNative]::GetClassNameW($hwnd, $c, 256)
            if ($c.ToString() -eq 'AgentUsageMonitor.TrayWindow') { $script:tray = $hwnd; return $false } }
        $true }
    [void](Wait-Until { [void][LabNative]::EnumWindows($cb, [IntPtr]::Zero); $script:tray -ne [IntPtr]::Zero } 15 100)
    if ($script:tray -eq [IntPtr]::Zero) { throw "no tray window for lab PID $appPid" }
    $script:tray
}
function Open-Updates([int]$appPid) {
    $h = Lab-Tray $appPid
    [void][Qa.Win]::PostMessageW($h, 0x8042, [IntPtr]1, [IntPtr]0x203)
    $panel = Wait-Until { Lab-Windows @($appPid) | Where-Object { $_.W -gt 100 } | Select-Object -First 1 } 10
    if (-not $panel) { return $null }
    [void](Ui-Child 'click' $appPid 'Settings')
    $win = Wait-Until { Lab-Windows @($appPid) | Sort-Object W -Descending | Where-Object { $_.W -gt 500 } | Select-Object -First 1 } 10
    if (-not $win) { return $null }
    Start-Sleep -Milliseconds 400
    [void](Ui-Child 'tab' $appPid 'Updates'); Start-Sleep -Milliseconds 600
    $win
}
# Window rectangle only, 10 px edge cropped (the same convention as docs/qa/f9-4d).
function Crop-Shot([string]$name, [IntPtr]$handle) {
    $p = Shot $name $handle
    if (-not $p) { return $null }
    $src = [System.Drawing.Bitmap]::FromFile($p)
    $rect = New-Object System.Drawing.Rectangle 10, 10, ($src.Width - 20), ($src.Height - 20)
    $dst = $src.Clone($rect, $src.PixelFormat); $src.Dispose()
    $q = Join-Path $Out "$name.png"; $dst.Save($q, [System.Drawing.Imaging.ImageFormat]::Png); $dst.Dispose()
    Remove-Item $p -Force -ErrorAction SilentlyContinue
    $q
}
function Screen-Shot([string]$name) {
    $p = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    $b = New-Object System.Drawing.Rectangle ($p.Right - 480), ($p.Bottom - 420), 480, 420
    $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp); $g.CopyFromScreen($b.Left, $b.Top, 0, 0, $bmp.Size)
    $q = Join-Path $Out "$name.png"; $bmp.Save($q, [System.Drawing.Imaging.ImageFormat]::Png); $g.Dispose(); $bmp.Dispose(); $q
}
function Verdict-Line([string]$id, [string]$verdict, [string]$text) { $line = "[$verdict] $id $text"; Write-Host $line; Add-Content (Join-Path $Out 'results.txt') $line }

function Scenario-themes {
    foreach ($theme in $(if ($env:UIQA_THEMES) { $env:UIQA_THEMES -split ',' } else { 'graphite', 'bluish_dark', 'light' })) {
        Prepare $theme
        $env:AUM_LAB_KBPS = '700'
        $app = Start-Lab; [void](Wait-Until { Lab-App } 15)
        $win = Open-Updates $app.Id
        if (-not $win) { Verdict-Line "theme-$theme" 'FAIL' 'Settings did not open'; Stop-Lab; continue }
        # one button on the row: the idle state
        $s1 = Crop-Shot "updates-$theme-1-idle" $win.Handle
        [void](Ui-Child 'click' $app.Id 'Check for updates')
        $found = Wait-Until { (Ui-Child 'button' $app.Id 'Update') -eq 'YES' } 25 500
        # two buttons on the row: Update + Open release, equal width
        $s2 = Crop-Shot "updates-$theme-2-available" $win.Handle
        $text = Ui-Child 'text' $app.Id
        if ($found) {
            [void](Ui-Child 'click' $app.Id 'Update'); Start-Sleep -Seconds 3
            $s3 = Crop-Shot "updates-$theme-3-downloading" $win.Handle
            $dl = Ui-Child 'text' $app.Id
            Verdict-Line "theme-$theme" 'PASS' "idle/available/downloading captured; text: $text || while downloading: $dl"
        } else { Verdict-Line "theme-$theme" 'FAIL' "no Update button; text: $text" }
        Start-Sleep -Seconds 40   # let the cycle finish before the next reset
        Stop-Lab
    }
}

# Toast banner and tray item (graphite).
function Scenario-toast {
    Prepare 'graphite'
    $app = Start-Lab; [void](Wait-Until { Lab-App } 15)
    $win = Open-Updates $app.Id
    # close the settings so the banner area is free
    Start-Sleep 1
    [void](Ui-Child 'click' $app.Id 'Check for updates')
    $shots = @()
    foreach ($i in 1..8) { Start-Sleep -Milliseconds 700; $shots += (Screen-Shot ("toast-{0:D2}" -f $i)) }
    $sent = Test-Path (Join-Path $Lab.Data 'update\update-notified.json')
    Verdict-Line 'toast' $(if ($sent) { 'SENT' } else { 'FAIL' }) "update-notified.json present=$sent; 8 bottom-right corner frames in $Out (toast-01..08.png) to be inspected"
    # tray menu
    $h = Lab-Tray $app.Id
    $b = [System.Windows.Forms.SystemInformation]::PrimaryMonitorSize
    $x = $b.Width - 200; $y = $b.Height - 60
    $packed = [IntPtr]([int]$x -bor ([int]$y -shl 16))
    [void][Qa.Win]::PostMessageW($h, 0x8042, $packed, [IntPtr]0x7B)
    Start-Sleep -Milliseconds 900
    $wins = Lab-Windows @($app.Id) | ForEach-Object { "{0}|{1}|{2}x{3}" -f $_.Class, $_.Title, $_.W, $_.H }
    Write-Host ("windows after context menu: " + ($wins -join '; '))
    [void](Screen-Shot 'tray-menu')
}
# A rolled-back update: what the NEW (old-version) process shows at its next start.
function Scenario-reverted {
    Prepare 'graphite'
    $env:AUM_LAB_KBPS = '3000'
    $app = Start-Lab; [void](Wait-Until { Lab-App } 15)
    $win = Open-Updates $app.Id
    [void](Ui-Child 'click' $app.Id 'Check for updates')
    [void](Wait-Until { (Ui-Child 'button' $app.Id 'Update') -eq 'YES' } 25 500)
    $held = [IO.File]::Open((Join-Path $Lab.AppDir 'agent-usage-monitor-claude-bridge.exe'), 'Open', 'Read', 'Read')
    [void](Ui-Child 'click' $app.Id 'Update')
    $done = Wait-Until { ((Journal-Phase) -replace '_','') -eq 'rolledback' } 120 300
    $held.Close()
    $new = Wait-Until { Lab-App | Where-Object { $_.ProcessId -ne $app.Id } | Select-Object -First 1 } 40
    if (-not $done -or -not $new) { Verdict-Line 'reverted' 'FAIL' "phase=$(Journal-Phase) newApp=$([bool]$new)"; return }
    Start-Sleep 3
    $np = $new.ProcessId
    $win2 = Open-Updates $np
    $t = Ui-Child 'text' $np
    $shot = if ($win2) { Crop-Shot 'reverted-updates-tab' $win2.Handle } else { $null }
    $about = Ui-Child 'tab' $np 'About'; Start-Sleep -Milliseconds 600
    $t2 = Ui-Child 'text' $np
    if ($win2) { [void](Crop-Shot 'reverted-about-tab' $win2.Handle) }
    Verdict-Line 'reverted' 'OBSERVED' "version=$(Installed-Version); Updates tab: $t || About tab: $t2"
    Stop-Lab
}
# The tray item "Update available vX" really clicked: Settings must open on the Updates tab.
function Scenario-tray {
    Prepare 'graphite'
    $env:AUM_LAB_KBPS = '700'
    $app = Start-Lab; [void](Wait-Until { Lab-App } 15)
    $win = Open-Updates $app.Id
    [void](Ui-Child 'click' $app.Id 'Check for updates')
    $found = Wait-Until { (Ui-Child 'button' $app.Id 'Update') -eq 'YES' } 25 500
    # close Settings, so that the click has to open it again
    [void][Qa.Win]::PostMessageW($win.Handle, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
    Start-Sleep 14   # the banner of the new version must be gone, it would cover the menu item
    $open = @(Lab-Windows @($app.Id) | Where-Object { $_.W -gt 500 }).Count
    $h = Lab-Tray $app.Id
    $b = [System.Windows.Forms.SystemInformation]::PrimaryMonitorSize
    $packed = [IntPtr]([int]($b.Width - 200) -bor ([int]($b.Height - 60) -shl 16))
    [void][Qa.Win]::PostMessageW($h, 0x8042, $packed, [IntPtr]0x7B)
    Start-Sleep -Milliseconds 900
    $menu = Lab-Windows @($app.Id) | Where-Object { $_.Title -like '*menu*' } | Select-Object -First 1
    if (-not $menu) { Verdict-Line 'tray' 'FAIL' 'the tray menu did not open'; return }
    # the update item is the 4th of 5 rows of the menu (Open, Refresh, Settings, Update available, Exit)
    $x = [int]($menu.X + $menu.W / 2); $y = [int]($menu.Y + $menu.H * 0.66)
    [void](Screen-Shot 'tray-click-before')
    [void][LabNative]::SetCursorPos($x - 6, $y); Start-Sleep -Milliseconds 250
    [void][LabNative]::SetCursorPos($x, $y); Start-Sleep -Milliseconds 450   # hover first, the popup highlights the row
    [LabNative]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 80; [LabNative]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
    Write-Host ("   clicked at {0},{1}; menu {2},{3} {4}x{5}" -f $x, $y, $menu.X, $menu.Y, $menu.W, $menu.H)
    $win2 = Wait-Until { Lab-Windows @($app.Id) | Where-Object { $_.W -gt 500 } | Select-Object -First 1 } 10
    Start-Sleep 1
    $t = if ($win2) { Ui-Child 'text' $app.Id } else { '' }
    if ($win2) { [void](Crop-Shot 'tray-click-updates-tab' $win2.Handle) }
    Verdict-Line 'tray' $(if ($win2 -and $t -match 'Distribution|new version') { 'PASS' } else { 'FAIL' }) "settings closed (open windows before click: $open); after the click: $([bool]$win2); text: $t"
    Stop-Lab
}
foreach ($s in ($Scenarios | ForEach-Object { $_ -split ',' })) { & "Scenario-$s" }
