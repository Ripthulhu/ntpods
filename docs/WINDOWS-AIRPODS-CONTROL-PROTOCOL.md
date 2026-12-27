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
| Three-band EQ | AACP `0x63` under a settings lease | Newer matching report in cached slot 7 |
| Battery | Control report 2 and feature 28 | Individual levels, presence, charging and age |
| Nearby finding | Features 6–8 for the buds and USB feature 36 for the case | Independent identities, signal readings and observation ages |
| Reconnect policy | Feature 23 | Saved board preference |
| Hearing settings | ATT and AACP under a settings lease | Fresh record and relevant mode reports |
| Pending MTIC report | Feature 31 | Validated complete records and final receipt |
| Motion and primary | Features 30 and 34 | Status and counters. Live poses arrive on a separate HID input report. |
| Triple press | Feature 35 | Current control session, lease owner, event age and sequence |
| [Heart rate](#heart-rate) | USB feature 37 | Current owner, control session and sample age on renewal |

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

Feature `[2, 1]` requests the extended snapshot. Only an explicit rejection
of the selector permits fallback to `[2]`, which omits controls `2F` and
`37`. Each 13-byte record contains an ID and three little-endian uint32
fields for age in milliseconds, revision and value.

EQ uses a separate 13-byte packet, `04 00 04 00 63 00 05 00 01 mode low mid high`.
Mode 1 selects Recommended sound and mode 2 selects Custom EQ. Each band
ranges from 0 to 100. The worker checks the board session, connection
generation and pair token. It reads slot 7 twice under the settings lease
before sending. A changed revision, mode or band cancels the edit.

EN 352 Protection (`09/37`) requires an explicit target, Pro 3 and a live
report of `1` (enabled) or `2` (disabled). A changed value during the
preflight read cancels the edit. Keep a silent request separate from
the last report. This control is independent of Loud Sound Reduction.

[Loud Sound Reduction](../windows/daemon/src/hearing.rs) uses ATT characteristic
`A48FEC08-3921-43DB-82AA-AFBCE8EBB4FB`. The worker checks the selected Pro 2
or Pro 3 under one settings lease. It discovers the characteristic on each
request. Only the single bytes `00` and `01` are valid. A change requires
two matching reads and an advertised write method. Send one Write Request
(`12`) or, if only Write Without Response is available, one Write Command
(`52`). The worker reads back up to five times, 75 ms apart. A failed
verification clears edit permission until the next successful read.

Control `09/2F` selects [swipe to control amplification](WINDOWS-FEATURES.md#swipe-to-control-amplification),
with `1` enabled and `2` disabled. It leaves volume swipe (`09/25`) unchanged.
The worker requires the selected pair, a current boolean report, enrollment
and Hearing Aid On. It checks the mode revisions before sending. A successful
request may stay visible until the next report. Losing the report invalidates
the choice. A snapshot with an older revision cannot restore it.

### Hold-action evidence

Control `0x16` stores the right action in the low byte and left in the next.
Assistant is 1 and Noise Control is 5. Left Noise Control and right Assistant
encode as `01 05 00 00`. The Tahoe `25G241` sender at `0x10008EE7C` and enum
table at `0x100AA90F0` support this interpretation. The binary SHA-256 was
`93f3afbf2bb7d84855ae1f2b24c9a222250f33c2808a7b80094bae15c0f62f65`.
The [original analysis](https://github.com/Ripthulhu/ntpods/blob/93419b876d5cb438c8b589fdeff7f51cce948c96/docs/WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#hold-action-evidence)
distinguishes transmit and receive fields.

[Triple presses](../windows/daemon/src/dongle_stems.rs) use a separate event
lease. A valid event needs a known side, a nonzero sequence, a current owner
and the firmware’s mask-sent flag. [Saved assignments](WINDOWS-FEATURES.md#triple-press)
belong to this PC and selected pair. They never overwrite the hold actions.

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
[Pro 3 case captures](research/MACOS-CASE-CAPTURE-2026-10-12.md) document examples
of the source advertisements.

### Find nearby

The [dongle worker](../windows/daemon/src/dongle_health.rs) starts a search
for the selected pair and tracks the owning request. Discard readings
from a previous search on stop or a change of device. The result is a
signal reading with an age. It cannot provide a position.

The [case worker](../windows/daemon/src/dongle_case_finder.rs) sends
`[36, action]`. Probe (0) checks support without renewing. Renew (1)
requests five seconds for the selected pair, normally refreshed every
second. Stop (2) follows a check of the current firmware session under
the board lock. The 24-byte response uses the nearby layout with state
bits `0x80` for verified identity and `0x40` for a held lease. A lease
can remain active while scanning is paused. Use raw case RSSI and age.
Hide the reading at 15 seconds. The lease alone cannot confirm reception
or a successful keep-awake connection.

For AirPods Pro 3 on 9B47, the worker checks the three serial fields in
current metadata. Under the settings lease, it discovers service `FD44`
and the five expected write-and-indicate characteristics. It requests
the group once per control session with a Write Request containing
`01 0B 01` on the first UUID. The Pico validates the separate `0x010C`
indication within 1.5 seconds and matches the case locally. A write
receipt alone cannot establish identity. The desktop receives no case
address in the feature response.

Leaving the foreground view releases the search unless the local
[24-hour option](WINDOWS-FEATURES.md#find-nearby) is armed. The timer
starts on a verified reading at most two seconds old. After expiry it
requires an observed closed-to-open transition for that pair followed
by a fresh match. Repeated open notifications cannot extend a deadline.

## Sensors

The [renderer](../windows/spatial/src/bin/windows-surround/motion.rs) opens
the selected board’s audio personality (`CAFE:4015`) for Pro 3 tracking.
It requests 100 Hz and renews a three-second lease. The shared HID collection
uses `FF31:0001`, rate report 5 and input report 4. The older separate
collection uses `FF31:0003`, rate report 2 and input report 1. Game Mode can
limit the delivered rate. Microphone use suspends motion.

The [input decoder](../windows/spatial/src/bin/windows-surround/calibration.rs)
requires 51 bytes including the report ID. The offsets below include that ID.
Multibyte fields are little-endian.

| Offset | Field |
| --- | --- |
| 0–2 | Report ID, version 1 and flags. Only flag bit 0 (counter present) is valid. |
| 3–6 | Four-byte role report |
| 7–10 | Stream generation |
| 11–14 | Pico clock |
| 15–22 | Positive sample time in ns, at most signed 64-bit maximum |
| 23–26 | Optional counter. Ignore these bytes when bit 0 is clear. |
| 27 / 33 / 39 / 45 | Attitude Q15, gyro, user acceleration and gravity, each three int16 values |

The [pose reader](../windows/spatial/src/bin/windows-surround/pose.rs) checks
the source, generation and increasing sample time. Short Bluetooth reports can
omit the counter between longer reports. The USB report size stays fixed.
Check continuity when both reports have a counter. A role change, new
generation or 250 ms gap requires a fresh center.
Compare the [firmware counters](PICO-DONGLE.md#airpods-reports) with
the renderer’s accepted poses. The requested rate alone proves no delivery.
The [Bluetooth parser fixtures](SENSOR-PROTOCOL.md) cover a separate path.

Role 1 identifies left and 2 identifies right. The [mounting calibration](../windows/spatial/src/bin/windows-surround/mounts.rs)
depends on which bud supplies motion. Recenter from fresh reports after
the source changes. The room can continue with yaw alone while it waits for
a calibration for the new primary.

### Heart rate

The [Windows worker](../windows/daemon/src/dongle_heart_rate.rs) probes
[USB feature 37](https://github.com/Ripthulhu/airpods-dongle/blob/main/docs/USB-CONTROL.md#heart-rate)
for the selected pair. This decimal feature ID is separate from the
hexadecimal EN 352 setting `09/37`. The probe does not start monitoring.
Only a renewal for the active [foreground view](../windows/docs/daemon-ipc/PLAN.md#heart-rate)
can return a reading. The worker counts USB transfer time against the
2,500 ms sample lifetime and never extends it for a repeated sequence.
Settings snapshots and motion reports contain no readings.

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
use `02 02 64 00`. Audiogram changes require an exact 100-byte body match.
The dongle editor reads the fitting again before writing. It leaves Hearing
Aid and Media Assist in their current modes, even when Hearing Aid is off.

Conversation Boost can apply silently. A switch edit patches both Boost
fields into the fresh fitting, preserving any intervening stem gain change.
If the last of five valid reads still shows the old flags and every other
field matches, the app remembers the requested switch separately for this
session. The next toggle sends the reverse command even when it matches the
last report. A later adjustment preserves the requested flags. A different
fitting, a changed primary or a reconnect invalidates the remembered choice.
Missing or malformed reads cannot establish a sent choice.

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
See the [captured writes](research/NOTE8-ATT-WRITES-2026-10-24.md).

### Diagnostic and dosimetry records

[Saved hardware checks](../windows/daemon/src/hardware_diagnostics.rs)
read the 71-byte version 8 record at `A4120002`. [Hearing metadata](../windows/daemon/src/hearing_metadata.rs)
reads the test-mode byte, dosimetry sensitivity and 17-point volume curve.
Neither read starts a test. Keep device measurement times separate from
the time of receipt.

The [in-case check](WINDOWS-FEATURES.md#hardware-checks) requires Pro 3 /
9A348, confirmation, both buds reported in the case within 30 seconds and
idle microphone, playback and phone audio. One Write Request carries `31`
to the discovered `A4120004` characteristic. Acknowledgment alone cannot
confirm a fresh result. Stop waiting ends the PC’s observation.

[AirPods reports](PICO-DONGLE.md#airpods-reports) use a separate MTIC path.
The [live reader](../windows/daemon/src/dongle_reports.rs) checks the selected
source, version, lengths and chunk offsets. Finish can consume an asset, so
skip it for empty or partially understood reports. A lost Finish reply leaves
completion unconfirmed. Never replay Finish.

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
three-band `0x63` EQ each have a separate format. See the [native captures](research/MACOS-ACCOMMODATIONS-CAPTURE-2026-10-24.md)
and [original PME analysis](https://github.com/Ripthulhu/ntpods/blob/93419b876d5cb438c8b589fdeff7f51cce948c96/docs/WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#pme-record-aacp-0x53).
