function Get-NTPodsSpatialFiles {
    'ntpods_spatial.dll', 'phonon.dll', 'H3.sofa', 'H20.sofa',
    'HRTF-CREDITS.md', 'LICENSE-Apache-2.0.txt', 'STEAM-AUDIO-NOTICES.md'
}

function Assert-NTPodsSpatialDirectory([string]$path) {
    $folder = Get-Item -LiteralPath $path -Force -ErrorAction Stop
    if (-not $folder.PSIsContainer -or ($folder.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "The spatial runtime must be a directory without a reparse point: $path"
    }
    $required = @(Get-NTPodsSpatialFiles)
    $entries = @(Get-ChildItem -LiteralPath $path -Force -ErrorAction Stop)
    foreach ($entry in $entries) {
        if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Spatial runtime contains a reparse point: $($entry.FullName)" }
        if ($entry.PSIsContainer -or $entry.Length -eq 0 -or $entry.Name -cnotin $required) {
            throw "Unexpected or empty spatial file: $($entry.FullName)"
        }
    }
    foreach ($name in $required) {
        if ($name -cnotin $entries.Name) { throw "Missing spatial file: $name" }
    }
}

# ZIP upgrades keep the old app until driver and system setup have both succeeded.
function Get-NTPodsAppTransactionPath {
    $parent = [IO.Path]::GetFullPath($env:ProgramFiles).TrimEnd('\')
    if ((Get-Item -LiteralPath $parent -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Program Files cannot be a reparse point.' }
    Assert-TrustedInstallEntry $parent
    Join-Path $parent 'NTPods.setup'
}

function Read-NTPodsAppTransaction([string]$transactionId) {
    if ([string]::IsNullOrEmpty($transactionId)) { throw 'An app transaction ID is required.' }
    $path = Get-NTPodsAppTransactionPath
    if (-not (Test-Path -LiteralPath $path)) { return }
    @(Get-InstallTree $path) | Out-Null
    $file = Join-Path $path 'transaction.json'
    if ((Get-Item -LiteralPath $file).Length -gt 4096) { throw 'Invalid app transaction.' }
    $saved = Get-Content -LiteralPath $file -Raw | ConvertFrom-Json
    if ($saved.TransactionId -cne $transactionId -or $saved.HadInstall -isnot [bool]) {
        throw "The app backup belongs to another transaction and was retained: $path"
    }
    $saved
}

function Copy-NTPodsAppEntry([string]$source, [string]$destination, [switch]$SkipSpatial) {
    $entry = Get-Item -LiteralPath $source -Force -ErrorAction Stop
    if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "App source contains a reparse point: $source" }
    if ($entry.PSIsContainer) {
        [IO.Directory]::CreateDirectory($destination) | Out-Null
        foreach ($child in Get-ChildItem -LiteralPath $source -Force) {
            if ($SkipSpatial -and $child.Name -ieq 'spatial') { continue }
            Copy-NTPodsAppEntry $child.FullName (Join-Path $destination $child.Name)
        }
    } else { Copy-Item -LiteralPath $source -Destination $destination -Force -ErrorAction Stop }
}

function Prepare-NTPodsAppTransaction([string]$root, [string]$transactionId) {
    if ([string]::IsNullOrEmpty($transactionId) -or $transactionId.Length -gt 512) { throw 'An app transaction ID is required.' }
    $path = Get-NTPodsAppTransactionPath
    if (Test-Path -LiteralPath $path) { throw "An earlier app backup needs recovery or cleanup: $path" }
    $dest = Join-Path $env:ProgramFiles 'NTPods'
    $hadInstall = Test-Path -LiteralPath $dest
    if ($hadInstall) { Assert-ProtectedInstallPath $dest }
    $acl = New-Object Security.AccessControl.DirectorySecurity
    $acl.SetSecurityDescriptorSddlForm('O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)')
    New-DirectoryWithSecurity $path $acl
    try {
        @(Get-InstallTree $path) | Out-Null
        [pscustomobject]@{ TransactionId = $transactionId; HadInstall = $hadInstall } |
            ConvertTo-Json | Set-Content -LiteralPath (Join-Path $path 'transaction.json') -Encoding UTF8 -ErrorAction Stop
        $staged = Join-Path $path 'new'
        # Directory renames stay on one volume and retain this readable, protected ACL.
        $acl.SetSecurityDescriptorSddlForm('O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)')
        New-DirectoryWithSecurity $staged $acl
        # Replace the spatial runtime as a unit. An old DLL must never fill a
        # missing dependency in the new package or survive beside its replacement.
        if ($hadInstall) { Copy-NTPodsAppEntry $dest $staged -SkipSpatial }
        Copy-NTPodsAppEntry (Join-Path $root 'spatial') (Join-Path $staged 'spatial')
        Assert-NTPodsSpatialDirectory (Join-Path $staged 'spatial')
        foreach ($name in 'ntpodsd.exe', 'avcodec-61.dll', 'avutil-59.dll', 'swresample-5.dll', 'ntpods-aac-encoder.exe', 'ntpods-eld-encoder.exe', 'ntpods-fdk-q31.dll', 'fix-driver.ps1', 'rename-mic.ps1', 'setup-common.ps1', 'audio-driver.ps1', 'restore-playback.ps1', 'stop-ntpods.ps1', 'msi-setup.ps1', 'uninstall.ps1', 'bluetooth-host-identity.ps1', 'winui', 'tools', 'licenses') {
            Copy-NTPodsAppEntry (Join-Path $root $name) (Join-Path $staged $name)
        }
        $oldFdk = Join-Path $staged 'fdk-aac.dll'
        if (Test-Path -LiteralPath $oldFdk) { Remove-Item -LiteralPath $oldFdk -Force -ErrorAction Stop }
        @(Get-InstallTree $staged) | Where-Object { -not $_.PSIsContainer } | Unblock-File
    } catch {
        $failure = $_
        @(Get-InstallTree $path) | Out-Null
        Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction Stop
        throw $failure
    }
}

function Install-NTPodsAppTransaction([string]$transactionId) {
    $saved = Read-NTPodsAppTransaction $transactionId
    if (-not $saved) { throw 'The app transaction is missing.' }
    $path = Get-NTPodsAppTransactionPath
    $dest = Join-Path $env:ProgramFiles 'NTPods'
    $staged = Join-Path $path 'new'
    $previous = Join-Path $path 'previous'
    if (-not (Test-Path -LiteralPath $staged -PathType Container) -or (Test-Path -LiteralPath $previous) -or
        (Test-Path -LiteralPath $dest) -ne $saved.HadInstall) { throw 'The app installation changed during setup.' }
    if ($saved.HadInstall) {
        Assert-ProtectedInstallPath $dest
        [IO.Directory]::Move($dest, $previous)
    }
    [IO.Directory]::Move($staged, $dest)
    Assert-ProtectedInstallPath $dest
}

function Restore-NTPodsAppTransaction([string]$transactionId) {
    $saved = Read-NTPodsAppTransaction $transactionId
    if (-not $saved) { return }
    $path = Get-NTPodsAppTransactionPath
    $dest = [IO.Path]::GetFullPath((Join-Path $env:ProgramFiles 'NTPods'))
    $previous = Join-Path $path 'previous'
    if ((Test-Path -LiteralPath $previous) -or (-not $saved.HadInstall -and -not (Test-Path -LiteralPath (Join-Path $path 'new')))) {
        if (Test-Path -LiteralPath $dest) {
            Assert-ProtectedInstallPath $dest
            Remove-Item -LiteralPath $dest -Recurse -Force -ErrorAction Stop
        }
        if ($saved.HadInstall) { [IO.Directory]::Move($previous, $dest) }
    }
    Complete-NTPodsAppTransaction $transactionId
}

function Complete-NTPodsAppTransaction([string]$transactionId) {
    if (-not (Read-NTPodsAppTransaction $transactionId)) { return }
    $path = Get-NTPodsAppTransactionPath
    Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction Stop
}

function Save-NTPodsZipRegistry([string]$path, [string[]]$names) {
    $values = @{}
    $exists = Test-Path -LiteralPath $path -ErrorAction Stop
    if ($exists) {
        $key = Get-Item -LiteralPath $path -ErrorAction Stop
        try {
            # Run may contain expandable paths. Keep the original text and type.
            foreach ($name in $names) {
                if ($name -in $key.GetValueNames()) {
                    $values[$name] = @{
                        Value = $key.GetValue($name, $null, 'DoNotExpandEnvironmentNames')
                        Type = $key.GetValueKind($name)
                    }
                }
            }
        } finally { $key.Close() }
    }
    [pscustomobject]@{ Path = $path; Existed = $exists; Names = $names; Values = $values }
}

function Restore-NTPodsZipRegistrations($registryBackup, $taskBackup) {
    $failures = @()
    foreach ($saved in $registryBackup) {
        $path = $saved.Path
        $key = $null
        try {
            if (-not $saved.Existed -and -not (Test-Path -LiteralPath $path -ErrorAction Stop)) { continue }
            $key = Get-Item -LiteralPath $path -ErrorAction Stop
            foreach ($name in $saved.Names) {
                try {
                    $old = $saved.Values[$name]
                    if ($old) {
                        Set-ItemProperty -LiteralPath $path -Name $name -Type $old.Type -Value $old.Value -ErrorAction Stop
                    } elseif ($name -in $key.GetValueNames()) {
                        Remove-ItemProperty -LiteralPath $path -Name $name -ErrorAction Stop
                    }
                } catch { $failures += "Registry value $path\$name failed: $_" }
            }
            if (-not $saved.Existed -and $key.ValueCount -eq 0 -and $key.SubKeyCount -eq 0) {
                Remove-Item -LiteralPath $path -Force -ErrorAction Stop
            }
        } catch { $failures += "Registry key $path failed: $_" }
        finally { if ($key) { $key.Close() } }
    }
    foreach ($name in $taskBackup.Keys) {
        try {
            if ($taskBackup[$name]) {
                Register-ScheduledTask -TaskPath '\' -TaskName $name -Xml $taskBackup[$name] -Force -ErrorAction Stop | Out-Null
            } elseif (Get-NTPodsHelperTask $name) {
                Unregister-ScheduledTask -TaskPath '\' -TaskName $name -Confirm:$false -ErrorAction Stop
            }
        } catch { $failures += "Task $name failed: $_" }
    }
    if ($failures.Count) { throw ($failures -join ' ') }
}
