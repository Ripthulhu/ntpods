param([Parameter(Mandatory)][string]$OutDir)
$ErrorActionPreference = 'Stop'
$encoder = Resolve-Path -LiteralPath "$PSScriptRoot/../../windows/playback/encoder"
$fdk = "$encoder/vendor/fdk-aac-cac04476081a23c870fed05c36228cd02c5e7c3d"
$release = "$encoder/build/fdk/Release"
if (!(Test-Path -LiteralPath "$release/ntpods-fdk-q31.lib")) {
    throw 'Build windows/playback/encoder first. The decoder uses its Q31 FDK library.'
}
if ($env:VSCMD_ARG_TGT_ARCH -ne 'x64') {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (!$vs) { throw 'Visual Studio C++ x64 tools are required.' }
    Import-Module "$vs/Common7/Tools/Microsoft.VisualStudio.DevShell.dll"
    Enter-VsDevShell -VsInstallPath $vs -SkipAutomaticLocation -DevCmdArguments '-arch=x64 -host_arch=x64'
}
$bin = (New-Item -ItemType Directory -Force -Path $OutDir).FullName
foreach ($worker in 'fdk_decode', 'fdk_mic_encode') {
    & cl.exe /nologo /O2 /MT /W4 /WX /D_CRT_SECURE_NO_WARNINGS "/I$fdk/libSYS/include" `
        "/I$fdk/libAACdec/include" "/I$fdk/libAACenc/include" "$PSScriptRoot/$worker.c" `
        "$release/ntpods-fdk-q31.lib" "/Fo$bin/$worker.obj" "/Fe$bin/$worker.exe"
    if ($LASTEXITCODE) { throw "$worker build failed ($LASTEXITCODE)." }
}
Copy-Item -LiteralPath "$release/ntpods-fdk-q31.dll" -Destination $bin -Force
