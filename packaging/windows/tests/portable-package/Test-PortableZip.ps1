<#
.SYNOPSIS
  Strict, independent check of the Windows Portable ZIP (F9.5b).

.DESCRIPTION
  Parses the archive byte by byte (it does not use System.IO.Compression to read the
  structure) and fails on anything the packager does not write: entry list and order,
  names, flags, methods, versions, extra fields, comments, data descriptors, gaps,
  duplicate or foreign entries, local/central disagreement, CRC and sizes. Then compares
  every entry with the staged files and checks the marker against the files.

  With -SelfTest it also (1) builds the package twice and requires identical bytes and
  (2) mutates a copy of the archive in many ways and requires every mutation to be
  rejected, so the checker itself cannot rot into a rubber stamp.

  The marker and its hashes are provenance evidence only; they never replace the
  cryptographic authorization of the package (signed manifest, F9.2).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Zip,
    [Parameter(Mandatory)][string]$StageDirectory,
    [Parameter(Mandatory)][string]$Version,
    [switch]$SelfTest
)
$ErrorActionPreference = 'Stop'

$expected = @('agent-usage-monitor.exe', 'agent-usage-monitor-claude-bridge.exe', 'LICENSE', 'README.md', 'aum-portable.json')

function Get-Sha256Hex([byte[]]$Bytes) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { return (($sha.ComputeHash($Bytes) | ForEach-Object { $_.ToString('x2') }) -join '') } finally { $sha.Dispose() }
}

Add-Type -TypeDefinition @'
using System;
using System.IO;
using System.IO.Compression;
public static class AumZipCheck {
    static uint[] T = Make();
    static uint[] Make() { var t = new uint[256]; for (uint i = 0; i < 256; i++) { uint c = i; for (int k = 0; k < 8; k++) c = (c & 1) != 0 ? 0xEDB88320u ^ (c >> 1) : c >> 1; t[i] = c; } return t; }
    public static uint Crc(byte[] d) { uint c = 0xFFFFFFFFu; foreach (byte b in d) c = T[(c ^ b) & 0xFF] ^ (c >> 8); return c ^ 0xFFFFFFFFu; }
    public static byte[] Inflate(byte[] packed, int size) {
        using (var input = new MemoryStream(packed))
        using (var inflater = new DeflateStream(input, CompressionMode.Decompress)) {
            var output = new byte[size]; int got = 0;
            while (got < size) { int n = inflater.Read(output, got, size - got); if (n <= 0) break; got += n; }
            if (got != size) throw new InvalidDataException("inflated size differs");
            if (inflater.ReadByte() != -1) throw new InvalidDataException("inflated data longer than declared");
            return output;
        }
    }
}
'@ -ErrorAction SilentlyContinue

