param([Parameter(Mandatory)][string]$OutDir)
$ErrorActionPreference = 'Stop'
$daemon = Resolve-Path -LiteralPath "$PSScriptRoot/../../windows/daemon"
$ffmpeg = Resolve-Path -LiteralPath "$daemon/vendor/ffmpeg"
$bin = (New-Item -ItemType Directory -Force -Path $OutDir).FullName
& cl.exe /nologo /O2 /MD /W4 /WX /TC /c "/external:I$ffmpeg/include" /external:W0 `
    "$daemon/src/eld_shim.c" "/Fo$bin/eld_shim.obj"
if ($LASTEXITCODE) { throw "Microphone shim build failed ($LASTEXITCODE)." }
& rustc.exe --edition=2021 -O "$PSScriptRoot/mic_decode.rs" -o "$bin/mic_decode.exe" `
    -C "link-arg=$bin/eld_shim.obj" -L "native=$ffmpeg/lib" -l avcodec -l avutil -l swresample
if ($LASTEXITCODE) { throw "Microphone decoder build failed ($LASTEXITCODE)." }
Copy-Item -Path "$ffmpeg/bin/*.dll" -Destination $bin -Force
