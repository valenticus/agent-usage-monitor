# Helpers of the F9.4d native QA (dot-sourced by Run-NativeQa.ps1). Windows PowerShell 5.1:
# UI Automation (System.Windows.Automation) is part of it.
#
# Everything here acts on the ISOLATED "AUMLab" identity only (see New-LabBuild.ps1):
# install folder %LOCALAPPDATA%\Programs\AUMLab, data folder %APPDATA%\AUM-Lab, the
# Run value / uninstall key / mutex named AUMLab. The real AUM is never touched,
# and processes are only ever stopped by the PATH of their image or as members of a confirmed
# process tree (Lab-Tree.ps1), never by name.
Set-StrictMode -Off
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing, System.Windows.Forms

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class LabNative {
    [DllImport("ntdll.dll")] public static extern int NtSuspendProcess(IntPtr h);
    [DllImport("ntdll.dll")] public static extern int NtResumeProcess(IntPtr h);
    [DllImport("kernel32.dll")] public static extern IntPtr OpenThread(uint a, bool i, uint tid);
    [DllImport("kernel32.dll")] public static extern uint SuspendThread(IntPtr h);
    [DllImport("kernel32.dll")] public static extern uint ResumeThread(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool BringWindowToTop(IntPtr h);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint a, uint b, bool attach);
    [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, IntPtr l);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, System.Text.StringBuilder s, int n);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassNameW(IntPtr h, System.Text.StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(POINT p);
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr e);
    public delegate bool EnumProc(IntPtr h, IntPtr l);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
}
'@

$script:Lab = @{
    Root     = $(if ($env:AUM_LAB_ROOT) { [IO.Path]::GetFullPath($env:AUM_LAB_ROOT) } else { 'C:\aumlab' })
    Programs = Join-Path $env:LOCALAPPDATA 'Programs\AUMLab'
    Data     = Join-Path $env:APPDATA 'AUM-Lab'
    Mutex    = 'Local\AUMLab.Singleton'
    Guid     = '7B3D5E10-51AA-4C2E-9F10-0A51000000D4'
}
$script:Lab.Feed = Join-Path $Lab.Root 'feed'
# F9.5f: the folder of the application under test. The installer lab uses the Inno folder; the
# Portable lab points it at a portable folder (any path), and `Mode` selects what "installed" means.
$script:Lab.AppDir = $Lab.Programs
$script:Lab.Mode = 'installer'
$script:Lab.Extra = New-Object System.Collections.Generic.List[string]
$script:Lab.Shots = if ($Lab.Evidence) { Join-Path $Lab.Evidence 'screenshots' } else { Join-Path $Lab.Root 'shots' }
$script:Lab.UninstallKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{$($Lab.Guid)}_is1"
$script:Results = New-Object System.Collections.Generic.List[object]
$script:Notes = New-Object System.Collections.Generic.List[string]

function Note([string]$text) { Write-Host "  .. $text"; $script:Notes.Add($text) }
function Record([string]$id, [string]$title, [string]$verdict, [string]$detail) {
    $script:Results.Add([pscustomobject]@{ Id = $id; Title = $title; Verdict = $verdict; Detail = $detail })
    Write-Host ("[{0}] {1} {2} - {3}" -f $verdict, $id, $title, $detail)
}
function Check([bool]$ok, [string]$what, [System.Collections.Generic.List[string]]$into) {
    if ($ok) { Write-Host "    ok   $what" } else { Write-Host "    FAIL $what"; $into.Add($what) }
}

# ---------------------------------------------------------------- processes

. (Join-Path $PSScriptRoot 'Lab-Tree.ps1')

# Lab processes inherit these: they never read the user's real Codex or Claude configuration.
$env:CODEX_HOME = Join-Path $Lab.Root 'codex-home'
$env:CLAUDE_CONFIG_DIR = Join-Path $Lab.Root 'claude-config'
New-Item -ItemType Directory -Force -Path $env:CODEX_HOME, $env:CLAUDE_CONFIG_DIR | Out-Null

