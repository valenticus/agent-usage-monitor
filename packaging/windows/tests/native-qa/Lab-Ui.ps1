# Short-lived UI Automation worker. Reading or clicking through UI Automation in
# the long-running runner crashes the runner (fast-fail inside UIAutomationCore)
# when the application it is talking to exits during the update, so every such
# call is made in a child process that ends before the application does.
param([string]$Op, [int]$ProcessId, [string]$Arg = '')
. (Join-Path $PSScriptRoot 'Lab.ps1')
try {
$win = Lab-Windows @($ProcessId) | Sort-Object W -Descending | Select-Object -First 1
if (-not $win) { 'NOWINDOW'; exit 3 }
$root = Ui-Root $win.Handle
switch ($Op) {
    'text' {
        $all = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
        $t = foreach ($e in $all) { if ($e.Current.ControlType.ProgrammaticName -eq 'ControlType.Text' -and $e.Current.Name) { $e.Current.Name } }
        ($t | Select-Object -Skip 8) -join ' | '
    }
    'button' { $b = Ui-Find $root $Arg 'ControlType.Button'; if ($b) { 'YES' } else { 'NO' } }
    'click' { $b = Ui-Find $root $Arg 'ControlType.Button'; if ($b) { Ui-Click $b } else { 'NOBUTTON'; exit 4 } }
    'tab' { $b = Ui-Find $root $Arg 'ControlType.TabItem'; if ($b) { Ui-Click $b } else { 'NOTAB'; exit 4 } }
}

} catch { 'ERR ' + $_.Exception.Message }

