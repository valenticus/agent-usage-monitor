<#
.SYNOPSIS
  Builds one ISOLATED lab version of AUM and its REAL Inno Setup installer (F9.4d).

.DESCRIPTION
  Native QA needs two consecutive AUM versions that can update each other
  without touching the real installation, the real settings or production
  trust. The repository is never changed: the tracked files are COPIED into a
  disposable folder and patched there, and only that copy is compiled.

  What the copy changes (every patch is asserted, a drift in the source fails
  the build instead of silently producing a different lab):

    * identity: single-instance mutex, Inno AppId and uninstall key, migration
      key, Run value, Start-menu shortcut, AppUserModelID, data folder and
      installer name are renamed to "AUMLab" (the real AUM keeps
      "AgentUsageMonitor"); the real application can run at the same time;
    * version: the crates report the lab version, so the health check of an
      update really compares two different executables;
    * trust: the production anchor list gets ONE throw-away root key made for
      this run and the anchors use the `test` channel, so a lab document can
      never verify in a production build and vice versa. All signature,
      key-status, rollback and SHA-256 checks run unchanged;
    * transport: requests are answered from the folder named by AUM_LAB_DIR
      (the signed documents and installers), instead of github.com;
    * the update switches (APP_UPDATES_ENABLED and
      the two Windows adapters) are already on in the v0.6.0 source; the lab
      only asserts that, and keeps the real adapters under test.

  The source carries the production root B and version 0.6.1; the
  lab swaps B for its throw-away root (test channel) in the copy only.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Version,
    # Use the rootpub value from the isolated lab's pub.txt (never relpub).
    [Parameter(Mandatory)][string]$RootPublicKeyHex,
    [Parameter(Mandatory)][string]$Iscc,
    # Disposable work folder shared by the builds of one lab (the Cargo target is shared).
    [Parameter(Mandatory)][string]$WorkDirectory,
    # Optional existing Cargo target to reuse when only lab-only instrumentation changes.
    [string]$TargetDirectory,
    # Folder that receives AUMLab-<version>-setup.exe and the stage folder.
    [Parameter(Mandatory)][string]$OutputDirectory,
    # Build only the EXEs and Portable ZIP for Portable recovery QA.
    [switch]$PortableOnly
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..\..\..\..')).Path
$work = [IO.Path]::GetFullPath($WorkDirectory)
$out = [IO.Path]::GetFullPath($OutputDirectory)
$target = if ($TargetDirectory) { [IO.Path]::GetFullPath($TargetDirectory) } else { Join-Path $work 'target' }
$src = Join-Path $work "src-$Version"
$labGuid = '7B3D5E10-51AA-4C2E-9F10-0A51000000D4'
if ($RootPublicKeyHex -notmatch '^[0-9a-f]{64}$') { throw 'The root public key is 64 lowercase hex digits.' }
if (Test-Path $src) { throw "Refusing to reuse a lab source folder: $src" }
New-Item -ItemType Directory -Force -Path $src, $out | Out-Null

# 1. Copy the source tree as it is on disk now (tracked and new, not ignored files).
Push-Location $repo
try {
    $files = git ls-files --cached --others --exclude-standard -- .cargo rust packaging LICENSE README.md Cargo.toml THIRD-PARTY-NOTICES.md
    foreach ($file in $files) {
        $from = Join-Path $repo $file
        if (-not (Test-Path -LiteralPath $from)) { continue }
        $to = Join-Path $src $file
        New-Item -ItemType Directory -Force -Path (Split-Path $to) | Out-Null
        Copy-Item -LiteralPath $from -Destination $to
    }
} finally { Pop-Location }

