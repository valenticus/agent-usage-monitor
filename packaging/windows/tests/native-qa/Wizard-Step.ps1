# One step of an interactive Inno wizard (Setup or uninstaller), UI Automation in a child process.
# `$Owned` lists the confirmed process tree of the lab installer (Format-Owned): nothing else is touched.
param([string]$Mode = 'step', [string]$Owned = '')
. (Join-Path $PSScriptRoot 'Lab.ps1')
try { $ids = @(Resolve-Owned $Owned) } catch { 'UNCONFIRMED ' + $_.Exception.Message; exit 2 }
if (-not $ids.Count) { 'GONE'; exit 0 }
$w = Lab-Windows $ids | Where-Object { $_.Class -like 'T*Form' -or $_.Class -eq '#32770' } | Select-Object -First 1
if (-not $w) { 'NOWINDOW'; exit 0 }
try {
    $r = Ui-Root $w.Handle
    $all = $r.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
    $items = foreach ($e in $all) { if ($ids -notcontains $e.Current.ProcessId) { continue }; [pscustomobject]@{ El = $e; Name = $e.Current.Name; Cls = $e.Current.ClassName; Enabled = $e.Current.IsEnabled } }
    $texts = ($items | Where-Object { $_.Name -and $_.Cls -notin @('TNewButton','TNewRadioButton','TNewCheckListBox') } | ForEach-Object { $_.Name }) -join ' / '
    "PAGE $($w.Class) $($w.W)x$($w.H) :: " + $texts
    "HWND $($w.Handle.ToInt64())"
    if ($Mode -eq 'dump') { $items | ForEach-Object { "  $($_.Cls) | $($_.Name) | $($_.Enabled)" }; exit 0 }
    $radio = $items | Where-Object { $_.Cls -eq 'TNewRadioButton' -and $_.Name -match 'accept|приймаю|akceptuję|принимаю' -and $_.Name -notmatch 'not|не ' } | Select-Object -First 1
    if ($radio) { [void](Ui-Click $radio.El $w.Handle); Start-Sleep -Milliseconds 300 }
    $btn = $items | Where-Object { $_.Cls -in @('TNewButton','Button') -and $_.Enabled -and $_.Name -match '^(OK|&?Accept|&?Прийняти|&?Akceptuj|&?Принять|&?Next|&?Далі|&?Встановити|&?Install|&?Готово|&?Finish|&?Так|&?Yes|&?Закрити|&?Close).*$' } | Select-Object -First 1
    if ($texts -match 'збережені дані|saved data|zapisane dane|сохранённые данные') { $btn = $items | Where-Object { $_.Cls -eq 'TNewButton' -and $_.Name -match '^(Ні|No|Nie|Нет)$' } | Select-Object -First 1 }
    if ($btn) { 'CLICK ' + $btn.Name; [void](Ui-Click $btn.El $w.Handle) } else { 'NOBUTTON' }
} catch { 'ERR ' + $_.Exception.Message }



