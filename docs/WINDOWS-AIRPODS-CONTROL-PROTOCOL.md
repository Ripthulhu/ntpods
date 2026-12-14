# AirPods settings and reports over USB

The [USB protocol](AIRPODS-PROTOCOL.md) describes the Windows-facing
transport. This page connects its typed features and lower-level ATT and
AACP transactions to the records inside them. Use byte offsets from the
beginning of each record, excluding the USB envelope.

## Implemented message families

| Operation | Typed feature or path | Where to check the result |
| --- | --- | --- |
| Listening mode | Control report 2, opcode 3 | Receipt and reported mode on the selected pair |
| Other settings | Features 1 and 2 | Refreshed snapshot and the setting’s own value |
| Battery | Control report 2 and feature 28 | Individual levels, presence, charging and age |
| Nearby finding | Features 6–8 | Selected identity and observation age |
| Reconnect policy | Feature 23 | Saved board preference |
| Hearing settings | ATT and AACP under a settings lease | Fresh record and relevant mode reports |
| Pending diagnostic | Feature 31 | Validated complete records and final receipt |
| Motion and primary | Features 30 and 34 | Fresh motion reports from the selected board |

For Bluetooth packet analysis, use the [opcode table](opcodes.md) and
[shared parser](../windows/daemon/src/aap.rs). On AACP service 4 the
prefix is `04 00 04 00` followed by a little-endian uint16 opcode. Examples
include battery `0x04`, wear `0x06`, primary role `0x08`, settings `0x09`,
sensor traffic `0x17`, [device information](device-info.md) `0x1D` and
host list `0x2E`. Some mapped opcodes are only used in recorded traffic
or by the Pico. See [Windows controls](WINDOWS-FEATURES.md) for what the
app exposes.

## Setting values and confirmation

For an AACP `0x09` message, byte 6 is the setting ID and bytes 7–10 carry
a little-endian value. Consult the [generated setting definitions](../windows/daemon/src/dongle_control_protocol.rs)
for the allowed IDs, values and masks. The [USB worker](../windows/daemon/src/dongle_health.rs)
checks the model, current session and changed values. A saved battery level,
command receipt or prior session’s enabled mode cannot confirm a new change.

### Hold-action evidence