# 2. Patches, each asserted.
function Patch([string]$relative, [string]$from, [string]$to, [int]$count = 1) {
    $path = Join-Path $src $relative
    $text = [IO.File]::ReadAllText($path)
    $found = ([regex]::Matches($text, [regex]::Escape($from))).Count
    if ($found -lt 1 -or ($count -gt 0 -and $found -ne $count)) {
        throw "Lab patch drifted: '$from' occurs $found time(s) in $relative (expected $count)."
    }
    [IO.File]::WriteAllText($path, $text.Replace($from, $to), (New-Object Text.UTF8Encoding($false)))
}
$ui = 'rust\agent-monitor-ui\src'
$core = 'rust\agent-monitor-core'
# identity
Patch "$ui\main.rs" 'AgentUsageMonitor.Singleton' 'AUMLab.Singleton' 2
Patch "$ui\update_helper\windows_handoff.rs" 'AgentUsageMonitor.Singleton' 'AUMLab.Singleton' 1
Patch "$ui\update_channel.rs" '{11666F0A-E4E2-413E-B875-2472A4EFDB84}' "{$labGuid}" 1
Patch "$ui\update_helper\windows_installer.rs" '{11666F0A-E4E2-413E-B875-2472A4EFDB84}' "{$labGuid}" 1
Patch "$ui\update_helper\windows_installer.rs" 'Software\Valenticus\AgentUsageMonitor\InstallerMigration' 'Software\Valenticus\AUMLab\InstallerMigration' 1
Patch "$ui\update_helper\windows_installer.rs" 'pub const RUN_VALUE: &str = "AgentUsageMonitor";' 'pub const RUN_VALUE: &str = "AUMLab";' 1
Patch "$ui\update_helper\windows_installer.rs" 'pub const SHORTCUT_NAME: &str = "AgentUsageMonitor.lnk";' 'pub const SHORTCUT_NAME: &str = "AUMLab.lnk";' 1
Patch "$ui\installer_migration.rs" 'Software\Valenticus\AgentUsageMonitor\InstallerMigration' 'Software\Valenticus\AUMLab\InstallerMigration' 1
Patch "$ui\autostart.rs" 'const VALUE_NAME: &str = "AgentUsageMonitor";' 'const VALUE_NAME: &str = "AUMLab";' 1
Patch "$ui\notifications.rs" 'pub const APP_USER_MODEL_ID: &str = "Valenticus.AgentUsageMonitor";' 'pub const APP_USER_MODEL_ID: &str = "Valenticus.AUMLab";' 1
Patch "$ui\settings.rs" 'const UNPACKAGED_FOLDER: &str = "Agent Usage Monitor";' 'const UNPACKAGED_FOLDER: &str = "AUM-Lab";' 1
# own pipe: never the name the production bridge uses
Patch "$core\src\claude_pipe.rs" 'AgentMonitor.ClaudeStatusLine.v1' 'AUMLab.ClaudeStatusLine.v1' 1
# version
Patch "rust\agent-monitor-ui\Cargo.toml" 'version = "0.6.1"' "version = `"$Version`"" 1
Patch "$core\Cargo.toml" 'version = "0.6.1"' "version = `"$Version`"" 1
# the update switches are on in the source: assert it (no patch)
foreach ($flag in @(@("$ui\update_checker.rs", 'pub const APP_UPDATES_ENABLED: bool = true;'),
                    @("$ui\update_helper\windows_handoff.rs", 'pub fn windows_installer_adapter('),
                    @("$ui\update_helper\windows_handoff.rs", 'pub fn windows_portable_adapter('))) {
    if (-not ([IO.File]::ReadAllText((Join-Path $src $flag[0])).Contains($flag[1]))) { throw "Update switch drifted: $($flag[1]) in $($flag[0])" }
}
# F9.5f lab-only fault hooks (never in the committed source): a pause before every step of the
# transaction, so that the QA harness can interrupt a phase from outside; and a measured
# free-space override, so that the free-space refusal is exercised on the real application.
$tx = "$ui\update_helper\tx.rs"
$portable = "$ui\update_helper\windows_portable.rs"
$handoff = "$ui\update_helper\windows_handoff.rs"
foreach ($step in 'journal.advance(next, unix_now())?;',
                  'journal.fail(kind, unix_now())?;',
                  'journal.advance(JournalPhase::Installing, unix_now())?;',
                  'return execute_install(',
                  'if health_confirmed(update_dir, journal, ops) {') {
    Patch $tx $step "lab_point(); $step" 1
}
foreach ($step in 'rename_no_replace(&live, &old_dir.join(name))',
                  'rename_held(&file, &live)',
                  'rename_no_replace(&live, &new_dir.join(name))',
                  'rename_no_replace(&bak, &live)') {
    Patch $portable $step "super::tx::lab_point(); $step" 1
}
Patch $handoff 'let code = windows_installer::run_inno_setup(' 'super::tx::lab_point(); let code = windows_installer::run_inno_setup(' 1
Add-Content (Join-Path $src $tx) @'

