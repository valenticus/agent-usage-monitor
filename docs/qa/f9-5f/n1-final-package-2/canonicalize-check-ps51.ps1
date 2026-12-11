$ErrorActionPreference = 'Stop'
. 'C:\project\agent-usage-monitor\packaging\windows\tests\native-qa\ScenariosPortable.ps1'
$name = -join @(
    [char]0x041F, [char]0x043E, [char]0x0440, [char]0x0442, [char]0x0430,
    [char]0x0442, [char]0x0438, [char]0x0432, [char]0x043D, [char]0x0430,
    ' AUM (', [char]0x0442, [char]0x0435, [char]0x0441, [char]0x0442, ') 1'
)
$dir = Join-Path $PBase $name
$extended = '\\?\' + $dir
$plainKey = Canonical-PathKey $dir
$extendedKey = Canonical-PathKey $extended
$sidecarProbe = Join-Path $env:TEMP 'aumlab-canonical-sidecar-probe.json'
try {
    [IO.File]::WriteAllText($sidecarProbe, (ConvertTo-Json @{ dir = $extended }), [Text.Encoding]::UTF8)
    $decoded = [IO.File]::ReadAllText($sidecarProbe, [Text.Encoding]::UTF8) | ConvertFrom-Json
    $decodedKey = Canonical-PathKey ([string]$decoded.dir)
} finally { Remove-Item -LiteralPath $sidecarProbe -Force -ErrorAction SilentlyContinue }
if (-not [IO.Path]::IsPathRooted($extended)) { throw 'extended path is not rooted' }
if ($plainKey -cne $extendedKey) { throw "canonical keys differ: $plainKey != $extendedKey" }
if ($plainKey -cne $decodedKey) { throw "UTF-8 sidecar key differs: $plainKey != $decodedKey" }
"PASS PS=$($PSVersionTable.PSVersion) path=$dir extended=$extended key=$plainKey utf8SidecarKey=$decodedKey"