Control `0x16` stores the right action in the low byte and left in the next.
Assistant is 1 and Noise Control is 5. Left Noise Control and right Assistant
encode as `01 05 00 00`. The Tahoe `25G241` sender at `0x10008EE7C` and enum
table at `0x100AA90F0` support this interpretation. The binary SHA-256 was
`93f3afbf2bb7d84855ae1f2b24c9a222250f33c2808a7b80094bae15c0f62f65`.
The [original analysis](https://github.com/Ripthulhu/ntpods/blob/93419b876d5cb438c8b589fdeff7f51cce948c96/docs/WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#hold-action-evidence)
distinguishes transmit and receive fields.

### Call management

In control `0x24`, the legacy values `00 03 00 00` and `00 02 00 00`
select double and single press to end a call respectively. Preserve unknown
versions. A separate mute assignment cannot be inferred from this field.
[Call-control evidence](https://github.com/Ripthulhu/ntpods/blob/93419b876d5cb438c8b589fdeff7f51cce948c96/docs/WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#call-management)

## Battery over AAP and BLE

In [control report 2](../windows/daemon/src/dongle_protocol.rs), bytes
19–21 are levels, byte 22 contains charging flags and ages start at byte 24.
With capability `0x0040`, bytes 44 and 45 carry presence and short-case-report
source masks. The bits for left, right and case are 1, 2 and 4. A present
component needs a valid level and age. An absent component cannot claim
charging. Retain the original age of cached values and avoid inferring
presence from the source mask. On older firmware both bytes stay zero.
[Pro 3 case captures](MACOS-CASE-CAPTURE-2026-10-12.md) document examples
of the source advertisements.

### Find nearby

The [dongle worker](../windows/daemon/src/dongle_health.rs) starts a search
for the selected pair and tracks the owning request. Discard readings
from a previous search on stop or a change of device. The result is a
signal reading with an age. It cannot provide a position.

## Sensors

The [Bluetooth sensor contract](SENSOR-PROTOCOL.md) describes native reports.
The [renderer](../windows/spatial/src/bin/windows-surround/motion.rs) opens
the selected serial’s audio personality, requests up to 100 Hz and renews
a three-second lease. It first tries HID usage `FF31:0001`, rate report 5.
The separate collection uses `FF31:0003`, rate report 2. A requested rate
can exist without any accepted poses. Compare firmware counters with the
[renderer’s live count](PICO-DONGLE.md#airpods-reports).

Role 1 identifies left and 2 identifies right. The [mounting calibration](../windows/spatial/src/bin/windows-surround/mounts.rs)
depends on which bud supplies motion. Recenter from fresh reports after
the source changes. The room can continue with yaw alone while it waits for
a calibration for the new primary.

## ATT settings

The [ATT reader](../windows/daemon/src/att_settings.rs) discovers UUIDs
in service `7798082B-B7B7-45A6-9933-563492EFE04E`. Handle numbers from a
capture can change. Two 104-byte layouts have different meanings.

| Byte offsets | [Hearing settings](../windows/daemon/src/hearing.rs) | [Custom Transparency](../windows/daemon/src/transparency.rs) |
| --- | --- | --- |
| 0–3 | V2 header | Enabled, float32 0 or 1 |
| 4 / 52 | Eight thresholds per ear | Eight curve values per ear |
| 36 / 84 | Amplification | Amplification |
| 40 / 88 | Tone | Tone |
| 44 / 92 | Conversation Boost | Conversation Boost |
| 48 / 96 | Ambient-noise reduction | Ambient-noise reduction |
| 100 | Own voice | Own voice |

The first offset is left and the second is right. Body values are
little-endian float32. Hearing characteristic
`A4120005-95C5-4D6F-9098-0F0B41457E0A` stores 250, 500, 1000, 2000, 3000,
4000, 6000 and 8000 Hz in that order. Read headers allow `02 00` or `02 02`
followed by `60 00` or `64 00`. The first form is read-only. Fitted writes
use `02 02 64 00` and require byte-for-byte readback of the 100-byte body.
For the [Apple writer and capture evidence](https://github.com/Ripthulhu/ntpods/blob/93419b876d5cb438c8b589fdeff7f51cce948c96/docs/WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#att-settings),
keep the characteristic value separate from mode-enable reports.

Transparency uses `D5621CC1-F7AB-45DB-9403-9EAF744D5390`. Preserve the two
curves and all untouched fields. Readback checks all 104 bytes. The
combined slider mapping comes from PersonalAudio on iOS 27.0.1, UUID
`FC2D1EB8-2D5F-3C86-AC56-E49F730A76DD`, function `0x2949106D8`. For
normalized amplification `a` and balance `b`, each in [−1, 1],

```text
left  = clamp(a - min(b, 0), -1, 2)
right = clamp(a + max(b, 0), -1, 2)
```

For representable values, `a = min(left, right)` and `b = right - left`.
Keep other per-ear gains intact. These are configuration values.
[Captured writes](NOTE8-ATT-WRITES-2026-10-24.md)

### Diagnostic and dosimetry records

[Saved hardware checks](../windows/daemon/src/hardware_diagnostics.rs)
and [hearing metadata](../windows/daemon/src/hearing_metadata.rs) use
separate reads. Reading a saved result does not run a new hardware test.
Keep the time recorded by the device separate from the time of the read.
[AirPods reports](PICO-DONGLE.md#airpods-reports) use the MTIC path and
can consume a pending diagnostic on acknowledgement.

## PME record: AACP 0x53

The [accommodations parser](../windows/daemon/src/accommodations.rs)
expects a 140-byte packet beginning `04 00 04 00 53 00 84 00 02`. The
132-byte body has this layout.

| Body offset | Full packet offset | Field |
| --- | --- | --- |
| 0 | 8 | Version `2` |
| 1 | 9 | Enroll PME Voice in host commands. Received `00` remains unresolved. |
| 2 | 10 | Enable PME Voice, Headphone Accommodations **Phone** switch |
| 3 | 11 | Enable PME Media, Headphone Accommodations **Media** switch |
| 4 | 12 | Voice left, eight float32 LE values |
| 36 | 44 | Media left, eight float32 LE values |
| 68 | 76 | Voice right, eight float32 LE values |
| 100 | 108 | Media right, eight float32 LE values |

Preserve the complete report on updates. The ATT hearing record and the
three-band `0x63` EQ each have a separate format. See the [native captures](MACOS-ACCOMMODATIONS-CAPTURE-2026-10-24.md)
and [original PME analysis](https://github.com/Ripthulhu/ntpods/blob/93419b876d5cb438c8b589fdeff7f51cce948c96/docs/WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#pme-record-aacp-0x53).
