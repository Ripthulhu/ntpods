# The local preview follows the entire previous native nightly series.
param([string]$Version, [string]$Dist)
$ErrorActionPreference = 'Stop'
if ($Version -notmatch '\A[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,5}\z' -or ([version]$Version).ToString() -cne $Version) {
    throw 'Specify -Version major.minor.build without leading zeros. Use -Version 0.3.0 for the local preview.'
}
$number = [version]$Version
if ($number.Major -gt 255 -or $number.Minor -gt 255 -or $number.Build -gt 65535) {
    throw 'Version exceeds the Windows Installer limits of 255.255.65535.'
}
if ($number -le [version]'0.2.65535') {
    throw 'Version must be newer than the 0.2.x native nightlies.'
}
if ($Dist) {
    foreach ($name in 'ntpods-winui.exe', 'ntpods-winui.dll') {
        $file = Get-Item -LiteralPath (Join-Path $Dist "winui\$name")
        if ($file.VersionInfo.FileVersion -cne "$Version.0") {
            throw "$name has file version $($file.VersionInfo.FileVersion). Expected $Version.0. Rebuild the distribution."
        }
    }
}