pub fn lab_point() {
    if let Some(ms) = std::env::var("AUM_LAB_POINT_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}
'@
Patch $portable '(ok != 0).then_some(avail)' 'std::env::var("AUM_LAB_FREE_BYTES").ok().and_then(|v| v.parse::<u64>().ok()).or_else(|| (ok != 0).then_some(avail))' 1
# Optional lab-only authorization trace proves the helper's actual trust result. Patched into the
# helper only: the application's own check before the hand-over never writes to it.
$authTracePatch = @'
        let trust_result = reauthorize_through_handle(&self.update_dir, &journal, &self.installed_exe, held);
        if let Some(trace) = std::env::var_os("AUM_LAB_AUTH_TRACE") {
            let result = match &trust_result {
                Ok(()) => "authorized".to_string(),
                Err(error) => format!("refused: {error}"),
            };
            let line = format!("pid={} channel={:?} {result}\n", std::process::id(), journal.channel);
            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(trace) {
                use std::io::Write as _;
                let _ = file.write_all(line.as_bytes());
            }
        }
        trust_result
'@
Patch $handoff '        reauthorize_through_handle(&self.update_dir, &journal, &self.installed_exe, held)' $authTracePatch 1
# trust: one throw-away root, `test` channel
$bytes = (0..31 | ForEach-Object { '0x' + $RootPublicKeyHex.Substring($_ * 2, 2) }) -join ', '
$trustPath = Join-Path $src "$core\src\update\trust.rs"
$trustText = [IO.File]::ReadAllText($trustPath)
$rootRx = [regex]'(?s)const PRODUCTION_ROOT_KEYS: &\[\[u8; 32\]\] = &\[\[.*?\]\];'
if (-not $rootRx.IsMatch($trustText)) { throw 'Lab patch drifted: PRODUCTION_ROOT_KEYS block not found.' }
$labRoot = "const PRODUCTION_ROOT_KEYS: &[[u8; 32]] = &[[$bytes]];"
[IO.File]::WriteAllText($trustPath, $rootRx.Replace($trustText, { param($m) $labRoot }, 1), (New-Object Text.UTF8Encoding($false)))
Patch "$core\src\update\trust.rs" 'Self::from_keys(TrustChannel::Production, PRODUCTION_ROOT_KEYS)' 'Self::from_keys(TrustChannel::Test, PRODUCTION_ROOT_KEYS)' 1
# transport: local folder
$fetch = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'lab_transport.rs.txt'))
Patch "$ui\transport_winhttp.rs" '    fn fetch(&self, url: &UpdateUrl, timeouts: &Timeouts) -> Result<Response, TransportError> {
        if timeouts.cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        unsafe {
            let agent = wide("AgentUsageMonitor-Updater");' "$fetch        if timeouts.cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        unsafe {
            let agent = wide(`"AgentUsageMonitor-Updater`");" 1
# the signing tool
Copy-Item (Join-Path $PSScriptRoot 'lab_tool.rs') (Join-Path $src "$core\src\bin\lab_tool.rs")
Add-Content (Join-Path $src "$core\Cargo.toml") "`n[[bin]]`nname = `"lab_tool`"`npath = `"src/bin/lab_tool.rs`"`n"

# 3. Build (shared target folder, release: the debug build is never an installer channel).
Push-Location (Join-Path $src 'rust')
$previous = $env:CARGO_TARGET_DIR
try {
    $env:CARGO_TARGET_DIR = $target
    cargo build --release --offline --target x86_64-pc-windows-msvc -p agent-usage-monitor-ui -p agent-usage-monitor-core --bins
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
} finally { $env:CARGO_TARGET_DIR = $previous; Pop-Location }
$release = Join-Path $target 'x86_64-pc-windows-msvc\release'

# 4. Stage, like build-installer.ps1.
$stage = Join-Path $out "stage-$Version"
New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item (Join-Path $release 'agent-usage-monitor.exe'), (Join-Path $release 'agent-usage-monitor-claude-bridge.exe') $stage
Copy-Item (Join-Path $src 'LICENSE'), (Join-Path $src 'README.md') $stage
Copy-Item (Join-Path $src 'THIRD-PARTY-NOTICES.md') $stage
$notices = [IO.File]::ReadAllText((Join-Path $stage 'THIRD-PARTY-NOTICES.md'))
$readme = Join-Path $stage 'README.md'
[IO.File]::WriteAllText($readme, [IO.File]::ReadAllText($readme) + "`r`n`r`n---`r`n`r`n" + $notices, (New-Object Text.UTF8Encoding $false))
$icon = Get-ChildItem (Join-Path $release 'build') -Recurse -Filter 'aum-app.ico' | Sort-Object LastWriteTime -Descending | Select-Object -First 1
Copy-Item $icon.FullName (Join-Path $stage 'aum.ico')
Copy-Item (Join-Path $release 'lab_tool.exe') (Join-Path $out 'lab_tool.exe') -Force

# 4b. The REAL Portable package of the lab (F9.5f): the deterministic packager of F9.5b.
$zip = Join-Path $out "AUMLab-$Version-portable.zip"
Remove-Item -LiteralPath $zip -Force -ErrorAction SilentlyContinue
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $src 'packaging\windows\New-PortableZip.ps1') -StageDirectory $stage -Version $Version -OutputZip $zip | Out-Null
if ($LASTEXITCODE -ne 0 -or -not (Test-Path $zip)) { throw "New-PortableZip failed ($LASTEXITCODE)" }

# 5. The REAL installer script with the identities renamed (same technique as silent-update).
if (-not $PortableOnly) {
$iss = [IO.File]::ReadAllText((Join-Path $src 'packaging\windows\AgentUsageMonitor.iss'), [Text.Encoding]::UTF8)
function Sub([string]$from, [string]$to) {
    if (-not $script:iss.Contains($from)) { throw "The installer script no longer contains: $from" }
    $script:iss = $script:iss.Replace($from, $to)
}
Sub '{11666F0A-E4E2-413E-B875-2472A4EFDB84}' "{$labGuid}"
Sub '#define AppName "AgentUsageMonitor"' '#define AppName "AUMLab"'
Sub '#define AumDefaultDirName "{autopf}\AgentUsageMonitor"' '#define AumDefaultDirName "{autopf}\AUMLab"'
Sub '#define StartMenuGroup "AgentUsageMonitor"' '#define StartMenuGroup "AUMLab"'
Sub '#define AppUserModelID "Valenticus.AgentUsageMonitor"' '#define AppUserModelID "Valenticus.AUMLab"'
Sub '#define AppMutexName "Local\AgentUsageMonitor.Singleton"' '#define AppMutexName "Local\AUMLab.Singleton"'
Sub '#define InstallerMutexName "Local\AgentUsageMonitor.Setup"' '#define InstallerMutexName "Local\AUMLab.Setup"'
Sub 'Software\Valenticus\AgentUsageMonitor\InstallerMigration' 'Software\Valenticus\AUMLab\InstallerMigration'
Sub '#define RunValueName "AgentUsageMonitor"' '#define RunValueName "AUMLab"'
Sub '#define AppDataDirectory "{userappdata}\Agent Usage Monitor"' '#define AppDataDirectory "{userappdata}\AUM-Lab"'
Sub '#define OutputBaseFilename "AgentUsageMonitor-" + AppVersion + "-win-x64-setup"' '#define OutputBaseFilename "AUMLab-" + AppVersion + "-setup"'
Sub 'Compression=lzma2/max' 'Compression=lzma2/fast'
$issPath = Join-Path $work "lab-$Version.iss"
[IO.File]::WriteAllText($issPath, $iss, (New-Object Text.UTF8Encoding($true)))
& $Iscc "/DAppVersion=$Version" "/DStageDir=$stage" "/DOutputDir=$out" $issPath | Out-Null
if ($LASTEXITCODE -ne 0) { throw "ISCC failed ($LASTEXITCODE)" }
Write-Host "Lab $Version built: $(Join-Path $out "AUMLab-$Version-setup.exe")"
} else {
    Write-Host "Portable-only AUMLab $Version built: $zip"
}
