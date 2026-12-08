param([string]$Dir)
Add-Type -AssemblyName System.IO.Compression.FileSystem
$sha = [Security.Cryptography.SHA256]::Create()
function Hex([byte[]]$b) { ($sha.ComputeHash($b) | ForEach-Object { $_.ToString('x2') }) -join '' }
$both=0;$bothRej=0;$oracleOnly=0;$prodOnly=0;$mismatch=0
foreach ($line in [IO.File]::ReadAllLines((Join-Path $Dir 'verdicts.tsv'))) {
  $p = $line.Split("`t")
  $prodAccept = $p[1] -eq 'accept'
  $digest = $null
  try {
    $z = [IO.Compression.ZipFile]::OpenRead((Join-Path $Dir $p[0]))
    try {
      $lines = foreach ($e in $z.Entries) {
        $s = $e.Open(); $ms = New-Object IO.MemoryStream; $s.CopyTo($ms); $s.Dispose()
        $e.FullName + ':' + (Hex $ms.ToArray()) + ';'
      }
      $arr = [string[]]@($lines); [Array]::Sort($arr, [StringComparer]::Ordinal); $digest = Hex ([Text.Encoding]::UTF8.GetBytes(($arr -join "`n")))
    } finally { $z.Dispose() }
  } catch { $digest = $null }
  if ($prodAccept) {
    if ($null -eq $digest) { $prodOnly++; "PRODUCTION-ONLY accept $($p[0])" }
    elseif ($digest -eq $p[2]) { $both++ } else { $mismatch++; "CONTENT MISMATCH $($p[0])" }
  } else { if ($null -ne $digest) { $oracleOnly++ } else { $bothRej++ } }
}
"$($PSVersionTable.PSVersion) .NET $([Environment]::Version): both accept $both, both reject $bothRej, only .NET accepts $oracleOnly (production stricter), only production accepts $prodOnly, content mismatches $mismatch"
