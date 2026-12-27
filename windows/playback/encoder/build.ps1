[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$revision = 'cac04476081a23c870fed05c36228cd02c5e7c3d'
$expectedHash = '1B572FCB5E2A81AA0447A92CA95BFE4979F3EDFC09918E0627B726BCD0165FF1'
$vendor = Join-Path $PSScriptRoot 'vendor'
$archive = Join-Path $vendor "fdk-aac-$revision.zip"
New-Item -ItemType Directory -Path $vendor -Force | Out-Null
if (-not (Test-Path -LiteralPath $archive)) {
    Invoke-WebRequest "https://codeload.github.com/mstorsjo/fdk-aac/zip/$revision" -OutFile "$archive.part"
    Move-Item -LiteralPath "$archive.part" -Destination $archive
}
if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $expectedHash) {
    throw 'FDK source archive hash does not match.'
}
# Re-extract the verified source so edits in the vendor cache cannot enter a build.
$vendorRoot = [IO.Path]::GetFullPath($vendor).TrimEnd('\')
$source = [IO.Path]::GetFullPath((Join-Path $vendorRoot "fdk-aac-$revision"))
if (-not $source.StartsWith($vendorRoot + '\', [StringComparison]::OrdinalIgnoreCase) -or
    (Split-Path -Leaf $source) -ne "fdk-aac-$revision" -or
    ((Get-Item -LiteralPath $vendorRoot -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Unsafe encoder source path.'
}
if (Test-Path -LiteralPath $source) {
    $entries = @((Get-Item -LiteralPath $source -Force)) + @(Get-ChildItem -LiteralPath $source -Recurse -Force)
    if ($entries | Where-Object { $_.Attributes -band [IO.FileAttributes]::ReparsePoint }) { throw 'Encoder source contains a reparse point.' }
    Remove-Item -LiteralPath $source -Recurse -Force
}
Expand-Archive -LiteralPath $archive -DestinationPath $vendor -Force
$notice = (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'NOTICE-FDK.txt') -TotalCount 4) -join "`n"
function Update-FdkSource([string]$relative, [hashtable]$replacements) {
    $path = Join-Path $source $relative
    $text = [IO.File]::ReadAllText($path).Replace("`r`n", "`n")
    foreach ($entry in $replacements.GetEnumerator()) {
        $old = $entry.Key.Replace("`r`n", "`n")
        if ($text.Split([string[]]@($old), [StringSplitOptions]::None).Count -ne 2) {
            throw "The pinned FDK source has changed in $relative."
        }
        $text = $text.Replace($old, $entry.Value.Replace("`r`n", "`n"))
    }
    [IO.File]::WriteAllText($path, "/* $notice */`n" + $text, [Text.UTF8Encoding]::new($false))
}
$pcmOriginal = "typedef SHORT INT_PCM;`n#define MAXVAL_PCM MAXVAL_SGL`n#define MINVAL_PCM MINVAL_SGL`n#define WAV_BITS 16`n#define SAMPLE_BITS 16"
$pcmWide = "typedef LONG INT_PCM;`n#define MAXVAL_PCM MAXVAL_DBL`n#define MINVAL_PCM MINVAL_DBL`n#define WAV_BITS 32`n#define SAMPLE_BITS 32"
Update-FdkSource 'libSYS/include/machine_type.h' @{ $pcmOriginal = $pcmWide }

$src = 'libAACenc/src'
Update-FdkSource "$src/psy_configuration.h" @{
    '} PSY_CONFIGURATION;' = "  bool ntpodsQuietStereo;`n} PSY_CONFIGURATION;"
}
$include = '#include "aacEnc_ram.h"'
$stereoInclude = $include + "`n" + '#include "quiet-stereo.h"'
$ordinaryClamp = @'
      /* calc sfbThrld and set Values smaller 2^-31 to 2^-33*/
      LdDataVector(psyData[ch]->sfbThreshold.Long,
                   psyOutChannel[ch]->sfbThresholdLdData,
                   psyData[ch]->sfbActive);
      for (i = 0; i < psyData[ch]->sfbActive; i++) {
        psyOutChannel[ch]->sfbThresholdLdData[i] =
            fixMax(psyOutChannel[ch]->sfbThresholdLdData[i],
                   FL2FXCONST_DBL(-0.515625f));
      }
'@
Update-FdkSource "$src/psy_main.cpp" @{
    $include = $stereoInclude
    $ordinaryClamp = @'
      LdDataVector(psyData[ch]->sfbThreshold.Long,
                   psyOutChannel[ch]->sfbThresholdLdData,
                   psyData[ch]->sfbActive);
      const FIXP_DBL floorLd = channels == 2 && hPsyConfLong->ntpodsQuietStereo
          ? ntpodsStereoFloor(psyData[ch], psyData[1 - ch], hPsyConfLong->sfbOffset,
                              psyOutChannel[ch]->sfbMinSnrLdData)
          : FL2FXCONST_DBL(-0.515625f);
      for (i = 0; i < psyData[ch]->sfbActive; ++i) {
        psyOutChannel[ch]->sfbThresholdLdData[i] =
            fixMax(psyOutChannel[ch]->sfbThresholdLdData[i], floorLd);
      }
'@
}
Update-FdkSource "$src/aacenc.cpp" @{
    $include = $stereoInclude
    '  ErrorStatus = FDKaacEnc_QCOutInit(' = @'
  hAacEnc->psyKernel->psyConf[0].ntpodsQuietStereo =
      config->audioObjectType == AOT_ER_AAC_ELD && cm->nChannelsEff == 2 &&
      config->sampleRate == 48000 && config->framelength == 480 &&
      config->bitrateMode == AACENC_BR_MODE_CBR && psyBitrate == 256000;
  ErrorStatus = FDKaacEnc_QCOutInit(
'@
    '    ErrorStatus = FDKaacEnc_WriteBitstream(' = @'
    if (hAacEnc->psyKernel->psyConf[0].ntpodsQuietStereo &&
        cm->nElements == 1 && cm->elInfo[0].elType == ID_CPE &&
        psyOut->psyOutElement[0]->toolsInfo.msDigest == MS_NONE) {
      for (INT ch = 0; ch < 2; ++ch)
        ntpodsLimitQuietGain(psyOut->psyOutElement[0]->psyOutChannel[ch],
                             qcOut->qcElement[0]->qcOutChannel[ch]);
    }
    ErrorStatus = FDKaacEnc_WriteBitstream(
'@
}
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'quiet-stereo.h') -Destination (Join-Path $source "$src/quiet-stereo.h") -Force
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'LICENSE') -Destination (Join-Path $source 'LICENSE-encoder.txt') -Force
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'pcm-abi.c') -Destination (Join-Path $source 'ntpods-pcm-abi.c') -Force
Add-Content -LiteralPath (Join-Path $source 'CMakeLists.txt') -Value "`ntarget_sources(fdk-aac PRIVATE ntpods-pcm-abi.c)`nset_target_properties(fdk-aac PROPERTIES OUTPUT_NAME ntpods-fdk-q31)" -Encoding UTF8
[IO.File]::WriteAllText((Join-Path $source 'NTPods-MODIFICATIONS.txt'), $notice + "`n", [Text.UTF8Encoding]::new($false))
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$cmake = & $vswhere -latest -products '*' -version '[17.0,18.0)' -find 'Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe' | Select-Object -First 1
if (-not $cmake) { throw 'Visual Studio 2022 CMake tools are required.' }
$build = Join-Path $PSScriptRoot 'build'
& $cmake -S $PSScriptRoot -B $build -G 'Visual Studio 17 2022' -A x64
if ($LASTEXITCODE) { throw "CMake configuration failed ($LASTEXITCODE)." }
& $cmake --build $build --config Release --parallel
if ($LASTEXITCODE) { throw "Encoder build failed ($LASTEXITCODE)." }
# Preserve the verified archive's other entries and include the exact modified source.
$sourceBundle = Join-Path $build 'FDK-AAC-source.zip'
Copy-Item -LiteralPath $archive -Destination $sourceBundle -Force
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [IO.Compression.ZipFile]::Open($sourceBundle, [IO.Compression.ZipArchiveMode]::Update)
try {
    foreach ($relative in 'libSYS/include/machine_type.h', 'CMakeLists.txt', 'ntpods-pcm-abi.c', 'NTPods-MODIFICATIONS.txt',
                           "$src/psy_configuration.h", "$src/psy_main.cpp", "$src/aacenc.cpp", "$src/quiet-stereo.h", 'LICENSE-encoder.txt') {
        $entryName = "fdk-aac-$revision/$relative"
        $entry = $zip.GetEntry($entryName)
        if ($entry) { $entry.Delete() }
        [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, (Join-Path $source $relative), $entryName) | Out-Null
    }
} finally { $zip.Dispose() }
Set-Content -LiteralPath (Join-Path $build 'FDK-AAC-source.sha256') -Value (Get-FileHash -LiteralPath $sourceBundle -Algorithm SHA256).Hash -Encoding ASCII
Write-Host "AAC-ELD encoder: $build\Release\ntpods-eld-encoder.exe"
