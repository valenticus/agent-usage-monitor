<#
.SYNOPSIS
  Runs the REAL installer script silently: install, upgrade, same-version
  reinstall, locked file and held single-instance mutex (F9.4a).

.DESCRIPTION
  Guards the two-line patch in AgentUsageMonitor.iss that lets Inno click
  "Next" itself in silent mode. Without it a /SILENT run exits with code 1 and
  installs nothing, so the updater could never work.

  Isolation: the script is compiled from a COPY of AgentUsageMonitor.iss in
  which every identity (AppId, uninstall key, mutexes, Run value, Start-menu
  group, data folder) is renamed to "AUMCiTest". AUM's own installation,
  settings, registry keys and mutex are never read or written, so it is safe on
  a developer machine too. Everything is installed under a temporary folder
  with /DIR and removed afterwards.

  Scenarios (exit codes are Inno's documented ones, see docs/f9-updater-architecture.md 30.12):
    install     fresh silent install of 9.0.1                       -> 0
    upgrade     silent upgrade to 9.0.2, files and version replaced  -> 0
    same        silent reinstall of 9.0.2                            -> 0
    locked      a file of the install is held open: Setup fails and
                the registry version stays 9.0.2 (files may be a mix) -> non-zero
    mutex       the application mutex is held: Setup refuses         -> 7, nothing changed
    userdata    a file in the data folder survives every step
    uninstall   silent uninstall removes the install
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Iscc,
    # A staging folder as produced by build-installer.ps1 (agent-usage-monitor.exe, ...).
    [Parameter(Mandatory)][string]$StageDirectory,
    [string]$WorkDirectory
)
$ErrorActionPreference = 'Stop'
$repo = Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..')
$runId = [Guid]::NewGuid().ToString('N').Substring(0, 8)
if (-not $WorkDirectory) { $WorkDirectory = Join-Path ([IO.Path]::GetTempPath()) "aum-silent-update-$runId" }
$work = [IO.Path]::GetFullPath($WorkDirectory)
if (Test-Path $work) { throw "Work directory exists: $work" }
New-Item -ItemType Directory -Force -Path $work | Out-Null

$guid = '7B3D5E10-51AA-4C2E-9F10-0A51000000C1'
$uninstallKey = "Software\Microsoft\Windows\CurrentVersion\Uninstall\{$guid}_is1"
$appMutex = 'Local\AUMCiTest.Singleton'
$dataDir = Join-Path $env:APPDATA 'AUM-CiTest'
$app = Join-Path $work 'app'
$failures = New-Object System.Collections.Generic.List[string]

function Check([bool]$condition, [string]$message) {
    if ($condition) { Write-Host "  ok   $message" }
    else { Write-Host "  FAIL $message"; $script:failures.Add($message) }
}

function Installed-Version {
    $key = Get-ItemProperty -Path "HKCU:\$uninstallKey" -ErrorAction SilentlyContinue
    if ($key) { $key.DisplayVersion } else { $null }
}

function Run-Setup([string]$setup, [string]$log) {
    $setupArgs = @('/SILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/NOCANCEL', '/SP-', "/LOG=$log", "/DIR=$app")
    $process = Start-Process -FilePath $setup -ArgumentList $setupArgs -PassThru
    if (-not $process.WaitForExit(180000)) {
        $process.Kill()
        throw "Setup did not finish within 180 s: $setup"
    }
    return $process.ExitCode
}

# Inno's own bookkeeping files (unins000.*) are rewritten by every run, even a failed one.
function Tree-Hash([string]$path) {
    (Get-ChildItem -LiteralPath $path -File | Where-Object { $_.Name -notlike 'unins*' } | Sort-Object Name | ForEach-Object {
        "$($_.Name)=$((Get-FileHash $_.FullName -Algorithm SHA256).Hash)"
    }) -join ';'
}

