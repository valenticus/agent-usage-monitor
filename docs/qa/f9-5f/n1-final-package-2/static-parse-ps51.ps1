$ErrorActionPreference = 'Stop'
$files = @(
    'packaging/windows/tests/native-qa/Lab.ps1',
    'packaging/windows/tests/native-qa/Lab-Ui.ps1',
    'packaging/windows/tests/native-qa/Run-NativeQa.ps1',
    'packaging/windows/tests/native-qa/ScenariosPortable.ps1'
)
foreach ($file in $files) {
    $tokens = $null
    $errors = $null
    [System.Management.Automation.Language.Parser]::ParseFile((Join-Path (Get-Location) $file), [ref]$tokens, [ref]$errors) | Out-Null
    if ($errors.Count) { throw "$file parser errors: $($errors -join '; ')" }
    "PASS PS=$($PSVersionTable.PSVersion) $file"
}