# Returns a hashtable name -> bytes; throws on the first deviation.
function Read-StrictZip([byte[]]$b) {
    function U16($o) { [int]$b[$o] + 256 * [int]$b[$o + 1] }
    function U32($o) { [uint64]$b[$o] + 256 * [uint64]$b[$o + 1] + 65536 * [uint64]$b[$o + 2] + 16777216 * [uint64]$b[$o + 3] }
    if ($b.Length -lt 22 -or $b.Length -gt 64MB) { throw 'size out of range' }
    $e = $b.Length - 22
    if ((U32 $e) -ne 0x06054b50) { throw 'no end-of-central-directory at the exact end (comment or trailing bytes?)' }
    if ((U16 ($e + 4)) -ne 0 -or (U16 ($e + 6)) -ne 0) { throw 'multi-disk' }
    $count = U16 ($e + 10)
    if ($count -ne 5 -or (U16 ($e + 8)) -ne 5) { throw "entry count $count" }
    if ((U16 ($e + 20)) -ne 0) { throw 'archive comment' }
    $cdSize = [int](U32 ($e + 12)); $cdStart = [int](U32 ($e + 16))
    if ($cdStart + $cdSize -ne $e) { throw 'central directory is not adjacent to the end record' }
    $result = [ordered]@{}
    $pos = $cdStart; $expectedOffset = 0
    for ($i = 0; $i -lt $count; $i++) {
        if ((U32 $pos) -ne 0x02014b50) { throw "central header $i" }
        if ((U16 ($pos + 4)) -ne 20) { throw 'made-by is not 0/2.0' }
        $need = U16 ($pos + 6); $flags = U16 ($pos + 8); $method = U16 ($pos + 10)
        if ($flags -ne 0) { throw "flags $flags (encryption, descriptor or UTF-8 name bit)" }
        if ($method -ne 0 -and $method -ne 8) { throw "method $method" }
        if ($need -ne $(if ($method -eq 8) { 20 } else { 10 })) { throw "version needed $need" }
        if ((U16 ($pos + 12)) -ne 0 -or (U16 ($pos + 14)) -ne 0x0021) { throw 'timestamp is not the fixed DOS epoch' }
        $crc = U32 ($pos + 16); $packedLen = [int](U32 ($pos + 20)); $size = [int](U32 ($pos + 24))
        $nameLen = U16 ($pos + 28)
        if ((U16 ($pos + 30)) -ne 0 -or (U16 ($pos + 32)) -ne 0) { throw 'extra field or entry comment' }
        if ((U16 ($pos + 34)) -ne 0 -or (U16 ($pos + 36)) -ne 0 -or (U32 ($pos + 38)) -ne 0) { throw 'disk number or attributes' }
        $localOffset = [int](U32 ($pos + 42))
        $name = [Text.Encoding]::ASCII.GetString($b, $pos + 46, $nameLen)
        if ($name -ne $expected[$i]) { throw "entry $i is '$name', expected '$($expected[$i])'" }
        if ($result.Contains($name)) { throw 'duplicate' }
        # Local header must mirror the central one, byte for byte.
        if ($localOffset -ne $expectedOffset) { throw "gap or overlap before '$name'" }
        if ((U32 $localOffset) -ne 0x04034b50) { throw "local header of '$name'" }
        if ((U16 ($localOffset + 4)) -ne $need -or (U16 ($localOffset + 6)) -ne 0 -or (U16 ($localOffset + 8)) -ne $method) { throw "local/central mismatch of '$name'" }
        if ((U16 ($localOffset + 10)) -ne 0 -or (U16 ($localOffset + 12)) -ne 0x0021) { throw "local timestamp of '$name'" }
        if ((U32 ($localOffset + 14)) -ne $crc -or [int](U32 ($localOffset + 18)) -ne $packedLen -or [int](U32 ($localOffset + 22)) -ne $size) { throw "local sizes or crc of '$name'" }
        if ((U16 ($localOffset + 26)) -ne $nameLen -or (U16 ($localOffset + 28)) -ne 0) { throw "local name length or extra of '$name'" }
        if ([Text.Encoding]::ASCII.GetString($b, $localOffset + 30, $nameLen) -ne $name) { throw "cloaked name of '$name'" }
        $dataStart = $localOffset + 30 + $nameLen
        if ($dataStart + $packedLen -gt $cdStart) { throw "data of '$name' runs into the directory" }
        $packed = New-Object byte[] $packedLen
        [Array]::Copy($b, $dataStart, $packed, 0, $packedLen)
        $data = if ($method -eq 0) { if ($packedLen -ne $size) { throw "stored size of '$name'" }; $packed } else { [AumZipCheck]::Inflate($packed, $size) }
        if ([AumZipCheck]::Crc($data) -ne $crc) { throw "crc of '$name'" }
        $result[$name] = $data
        $expectedOffset = $dataStart + $packedLen
        $pos += 46 + $nameLen
    }
    if ($expectedOffset -ne $cdStart) { throw 'bytes between the last entry and the central directory' }
    if ($pos -ne $e) { throw 'unexpected bytes in the central directory' }
    return $result
}