try {
    # An isolated copy of the real script.
    $iss = Get-Content (Join-Path $repo 'packaging\windows\AgentUsageMonitor.iss') -Raw -Encoding UTF8
    function Sub([string]$from, [string]$to) {
        if (-not $script:iss.Contains($from)) { throw "The installer script no longer contains: $from" }
        $script:iss = $script:iss.Replace($from, $to)
    }
    Sub '{11666F0A-E4E2-413E-B875-2472A4EFDB84}' "{$guid}"
    Sub '#define AppName "AgentUsageMonitor"' '#define AppName "AUMCiTest"'
    Sub '#define AumDefaultDirName "{autopf}\AgentUsageMonitor"' '#define AumDefaultDirName "{autopf}\AUMCiTest"'
    Sub '#define StartMenuGroup "AgentUsageMonitor"' '#define StartMenuGroup "AUMCiTest"'
    Sub '#define AppUserModelID "Valenticus.AgentUsageMonitor"' '#define AppUserModelID "Valenticus.AUMCiTest"'
    Sub '#define AppMutexName "Local\AgentUsageMonitor.Singleton"' "#define AppMutexName `"$appMutex`""
    Sub '#define InstallerMutexName "Local\AgentUsageMonitor.Setup"' '#define InstallerMutexName "Local\AUMCiTest.Setup"'
    Sub 'Software\Valenticus\AgentUsageMonitor\InstallerMigration' 'Software\Valenticus\AUMCiTest\InstallerMigration'
    Sub '#define RunValueName "AgentUsageMonitor"' '#define RunValueName "AUMCiTest"'
    Sub '#define AppDataDirectory "{userappdata}\Agent Usage Monitor"' '#define AppDataDirectory "{userappdata}\AUM-CiTest"'
    Sub 'Compression=lzma2/max' 'Compression=lzma2/fast'
    $issPath = Join-Path $work 'isolated.iss'
    [IO.File]::WriteAllText($issPath, $iss, (New-Object Text.UTF8Encoding($true)))

    # The silent-mode patch and the no-flash rule, checked in the real script. A silent run needs a
    # visible (but zero-size) Next on every page so that Inno can click it. An interactive run keeps
    # Next visible until Inno has skipped the disabled Welcome page (hiding it earlier flashes that
    # page) and hides it afterwards.
    function Count-Of([string]$text, [string]$pattern) { ([regex]::Matches($text, $pattern)).Count }
    function Body([string]$name) {
        [regex]::Match($script:iss, "(?ms)^procedure $name\b.*?^end;").Value
    }
    $init = Body 'InitializeWizard'
    $changed = Body 'CurPageChanged'
    $zeroSize = 'if WizardSilent then WizardForm\.NextButton\.SetBounds\(0, 0, 0, 0\);'
    $pageRule = 'WizardForm\.NextButton\.Visible := WizardSilent or \(CurPageID = wpWelcome\);'
    Check ((Count-Of $iss '(?m)^DisableWelcomePage=yes\r?$') -eq 1) 'the Welcome page is disabled'
    Check ($init -and (Count-Of $init 'NextButton\.Visible\s*:=') -eq 0) 'InitializeWizard never hides Next (no Welcome flash)'
    Check ((Count-Of $init $zeroSize) -eq 1) 'InitializeWizard gives Next no size in silent runs'
    Check ((Count-Of $changed $pageRule) -eq 1) 'CurPageChanged keeps Next for silent runs and the Welcome page only'
    Check ((Count-Of $changed $zeroSize) -eq 1) 'CurPageChanged gives Next no size in silent runs'
    # No other assignment may hide Next from a silent run: the whole script has two that show it, the
    # page rule, and one that hides it in the interactive retry state only.
    Check ((Count-Of $iss 'NextButton\.Visible\s*:=') -eq 4) 'no further assignment of Next visibility'
    Check ((Count-Of $iss 'NextButton\.Visible := True;') -eq 2) 'two assignments show Next'
    Check ((Count-Of $iss 'if PrepareFailurePending and not WizardSilent then begin\s+WizardForm\.NextButton\.Visible := False;') -eq 1) 'the only hiding assignment excludes silent runs'

    # One installer per version; the version tag changes the executables.
    foreach ($version in '9.0.1', '9.0.2', '9.0.3') {
        $stage = Join-Path $work "stage-$version"
        Copy-Item -Recurse $StageDirectory $stage
        foreach ($exe in Get-ChildItem $stage -Filter '*.exe') {
            $stream = [IO.File]::Open($exe.FullName, 'Append')
            $tag = [Text.Encoding]::ASCII.GetBytes("VERSION=$version")
            $stream.Write($tag, 0, $tag.Length)
            $stream.Close()
        }
        & $Iscc "/DAppVersion=$version" "/DStageDir=$stage" "/DOutputDir=$work\out" $issPath | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "ISCC failed for $version ($LASTEXITCODE)" }
    }
    $setup = @{}
    foreach ($version in '9.0.1', '9.0.2', '9.0.3') {
        $setup[$version] = (Get-ChildItem "$work\out" -Filter "*$version*setup.exe").FullName
    }

    New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
    Set-Content -Path (Join-Path $dataDir 'settings.json') -Value '{"marker":"keep"}'

    Write-Host 'install'
    $code = Run-Setup $setup['9.0.1'] "$work\install.log"
    Check ($code -eq 0) "exit code 0 (got $code)"
    Check ((Installed-Version) -eq '9.0.1') 'DisplayVersion is 9.0.1'
    Check (Test-Path (Join-Path $app 'agent-usage-monitor.exe')) 'the executable is installed'
    $noticePath = Join-Path $app 'THIRD-PARTY-NOTICES.md'
    $noticeHash = (Get-FileHash -LiteralPath (Join-Path $repo 'THIRD-PARTY-NOTICES.md') -Algorithm SHA256).Hash
    $installedNoticeHash = if (Test-Path -LiteralPath $noticePath -PathType Leaf) {
        (Get-FileHash -LiteralPath $noticePath -Algorithm SHA256).Hash
    } else { '' }
    Check ($installedNoticeHash -ceq $noticeHash) 'the generated installer installs the exact third-party notices'

    Write-Host 'upgrade'
    $code = Run-Setup $setup['9.0.2'] "$work\upgrade.log"
    Check ($code -eq 0) "exit code 0 (got $code)"
    Check ((Installed-Version) -eq '9.0.2') 'DisplayVersion is 9.0.2'
    $stageHash = (Get-FileHash (Join-Path $work 'stage-9.0.2\agent-usage-monitor.exe') -Algorithm SHA256).Hash
    $appHash = (Get-FileHash (Join-Path $app 'agent-usage-monitor.exe') -Algorithm SHA256).Hash
    Check ($stageHash -eq $appHash) 'the executable was replaced by the new one'
    $upgradedNoticeHash = if (Test-Path -LiteralPath $noticePath -PathType Leaf) {
        (Get-FileHash -LiteralPath $noticePath -Algorithm SHA256).Hash
    } else { '' }
    Check ($upgradedNoticeHash -ceq $noticeHash) 'the installer upgrade keeps the exact third-party notices installed'

    Write-Host 'same version'
    $code = Run-Setup $setup['9.0.2'] "$work\same.log"
    Check ($code -eq 0) "exit code 0 (got $code)"
    Check ((Installed-Version) -eq '9.0.2') 'DisplayVersion is still 9.0.2'

    Write-Host 'locked file'
    $before = Tree-Hash $app
    $held = [IO.File]::Open((Join-Path $app 'agent-usage-monitor.exe'), 'Open', 'Read', 'Read')
    try { $code = Run-Setup $setup['9.0.3'] "$work\locked.log" } finally { $held.Close() }
    Check ($code -ne 0) "Setup fails while the executable is locked (exit $code)"
    Check ((Installed-Version) -eq '9.0.2') 'DisplayVersion is still 9.0.2'
    # Measured, not assumed: Inno does NOT roll the files back after exit 5. The
    # unlocked bridge is already replaced, so the install is a MIX of two versions.
    # That is why the updater takes its own backup and restores it (F9.4a).
    $mixed = (Tree-Hash $app) -ne $before
    $state = if ($mixed) { 'a mix of both versions (Inno keeps no rollback)' } else { 'unchanged' }
    Write-Host "  info the files are $state"
    Check ((Get-FileHash (Join-Path $app 'agent-usage-monitor.exe') -Algorithm SHA256).Hash -eq $appHash) 'the locked executable itself is unchanged'
    $before = Tree-Hash $app

    Write-Host 'application mutex held'
    $mutex = New-Object System.Threading.Mutex($false, $appMutex)
    try { $code = Run-Setup $setup['9.0.3'] "$work\mutex.log" } finally { $mutex.Dispose() }
    Check ($code -eq 7) "Setup refuses with exit code 7 (got $code)"
    Check ((Installed-Version) -eq '9.0.2') 'DisplayVersion is still 9.0.2'
    Check ((Tree-Hash $app) -eq $before) 'the installed files are unchanged'

    Write-Host 'user data'
    Check ((Get-Content (Join-Path $dataDir 'settings.json') -Raw).Contains('keep')) 'the data folder file survived every step'

    Write-Host 'uninstall'
    $uninstaller = Get-ChildItem $app -Filter 'unins*.exe' | Select-Object -First 1
    $process = Start-Process -FilePath $uninstaller.FullName -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -PassThru
    if (-not $process.WaitForExit(120000)) { $process.Kill(); throw 'Uninstaller did not finish' }
    Check ($process.ExitCode -eq 0) "uninstaller exit code 0 (got $($process.ExitCode))"
    Start-Sleep -Seconds 2
    Check ($null -eq (Installed-Version)) 'the uninstall key is gone'
} finally {
    Remove-Item -LiteralPath $dataDir -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -Path "HKCU:\$uninstallKey" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -Path 'HKCU:\Software\Valenticus\AUMCiTest' -Recurse -Force -ErrorAction SilentlyContinue
    Remove-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'AUMCiTest' -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
if ($failures.Count -gt 0) {
    Write-Host "`n$($failures.Count) check(s) failed:"
    $failures | ForEach-Object { Write-Host "  - $_" }
    exit 1
}
Write-Host "`nAll silent install/upgrade checks passed."