function Lab-Processes {
    # Only processes whose IMAGE lies in the lab install folder or the lab update folder.
    Get-CimInstance Win32_Process -Filter "Name = 'agent-usage-monitor.exe' OR Name LIKE 'helper-%' OR Name LIKE '_unins%' OR Name LIKE 'unins0%' OR Name LIKE 'AUMLab-%' OR Name LIKE 'is-%.tmp' OR Name = 'agent-usage-monitor-claude-bridge.exe'" |
        Where-Object { $_.ExecutablePath -and ($_.ExecutablePath -like "$($Lab.Programs)\*" -or $_.ExecutablePath -like "$($Lab.Data)\*" -or $_.ExecutablePath -like "$($Lab.Root)\*" -or (Test-ExtraPath $_.ExecutablePath)) }
}
function Test-ExtraPath([string]$path) { foreach ($prefix in $Lab.Extra) { if ($path -like ($prefix + '\*')) { return $true } }; $false }
function Stop-Lab {
    foreach ($p in Lab-Processes) { Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue }
    # Inno runs from %TEMP%: only the members of the trees started here are stopped there.
    foreach ($tree in $script:OwnedTrees) { Stop-Tree $tree }
    $script:OwnedTrees.Clear()
    Start-Sleep -Milliseconds 600
}
function Lab-App { Lab-Processes | Where-Object { $_.Name -eq 'agent-usage-monitor.exe' -and $_.ExecutablePath -like "$($Lab.AppDir)\*" -and $_.CommandLine -notlike '*--apply-update*' } }
function Lab-Helper { Lab-Processes | Where-Object { $_.CommandLine -like '*--apply-update*' } }
function Wait-Until([scriptblock]$condition, [int]$seconds, [int]$pollMs = 100) {
    $until = [DateTime]::UtcNow.AddSeconds($seconds)
    while ([DateTime]::UtcNow -lt $until) { $v = & $condition; if ($v) { return $v }; Start-Sleep -Milliseconds $pollMs }
    return $null
}
function Suspend-Pid([int]$id) { $h = (Get-Process -Id $id).Handle; [void][LabNative]::NtSuspendProcess($h) }
function Resume-Pid([int]$id) { $h = (Get-Process -Id $id).Handle; [void][LabNative]::NtResumeProcess($h) }

# ---------------------------------------------------------------- installation

