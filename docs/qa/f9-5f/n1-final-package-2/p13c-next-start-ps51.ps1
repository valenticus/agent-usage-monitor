param(
    [Parameter(Mandatory)][string]$TargetDirectory,
    [Parameter(Mandatory)][string]$UpdateData
)
$ErrorActionPreference = 'Stop'
. 'C:\project\agent-usage-monitor\packaging\windows\tests\native-qa\Lab.ps1'
. 'C:\project\agent-usage-monitor\packaging\windows\tests\native-qa\Run-NativeQa.ps1' -Scenarios @()
Set-Mode portable $TargetDirectory

$journalPath = Join-Path $UpdateData 'update-journal.json'
$beforeJournal = Get-Content -LiteralPath $journalPath -Raw -Encoding UTF8 | ConvertFrom-Json
$tx = [string]$beforeJournal.tx_id
$sidecar = Join-Path $UpdateData ("target-{0}.json" -f $tx)
$hidden = Join-Path $TargetDirectory '_aum-update'

Stop-Lab
$stopped = -not [bool](Get-Process | Where-Object { $_.Path -eq (Join-Path $TargetDirectory 'agent-usage-monitor.exe') })
$app = Start-Lab
$started = Wait-Until { Get-Process -Id $app.Id -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq (Join-Path $TargetDirectory 'agent-usage-monitor.exe') } } 15 100
$cleanupRetried = Wait-Until { -not (Test-Path -LiteralPath $hidden) -and -not (Test-Path -LiteralPath $sidecar) } 12 200

$afterJournal = Get-Content -LiteralPath $journalPath -Raw -Encoding UTF8 | ConvertFrom-Json
$remaining = @()
if (Test-Path -LiteralPath $hidden) {
    $remaining = @(Get-ChildItem -LiteralPath $hidden -Force -Recurse -ErrorAction SilentlyContinue | ForEach-Object {
        [pscustomobject]@{
            RelativePath = $_.FullName.Substring($hidden.Length).TrimStart('\')
            IsDirectory = $_.PSIsContainer
            Length = if ($_.PSIsContainer) { $null } else { $_.Length }
            Sha256 = if ($_.PSIsContainer) { $null } else { (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant() }
        }
    })
}
$result = [ordered]@{
    CapturedAt = [DateTime]::Now.ToString('o')
    PriorAumStoppedByVerifiedPath = $stopped
    NewAumPid = if ($started) { $app.Id } else { $null }
    StartupCompleted = [bool]$started
    JournalPhaseAfterStart = [string]$afterJournal.phase
    SameTransaction = ([string]$afterJournal.tx_id -eq $tx)
    HiddenFolderExists = (Test-Path -LiteralPath $hidden)
    TargetSidecarExists = (Test-Path -LiteralPath $sidecar)
    CleanupCompletedOnNextStart = [bool]$cleanupRetried
    RemainingEntries = $remaining
}
try { $result | ConvertTo-Json -Depth 7 }
finally { Stop-Lab }
