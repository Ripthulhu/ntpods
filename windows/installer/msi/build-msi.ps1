<#
    Build NTPods.msi from a folder made by make-dist.ps1.

    Needs the WiX 5 CLI and its UI + Util extensions:
        dotnet tool install --global wix --version 5.0.2
        wix extension add -g WixToolset.UI.wixext/5.0.2 WixToolset.Util.wixext/5.0.2

    Usage:  .\build-msi.ps1 -Dist <dist folder> -Version 0.3.0 [-Out NTPods.msi]
    Version is major.minor.build, each part a number (build up to 65535).
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Dist,
    [string]$Version,
    [string]$Out = 'NTPods.msi'
)
$ErrorActionPreference = 'Stop'
$here = $PSScriptRoot
. (Join-Path $here '..\app-transaction.ps1')
& (Join-Path $here 'check-version.ps1') -Version $Version -Dist $Dist
$win = Split-Path -Parent (Split-Path -Parent $here)
$Dist = (Resolve-Path $Dist).Path.TrimEnd('\')
if (-not (Test-Path (Join-Path $Dist 'msi-setup.ps1'))) { throw "$Dist has no msi-setup.ps1; rebuild it with make-dist.ps1." }
Assert-NTPodsSpatialDirectory (Join-Path $Dist 'spatial')
$icon = Join-Path $win 'winui\NTPods.WinUI\Assets\app.ico'
$preflightSource = (Get-Content -LiteralPath (Join-Path $here '..\stop-ntpods.ps1') -Raw) + "`n" +
    (Get-Content -LiteralPath (Join-Path $here 'preflight.ps1') -Raw)
$preflight = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($preflightSource))

wix build (Join-Path $here 'NTPods.wxs') -arch x64 `
    -ext WixToolset.UI.wixext/5.0.2 -ext WixToolset.Util.wixext/5.0.2 `
    -d "DistDir=$Dist" -d "Version=$Version" -d "IconFile=$icon" -d "PreflightCommand=$preflight" `
    -o $Out
if ($LASTEXITCODE) { throw "wix build failed (exit $LASTEXITCODE)" }
& (Join-Path $here 'test-startup.ps1') -Msi $Out -Version $Version -VersionOnly
Write-Host "==> $Out ($('{0:N0}' -f ((Get-Item $Out).Length / 1MB)) MB)" -ForegroundColor Green
