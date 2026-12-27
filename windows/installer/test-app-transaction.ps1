# Real temporary files and the ZIP install body; no drivers, registry or tasks change.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'setup-common.ps1')
. (Join-Path $PSScriptRoot 'app-transaction.ps1')
$testRoot = [IO.Path]::GetFullPath((Join-Path $env:TEMP ('ntpods-app-transaction-' + [guid]::NewGuid())))
$tempRoot = [IO.Path]::GetFullPath($env:TEMP).TrimEnd('\')
if (-not $testRoot.StartsWith($tempRoot + '\', [StringComparison]::OrdinalIgnoreCase)) { throw 'Unsafe test directory.' }
$savedProgramFiles = $env:ProgramFiles
$script:heldFile = $null
function Assert-True($condition, [string]$message) { if (-not $condition) { throw $message } }
function Assert-Fails([scriptblock]$body) {
    try { & $body } catch { return $_ }
    throw 'Expected failure.'
}

# ACL installation needs elevation; retain the real tree and reparse-point validation.
function Assert-TrustedInstallEntry([string]$path) {
    if (-not [IO.Path]::GetFullPath($path).StartsWith($testRoot + '\', [StringComparison]::OrdinalIgnoreCase)) { throw 'Path escaped the fixture.' }
}
function New-DirectoryWithSecurity([string]$path, $acl) { [IO.Directory]::CreateDirectory($path) | Out-Null }
function Assert-ProtectedInstallPath([string]$path) {
    if ($path -ine (Join-Path $env:ProgramFiles 'NTPods')) { throw 'Wrong install destination.' }
    @(Get-InstallTree $path) | Out-Null
}
function Install-NTPodsDrivers { $script:driverInstalled = $true }
function Restore-NTPodsDriverCheckpoint {
    $script:driverRestored = $true
    if ($script:failDriverRecovery) { throw 'Injected driver recovery failure.' }
}
function Get-DriverCheckpointPath { Join-Path $testRoot 'driver-backup' }
function New-ScheduledTaskAction { 'action' }
function New-ScheduledTaskPrincipal { 'principal' }
function New-ScheduledTaskSettingsSet { 'settings' }
function Get-ScheduledTask {
    foreach ($name in $script:tasks.Keys) { [pscustomobject]@{ TaskPath = '\'; TaskName = $name } }
}
function Export-ScheduledTask($TaskName, $TaskPath) {
    Assert-True ($TaskPath -eq '\') 'Wrong backup task path.'
    $script:tasks[$TaskName]
}
function Unregister-ScheduledTask($TaskName, $TaskPath) {
    Assert-True ($TaskPath -eq '\') 'Wrong removal task path.'
    $script:tasks.Remove($TaskName)
}
function Register-ScheduledTask($TaskName, $TaskPath, $Xml) {
    if ($Xml) {
        Assert-True ($TaskPath -eq '\') 'Wrong restore task path.'
        $script:tasks[$TaskName] = $Xml
        return
    }
    $script:tasks[$TaskName] = "new:$TaskName"
    if ($TaskName -eq 'NTPods Rename Mic' -and $script:failAt -in 'later', 'rollback') {
        if ($script:failAt -eq 'rollback') {
            $script:heldFile = [IO.File]::Open((Join-Path $script:destination 'ntpodsd.exe'), 'Open', 'Read', 'Read')
        }
        throw 'Injected task registration failure.'
    }
}
$testSid = Get-CurrentUserSid
$machineKey = 'HKLM:\SOFTWARE\NTPods'
$runKey = "Registry::HKEY_USERS\$testSid\$script:RunKeyPath"
function Test-FixtureRegistryPath([string]$path) {
    if ($path -in $machineKey, $runKey) { return $true }
    if ($path -match '^(HK|Registry:)') { throw "Unexpected registry path $path." }
    $false
}
function Test-Path {
    [CmdletBinding()]param([string]$LiteralPath, $PathType)
    if (Test-FixtureRegistryPath $LiteralPath) { return $script:registry.ContainsKey($LiteralPath) }
    Microsoft.PowerShell.Management\Test-Path @PSBoundParameters
}
function Get-Item {
    [CmdletBinding()]param([string]$LiteralPath, [switch]$Force)
    if (-not (Test-FixtureRegistryPath $LiteralPath)) { return Microsoft.PowerShell.Management\Get-Item @PSBoundParameters }
    $key = [pscustomobject]@{ Entries = $script:registry[$LiteralPath]; SubKeyCount = 0 }
    $key | Add-Member ScriptProperty ValueCount { $this.Entries.Count }
    $key | Add-Member ScriptMethod GetValueNames { $this.Entries.Keys }
    $key | Add-Member ScriptMethod GetValueKind { param($name) $this.Entries[$name][0] }
    $key | Add-Member ScriptMethod GetValue { param($name, $missing, $options)
        if ($options -ne 'DoNotExpandEnvironmentNames') { throw 'Backup expanded a registry value.' }
        $this.Entries[$name][1]
    }
    $key | Add-Member ScriptMethod Close { }
    $key
}
function New-Item {
    param([string]$Path, [string]$ItemType, [string]$Target, [switch]$Force)
    if (Test-FixtureRegistryPath $Path) { $script:registry.Add($Path, @{}) }
    else { Microsoft.PowerShell.Management\New-Item @PSBoundParameters }
}
function Remove-Item {
    [CmdletBinding()]param([string]$LiteralPath, [switch]$Recurse, [switch]$Force)
    if (Test-FixtureRegistryPath $LiteralPath) {
        Assert-True ($script:registry[$LiteralPath].Count -eq 0) 'Removed a nonempty registry key.'
        $script:registry.Remove($LiteralPath)
    } else { Microsoft.PowerShell.Management\Remove-Item @PSBoundParameters }
}
function Set-ItemProperty {
    [CmdletBinding()]param([string]$LiteralPath, $Name, $Value, $Type = 'String')
    if ($script:failAt -eq 'app-only-later' -and $Name -eq 'InstallKind') {
        $script:failAt = 'none'
        throw 'Injected app-only metadata failure.'
    }
    if ($script:failAt -eq 'startup' -and $Name -eq 'NTPods') {
        $script:failAt = 'none'
        throw 'Injected second startup failure.'
    }
    $script:registry[$LiteralPath][$Name] = @($Type, $Value)
}
function Get-ItemProperty($LiteralPath) {
    $values = @{}
    foreach ($name in $script:registry[$LiteralPath].Keys) { $values[$name] = $script:registry[$LiteralPath][$name][1] }
    [pscustomobject]$values
}
function Remove-ItemProperty($LiteralPath, $Name) {
    if ($script:failAt -eq 'registry-rollback' -and $Name -eq 'InstalledUserSid') { throw 'Injected registry recovery failure.' }
    $script:registry[$LiteralPath].Remove($Name)
}
function Get-StartupDir { $script:caseRoot }

$tokens = $null; $parseErrors = $null
$ast = [Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'install.ps1'), [ref]$tokens, [ref]$parseErrors)
if ($parseErrors.Count) { throw 'Invalid ZIP setup script.' }
$install = $ast.EndBlock.Statements | Where-Object {
    $_ -is [Management.Automation.Language.TryStatementAst] -and $_.Body.Extent.Text -match 'Prepare-NTPodsAppTransaction'
}
Assert-True (@($install).Count -eq 1) 'The test must execute the ZIP app transaction and its recovery.'
$installBody = [scriptblock]::Create($install.Extent.Text)

function Get-RegistrationState {
    foreach ($path in $script:registry.Keys | Sort-Object) {
        $path
        foreach ($name in $script:registry[$path].Keys | Sort-Object) {
            "$name=$($script:registry[$path][$name] -join ',')"
        }
    }
    foreach ($name in $script:tasks.Keys | Sort-Object) { "$name=$($script:tasks[$name])" }
}

function Reset-Fixture([string]$name, [bool]$existing) {
    $script:caseRoot = Join-Path $testRoot $name
    $env:ProgramFiles = Join-Path $script:caseRoot 'Program Files'
    $script:source = Join-Path $script:caseRoot 'release'
    [IO.Directory]::CreateDirectory($env:ProgramFiles) | Out-Null
    [IO.Directory]::CreateDirectory($script:source) | Out-Null
    $script:destination = Join-Path $env:ProgramFiles 'NTPods'
    foreach ($name in 'ntpodsd.exe', 'avcodec-61.dll', 'avutil-59.dll', 'swresample-5.dll', 'ntpods-aac-encoder.exe', 'ntpods-eld-encoder.exe', 'ntpods-fdk-q31.dll', 'fix-driver.ps1', 'rename-mic.ps1', 'setup-common.ps1', 'audio-driver.ps1', 'restore-playback.ps1', 'stop-ntpods.ps1', 'msi-setup.ps1', 'uninstall.ps1') {
        [IO.File]::WriteAllText((Join-Path $script:source $name), "new:$name")
    }
    [IO.File]::WriteAllText((Join-Path $script:source 'bluetooth-host-identity.ps1'), @'
param($Action, $TransactionId)
[IO.File]::AppendAllText((Join-Path $PSScriptRoot "identity-actions.txt"), $Action)
if ($Action -eq "Install" -and $TransactionId -like "identity-*") { throw "Injected identity failure." }
'@)
    foreach ($name in 'winui', 'tools', 'licenses') {
        [IO.Directory]::CreateDirectory((Join-Path $script:source $name)) | Out-Null
        [IO.File]::WriteAllText((Join-Path $script:source "$name\payload.txt"), "new:$name")
    }
    [IO.Directory]::CreateDirectory((Join-Path $script:source 'spatial')) | Out-Null
    foreach ($name in Get-NTPodsSpatialFiles) {
        [IO.File]::WriteAllText((Join-Path $script:source "spatial\$name"), "new:$name")
    }
    $script:registry = @{}
    $script:tasks = @{ 'NTPods Other' = 'unrelated' }
    if ($existing) {
        $script:registry[$machineKey] = @{
            InstalledUserSid = @('String', 'S-1-5-21-1-2-3-1001')
            InstallKind = @('String', 'zip')
            Unrelated = @('DWord', 42)
        }
        $script:registry[$runKey] = @{
            'NTPods Daemon' = @('ExpandString', '%ProgramFiles%\old.exe')
            Other = @('String', 'unrelated')
        }
        $script:tasks['NTPods Fix Driver'] = 'old task XML'
        [IO.File]::WriteAllText((Join-Path $script:caseRoot 'NTPods.lnk'), 'old shortcut')
        [IO.Directory]::CreateDirectory((Join-Path $script:destination 'winui')) | Out-Null
        [IO.Directory]::CreateDirectory((Join-Path $script:destination 'spatial')) | Out-Null
        [IO.File]::WriteAllText((Join-Path $script:destination 'spatial\phonon.dll'), 'old:phonon')
        [IO.File]::WriteAllText((Join-Path $script:destination 'spatial\obsolete.dll'), 'old:obsolete')
        [IO.File]::WriteAllText((Join-Path $script:destination 'ntpodsd.exe'), 'old:daemon')
        [IO.File]::WriteAllText((Join-Path $script:destination 'avcodec-61.dll'), 'old:library')
        [IO.File]::WriteAllText((Join-Path $script:destination 'fdk-aac.dll'), 'old:fdk-s16')
        [IO.File]::WriteAllText((Join-Path $script:destination 'winui\payload.txt'), 'old:ui')
        [IO.File]::WriteAllText((Join-Path $script:destination 'preserved.txt'), 'old:other-file')
    }
    $script:driverInstalled = $false
    $script:driverRestored = $false
    $script:failDriverRecovery = $false
    $script:failAt = 'later'
}

function Invoke-InstallFixture([string]$transactionId, [bool]$Drivers = $true) {
    $script:before = (Get-RegistrationState) -join '|'
    $here = $script:source
    $dest = $script:destination
    $setupDir = $script:caseRoot
    $work = Join-Path $setupDir 'driver-work'
    $sid = $testSid
    $ownsDrivers = $Drivers -or (Test-NTPodsZipDriverOwnership (Get-ItemProperty $machineKey))
    $MicDriver = 'acx'
    & $installBody
}

function Assert-Original {
    Assert-True ([IO.File]::ReadAllText((Join-Path $script:destination 'ntpodsd.exe')) -ceq 'old:daemon') 'Old daemon was not restored.'
    Assert-True ([IO.File]::ReadAllText((Join-Path $script:destination 'avcodec-61.dll')) -ceq 'old:library') 'Old library was not restored.'
    Assert-True ([IO.File]::ReadAllText((Join-Path $script:destination 'fdk-aac.dll')) -ceq 'old:fdk-s16') 'Old S16 FDK library was not restored.'
    Assert-True ([IO.File]::ReadAllText((Join-Path $script:destination 'winui\payload.txt')) -ceq 'old:ui') 'Old UI was not restored.'
    Assert-True ([IO.File]::ReadAllText((Join-Path $script:destination 'preserved.txt')) -ceq 'old:other-file') 'Unreplaced files were lost.'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $script:destination 'ntpods-fdk-q31.dll'))) 'Failed upgrade kept a new file.'
    Assert-True ([IO.File]::ReadAllText((Join-Path $script:destination 'spatial\phonon.dll')) -ceq 'old:phonon') 'Old spatial runtime was not restored.'
    Assert-True ([IO.File]::ReadAllText((Join-Path $script:destination 'spatial\obsolete.dll')) -ceq 'old:obsolete') 'The spatial backup was modified.'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $script:destination 'spatial\H3.sofa'))) 'Failed upgrade kept a new spatial profile.'
}

function Assert-NewSpatialRuntime {
    Assert-NTPodsSpatialDirectory (Join-Path $script:destination 'spatial')
    foreach ($name in Get-NTPodsSpatialFiles) {
        Assert-True ([IO.File]::ReadAllText((Join-Path $script:destination "spatial\$name")) -ceq "new:$name") "Incorrect installed spatial file: $name"
        Assert-True (-not (Test-Path -LiteralPath (Join-Path $script:destination $name))) "Spatial file escaped its folder: $name"
    }
}

try {
    foreach ($driversEnabled in $false, $true) {
        foreach ($mode in 'on', 'off', 'legacy', 'partial') {
            $transaction = "startup-$mode-$driversEnabled"
            Reset-Fixture $transaction $true
            $script:failAt = 'none'
            $saved = $script:registry[$runKey]
            $saved.Remove('NTPods Daemon')
            $app = '"{0}\winui\ntpods-winui.exe" --tray' -f $script:destination
            $daemon = '"{0}\ntpodsd.exe"' -f $script:destination
            if ($mode -eq 'legacy') {
                [IO.File]::WriteAllText((Join-Path $script:caseRoot 'NTPods Daemon.lnk'), 'old daemon shortcut')
            } else {
                Remove-Item -LiteralPath (Join-Path $script:caseRoot 'NTPods.lnk') -Force
            }
            if ($mode -in 'on', 'partial') { $saved.NTPods = @('String', $app) }
            if ($mode -eq 'on') { $saved.'NTPods Daemon' = @('String', $daemon) }
            Invoke-InstallFixture $transaction $driversEnabled
            if ($mode -in 'on', 'legacy') {
                Assert-True ($saved.NTPods[1] -ceq $app -and $saved.'NTPods Daemon'[1] -ceq $daemon) "Startup was lost in $transaction."
            } else {
                Assert-True (-not $saved.ContainsKey('NTPods') -and -not $saved.ContainsKey('NTPods Daemon')) "Startup was enabled in $transaction."
            }
            Assert-True ($saved.Other[1] -ceq 'unrelated') 'Unrelated startup entry changed.'
            Complete-NTPodsAppTransaction $transaction
        }
    }

    foreach ($existing in $false, $true) {
        Reset-Fixture "app-only-$existing" $existing
        $script:failAt = 'none'
        Invoke-InstallFixture "app-only-$existing" $false
        Assert-NewSpatialRuntime
        Assert-True (-not $script:driverInstalled -and -not $script:driverRestored) 'App-only setup changed drivers.'
        Assert-True (-not (Test-Path (Join-Path $script:destination 'identity-actions.txt'))) 'App-only setup changed Bluetooth identity.'
        Assert-True ($script:registry[$machineKey].DirectBluetoothDrivers[1] -eq [int]$existing) 'App-only setup lost driver ownership.'
        if (-not $existing) {
            Assert-True ($script:registry[$runKey].NTPods -and $script:registry[$runKey].'NTPods Daemon') 'Fresh ZIP setup did not enable startup.'
        }
        Complete-NTPodsAppTransaction "app-only-$existing"

        Reset-Fixture "app-only-failure-$existing" $existing
        $script:failAt = 'app-only-later'
        $failure = Assert-Fails { Invoke-InstallFixture "app-only-failure-$existing" $false }
        Assert-True ($failure.ToString() -match 'Injected app-only metadata failure') 'App-only failure was not reached.'
        Assert-True (((Get-RegistrationState) -join '|') -ceq $script:before) 'Failed metadata update left registrations.'
        Assert-True (-not $script:driverInstalled -and -not $script:driverRestored) 'App-only rollback changed drivers.'
        Assert-True (-not (Test-Path (Join-Path $script:source 'identity-actions.txt'))) 'App-only rollback touched Bluetooth identity.'
        if ($existing) { Assert-Original }
        else { Assert-True (-not (Test-Path $script:destination)) 'Failed app-only install left application files.' }

        foreach ($phase in 'startup', 'identity') {
            Reset-Fixture "$phase-$existing" $existing
            $script:failAt = $phase
            $driversEnabled = $phase -eq 'identity'
            if ($existing -and $phase -eq 'startup') {
                [IO.File]::WriteAllText((Join-Path $script:caseRoot 'NTPods Daemon.lnk'), 'old daemon shortcut')
            }
            if ($existing -and $driversEnabled) {
                $script:registry[$machineKey].DirectBluetoothDrivers = @('DWord', 0)
                $script:registry[$runKey].NTPods = @('String', 'old tray command')
            }
            $failure = Assert-Fails { Invoke-InstallFixture "$phase-$existing" $driversEnabled }
            Assert-True ($failure.ToString() -match "$phase failure" -and $failure.ToString() -notmatch 'recovery failed') "Unexpected failure: $failure"
            Assert-True (((Get-RegistrationState) -join '|') -ceq $script:before) "Failed $phase left registrations."
            Assert-True ($script:driverRestored -eq $driversEnabled) 'Incorrect driver recovery.'
            if ($existing) {
                Assert-Original
                Assert-True (Test-Path (Join-Path $script:caseRoot 'NTPods.lnk')) 'A failed replacement removed a legacy shortcut.'
            } else { Assert-True (-not (Test-Path $script:destination)) 'Failed install left application files.' }
        }
    }

    Reset-Fixture 'registry-recovery-failure' $false
    $script:failAt = 'registry-rollback'
    $failure = Assert-Fails { Invoke-InstallFixture 'identity-registry-recovery' }
    Assert-True ($failure.ToString() -match 'Injected identity failure.*Injected registry recovery failure') 'Lost an installation or rollback error.'
    Assert-True ($script:driverRestored -and -not (Test-Path $script:destination)) 'Registry failure stopped driver or app recovery.'
    Assert-True ($script:registry[$machineKey].Count -eq 1) 'Registry failure stopped metadata recovery.'
    $script:registry.Remove($machineKey)
    Assert-True (((Get-RegistrationState) -join '|') -ceq $script:before) 'Registry failure stopped task or startup recovery.'

    foreach ($name in 'phonon.dll', 'H20.sofa', 'STEAM-AUDIO-NOTICES.md', 'H3.sofa', 'extra.dll') {
        Reset-Fixture "invalid-spatial-$name" $true
        $file = Join-Path $script:source "spatial\$name"
        switch ($name) {
            'H3.sofa' { [IO.File]::WriteAllText($file, '') }
            'extra.dll' { [IO.File]::WriteAllText($file, 'unexpected') }
            default { Remove-Item -LiteralPath $file -Force }
        }
        $failure = Assert-Fails { Invoke-InstallFixture "invalid-spatial-$name" }
        Assert-True ($failure.ToString().Contains($name)) "Invalid spatial input was not rejected: $name"
        Assert-True (-not $script:driverInstalled) 'Invalid spatial payload reached driver installation.'
        Assert-True (-not (Test-Path -LiteralPath (Get-NTPodsAppTransactionPath))) 'Invalid spatial payload left a transaction.'
        Assert-Original
    }

    Reset-Fixture 'missing-wide-library' $true
    Remove-Item -LiteralPath (Join-Path $script:source 'ntpods-fdk-q31.dll') -Force
    $failure = Assert-Fails { Invoke-InstallFixture 'missing-wide-library' }
    Assert-True ($failure.ToString() -match 'ntpods-fdk-q31.dll') 'The old S16 library was accepted for a Q31 worker.'
    Assert-Original
    Assert-True (-not $script:driverInstalled) 'Missing Q31 library reached driver installation.'

    Reset-Fixture 'copy-failure' $true
    $script:heldFile = [IO.File]::Open((Join-Path $script:source 'avcodec-61.dll'), 'Open', 'Read', 'None')
    try { $failure = Assert-Fails { Invoke-InstallFixture 'copy' } }
    finally { $script:heldFile.Dispose(); $script:heldFile = $null }
    Assert-True ($failure.ToString() -match 'avcodec-61.dll') 'The staged copy did not fail at the locked second file.'
    Assert-Original
    Assert-True (-not $script:driverInstalled) 'Staging failure reached driver installation.'
    Assert-True (-not (Test-Path -LiteralPath (Get-NTPodsAppTransactionPath))) 'Staging failure left a transaction.'

    Reset-Fixture 'later-failure' $true
    $failure = Assert-Fails { Invoke-InstallFixture 'later' }
    Assert-True ($failure.ToString() -match 'Injected task registration failure') 'The later setup failure was not reached.'
    Assert-True (((Get-RegistrationState) -join '|') -ceq $script:before) 'Partial task registration survived rollback.'
    Assert-Original
    Assert-True ($script:driverInstalled -and $script:driverRestored) 'The failed upgrade did not restore its drivers.'
    Assert-True (-not (Test-Path -LiteralPath (Get-NTPodsAppTransactionPath))) 'Successful recovery left its backup.'
    Restore-NTPodsAppTransaction 'later'
    Assert-Original

    Reset-Fixture 'driver-recovery-failure' $true
    $script:failDriverRecovery = $true
    $failure = Assert-Fails { Invoke-InstallFixture 'driver-recovery' }
    Assert-True ($failure.ToString() -match 'Driver recovery failed') 'Driver recovery failure was not reported.'
    Assert-Original

    Reset-Fixture 'first-install-failure' $false
    $null = Assert-Fails { Invoke-InstallFixture 'first' }
    Assert-True (-not (Test-Path -LiteralPath $script:destination)) 'Failed first install left application files.'
    Assert-True (-not (Test-Path -LiteralPath (Get-NTPodsAppTransactionPath))) 'Failed first install left its transaction.'

    Reset-Fixture 'rollback-failure' $true
    $script:failAt = 'rollback'
    try { $failure = Assert-Fails { Invoke-InstallFixture 'recovery' } }
    finally { $script:heldFile.Dispose(); $script:heldFile = $null }
    Assert-True ($failure.ToString() -match 'App recovery failed') 'A failed recovery was not reported.'
    $previous = Join-Path (Get-NTPodsAppTransactionPath) 'previous\ntpodsd.exe'
    Assert-True ([IO.File]::ReadAllText($previous) -ceq 'old:daemon') 'Failed recovery lost the original backup.'
    $null = Assert-Fails { Complete-NTPodsAppTransaction 'other' }
    Assert-True (Test-Path -LiteralPath $previous) 'A mismatched transaction removed the backup.'
    Restore-NTPodsAppTransaction 'recovery'
    Assert-Original

    Reset-Fixture 'source-junction' $true
    $outside = Join-Path $script:caseRoot 'outside'
    [IO.Directory]::CreateDirectory($outside) | Out-Null
    [IO.File]::WriteAllText((Join-Path $outside 'untouched.txt'), 'untouched')
    foreach ($subdir in 'winui', 'spatial') {
        $junction = Join-Path $script:source "$subdir\linked"
        New-Item -ItemType Junction -Path $junction -Target $outside | Out-Null
        try {
            if ($subdir -eq 'spatial') {
                $failure = Assert-Fails { Assert-NTPodsSpatialDirectory (Join-Path $script:source 'spatial') }
                Assert-True ($failure.ToString() -match 'reparse point') 'Spatial preflight accepted a junction.'
            }
            $failure = Assert-Fails { Invoke-InstallFixture 'source-junction' }
            Assert-True ($failure.ToString() -match 'reparse point') 'The source junction was followed.'
            Assert-Original
            Assert-True ([IO.File]::ReadAllText((Join-Path $outside 'untouched.txt')) -ceq 'untouched') 'The junction target changed.'
        } finally { [IO.Directory]::Delete($junction) }
    }

    Reset-Fixture 'backup-junction' $true
    $outside = Join-Path $script:caseRoot 'outside'
    [IO.Directory]::CreateDirectory($outside) | Out-Null
    [IO.File]::WriteAllText((Join-Path $outside 'untouched.txt'), 'untouched')
    $junction = Get-NTPodsAppTransactionPath
    New-Item -ItemType Junction -Path $junction -Target $outside | Out-Null
    try {
        $null = Assert-Fails { Prepare-NTPodsAppTransaction $script:source 'backup-junction' }
        $null = Assert-Fails { Restore-NTPodsAppTransaction 'backup-junction' }
        Assert-Original
        Assert-True ([IO.File]::ReadAllText((Join-Path $outside 'untouched.txt')) -ceq 'untouched') 'Recovery followed a backup junction.'
    } finally { [IO.Directory]::Delete($junction) }

    Reset-Fixture 'commit' $true
    Prepare-NTPodsAppTransaction $script:source 'commit'
    Install-NTPodsAppTransaction 'commit'
    Assert-NewSpatialRuntime
    Assert-True ([IO.File]::ReadAllText((Join-Path $script:destination 'ntpodsd.exe')) -ceq 'new:ntpodsd.exe') 'The new app was not activated.'
    Assert-True ([IO.File]::ReadAllText((Join-Path $script:destination 'ntpods-fdk-q31.dll')) -ceq 'new:ntpods-fdk-q31.dll') 'The matching Q31 library was not installed.'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $script:destination 'fdk-aac.dll'))) 'The old S16 library remained in the new installation.'
    Assert-True ([IO.File]::ReadAllText((Join-Path $script:destination 'preserved.txt')) -ceq 'old:other-file') 'Successful upgrade discarded unrelated installed files.'
    Complete-NTPodsAppTransaction 'commit'
    Assert-True (-not (Test-Path -LiteralPath (Get-NTPodsAppTransactionPath))) 'Commit retained its backup.'
    Write-Host 'PASS ZIP app and spatial staging, registry and task rollback, failed upgrade and fresh install, retained recovery backup, transaction ownership, reparse rejection and commit'
} finally {
    if ($script:heldFile) { $script:heldFile.Dispose() }
    $env:ProgramFiles = $savedProgramFiles
    if (Test-Path -LiteralPath $testRoot) { Remove-Item -LiteralPath $testRoot -Recurse -Force }
}
