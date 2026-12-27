# Bluetooth host identity

Installing the Direct Bluetooth drivers configures Windows to advertise
Apple’s Bluetooth vendor ID. This applies to the [MSI driver option](../windows/installer/msi-setup.ps1)
and [ZIP setup](../windows/installer/install.ps1) with `-Drivers`. App-only
setup leaves the current identity alone. A PC using only the Pico needs no
Windows identity change. Restart Windows when setup requests it.

The change affects **all Bluetooth peers** and may alter their behavior.
Radio firmware, Product ID and version stay unchanged. Microsoft documents the two registry values in
[Bluetooth host radio support](https://learn.microsoft.com/en-us/windows-hardware/drivers/bluetooth/bluetooth-host-radio-support#how-to-change-the-device-id-profile-record-published-by-windows).

## Hardware coverage

The comparison used Windows 11, Intel AX200 and AirPods Pro 3 A3064 / 9A348.

| Check | Result |
| --- | --- |
| Hearing and Custom Transparency reads (NTPods 0.2.25) | ATT `0x0E` without the override; succeeded after applying it and restarting, without re-pairing |
| Unenrolled hearing status (0.2.26) | Read correctly |
| Custom Transparency | Audible noise-reduction adjustment and restoration confirmed by readback |
| Saved hearing modes | With an iPhone-fitted profile, Hearing Aid and Media Assist changed independently; the fitting bytes stayed unchanged |

A development preview on Pro 3 A3063 / 9A348 also confirmed fitting adjustments
and restoration; see [hardware coverage](WINDOWS-VALIDATION.md#controls-batteries-and-sensors).
The Windows SDP reply, other models and other adapters remain unverified.
ATT `0x0E` alone cannot identify the cause of a failed read. See the
[capture evidence](research/WINDOWS-AIRPODS-CONTROL-EVIDENCE.md#hearing-settings-and-host-identity)
for the host identity and subscription observations.

## Backup and recovery

The helper saves the original values, including their registry types and whether
they existed, before setting `DIDVendorID=0x004C` and `DIDVendorIDSource=1` under
`HKLM\SYSTEM\CurrentControlSet\Services\BTHPORT\Parameters`. Its backup is protected
with Windows DPAPI in `%ProgramData%\NTPods\bluetooth-host-identity`; only administrators
and SYSTEM can access that directory. Repeated installation keeps the original backup.

Install rollback restores only an identity first configured by that transaction.
It preserves an identity and backup from a previous installation. MSI’s removal
of an old version during an upgrade does not restore the identity. An app-only
upgrade retains ownership of previously installed drivers for later removal.
MSI restores the original values when removal of owned drivers commits.
Cancelling uninstall leaves the identity unchanged.

From the repository root, inspect the configured values:

```powershell
pwsh -File windows/bluetooth-host-identity.ps1 -Action Status
```

If installation is interrupted, its transaction journal is retained. From an
administrator PowerShell, roll back that transaction before retrying setup:

```powershell
$pending = Get-Content "$env:ProgramData\NTPods\bluetooth-host-identity\transaction.json" -Raw | ConvertFrom-Json
pwsh -File windows/bluetooth-host-identity.ps1 -Action Rollback -TransactionId $pending.TransactionId
```

Manual recovery can restore the saved original values from an administrator
PowerShell. Restart Windows afterward. Reinstalling the Direct Bluetooth
drivers applies the override again.

```powershell
pwsh -File windows/bluetooth-host-identity.ps1 -Action Restore
```

If MSI removes the app but reports a failure restoring the identity, it keeps
the helper scripts under `%ProgramData%\NTPods\identity-removal`. Use the
following recovery only for an interrupted uninstall that owned the Direct
Bluetooth drivers. Resolve the reported error first. The `-Drivers` switch
restores the identity and completes driver removal. Omitting it skips both
steps and can discard the recovery scripts.

```powershell
$recovery = "$env:ProgramData\NTPods\identity-removal"
$transaction = Get-Content "$recovery\transaction.txt" -Raw
& "$recovery\msi-setup.ps1" -Action finish-remove -Drivers -TransactionId $transaction
```

Restore refuses values that another program changed after installation and keeps
the backup for inspection. Do not delete the backup until restoration succeeds.
The helper never restarts the radio, changes pairing, or enables hearing features.
In a release ZIP or the installed folder, omit `windows/` from the status,
rollback and restore commands. The self-test requires the source checkout.

Read the hearing settings before trying any adjustment. Do not replace unreadable
settings with defaults or create an audiogram for a protocol test.

The isolated checks run from the source checkout without changing Bluetooth settings.

```powershell
pwsh -File windows/bluetooth-host-identity.ps1 -SelfTest
```
