# Short-lived UI Automation worker. Reading or clicking through UI Automation in
# the long-running runner crashes the runner (fast-fail inside UIAutomationCore)
# when the application it is talking to exits during the update, so every such
# call is made in a child process that ends before the application does.
param([string]$Op, [int]$ProcessId, [string]$Arg = '', [long]$WindowHandle = 0)
. (Join-Path $PSScriptRoot 'Lab.ps1')
try {
$win = if ($WindowHandle) {
    Lab-Windows @($ProcessId) | Where-Object { $_.Handle.ToInt64() -eq $WindowHandle } | Select-Object -First 1
} else {
    Lab-Windows @($ProcessId) | Sort-Object W -Descending | Select-Object -First 1
}
if (-not $win) { 'NOWINDOW'; exit 3 }
$root = Ui-Root $win.Handle
switch ($Op) {
    'text' {
        $all = $root.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
        $t = foreach ($e in $all) { if ($e.Current.ControlType.ProgrammaticName -eq 'ControlType.Text' -and $e.Current.Name) { $e.Current.Name } }
        ($t | Select-Object -Skip 8) -join ' | '
    }
    'button' { $b = Ui-Find $root $Arg 'ControlType.Button'; if ($b) { 'YES' } else { 'NO' } }
    'click' {
        $b = Ui-Find $root $Arg 'ControlType.Button'
        if (-not $b) { 'NOBUTTON'; exit 4 }
        $inv = $null
        if ($b.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$inv)) { $inv.Invoke(); 'invoke' }
        else { Ui-Click $b $win.Handle }
    }
    'tab' {
        $b = Ui-Find $root $Arg 'ControlType.TabItem'
        if (-not $b) { 'NOTAB'; exit 4 }
        $sel = $null
        if ($b.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$sel)) { $sel.Select(); 'select' }
        else { Ui-Click $b $win.Handle }
    }
}

} catch { 'ERR ' + $_.Exception.Message }

