$ErrorActionPreference = 'Stop'
$check = Join-Path $PSScriptRoot '..\installer\msi\check-version.ps1'
# A standalone WinUI build must also clear the old nightly range.
[xml]$ui = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot '..\winui\NTPods.WinUI\NTPods.WinUI.csproj')
& $check -Version $ui.SelectSingleNode('/Project/PropertyGroup/Version').InnerText
# Both package entry points use the same preflight before running build tools.
foreach ($version in '0.3.0', '0.3.1', '0.3.65535', '0.4.0', '255.255.65535') {
    & $check -Version $version
}
foreach ($version in $null, '', '0.0.0', '0.1.26', '0.2.1', '0.2.65535', '0.3', '0.3.1.0',
    '0.3.-1', '0.3.1-preview', '0.3.1;bad', ' 0.3.1', "0.3.1`n", '0.03.1', '0.3.01',
    '256.0.0', '0.256.0', '0.3.65536', '999999999999.3.1', 'a.b.c') {
    $rejected = $false
    try { & $check -Version $version } catch { $rejected = $true }
    if (-not $rejected) { throw "Invalid version accepted: $version" }
}
Write-Host 'Build versions checked against native nightly history and MSI limits.'