function Installed-Version {
    if ($Lab.Mode -eq 'portable') {
        # The portable "installed version" is what the marker says (it is swapped last).
        $m = Join-Path $Lab.AppDir 'aum-portable.json'
        if (Test-Path -LiteralPath $m) { try { return [string]((Get-Content -LiteralPath $m -Raw | ConvertFrom-Json).version) } catch { return '?' } }
        return $null
    }
    $k = Get-ItemProperty -Path $Lab.UninstallKey -ErrorAction SilentlyContinue; if ($k) { $k.DisplayVersion } else { $null }
}
function Run-Setup([string]$version, [string[]]$extra = @('/SILENT'), [int]$timeout = 180) {
    $setup = Join-Path $Lab.Root "out\AUMLab-$version-setup.exe"
    $args = $extra + @('/SUPPRESSMSGBOXES', '/NORESTART', '/NOCANCEL', '/SP-', "/LOG=$($Lab.Root)\setup-$version.log")
    $p = Start-Process $setup -ArgumentList $args -PassThru
    $tree = New-Tree $p   # Setup runs on from %TEMP%: it is ours as a member of this tree only
    if (-not $p.WaitForExit($timeout * 1000)) { Stop-Tree $tree; throw "Setup $version did not finish" }
    $p.ExitCode
}
function Reset-Lab {
    Stop-Lab
    $un = Get-ChildItem $Lab.Programs -Filter 'unins*.exe' -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($un) { $p = Start-Process $un.FullName -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -PassThru; [void](New-Tree $p); [void]$p.WaitForExit(120000); Start-Sleep 2 }
    Stop-Lab
    Remove-Item -LiteralPath $Lab.Programs -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $Lab.Data -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -Path $Lab.UninstallKey -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -Path 'HKCU:\Software\Valenticus\AUMLab' -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -Path 'HKCU:\Software\Classes\AppUserModelId\Valenticus.AUMLab' -Recurse -Force -ErrorAction SilentlyContinue
    Remove-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'AUMLab' -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath (Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs\AUMLab.lnk') -Force -ErrorAction SilentlyContinue
}
# ---- Portable lab (F9.5f) ------------------------------------------------------------------
function Set-Mode([string]$mode, [string]$appDir = $null) {
    $script:Lab.Mode = $mode
    $script:Lab.AppDir = if ($appDir) { $appDir } else { $Lab.Programs }
    if ($appDir -and -not $script:Lab.Extra.Contains($appDir)) { $script:Lab.Extra.Add($appDir) }
}
# Unpacks the lab ZIP like a user would (a folder of loose files; the application is not running).
function Install-Portable([string]$version, [string]$dir) {
    $zip = Join-Path $Lab.Root "out\AUMLab-$version-portable.zip"
    if (-not (Test-Path $zip)) { throw "missing $zip" }
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::ExtractToDirectory($zip, $dir)
}
# Stops what runs from `dir` and removes it. Only ever the lab folder it was given.
function Remove-Portable([string]$dir) {
    Stop-Lab
    if ($dir -and (Test-Path -LiteralPath $dir)) {
        & cmd.exe /c "attrib -r -h -s `"$dir\*`" /s /d" 2>&1 | Out-Null
        Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
function Plant-Settings {
    New-Item -ItemType Directory -Force -Path $Lab.Data | Out-Null
    # An explicit opt-in, English UI (stable control names) and a visible choice that must survive.
    $json = '{"language":"english","warning_threshold":37,"update_checks_choice":true,"codex_enabled":false,"claude_enabled":false}'
    [IO.File]::WriteAllText((Join-Path $Lab.Data 'settings.json'), $json, (New-Object Text.UTF8Encoding($false)))
}
function Tree-Hash([string]$path) {
    (Get-ChildItem -LiteralPath $path -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -notlike 'unins*' -and $_.Name -notlike 'is-*' } | Sort-Object Name |
        ForEach-Object { "$($_.Name)=$((Get-FileHash $_.FullName -Algorithm SHA256).Hash)" }) -join ';'
}
function Exe-Hash { (Get-FileHash -LiteralPath (Join-Path $Lab.AppDir 'agent-usage-monitor.exe') -Algorithm SHA256).Hash }

# ---------------------------------------------------------------- signed feed

function Feed-Reset { Remove-Item -LiteralPath $Lab.Feed -Recurse -Force -ErrorAction SilentlyContinue; New-Item -ItemType Directory -Force -Path $Lab.Feed | Out-Null }
function Tool { & (Join-Path $Lab.Root 'out\lab_tool.exe') @args }
$script:Seeds = @{}
Get-Content (Join-Path $Lab.Root 'keys.txt') | ForEach-Object { $a = $_.Split('='); $script:Seeds[$a[0]] = $a[1] }
$script:Pub = @{}
Get-Content (Join-Path $Lab.Root 'pub.txt') | ForEach-Object { $a = $_.Split('='); $script:Pub[$a[0]] = $a[1] }
function Write-Bytes([string]$path, [string]$text) { [IO.File]::WriteAllText($path, $text, (New-Object Text.UTF8Encoding($false))) }
function Json($o) { $o | ConvertTo-Json -Depth 8 -Compress }

# Publishes `version` as the newest release: signed key status, signed manifest and the installer.
function Publish-Feed([string]$version, [int]$sequence = 10, [int]$statement = 5, [string]$distribution = '') {
    if (-not $distribution) { $distribution = if ($Lab.Mode -eq 'portable') { 'portable' } else { 'installer' } }
    $now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
    $status = [ordered]@{
        schema = 1; channel = 'test'; statement_id = $statement
        issued_at = $now - 86400; valid_until = $now + 100 * 86400
        release_keys = @([ordered]@{ key_id = $Pub.relid; public_key = $Pub.relpub; not_before = $now - 365 * 86400 })
        revoked_key_ids = @(); version_ceiling = '9.0.0'; sequence_floor = 0; sequence_ceiling = 1000
    }
    $name = if ($distribution -eq 'portable') { "AUMLab-$version-portable.zip" } else { "AUMLab-$version-setup.exe" }
    $file = Join-Path $Lab.Root "out\$name"
    $sha = (Get-FileHash $file -Algorithm SHA256).Hash.ToLowerInvariant()
    $manifest = [ordered]@{
        schema = 1; channel = 'test'; key_id = $Pub.relid; key_status_id = $statement
        version = $version; sequence = $sequence; published_at = $now - 3600
        artifacts = @([ordered]@{
            platform = 'windows'; arch = 'x86_64'; distribution = $distribution; name = $name
            url = "https://github.com/valenticus/agent-usage-monitor/releases/download/v$version/$name"
            size = (Get-Item $file).Length; sha256 = $sha })
        revoked_versions = @()
    }
    Write-Bytes (Join-Path $Lab.Feed 'key-status.json') (Json $status)
    Write-Bytes (Join-Path $Lab.Feed 'release-manifest.json') (Json $manifest)
    Tool sign status $Seeds.root (Join-Path $Lab.Feed 'key-status.json') (Join-Path $Lab.Feed 'key-status.json.sig')
    Tool sign manifest $Seeds.release (Join-Path $Lab.Feed 'release-manifest.json') (Join-Path $Lab.Feed 'release-manifest.json.sig')
    Copy-Item $file (Join-Path $Lab.Feed $name) -Force
}

# ---------------------------------------------------------------- the application

function Start-Lab([string[]]$extra = @()) {
    $env:AUM_LAB_DIR = $Lab.Feed
    $env:AUM_LAB_AUTH_TRACE = if ($Lab.Evidence) { Join-Path $Lab.Evidence 'helper-authorization.log' } else { Join-Path (Update-Dir) 'qa-auth-recheck.log' }
    $exe = Join-Path $Lab.AppDir 'agent-usage-monitor.exe'
    if ($extra.Count) { Start-Process -FilePath $exe -ArgumentList $extra -PassThru -WorkingDirectory $Lab.AppDir } else { Start-Process -FilePath $exe -PassThru -WorkingDirectory $Lab.AppDir }
}
function Update-Journal {
    $path = Join-Path $Lab.Data 'update\update-journal.json'
    if (Test-Path $path) { try { Get-Content $path -Raw | ConvertFrom-Json } catch { $null } }
}
function Journal-Phase { $j = Update-Journal; if ($j) { [string]$j.phase } else { $null } }

# ---------------------------------------------------------------- UI automation and screenshots

function Lab-Windows([int[]]$pids) {
    $list = New-Object System.Collections.ArrayList
    $cb = [LabNative+EnumProc] {
        param($h, $l)
        if ([LabNative]::IsWindowVisible($h)) {
            $pid2 = 0; [void][LabNative]::GetWindowThreadProcessId($h, [ref]$pid2)
            if ($pids -contains [int]$pid2) {
                $t = New-Object System.Text.StringBuilder 256; $c = New-Object System.Text.StringBuilder 256
                [void][LabNative]::GetWindowTextW($h, $t, 256); [void][LabNative]::GetClassNameW($h, $c, 256)
                $r = New-Object LabNative+RECT; [void][LabNative]::GetWindowRect($h, [ref]$r)
                [void]$list.Add([pscustomobject]@{ Handle = $h; Pid = $pid2; Title = $t.ToString(); Class = $c.ToString(); X = $r.Left; Y = $r.Top; W = $r.Right - $r.Left; H = $r.Bottom - $r.Top })
            }
        }
        $true
    }
    [void][LabNative]::EnumWindows($cb, [IntPtr]::Zero)
    $list
}
function Shot([string]$name, [IntPtr]$handle) {
    New-Item -ItemType Directory -Force -Path $Lab.Shots | Out-Null
    $r = New-Object LabNative+RECT
    if ($handle -eq [IntPtr]::Zero -or -not [LabNative]::GetWindowRect($handle, [ref]$r)) { return $null }
    [void][LabNative]::ShowWindow($handle, 9); [void][LabNative]::SetForegroundWindow($handle); Start-Sleep -Milliseconds 250
    [void][LabNative]::GetWindowRect($handle, [ref]$r)
    $w = $r.Right - $r.Left; $h = $r.Bottom - $r.Top
    if ($w -lt 20 -or $h -lt 20) { return $null }
    $bmp = New-Object System.Drawing.Bitmap $w, $h
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($r.Left, $r.Top, 0, 0, (New-Object System.Drawing.Size $w, $h))
    $path = Join-Path $Lab.Shots "$name.png"
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png); $g.Dispose(); $bmp.Dispose()
    $path
}
function Ui-Root([IntPtr]$handle) { [System.Windows.Automation.AutomationElement]::FromHandle($handle) }
function Ui-Find([System.Windows.Automation.AutomationElement]$root, [string]$nameLike, [string]$kind = '') {
    $all = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($e in $all) {
        $n = $e.Current.Name
        if ($n -and $n -like $nameLike -and ($kind -eq '' -or $e.Current.ControlType.ProgrammaticName -eq $kind)) { return $e }
    }
    $null
}
function Ui-Dump([System.Windows.Automation.AutomationElement]$root) {
    $all = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
    foreach ($e in $all) { "{0} | {1} | {2}" -f $e.Current.ControlType.ProgrammaticName, $e.Current.Name, $e.Current.AutomationId }
}
function Ui-Click([System.Windows.Automation.AutomationElement]$e, [IntPtr]$windowHandle) {
    $inv = $null
    if ($e.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$inv)) { $inv.Invoke(); return 'invoke' }
    # Slint currently exposes no InvokePattern for its custom buttons. Use its
    # UIA bounds only after activating the exact owning HWND; never click against
    # a different foreground process/window.
    $r = $e.Current.BoundingRectangle
    if ($windowHandle -eq [IntPtr]::Zero) { throw 'UIA fallback requires the PID-scoped top-level HWND' }
    $target = $windowHandle
    $ownerPid = [uint32]0; [void][LabNative]::GetWindowThreadProcessId($target, [ref]$ownerPid)
    if ($ownerPid -ne $e.Current.ProcessId) { throw 'PID-scoped top-level HWND does not match the UIA element process' }
    $front = [LabNative]::GetForegroundWindow(); $frontPid = [uint32]0
    $frontTid = [LabNative]::GetWindowThreadProcessId($front, [ref]$frontPid)
    $thread = [LabNative]::GetCurrentThreadId(); $attached = $false
    if ($frontTid -and $frontTid -ne $thread) { $attached = [LabNative]::AttachThreadInput($thread, $frontTid, $true) }
    try {
        [void][LabNative]::ShowWindow($target, 9)
        [void][LabNative]::BringWindowToTop($target)
        [void][LabNative]::SetForegroundWindow($target)
    } finally {
        if ($attached) { [void][LabNative]::AttachThreadInput($thread, $frontTid, $false) }
    }
    Start-Sleep -Milliseconds 100
    $active = [LabNative]::GetForegroundWindow(); $activePid = [uint32]0
    [void][LabNative]::GetWindowThreadProcessId($active, [ref]$activePid)
    if ($active -ne $target -or $activePid -ne $ownerPid) { throw "could not activate PID $ownerPid HWND $hwnd for UIA fallback" }
    [void][LabNative]::SetCursorPos([int]($r.X + $r.Width / 2), [int]($r.Y + $r.Height / 2))
    # Something may lie over the control (another product's topmost window): never click it.
    $point = New-Object LabNative+POINT; [void][LabNative]::GetCursorPos([ref]$point)
    $hitPid = [uint32]0; [void][LabNative]::GetWindowThreadProcessId([LabNative]::WindowFromPoint($point), [ref]$hitPid)
    if ($hitPid -ne $ownerPid) { throw "the control of PID $ownerPid is covered by PID $hitPid" }
    [LabNative]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero); Start-Sleep -Milliseconds 60; [LabNative]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
    'mouse'
}

function Ui-Child([string]$op, [int]$appPid, [string]$arg = '_', [IntPtr]$windowHandle = [IntPtr]::Zero) {
    $ea = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'Lab-Ui.ps1') -Op $op -ProcessId $appPid -Arg $arg -WindowHandle $windowHandle.ToInt64() 2>&1
    $ErrorActionPreference = $ea
    ($out | Out-String).Trim()
}





# Freezes only the UI (main) thread of a process: the process cannot exit, but its worker
# threads (download, hand-over, waiting for the helper's verdict) keep running.
$script:MainThreads = @{}
function Suspend-Main([int]$id) {
    $main = (Get-Process -Id $id).Threads | Sort-Object StartTime | Select-Object -First 1
    $h = [LabNative]::OpenThread(0x2, $false, [uint32]$main.Id)
    [void][LabNative]::SuspendThread($h); $script:MainThreads[$id] = $h
}
function Resume-Main([int]$id) { [void][LabNative]::ResumeThread($script:MainThreads[$id]) }

# Drives an interactive Inno wizard to its end with real clicks; screenshots every page.
# `$root` is the Setup or uninstaller process this script started: only its tree is touched.
function Drive-Wizard([Diagnostics.Process]$root, [string]$tag, [int]$maxSeconds = 150) {
    $tree = New-Tree $root
    $pages = New-Object System.Collections.Generic.List[string]; $n = 0; $last = ''
    $clock = [Diagnostics.Stopwatch]::StartNew()
    while ($clock.Elapsed.TotalSeconds -lt $maxSeconds) {
        Update-Tree $tree
        $out = if (@(Get-TreePids $tree).Count) { (& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'Wizard-Step.ps1') -Owned (Format-Owned $tree) 2>&1 | Out-String).Trim() } else { 'GONE' }
        if ($out -match '^UNCONFIRMED') { throw "wizard stopped, $out" }
        if ($out -match '^GONE') { if ($pages.Count -gt 0 -or $clock.Elapsed.TotalSeconds -gt 8) { break } else { Start-Sleep -Milliseconds 300; continue } }
        $page = ($out -split "`n")[0].Trim()
        if ($page -like 'PAGE*' -and $page -ne $last) {
            $last = $page; $n++; $pages.Add($page)
            $window = if ($out -match 'HWND (\d+)') { [long]$Matches[1] } else { 0 }
            $owned = Lab-Windows @(Get-TreePids $tree) | Where-Object { $_.Handle.ToInt64() -eq $window } | Select-Object -First 1
            if ($owned -and $n -le 8) { [void](Shot ("{0}-page{1:D2}" -f $tag, $n) $owned.Handle) }
        }
        Start-Sleep -Milliseconds 400
    }
    ,$pages
}