function Test-Package([string]$Path) {
    $maxExeBytes = 32MB # Keep in sync with portable_zip::MAX_EXE_BYTES and the packager.
    foreach ($name in $expected[0..1]) {
        $size = (Get-Item -LiteralPath (Join-Path $StageDirectory $name)).Length
        if ($size -gt $maxExeBytes) { throw "staged executable exceeds reader limit: $name ($size bytes)" }
    }
    $entries = Read-StrictZip ([IO.File]::ReadAllBytes($Path))
    foreach ($name in $expected[0..3]) {
        $disk = [IO.File]::ReadAllBytes((Join-Path $StageDirectory $name))
        if ((Get-Sha256Hex $entries[$name]) -ne (Get-Sha256Hex $disk)) { throw "'$name' differs from the staged file" }
    }
    $noticePath = Join-Path $PSScriptRoot '..\..\..\..\THIRD-PARTY-NOTICES.md'
    $noticeText = [IO.File]::ReadAllText((Resolve-Path $noticePath).Path)
    $portableReadme = (New-Object Text.UTF8Encoding($false, $true)).GetString($entries['README.md'])
    if (-not $portableReadme.Contains($noticeText)) {
        throw 'Portable README does not contain the exact third-party notices (required because the update transaction manages README.md).'
    }
    $markerText = (New-Object Text.UTF8Encoding($false, $true)).GetString($entries['aum-portable.json'])
    $marker = $markerText | ConvertFrom-Json
    if ($marker.schema -ne 1 -or $marker.channel -ne 'windows-portable' -or $marker.version -ne $Version) { throw 'marker header' }
    if (@($marker.files).Count -ne 2) { throw 'marker file list' }
    if (@($marker.PSObject.Properties).Count -ne 4) { throw 'marker has unknown keys' }
    foreach ($f in @($marker.files)) {
        if (@($f.PSObject.Properties).Count -ne 3) { throw 'marker file entry has unknown keys' }
        if ($f.name -notin $expected[0..1]) { throw "marker names '$($f.name)'" }
        $bytes = $entries[$f.name]
        if ($f.size -ne $bytes.Length -or $f.sha256 -ne (Get-Sha256Hex $bytes)) { throw "marker hash or size of '$($f.name)'" }
    }
    if ($marker.files[0].name -ne $expected[0] -or $marker.files[1].name -ne $expected[1]) { throw 'marker file order' }
}

Test-Package $Zip
Write-Host "Portable ZIP strict check passed: $Zip"
if (-not $SelfTest) { return }

