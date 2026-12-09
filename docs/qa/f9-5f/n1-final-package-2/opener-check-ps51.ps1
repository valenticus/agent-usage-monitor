$ErrorActionPreference = 'Stop'
. 'C:\project\agent-usage-monitor\packaging\windows\tests\native-qa\Lab.ps1'
. 'C:\project\agent-usage-monitor\packaging\windows\tests\native-qa\Run-NativeQa.ps1' -Scenarios @()
Set-Mode portable 'C:\aumlab\portable\AUM Portable'
Stop-Lab
$app = Start-Lab
if (-not (Wait-Until { Lab-App } 15)) { throw 'lab app did not start' }
$settings = Open-Settings-Updates $app.Id
if (-not $settings) { throw 'Settings opener failed' }
$text = Updates-Text $app.Id
if ($text -notmatch 'Distribution: GitHub Portable') { throw "wrong tab content: $text" }
"PASS PS=$($PSVersionTable.PSVersion) PID=$($app.Id) TITLE=$($settings.Title) CONTENT=$text"
Stop-Lab
