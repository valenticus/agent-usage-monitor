param([Parameter(Mandatory)][string]$TargetDirectory, [Parameter(Mandatory)][string]$UpdateData)
$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;

public static class P13cRm {
    [StructLayout(LayoutKind.Sequential)]
    public struct UniqueProcess {
        public int ProcessId;
        public System.Runtime.InteropServices.ComTypes.FILETIME ProcessStartTime;
    }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    public struct ProcessInfo {
        public UniqueProcess Process;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string AppName;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 64)] public string ServiceName;
        public int ApplicationType;
        public uint AppStatus;
        public uint TSSessionId;
        [MarshalAs(UnmanagedType.Bool)] public bool Restartable;
    }
    [DllImport("rstrtmgr.dll", CharSet = CharSet.Unicode)]
    public static extern int RmStartSession(out uint handle, int flags, StringBuilder sessionKey);
    [DllImport("rstrtmgr.dll", CharSet = CharSet.Unicode)]
    public static extern int RmRegisterResources(uint handle, uint fileCount, string[] files, uint appCount, UniqueProcess[] apps, uint serviceCount, string[] services);
    [DllImport("rstrtmgr.dll")]
    public static extern int RmGetList(uint handle, out uint needed, ref uint count, [In, Out] ProcessInfo[] apps, ref uint rebootReasons);
    [DllImport("rstrtmgr.dll")]
    public static extern int RmEndSession(uint handle);
}
'@

$tx = Get-Content -LiteralPath (Join-Path $UpdateData 'update-journal.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$sidecarPath = Join-Path $UpdateData ("target-{0}.json" -f $tx.tx_id)
$sidecar = [IO.File]::ReadAllText($sidecarPath, [Text.Encoding]::UTF8) | ConvertFrom-Json
$hidden = Join-Path $TargetDirectory '_aum-update'
$files = @(Get-ChildItem -LiteralPath $hidden -File -Force -Recurse | ForEach-Object { $_.FullName })
$fileStatus = foreach ($file in $files) {
    $item = Get-Item -LiteralPath $file -Force
    $probe = 'opened-exclusive'
    $sharingError = $null
    $stream = $null
    try { $stream = [IO.File]::Open($file, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::None) }
    catch {
        $hr = $_.Exception.HResult -band 0xffff
        $probe = if ($hr -in 32, 33) { 'sharing-or-lock-violation' } else { 'open-error' }
        $sharingError = $_.Exception.Message
    }
    finally { if ($stream) { $stream.Dispose() } }
    [pscustomobject]@{
        Path = $file
        Length = $item.Length
        Attributes = [string]$item.Attributes
        AttributeBits = [int]$item.Attributes
        ExclusiveReadProbe = $probe
        Error = $sharingError
        Sha256 = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
    }
}

$session = [uint32]0
$key = New-Object System.Text.StringBuilder 33
$rc = [P13cRm]::RmStartSession([ref]$session, 0, $key)
if ($rc -ne 0) { throw "RmStartSession failed: $rc" }
$lockedBy = @()
try {
    $rc = [P13cRm]::RmRegisterResources($session, [uint32]$files.Count, [string[]]$files, 0, $null, 0, $null)
    if ($rc -ne 0) { throw "RmRegisterResources failed: $rc" }
    $needed = [uint32]0; $count = [uint32]0; $reboot = [uint32]0
    $rc = [P13cRm]::RmGetList($session, [ref]$needed, [ref]$count, $null, [ref]$reboot)
    if ($rc -eq 234 -and $needed -gt 0) {
        $count = $needed
        $infos = New-Object 'P13cRm+ProcessInfo[]' $count
        $rc = [P13cRm]::RmGetList($session, [ref]$needed, [ref]$count, $infos, [ref]$reboot)
        if ($rc -ne 0) { throw "RmGetList failed: $rc" }
        $lockedBy = @($infos | Select-Object -First $count | ForEach-Object {
            $p = Get-Process -Id $_.Process.ProcessId -ErrorAction SilentlyContinue
            [pscustomobject]@{ ProcessId = $_.Process.ProcessId; AppName = $_.AppName; ProcessName = $p.ProcessName; Path = $p.Path }
        })
    } elseif ($rc -ne 0 -and $rc -ne 234) { throw "RmGetList probe failed: $rc" }
} finally { [void][P13cRm]::RmEndSession($session) }

$result = [ordered]@{
    CapturedAt = [DateTime]::Now.ToString('o')
    Journal = [ordered]@{ Tx = $tx.tx_id; Phase = $tx.phase; From = $tx.from_version; To = $tx.to_version; Staged = $tx.staged }
    Sidecar = [ordered]@{ Path = $sidecarPath; Sha256 = (Get-FileHash $sidecarPath -Algorithm SHA256).Hash.ToLowerInvariant(); Target = $sidecar.dir }
    OneDriveProcess = @(Get-Process OneDrive -ErrorAction SilentlyContinue | Select-Object Id,ProcessName,Path)
    RestartManagerLockOwners = $lockedBy
    Files = @($fileStatus)
}
$result | ConvertTo-Json -Depth 7