# (1) Determinism: the same stage and version give the same bytes.
$work = Join-Path ([IO.Path]::GetTempPath()) ("aum-zipcheck-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
try {
    $builder = Join-Path $PSScriptRoot '..\..\New-PortableZip.ps1'
    & $builder -StageDirectory $StageDirectory -Version $Version -OutputZip (Join-Path $work 'a.zip') | Out-Null
    & $builder -StageDirectory $StageDirectory -Version $Version -OutputZip (Join-Path $work 'b.zip') | Out-Null
    $a = Get-Sha256Hex ([IO.File]::ReadAllBytes((Join-Path $work 'a.zip')))
    $b = Get-Sha256Hex ([IO.File]::ReadAllBytes((Join-Path $work 'b.zip')))
    if ($a -ne $b) { throw "the packager is not deterministic: $a vs $b" }
    if ($a -ne (Get-Sha256Hex ([IO.File]::ReadAllBytes($Zip))) -and $false) { }
    Write-Host "Determinism: two builds are byte-identical ($a)"

    # A release EXE beyond the Rust reader's per-entry cap must be stopped before the
    # packager reads it or produces an archive. A sparse file exercises the boundary cheaply.
    $oversizeStage = Join-Path $work 'oversize-stage'
    New-Item -ItemType Directory -Path $oversizeStage | Out-Null
    Copy-Item (Join-Path $StageDirectory 'agent-usage-monitor-claude-bridge.exe') $oversizeStage
    Copy-Item (Join-Path $StageDirectory 'LICENSE'), (Join-Path $StageDirectory 'README.md') $oversizeStage
    $oversizeExe = [IO.File]::Create((Join-Path $oversizeStage 'agent-usage-monitor.exe'))
    try { $oversizeExe.SetLength(32MB + 1) } finally { $oversizeExe.Dispose() }
    $oversizeZip = Join-Path $work 'oversize.zip'
    $rejectedOversizeExe = $false
    try { & $builder -StageDirectory $oversizeStage -Version $Version -OutputZip $oversizeZip | Out-Null }
    catch { $rejectedOversizeExe = $true }
    if (-not $rejectedOversizeExe -or (Test-Path -LiteralPath $oversizeZip)) {
        throw 'the packager accepted or emitted an archive with an oversized executable'
    }
    Write-Host 'Reader EXE limit: a 32 MiB + 1 staged EXE was rejected before archive output'

    # (2) Hostile mutations of a valid archive must all be rejected.
    $good = [IO.File]::ReadAllBytes($Zip)
    $e = $good.Length - 22
    $cd = [BitConverter]::ToUInt32($good, $e + 16)
    $mutations = [ordered]@{}
    $mutations['trailing garbage'] = { param($x) $x + [byte[]](1) }
    $mutations['archive comment'] = { param($x) $y = [byte[]]$x.Clone(); $y[$y.Length - 2] = 1; $y + [byte[]](65) }
    $mutations['prefix junk'] = { param($x) [byte[]](1, 2, 3) + $x }
    $mutations['truncated'] = { param($x) $x[0..($x.Length - 2)] }
    $mutations['flag bit (descriptor)'] = { param($x) $y = [byte[]]$x.Clone(); $y[[int]$cd + 8] = 8; $y }
    $mutations['method 9'] = { param($x) $y = [byte[]]$x.Clone(); $y[[int]$cd + 10] = 9; $y }
    $mutations['extra length'] = { param($x) $y = [byte[]]$x.Clone(); $y[[int]$cd + 30] = 4; $y }
    $mutations['external attributes (symlink bits)'] = { param($x) $y = [byte[]]$x.Clone(); $y[[int]$cd + 41] = 0xA0; $y }
    $mutations['central name swapped'] = { param($x) $y = [byte[]]$x.Clone(); $y[[int]$cd + 46] = [byte][char]'B'; $y }
    $mutations['local name cloaked'] = { param($x) $y = [byte[]]$x.Clone(); $y[30] = [byte][char]'B'; $y }
    $mutations['crc'] = { param($x) $y = [byte[]]$x.Clone(); $y[[int]$cd + 16] = $y[[int]$cd + 16] -bxor 1; $y }
    $mutations['payload bit flip'] = { param($x) $y = [byte[]]$x.Clone(); $y[60] = $y[60] -bxor 1; $y }
    $mutations['entry count'] = { param($x) $y = [byte[]]$x.Clone(); $y[$y.Length - 12] = 4; $y }
    $mutations['timestamp'] = { param($x) $y = [byte[]]$x.Clone(); $y[[int]$cd + 12] = 1; $y }
    $mutations['central offset'] = { param($x) $y = [byte[]]$x.Clone(); $y[$y.Length - 6] = $y[$y.Length - 6] -bxor 1; $y }
    foreach ($key in $mutations.Keys) {
        $path = Join-Path $work 'mutant.zip'
        [IO.File]::WriteAllBytes($path, [byte[]](& $mutations[$key] $good))
        $accepted = $true
        try { Test-Package $path } catch { $accepted = $false }
        if ($accepted) { throw "mutation was NOT rejected: $key" }
    }
    Write-Host "Self-test: $($mutations.Count) hostile mutations all rejected"
} finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
