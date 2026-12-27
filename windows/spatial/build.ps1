param([Parameter(Mandatory)][string]$Out)
$ErrorActionPreference = 'Stop'
# Bindgen also needs the MSVC/SDK headers with standalone libclang packages.
if (!$env:BINDGEN_EXTRA_CLANG_ARGS -and $env:INCLUDE) {
    $env:BINDGEN_EXTRA_CLANG_ARGS = ($env:INCLUDE.Split(';') | Where-Object { $_ } | ForEach-Object {
        '-I"' + $_.Replace('\', '/') + '"'
    }) -join ' '
}
$target = Join-Path $PSScriptRoot 'target'
$cargoArgs = @('--locked', '--release', '--manifest-path', (Join-Path $PSScriptRoot 'Cargo.toml'), '--target-dir', $target)
$messages = & cargo build @cargoArgs --message-format=json-render-diagnostics
if ($LASTEXITCODE) { throw 'Spatial renderer build failed.' }
$sdk = $messages | ConvertFrom-Json | Where-Object {
    $_.reason -eq 'build-script-executed' -and $_.package_id -match '(?:#|/)audionimbus-sys@'
}
if (@($sdk).Count -ne 1) { throw 'Cargo did not identify a unique Steam Audio runtime.' }
$runtime = Join-Path $sdk.out_dir 'lib'
$profiles = Join-Path $target 'ear-profiles'
& python.exe (Join-Path $PSScriptRoot 'prepare-hrtf-profiles.py') --output $profiles
if ($LASTEXITCODE) { throw 'Ear profile verification failed.' }
$destination = (New-Item -ItemType Directory -Path $Out -Force).FullName
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'HRTF-CREDITS.md'), (Join-Path $PSScriptRoot 'LICENSE-Apache-2.0.txt') -Destination $destination
Copy-Item -LiteralPath (Join-Path $profiles 'H3.sofa'), (Join-Path $profiles 'H20.sofa') -Destination $destination
Copy-Item -LiteralPath (Join-Path $runtime 'phonon.dll'), (Join-Path $target 'release/ntpods_spatial.dll') -Destination $destination
Copy-Item -LiteralPath (Join-Path $sdk.out_dir 'steam_audio_cache/steamaudio_core/steamaudio/THIRDPARTY.md') -Destination (Join-Path $destination 'STEAM-AUDIO-NOTICES.md')
$oldPath = $env:PATH
try {
    $env:PATH = "$destination;$oldPath"
    & cargo test @cargoArgs -- --include-ignored
    if ($LASTEXITCODE) { throw 'Spatial renderer tests failed.' }
} finally {
    $env:PATH = $oldPath
}
