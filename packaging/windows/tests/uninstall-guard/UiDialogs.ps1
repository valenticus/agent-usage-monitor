# UI Automation helpers for Test-UninstallGuard.ps1. They only touch message
# boxes owned by the test uninstaller's own process tree.

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes

function Get-ProcessTreeIds([int]$RootId) {
    $ids = @($RootId)
    $frontier = @($RootId)
    while ($frontier.Count -gt 0) {
        $next = @()
        foreach ($id in $frontier) {
            $next += @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$id" |
                ForEach-Object { [int]$_.ProcessId })
        }
        $next = @($next | Where-Object { $ids -notcontains $_ })
        $ids += $next
        $frontier = $next
    }
    $ids
}

function Wait-Dialog([System.Diagnostics.Process]$Root, [string]$TextContains, [int]$TimeoutSec = 30) {
    $desktop = [System.Windows.Automation.AutomationElement]::RootElement
    $dialogCond = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ClassNameProperty, '#32770')
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        $ids = Get-ProcessTreeIds $Root.Id
        foreach ($w in $desktop.FindAll([System.Windows.Automation.TreeScope]::Children, $dialogCond)) {
            if ($ids -notcontains $w.Current.ProcessId) { continue }
            $texts = $w.FindAll([System.Windows.Automation.TreeScope]::Descendants,
                [System.Windows.Automation.Condition]::TrueCondition) |
                ForEach-Object { $_.Current.Name }
            if (($texts -join ' ') -like "*$TextContains*") { return $w }
        }
        Start-Sleep -Milliseconds 200
    }
    throw "No dialog containing '$TextContains' from process tree $($Root.Id) within $TimeoutSec s."
}

# Message box buttons are matched by their dialog control ID, because Windows
# labels them in the UI language (for example "Так"/"Ні").
$script:DialogButtonIds = @{ OK = '1'; Cancel = '2'; Yes = '6'; No = '7' }

function Invoke-DialogButton([System.Windows.Automation.AutomationElement]$Dialog, [string]$Name) {
    $cond = New-Object System.Windows.Automation.AndCondition(
        (New-Object System.Windows.Automation.PropertyCondition(
            [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
            [System.Windows.Automation.ControlType]::Button)),
        (New-Object System.Windows.Automation.PropertyCondition(
            [System.Windows.Automation.AutomationElement]::AutomationIdProperty,
            $script:DialogButtonIds[$Name])))
    $button = $Dialog.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $cond)
    if (-not $button -and $Name -eq 'OK') {
        # A one-button box reports its only button under IDCANCEL on some
        # Windows builds. Take the single button that is not the title-bar Close.
        $all = @($Dialog.FindAll([System.Windows.Automation.TreeScope]::Descendants,
            (New-Object System.Windows.Automation.PropertyCondition(
                [System.Windows.Automation.AutomationElement]::ControlTypeProperty,
                [System.Windows.Automation.ControlType]::Button))) |
            Where-Object { $_.Current.AutomationId -ne 'Close' -and $_.Current.Name -ne 'Close' })
        if ($all.Count -eq 1) { $button = $all[0] }
    }
    if (-not $button) { throw "Button '$Name' not found." }
    $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
    # Let the dialog close before the next lookup sees it again.
    $deadline = (Get-Date).AddSeconds(5)
    while ((Get-Date) -lt $deadline) {
        try { $null = $Dialog.Current.Name; Start-Sleep -Milliseconds 100 } catch { return }
    }
}
