<#
.SYNOPSIS
  Writes the Windows Portable ZIP and its marker `aum-portable.json` deterministically.

.DESCRIPTION
  F9.5b. Replaces Compress-Archive for the portable package. The archive is a plain
  ZIP: fixed entry order, fixed DOS timestamp, `/` separators, flat names, no directory
  entries, no extra fields, no comments, no data descriptors, no ZIP64, no encryption,
  method STORE or DEFLATE, host byte 0 (MS-DOS) and external attributes 0. The marker is
  generated from the staged files and is the last entry.

  The marker (`aum-portable.json`) names the version and the size and SHA-256 of the two
  executables. It is *evidence of provenance only*. It does not authorize anything: the
  package is authorized by the signed manifest that covers the SHA-256 of the whole ZIP
  (F9.2), and the application re-verifies every extracted file against the marker.

  Output bytes depend only on the input files and on the deflate implementation of the
  .NET runtime that runs the script (the same runtime gives the same bytes; the marker
  and all content hashes are runtime independent).

.EXAMPLE
  pwsh -File packaging\windows\New-PortableZip.ps1 -StageDirectory C:\out\stage -Version 0.4.1 -OutputZip C:\out\AUM.zip
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$StageDirectory,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$OutputZip
)
$ErrorActionPreference = 'Stop'

# The package is exactly these files, in exactly this order; the marker comes last.
$appName = 'agent-usage-monitor.exe'
$bridgeName = 'agent-usage-monitor-claude-bridge.exe'
$entryNames = @($appName, $bridgeName, 'LICENSE', 'README.md')
$markerName = 'aum-portable.json'
# 1980-01-01 00:00:00 (the DOS epoch): time 0, date (0 << 9) | (1 << 5) | 1.
$dosTime = [uint16]0
$dosDate = [uint16]0x0021

if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "Version must be MAJOR.MINOR.PATCH: $Version" }
if (Test-Path -LiteralPath $OutputZip) { throw "Refusing to overwrite: $OutputZip" }
$stageFull = [IO.Path]::GetFullPath($StageDirectory)
$maxExeBytes = 32MB # Keep in sync with portable_zip::MAX_EXE_BYTES.

foreach ($name in @($appName, $bridgeName)) {
    $path = Join-Path $stageFull $name
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing staged file: $path" }
    $length = (Get-Item -LiteralPath $path).Length
    if ($length -gt $maxExeBytes) {
        throw "Staged executable exceeds the Portable ZIP reader limit ($maxExeBytes bytes): $name ($length bytes)"
    }
}

Add-Type -TypeDefinition @'
using System;
public static class AumCrc32 {
    private static readonly uint[] Table = Build();
    private static uint[] Build() {
        var t = new uint[256];
        for (uint i = 0; i < 256; i++) {
            uint c = i;
            for (int k = 0; k < 8; k++) c = (c & 1) != 0 ? 0xEDB88320u ^ (c >> 1) : c >> 1;
            t[i] = c;
        }
        return t;
    }
    public static uint Compute(byte[] data) {
        uint c = 0xFFFFFFFFu;
        foreach (byte b in data) c = Table[(c ^ b) & 0xFF] ^ (c >> 8);
        return c ^ 0xFFFFFFFFu;
    }
}
'@ -ErrorAction SilentlyContinue

function Get-Sha256Hex([byte[]]$Bytes) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { return (($sha.ComputeHash($Bytes) | ForEach-Object { $_.ToString('x2') }) -join '') } finally { $sha.Dispose() }
}

$contents = [ordered]@{}
foreach ($name in $entryNames) {
    $path = Join-Path $stageFull $name
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing staged file: $path" }
    $contents[$name] = [IO.File]::ReadAllBytes($path)
}

# Marker: handwritten so the key order and the bytes never depend on a serializer.
$files = foreach ($name in @($appName, $bridgeName)) {
    $bytes = $contents[$name]
    '{"name":"' + $name + '","size":' + $bytes.Length + ',"sha256":"' + (Get-Sha256Hex $bytes) + '"}'
}
$markerText = '{"schema":1,"channel":"windows-portable","version":"' + $Version + '","files":[' + ($files -join ',') + ']}' + "`n"
$contents[$markerName] = (New-Object Text.UTF8Encoding($false)).GetBytes($markerText)

$stream = [IO.File]::Open($OutputZip, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
$writer = New-Object IO.BinaryWriter($stream)
try {
    $central = New-Object System.Collections.Generic.List[object]
    foreach ($name in $contents.Keys) {
        $data = [byte[]]$contents[$name]
        $crc = [AumCrc32]::Compute($data)
        $packed = $data
        $method = [uint16]0
        $deflated = New-Object IO.MemoryStream
        $deflater = New-Object IO.Compression.DeflateStream($deflated, [IO.Compression.CompressionLevel]::Optimal, $true)
        $deflater.Write($data, 0, $data.Length)
        $deflater.Dispose()
        if ($deflated.Length -lt $data.Length) { $packed = $deflated.ToArray(); $method = [uint16]8 }
        $deflated.Dispose()
        $nameBytes = [Text.Encoding]::ASCII.GetBytes($name)
        $offset = [uint32]$stream.Position
        $version_needed = if ($method -eq 8) { [uint16]20 } else { [uint16]10 }
        # Local file header.
        $writer.Write([uint32]0x04034b50); $writer.Write($version_needed); $writer.Write([uint16]0)
        $writer.Write($method); $writer.Write($dosTime); $writer.Write($dosDate)
        $writer.Write([uint32]$crc); $writer.Write([uint32]$packed.Length); $writer.Write([uint32]$data.Length)
        $writer.Write([uint16]$nameBytes.Length); $writer.Write([uint16]0)
        $writer.Write($nameBytes); $writer.Write($packed)
        $central.Add([pscustomobject]@{ Name = $nameBytes; Method = $method; Need = $version_needed; Crc = [uint32]$crc; Packed = [uint32]$packed.Length; Size = [uint32]$data.Length; Offset = $offset })
    }
    $centralStart = [uint32]$stream.Position
    foreach ($entry in $central) {
        $writer.Write([uint32]0x02014b50); $writer.Write([uint16]20); $writer.Write($entry.Need); $writer.Write([uint16]0)
        $writer.Write($entry.Method); $writer.Write($dosTime); $writer.Write($dosDate)
        $writer.Write($entry.Crc); $writer.Write($entry.Packed); $writer.Write($entry.Size)
        $writer.Write([uint16]$entry.Name.Length); $writer.Write([uint16]0); $writer.Write([uint16]0)
        $writer.Write([uint16]0); $writer.Write([uint16]0); $writer.Write([uint32]0); $writer.Write($entry.Offset)
        $writer.Write($entry.Name)
    }
    $centralSize = [uint32]($stream.Position - $centralStart)
    $writer.Write([uint32]0x06054b50); $writer.Write([uint16]0); $writer.Write([uint16]0)
    $writer.Write([uint16]$central.Count); $writer.Write([uint16]$central.Count)
    $writer.Write($centralSize); $writer.Write($centralStart); $writer.Write([uint16]0)
} finally {
    $writer.Dispose()
    $stream.Dispose()
}
Write-Host "Portable ZIP written: $OutputZip ($((Get-Item -LiteralPath $OutputZip).Length) bytes, $($contents.Count) entries)"
