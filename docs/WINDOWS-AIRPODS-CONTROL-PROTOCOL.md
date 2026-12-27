# AirPods control, battery and sensor protocol

This guide covers Direct Bluetooth on Windows. The [USB dongle](PICO-DONGLE.md)
uses a separate command set and enforces its own feature gates. Check the
[model catalog](../windows/device-models.json) and live reports before sending a
command. A completed write records a request. Only the expected device report
or readback confirms a change.

Offsets start at zero. `H → B` means host to buds, `B → H` means buds to host.
See [audio](WINDOWS-AIRPODS-AUDIO-PROTOCOL.md) for media and microphone traffic,
[hardware validation](WINDOWS-VALIDATION.md) for tested combinations and
[research notes](research/WINDOWS-AIRPODS-CONTROL-EVIDENCE.md) for captures,
Apple implementations and unresolved experiments.

## Transport and session setup

NTPods opens an authenticated, encrypted Bluetooth Classic L2CAP channel to the
selected paired device at PSM `0x1001`. The AAP driver uses Basic mode, requests an
inbound MTU of 1691 bytes (minimum 672), and queues ten inbound MTUs. ATT uses a
separate channel at PSM `0x001F`, opened on its first request. Neither is BLE GATT
over a low-energy connection. Windows owns the Bluetooth radio and link security.
See [L2cap.c](../windows/drivers/aap/L2cap.c) and the
[driver contract](../windows/drivers/aap/README.md).

[`initialize_control_session`](../windows/daemon/src/main.rs) sends these
messages in order. The first three writes must succeed. The rest are optional.
The host checks that the original request is still current and the transport
is open before reporting a connection.

| Direction | Bytes | Use in NTPods |
| --- | --- | --- |
| H → B | `00 00 04 00 01 00 02 00 00 00 00 00 00 00 00 00` | AACP 1.2 handshake. Wait 300 ms |
| H → B | `04 00 04 00 4D 00 FF 00 00 00 00 00 00 00` | Feature mask. Wait 300 ms |
| H → B | `04 00 04 00 0F 00 FF FF FF FF` | Subscribe to notifications |
| H → B | `04 00 04 00 01 00 08` | Request the capability list |
| H → B | `04 00 04 00 24 00 02 00 01 00 10` | Identify the source as Mac |
| H → B | `04 00 04 00 17 00 00 00 10 00 05 00 08 seq0 seq1 22 00` | Request all WX descriptors with a two-byte sequence varint |
| H → B | `04 00 04 00 30 00 05 00` | Request keys for paired-device BLE battery reports |

The `0x4D` mask enables features used by Adaptive and Conversation Awareness on
tested devices. Some bit meanings remain unknown. The two 300 ms delays are
host choices. Descriptor discovery alone never starts a live sensor stream.

An exact six-byte `02 00 04 00 xx xx` ends service 4 even if L2CAP stays open.
The last word is opaque. The daemon blocks ordinary writes before replying.
After a successful AACP 1.2 or 1.3 response or a valid capabilities report,
it attempts `03 00 04 00 00 00` once. It closes the channel even if the reply
fails. Settings that needed a final restoration remain unconfirmed.

Opcode `0x24` carries a little-endian device-info subtype (`2`), payload length (`1`),
and source type (`0x10` for Mac). Tahoe sends it after feature setup and before audio
Start. Its effect on AAC-ELD timestamp handling is unverified.

Most control packets then have `04 00 04 00`, a 16-bit little-endian opcode, and an
opcode-specific payload. There is no universal payload length field. Preserve
L2CAP packet boundaries when inspecting captures. Sensor frames have their own
length and reassembly; concatenating arbitrary control packets before parsing
would change what the current parsers see.

## Implemented message families

The builders and parsers below are in [aap.rs](../windows/daemon/src/aap.rs) unless
another file is named.

| Opcode | Direction | Payload or handling |
| --- | --- | --- |
| `0x0001` | H → B | Capability request with captured selector `08` |
| `0x0002` | B → H | Capability count, then fixed-width ID/value entries |
| `0x0004` | B → H | Battery count and five-byte component records; see below |
| `0x0006` | B → H | Primary and secondary ear states at offsets 6 and 7 |
| `0x0008` | B → H | Exactly four body bytes: primary role and three unassigned flag bytes |
| `0x0009` | Both | One-byte setting ID, then a four-byte little-endian value; exactly 11 bytes for `parse_device_control` |
| `0x000D` | H → B | Bodyless audio source query |
| `0x000E` | B → H | Six-byte address in little-endian order and activity byte at offset 12 |
| `0x000F` | H → B | Four-byte notification mask; the normal writer sends all bits set |
| `0x0017` | Both | RTBuddy client, length and body. See [sensors](#sensors) and the [charging exception](#temporary-charging-exception). |
| `0x0019` | B → H | [Triple press](../windows/daemon/src/stems.rs) with exact body `07 01` or `07 02` |
| `0x001A` | H → B | Rename: `01 length 00`, then UTF-8 bytes (`build_rename`); command handler allows 1–64 bytes and rejects blank names |
| `0x001B` | H → B | [Host clock](#captured-host-clock-aacp-0x1b) with seconds, microseconds and optional text |
| `0x001D` | B → H | Device metadata; strings begin at offset 11 (`parse_metadata`) |
| `0x0023` | B → H | Captured 25-byte CaseInfo body; bounded version-3 metadata decoder, unknown forms retained as opaque bytes |
| `0x0024` | H → B | Source identity, separate from control `09/24` |
| `0x002D` | H → B | Bodyless connected-host query |
| `0x002E` | B → H | Connected-host list; count at offset 8, entries begin at 9 |
| `0x0030` | H → B | BLE key request payload `05 00` |
| `0x0031` | B → H | BLE key response; never forwarded to UI or general packet logs |
| `0x004B` | B → H | Conversation Awareness event with exact body `02 00 01 status` |
| `0x004C` | B → H | uint16 LE length followed by exactly that many bytes, at most 256; Adaptive Volume targets or DRC report |
| `0x004D` | H → B | Feature mask from session setup |
| `0x004F` | Both | UARP, including [battery health](#battery-health) reports |
| `0x0053` | Both | [PME settings](#pme-record-aacp-0x53), subtype 2 |
| `0x0055` | B → H | Exactly four body bytes; meaning unknown |
| `0x0058` | Both | High-quality microphone control/audio; [audio reference](WINDOWS-AIRPODS-AUDIO-PROTOCOL.md) |
| `0x0059` | H → B | [Temporary charging exception](#temporary-charging-exception) |
| `0x0063` | Both | Three-band EQ: `05 00 01 mode low mid high`; exactly 13 bytes |

[`capabilities.rs`](../windows/daemon/src/capabilities.rs) keeps reported capability
IDs and raw values in the IPC `aacp_capabilities` map for the current control
connection. IDs `03`–`08` and `30` carry uint32 LE values; other recognized IDs
carry one byte. Widths follow the pinned LibrePods
[table](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/android/app/src/main/kotlin/me/kavishdevar/librepods/bluetooth/aacp/types/Capability.kt).
Entries have no length field, so unknown widths, duplicate IDs,
truncated values and trailing bytes are rejected without replacing the previous
report. Reconnecting clears the map. Values use different schemes across IDs;
this map does not change feature availability or activate hearing modes.

The read-only [accessory parser](../windows/daemon/src/aap/accessory.rs) also
validates `08`/`23`/`4C`/`55` reports under the service-4 header.
The receive path logs changed reports as lengths or decoded metadata, without
case names, opaque identity or payload bytes. These reports do not grant
feature support, select an audio route or send commands.

CaseInfo's verified version-3, 25-byte body contains a uint16 vendor ID, uint32
product ID, uint16 vendor source, color byte, split uint64 version, length-prefixed
NUL-terminated name and uint32 reserved value. Integers are little-endian.
The decoder checks the complete envelope, name length, terminator and UTF-8.
Other versions or malformed layouts stay opaque. The raw product ID is not the
case's standard PnP product ID, and its raw version is not the DULT firmware value.
No field establishes the case's BLE address or a unique association with the buds.

The iOS 27.0.1 (24A446) wire parser establishes these offsets, relative to the
body after the six-byte AAP header. `N` excludes the name's terminating NUL;
`E = 14 + N` starts the extension:

| Body offset | Width | Field |
| --- | --- | --- |
| 0 | 1 | Message version |
| 1 | 2 | Vendor ID |
| 3 | 4 | Product ID |
| 7 | 2 | Vendor ID source |
| 9 | 1 | Case color |
| 10 | 2 | Low 16 bits of case version |
| 12 | 1 | Name length `N` |
| 13 | `N + 1` | Name bytes followed by NUL |
| `E` | 6 | Case version bits 16–63 |
| `E + 6` | 4 | Reserved value |

The two version fragments form one uint64 LE value. The native extension is
present when the message version exceeds 1; NTPods accepts only the captured
version-3, 25-byte form and applies its own NUL and UTF-8 validation.

For `4C`, payload offsets below start after the two-byte length. Tahoe 25G241's
`AACPClient::adaptiveVolumeMessageRecvEvent` supplies the field names and layout:

| Subtype | Exact payload | Meaning |
| --- | --- | --- |
| `04` | `04 mode version` | DRC mode and version, both raw uint8 values |
| `01` | `01 media telephony voiceCommand rampUp rampDown` | Three raw uint8 targets, then two uint16 LE ramp durations in milliseconds |

Pro 3 / 9A348 captures contain `04 02 00` and `04 3A 01` at A1211/1215 and
B1426/1429 in the [case capture](research/MACOS-CASE-CAPTURE-2026-10-12.md).
Subtype `01` is native-code evidence only; no captured report confirms it yet.
Unknown subtypes or shapes remain opaque. Mode `3A` is not a boolean or a known
user setting. These reports are separate from Personalized Volume (`09/26`)
and Adaptive strength (`09/2E`); no writable mapping is established.

On Pro 3 build 9B47 a bodyless `0x2D` dispatches the connected-host query
(`rkof` offsets `79e0a → e33f8 → ce3d4 → cdea4`). The reply builder at
`ce11c` writes `2E 00 01`, a state byte and a count. Each entry contains a six-byte big-endian host
address followed by two flag bytes. The flags are not a reliable device type:
the same PC has reported several values. The parser rejects malformed or partial
lists without replacing the previous host state. Routine route logs show opcode,
length and safe counts without host identities or packet payloads.

Metadata parsing requires eleven NUL-terminated UTF-8 strings after the five-byte
information prefix. NTPods uses string 1 for model and string 3 for serial
(indices start at zero). For firmware it prefers a public version in string 10,
then string 4, then a recognized packed release value in string 10. The packed
conversion is inferred: major `value >> 20`, letter `A + ((value >> 16) & 15)`,
build `(value >> 4) & 4095`, with a zero low nibble. Unknown/internal versions do
not grant firmware-dependent capabilities. Trailing identity data is unparsed.
Do not publish names, serials or host addresses from a capture.

## Smart Routing and audio activity

The iOS 27.0.1 (24A446) Bluetooth service names the `0x0E` activity values
0 stopped, 1 SCO and 2 A2DP. On Pro 3 build 9B47 the field can combine six
bits. Keep mixed reports separate. A short alert and a music track can both
use A2DP. A response to `0x0D` can carry the requester's address at idle
without granting ownership. Treat `0x2B` as Bluetooth event history and
`0x52` as multimodal context. Neither supplies a verified notification flag.

The `0x44` Smart Routing body starts with a little-endian 16-bit byte count
that includes the following 16-bit tag. NTPods logs safe metadata only.
The [9B47 tag handlers](research/WINDOWS-AIRPODS-CONTROL-EVIDENCE.md#smart-routing)
do not establish a writable priority score or a handoff command.

## Captured host clock: AACP 0x1B

Tahoe 25G241 sends this wall-clock message on the captured Pro 3 / 9A348
connections. NTPods sends it once per control connection after identifying a
hearing-capable model, using UTC for both numeric and text fields. Offsets include the complete
`04 00 04 00 1B 00` header:

| Offset | Field |
| --- | --- |
| 6 | Unix seconds, uint32 LE |
| 10 | Microseconds within the second, uint32 LE; less than 1,000,000 |
| 14 | UTF-8 date-text byte length `N`, uint16 LE |
| 16 | Exactly `N` text bytes; no trailing NUL |

The packet occupies `16 + N` bytes. A periodic Apple sender can omit the text.
The [clock comparison](research/WINDOWS-AIRPODS-CONTROL-EVIDENCE.md#host-clock-and-diagnostic-dates)
explains why NTPods uses UTC. Keep raw diagnostic dates separate from host
receipt times and audio timestamps. No clock-specific reply is known.

## Setting values and confirmation

The packet is `04 00 04 00 09 00 id v0 v1 v2 v3`, with the four value bytes in
little-endian order. The [value validator](../windows/daemon/src/device_settings.rs)
checks the following forms. The model and report checks below still apply.

| ID | Setting | Accepted value and wire interpretation |
| --- | --- | --- |
| `0x01` | Microphone side | `0` Automatic, `1` Right, `2` Left |
| `0x0A` | Ear detection | `2` enabled, `1` disabled; opposite to the other boolean controls |
| `0x0D` | Listening mode | `1` Off, `2` ANC, `3` Transparency, `4` Adaptive |
| `0x16` | Press-and-hold action | `v0` right, `v1` left; each `1` assistant or `5` noise control; `v2=v3=0` |
| `0x17` | Press speed | `0` Default, `1` Slower, `2` Slowest |
| `0x18` | Hold duration | `0` Default, `1` Slower, `2` Slowest (current UI labels) |
| `0x1A` | Stem listening-mode cycle | Mask: Off `1`, ANC `2`, Transparency `4`, Adaptive `8`; at least two bits set |
| `0x1B` | ANC with one bud | `1` enabled, `2` disabled |
| `0x1C` | Max crown direction | `1` reversed, `2` default |
| `0x1F` | Tone volume | `v0=0..100`, `v1=0x50`, `v2=v3=0` |
| `0x20` | Connect automatically | `1` enabled, `2` disabled; device preference, not the Windows reconnect switch |
| `0x23` | Volume-swipe duration | `0` Default, `1` Longer, `2` Longest |
| `0x24` | End-call gesture | Legacy `00 03 00 00` double press, `00 02 00 00` single press; mute assignment is not established |
| `0x25` | Volume swipe | `1` enabled, `2` disabled |
| `0x26` | Personalized Volume | `1` enabled, `2` disabled |
| `0x28` | Conversation Awareness | `1` enabled, `2` disabled |
| `0x2E` | Adaptive strength | `0..100`; Android reference maps 0 to more outside noise, 100 to less |
| `0x2F` | Swipe to adjust amplification | `1` enabled, `2` disabled. Requires a live boolean report and [Hearing Aid](#hearing-aid-and-media-assist). |
| `0x31` | Case sounds | `1` enabled, `2` disabled |
| `0x34` | Allow Off | `1` enabled, `2` disabled |
| `0x35` | Sleep detection | `1` enabled, `2` disabled |
| `0x36` | Allow automatic connection | `1` allow, `2` disallow; distinct ID from `0x20` |
| `0x37` | EN 352 Protection | Pro 3 only, `1` enabled, `2` disabled. Require a live scalar report and keep silent writes separate from reports. |
| `0x3B` | Optimized charging | `1` enabled, `2` disabled; upstream name is Dynamic End of Charge |
| `0x40` | Case tone volume | `0..100` |

Ear detection uses reversed boolean values. Apple's
[setter](https://github.com/EthanArbuckle/iPhone18-3_26.1_23B85_Restore/blob/90aa0cfe59d9682b4265e1354c8b19ec3c7823ab/usr/sbin/bluetoothd/bluetoothd_50.mm#L931-L1020)
sends `0x0A=2` when enabled and `1` when disabled, alongside a notification-filter
change. Windows ear-detection behavior still needs a controlled hardware check.
Wear reports (`0x06`) and NTPods' automatic-pause
preference are separate from that configuration value.

Model allowlists and firmware checks in
[device_models.rs](../windows/daemon/src/device_models.rs) apply in addition to
value validation. On known catalog models, controls `01`, `0A`, `16`, `1A`,
`23`, `31` and `40` accept an explicit choice without a current device report.
Apple's getters for several of these preferences read its host cache; no wire
query for their current values has been verified. NTPods keeps the last
successfully sent choice separate from device reports, saves it per paired
identity, and replaces its displayed choice with any fresh valid report.
Loading a saved choice never sends it to the AirPods. A complete left/right
hold-action pair is required before writing `16`; an unknown half is never
filled with a default. Other settings still require their existing reports.
The Pro 3 Allow Off exception permits a silent write and saves
the choice per paired identity. Unknown models get only a conservative subset
of reported controls; they do not inherit Pro 3 EQ, microphone or sensor support.
Adaptive requires firmware major 6 or later and sleep detection 8 or later.
Head tracking requires recognized firmware except on A2564/A2565, where
the exact RemoteHID declaration identifies motion. Profiles with an Allow Off option require
a report, a saved Pro 3 request, an already reported Off mode, or legacy firmware
major 1–6. Other listening profiles permit Off unless the device reports it disabled.

`PendingSettings` keeps reports separate from requests. Most writes wait up to ten
seconds for a matching report, starting after the transport write completes.
An explicit choice for an initially unreported preference is shown as sent,
without a false confirmation timeout.
Reports arriving during a write remain authoritative, and connection changes
invalidate old write completions. A timeout means unconfirmed, not rejected.

Adaptive strength and Pro 3 Allow Off can apply without an immediate echo. Their
successfully sent values are stored as requests, without inventing a report.
Adaptive strength requires a confirmed Adaptive listening mode. NTPods sends the
full 0–100 range. Strength changes were audible on Pro 3/9A348, but reconnect
reports were coarse (0, 50, 100); these do not establish three audible levels.
Keep requested values and device reports separate in capture comparisons.

EQ mode `1` is recommended sound; mode `2` selects custom low/mid/high values,
each `0..100`. The implementation requires a matching EQ-capable profile and
public firmware major at least 9. This is opcode `0x63`; the older `0x53`
[PME format](#pme-record-aacp-0x53) is separate from the app's EQ writer.

On USB, the [worker](../windows/daemon/src/dongle_health.rs) reads cached
report 7. A write requires the same board session, connection generation
and pair token. Under the settings lease, it checks the report revision and
all four values twice before sending. Only a newer matching report confirms
the change.

### Temporary charging exception

The native [charging request](../windows/daemon/src/charge_to_full.rs) follows
LibrePods `af4b4a7c`, `docs/protocol/case.md`. It requires live Pro 3 / 9B47
metadata and a fresh `09/3B = 1` after any preference edit. Every write checks
the selected pair, session and driver handle. The three frames use one UTC sample.

1. Send the `0x1B` host clock with Unix seconds, microseconds and UTC text.
2. Clear the current charging prediction with `0x17`, selector `0x00020000`,
   length nine, version one and a zero 64-bit duration.
3. Send `0x59`, length 17, version one and two little-endian 64-bit Unix
   timestamps 14,400 seconds apart. Both must fit the firmware’s 32-bit clock.

No step writes the normal charge limit. A failed sequence can have partial
effects. The displayed deadline records three successful local writes.
Case acceptance, actual charge and physical expiry remain unverified.

### Hold-action evidence

The Tahoe `25G241` sender packs `left << 8 | right`. Left Noise Control and
right Assistant send `01 05 00 00`. Models without listening modes accept only
Assistant. The [sender and capture evidence](research/WINDOWS-AIRPODS-CONTROL-EVIDENCE.md#stem-actions-and-call-handling)
covers outgoing commands. None of the saved traces proves cycle-mask readback.

Outgoing hold-action commands (`0x16`) carry current right/left actions in the
low two bytes and zeroes in the high two. Apple's
[receive path](https://github.com/EthanArbuckle/iPhone18-3_26.1_23B85_Restore/blob/90aa0cfe59d9682b4265e1354c8b19ec3c7823ab/usr/sbin/bluetoothd/bluetoothd_50.mm#L7076-L7104)
also reports the previous right/left actions in the high bytes. NTPods retains
the full raw report, interprets the current low pair for the editor and
confirmation, and excludes previous-action bytes from new commands. An unknown
current action remains read-only. This incoming form has not been captured on
Windows.

The `0x1A` mask is shared by both stems assigned to noise control. For example,
`0x0B` selects Off, ANC and Adaptive, excluding Transparency. It selects mode
membership, not cycle order, and does not change the `0x16` hold assignments.
Off and Adaptive retain their separate model, firmware and Allow Off gates.

[Triple presses](../windows/daemon/src/stems.rs) use a separate event,
`04 00 04 00 19 00 07 side`. The app tracks the current pair, control session
and shortcut assignments. The shared gesture mask `09/39` uses bit `04` for
a triple press. On Pro 3, leave `09/05` (Button Send) at zero to avoid taking over other
gestures. The triple mask is independent of the two hold actions.

### Call management

Control `0x24` is a versioned packed setting. The current NTPods write allowlist
accepts only legacy values `00 03 00 00` (double press to end a call) and
`00 02 00 00` (single press to end). They do not establish a complementary
mute/unmute assignment. Cached iOS 26.1 code decodes version 0 end-call fields
and version 1 independent end-call and mute fields. Its sender updates end-call
bits 8–11 and mute bits 16–19 separately. Complete version/status semantics and
a working version-1 write remain unverified. A newer or unknown report must not
be flattened into a legacy value; preserve its independent fields rather than
inferring the mute choice from the end-call choice.

Android observations and [host call handling](research/WINDOWS-AIRPODS-CONTROL-EVIDENCE.md#stem-actions-and-call-handling)
show why storing a preference cannot confirm mute in a calling app. NTPods
does not route these gestures to Windows calling apps.

## Ear and conversation events

Ear reports contain primary/secondary states, not fixed left/right positions:
`0` in ear, `1` out, `2` in case, `3` disconnected, `4` transitional. Unknown values
are rejected. Transitional values retain the last stable in-ear state. The app
uses these events for automatic pause and microphone handoff; it resumes only a
media session it paused itself. These host actions are separate from device
setting `0x0A`.

LibrePods maps the first body byte of role message `0x08` as 1=left primary,
2=right primary. The [Tahoe case captures](research/MACOS-CASE-CAPTURE-2026-10-12.md)
contain left-primary reports, but do not validate every role flag. NTPods parses
the four-byte body and preserves unknown values. Its pause and microphone
policies still work on both wear slots without assigning physical sides.

Conversation event `0x4B` is separate from the enabled setting `0x09/0x28`.
Conversation Awareness may apply without echoing the setting. NTPods retains a
successfully sent choice for the current connection, separately from its last
report, so the switch does not revert after ten seconds. A fresh setting report
overrides that choice. A reconnect clears it. Speech events do not confirm
the setting or change the switch.

[`volume.rs`](../windows/daemon/src/volume.rs) handles speech on the same pair
and output. Status 1 starts the first stage. On 9B47, status 12 opens a
two-second window for status 2 without changing volume. Status 2 needs an
active episode or that window. Status 3 resumes the first level during speech
or cancels a pending 12. Status 4 and 6–10 end the episode. After 30 seconds
without speech updates, the host releases the reduction. A user volume change
takes precedence over restoration. See [conversation volume](WINDOWS-FEATURES.md#conversation-volume)
for absolute and relative levels and optional media pause.

## Battery over AAP and BLE

AAP battery packets have `04 00 04 00 04 00 count`, then `count` five-byte records:
`component 01 percent status 01`. Components are `0x01` headset, `0x02` right,
`0x04` left, `0x08` case. Current parsing reads the component, percentage and
status; it does not require the two observed `01` bytes.

Percentages `0..100` are valid. `0xFF` or status `0x04` means unavailable. Only
status `0x01` with a valid level shows charging. [Optimized charging policies](AAP%20Definitions.md#case-and-charging-transitions)
(`0x05` and `0x06`) retain the level without lighting the indicator.
The parser ignores unknown components. It rejects invalid percentages, duplicate
known components and any length mismatch. An omitted component leaves its prior
state alone. An explicitly absent component clears live/present/charging state
but retains its last percentage and original timestamp. Removing a bud therefore
preserves the known case level.

### Battery health

The [native reader](../windows/daemon/src/battery_health.rs) requests pending
MTIC records over UARP (`0x4F`) only for the selected Pro 3 / 9B47 session.
The [transfer reader](../windows/daemon/src/battery_health/reader.rs) checks
the outer little-endian length and inner big-endian message fields. It reads
up to 448 bytes per chunk from each validated offer. Completing a transfer
can consume the pending report.
The [parser](../windows/daemon/src/battery_health/mtic.rs) bounds the offer to
1–64 parts and 128 KiB. Metadata uses big-endian integers and the counters
use little-endian values. Merge only the components present in a validated
report. Keep charging and wireless durations from the same counters record.
A missing component or cycle count never means zero. The timestamp is the
host receive time. A different asset transfer blocks reads until reconnect.
See [battery health and charging](WINDOWS-FEATURES.md#battery-health-and-charging)
for the user action and hardware limits.

### Paired BLE advertisements

BLE decoding lives in [battery_ble.rs](../windows/daemon/src/battery_ble.rs);
[le.rs](../windows/daemon/src/le.rs) runs a passive Windows advertisement watcher.
It accepts Apple manufacturer data (company `0x004C`) from random addresses.
The manufacturer bytes below exclude the company ID, as returned by WinRT.

1. `0x31` supplies exactly 47 bytes: the six-byte AAP prefix, count `2`, then two
   20-byte records `type 00 10 00 key[16]`. Type `1` is the identity resolving key
   (IRK), type `4` the advertising encryption key. Both must occur once and be
   nonzero. Keys come only from the selected pair's AAP session.
2. Resolve the advertiser's private address before decrypting. Require address
   bits 47..46 to equal binary `01`. In big-endian six-byte address order, use
   the first three bytes as `prand`, the last three as the expected hash. Reverse
   the received IRK, AES-128-ECB encrypt `13 zero bytes || prand`, and compare the
   last three output bytes with that hash (`Keys::matches_address`).
3. Parse manufacturer type/length records and require one proximity record:
   type `0x07`, length `0x19`, total 27 bytes. Record byte 2 must be `1`.
   Bytes 3–4 are the model ID in the code's big-endian comparison order. The
   accepted set is explicit in `Keys::decode`; unknown IDs are rejected.
4. Decrypt record bytes 11–26 as one AES-128-ECB block using the encryption key.
   Decrypted bytes 1, 2 and 3 are primary, secondary and case battery slots.
   Each slot has a seven-bit percentage and charging in bit 7; level 127 is
   unavailable, levels 101–126 reject the report.
5. Record byte 5 bit `0x20` says the primary slot is left. Bit `0x04` indicates
   both buds in the case. A lid indication is accepted only if byte 5 has either
   bit in `0x44`; then byte 8 bit `0x08` means closed. Without those flags, lid
   state remains unknown.

For the two recognized Max model IDs (`0x0A20`, `0x1F20`), the first available
decrypted slot supplies one headset battery. NTPods does not infer Max wear or
Smart Case state from these flags. AES decryption and address resolution provide
identity checks; this format has no implemented replay counter or authenticated
payload check. A received packet's timestamp is the host's reception time.

Keys are DPAPI-protected for the current Windows user and stored per paired
identity. `Keys` deliberately has no Debug/Serialize implementation. Captures
containing the key response, serials or host addresses must stay private; replace
them with synthetic fixtures before contributing examples.

Public type `0x07` model/lid fields can invite pairing before keys exist; they
do not establish a unique identity or authorize audio. Reports verified as
belonging to the selected, still-paired Windows device are excluded before
changing unpaired invitation state. Removing its Windows bond permits
invitations again even when cached keys remain. Verified paired-lid events
follow a separate path.

### Short encrypted case battery reports

The separate layout identified in [stuffz/airpods at `8bd03545`](https://github.com/stuffz/airpods/tree/8bd035451668388860e62fcc0a4a624a608d9d3a)
is accepted only for the selected Pro 3 pair (`A3063`, `A3064`, `A3065`). The
manufacturer payload must contain exactly one type-`07` record, `07 11 06`
followed by one 16-byte AES-ECB block. Other complete type/length records may
surround it, within the 254-byte manufacturer-data bound. It uses the selected
pair's cached advertising encryption key directly.

| Decrypted offset | Accepted meaning or guard |
| --- | --- |
| 0–1 | Exact header `29 20` |
| 2 | Upper nibble zero; remaining bits are not used for connection policy |
| 3, 4, 5 | Case, left, right battery: `FF` absent; otherwise bit 7 charging and low seven bits `0..100` |
| 8, 10, 11 | Zero |
| 6–7, 9, 12–15 | Opaque; no required variant, counter value, or ordering |

The public synthetic AES vector uses key `000102030405060708090a0b0c0d0e0f`,
plaintext `29200a3ddedd510b00000000f7821600`, and ciphertext
`aea248933e2159872f2c5ae5c8bf0f31`. Parsers reject duplicate or mixed type-`07`
records, malformed surrounding records, truncated blocks, invalid guards and
masked percentages `101..127`.

This is probabilistic association through a key and plausible layout, not
IRK verification or an authenticated message. IPC labels it `ble_case`, separate
from IRK-verified `ble`. It can supply battery fallback only: it never updates
Find nearby, pairing invitations or completion, wear detection, automatic case
return, audio ownership or connection identity, even if its address happens to
resolve with the IRK. Healthy connected AAP and newer reports retain priority.
Hardware confirmation of this short layout remains pending.

An A3063/9A348 check with the Intel adapter received 686 Apple advertisements
over three minutes, including a two-minute closed-case interval, but no `07 11`
records. Ordinary bud battery reports continued. This does not establish that
the case lacks support or identify an advertising prerequisite.

The cache suppresses repeated identical complete decrypted blocks across radio
addresses, including after expiry. A changed block is eligible without assuming
that its opaque counter increases. Each component retains its own percentage
timestamp; an absent component retains its last known percentage and age, loses
presence and charging, and cannot refresh another component. Case observations
expire after 90 seconds; rebroadcasting an unchanged block does not renew them.

### Freshness and connection policy

Battery cache values last for the daemon session and remain tied to the selected
pair. Each component keeps its own percentage timestamp, presence and live flag.
Reconnecting invalidates freshness but preserves percentages. A buds-only report
cannot renew the case's age, and stale charging indicators disappear.

The BLE cache can restore a fresh report when AAP is disconnected or stale. It
does not replace newer AAP data or a healthy connected AAP session. It can restore
the same BLE timestamp after a brief reconnect invalidated its freshness; this
does not reset its age. Reports expire after 90 seconds. Pro 3 closed-case reports
have arrived about a minute apart on the tested AX200 setup.

Ordinary connected scanning requires the saved preference or a Find session.
The [case timer](#find-nearby) has a separate background policy. A closed
case can update the battery without opening audio. Lid and proximity reports
alone never authorize audio. The [automatic return policy](WINDOWS-FEATURES.md#automatic-return)
checks the route separately.

### Find nearby

The [earbud finder](../windows/daemon/src/nearby_finder.rs) uses only advertisements whose
rotating address resolves with the selected pair's stored IRK. It accepts RSSI
without requiring a battery payload and rejects anonymous `0x12` Find My reports.
Signal uses a seven-sample median followed by exponential smoothing; trend
compares five smoothed readings with a 3 dB threshold. The UI retains the last
signal and its age when reports stop. Signal strength does not establish distance,
direction or which part of the pair transmitted.

Short `07 11` case records are excluded before finder observation, including
rejected layouts and records whose address happens to resolve with the IRK.

Start and Stop require the selected device ID. The command-pipe owner holds the
session; an old client's Stop or disconnect cannot stop a newer session. Closing
or collapsing the view, changing devices, leaving the page or losing the daemon
ends the UI's session. Starting the finder temporarily permits connected scanning
without changing the saved preference. Microphone capture or uplink pauses it.
The finder never requests audio and suspends automatic case return while open.
Outside the finder, repeated idle earbud reports whose rotating address
resolves with the selected pair's IRK can trigger one
[control connection after removal](WINDOWS-FEATURES.md#automatic-return).
Audio still requires a separate route check.

The [case path](../windows/daemon/src/case_signal.rs) uses a separate identity
on Pro 3 / 9B47. During an idle search it discovers the five expected write
and indicate characteristics on Classic ATT service `FD44`. It can request
the group once per control session with `01 0B 01` on the first characteristic.
The [group reader](../windows/daemon/src/case_group.rs) requires the ACK and
a matching `0x010C` indication on that handle within 1.5 seconds. It checks
the case, left and right serials against current `0x1D` metadata before
matching the case setup beacon. Keep addresses and serials private.

The [optional timer](../windows/daemon/src/case_awake.rs) permits short
connections to a matched advertising case for up to 24 hours. It never writes
attributes, pairs the case or requests audio. The signal expires after ten
seconds. See [finding the case](WINDOWS-FEATURES.md#finding-the-case) for
background scanning, expiry and rearming.

### Nearby charging-case information (DULT)

The case has a separate BLE GATT connection. NTPods reads its DULT protocol
version, capabilities and firmware value through service
`15190001-12F4-C226-88ED-2AC5579F2A85`, characteristic
`8E0C0001-1D68-FB92-BF61-48377421680E`. This is the Posh non-owner route in
iOS AccessoryInteraction, distinct from the Hawkeye `FD44` configuration route
and its Accessory Information service.

| Request | Response | Operand |
| --- | --- | --- |
| `07 00` | `07 08` | Protocol implementation version |
| `08 00` | `08 08` | Capabilities |
| `0A 00` | `0A 08` | Firmware value |

Opcodes are uint16 little-endian, with no extra header. Each accepted response
is exactly six bytes: opcode followed by uint32 little-endian data. Generic
Command Response `02 03` is not a metadata response, even with status zero.
The protocol and standard capability meanings follow the
[DULT draft, revision 03](https://datatracker.ietf.org/doc/html/draft-ledvina-apple-google-unwanted-trackers-03).
Capability bits 0–3 denote sound, motion detector, NFC identifier and BLE identifier;
unassigned bits remain raw. A sound capability does not prove a sound command works.

On the tested Pro 3 case with Apple PnP product `2029`, AX200 and Windows 11,
all three requests returned typed indications without a BLE bond. The user
reported that the pair was not registered in Find My. Values were protocol
`0x00010000` (1.0.0), capabilities `0x0000003B`, firmware `0x005A8600`.
These are uncached Windows API observations, not an HCI capture.
The firmware is shown raw; it is not the buds' marketing firmware or an AIS
Find My version. AIS was absent from this case's returned service inventory.

The bounded reader selects one fresh connectable candidate, verifies uncached
Apple PnP identity and refuses ambiguity or an existing BLE bond. It temporarily
enables indications, then attempts to restore the original notification setting
and checks readback, including after cancellation. If restoration cannot be
confirmed, the app retains a warning and reports it before quitting.
It does not pair, remove bonds, send
sound commands or open audio. Metadata is session-only and labelled nearby:
model identity alone cannot bind a case to the selected Classic pair. An optional
read after successful bud pairing does not delay audio or change pairing success.
Permanent Windows case bonding and subsequent encrypted reconnection remain
unresolved; this reader does not implement them.

### Case sound and bonding limits

NTPods has no case-ringing control. On the tested Pro 3 case, DULT and
Hawkeye sound writes produced no audible sound. A fresh bonded reconnect
failed before attribute discovery. See [case sound and bonding experiments](research/WINDOWS-AIRPODS-CONTROL-EVIDENCE.md#case-sound-and-bonding)
for the separate formats, tested conditions and unresolved requirements.

## Sensors

The shared [sensor contract v1](SENSOR-PROTOCOL.md) defines the Windows/Android
motion model, lifecycle and bounded wire fixtures. Ordinary AirPods 3 uses the
model-gated RemoteHID client `0x00000800`, not SensorDataWX; its exact XML motion
declaration selects the connection-local ID. Both transports expose full raw
motion fields alongside the existing two-channel events. The native WX path
below retains its captured rates and framing.

### Motion

The supported RTBuddy SensorDataWX client (`0x00100000`) uses prefix
`04 00 04 00 17 00 00 00 10 00`, then a little-endian 16-bit payload length
and protobuf-like fields. This is not a universal `0x17` prefix: tyalie's
historical [log fixture](https://github.com/tyalie/AAP-Protocol-Defintion/blob/d8d016d8d8f07ea11a36f64b4e8b35424f884400/examples/custom-message/log-r-00.data)
uses client `0x00000400`, and its [sensor fixture](https://github.com/tyalie/AAP-Protocol-Defintion/blob/d8d016d8d8f07ea11a36f64b4e8b35424f884400/examples/custom-message/sensor-r-00.data)
uses `0x00000800`. MousePods' later AP3 captures establish that RemoteHID layout
for A2564/A2565; they do not establish it on Pro 3. Both SensorDataWX decoders reassemble split
frames and bound payloads to 16 KiB. [rtbuddy.rs](../windows/daemon/src/rtbuddy.rs)
parses descriptor announcements with bounded field counts and dictionary lengths.
Parse nested fields; sequence varints and wrappers change packet offsets.

Head tracking uses [head_tracking.rs](../windows/daemon/src/head_tracking.rs).
A recognized device descriptor selects the native path described below. Without
one, the firmware fallback sends field 1 sequence and field 8 ServiceSettings:
field 1 service, field 2 value `2`, field 3 five bytes `01 period_us_LE32`.
Period 40,000 µs starts reporting; zero stops it. Public firmware major 8+ uses
service `16`, older recognized firmware service `14`. A fallback sample requires
top-level log type (field 2) `1` or `3`, command field `7`, the requested service,
and exactly 58 payload bytes. Signed little-endian 16-bit values at record offsets
28 and 30 become horizontal and vertical graph samples in sensor units.
The native [spatial path](../windows/daemon/src/head_pose.rs) separately uses
timestamped Q15 orientation and gravity reports. The current primary earbud
can be recentered and calibrated for tilt within the sensor session.

The graph and spatial playback share the motion stream. Closing the graph
releases only its own request. Tracking stops or suspends on ear removal,
connection loss or a five-second sample timeout. The fallback publishes at most 25 samples
per second. Service 14's shorter activity records do not count as head movement.

The [native macOS comparison](research/MACOS-CASE-CAPTURE-2026-10-12.md#native-head-tracking-comparison)
uses service 16. Start writes feature report `04 01 00 00 00` (Maximum FIFO
Events = 1), then `01 20 4E 00 00` (interval 20,000). Stop writes FIFO value
10, then interval zero. Reports arrive at about 50 Hz:

| Source | Envelope | Report data |
| --- | --- | --- |
| macOS | Top-level field 3: two-byte service prefix + 56 bytes; log type 5 adds a two-byte trailer after the protobuf | 56 bytes; also seen in a final field-7 report |
| Windows Pro 3 / 9A348 | 60-byte packed field: two-byte service prefix + 58 bytes; no log-5 trailer | A3063 primary: log type 1; A3064 primary: log type 3 |
| Pro 3 / 9B47, captured on Android | Timed log 5 or 7, one field 3 containing a two-byte service prefix and 56 bytes, then a two-byte trailer | [Receiver estimate](SENSOR-PROTOCOL.md#framing-and-validation) in ms when available. Windows coverage still needs verification. |

NTPods accepts these forms after matching the announced `devmotion6` HID layout.
It separates the service prefix and any recognized trailer before reading raw channels at
report offsets 28 and 30. The channels remain uncalibrated. Only that descriptor
uses the 50 Hz/FIFO sequence; other firmware keeps the 25 Hz commands. The FIFO
setting's effect on latency remains unmeasured.

### Heart rate

Heart rate uses [hr.rs](../windows/daemon/src/hr.rs), `aap::hr_stream`, and
`hr_retry_campaign` in [main.rs](../windows/daemon/src/main.rs). The runtime sends
the AACP 1.3 CONNECT/CAPABILITIES sequence for services 0 and 4, enables control
`0x30=1`, then requests 1,000,000 µs intervals on services `84` and `19`. Unlike the
head-tracking writer, `hr_stream` includes top-level field 2=`2` and a seven-bit
sequence. Disabling requests interval zero on both services. Raw PPG packet
builders remain research helpers. See [heart rate](../windows/docs/heart-rate.md)
for driver requirements and storage.

The HR decoder accepts live log types `1`/`3` and bounded nested command
envelopes. Before discovery it accepts services `19`, `20` and `84` only if
the device has neither withdrawn the ID nor assigned it to a different
service. After discovery only the advertised HeartRate ID can supply readings.
If the device withdraws that mapping, wait for a new descriptor.
An accepted record is exactly 18 bytes. Byte 1 is BPM (30–220), byte 2 is
confidence (at least `0x80`), and bytes 15–17 must match
one of `10 00 00`, `10 00 80`, `20 00 00`, `20 80 00`, `20 02 80`, `20 82 80`.
Byte 3 is an observed counter. Only byte 1 supplies BPM. Startup ACKs do
not count as readings. The runtime waits up to 12 seconds per attempt.
After four unsuccessful attempts it disables monitoring and requests zero
intervals on both services. A displayed reading expires after ten seconds
without a new sample. The filters do not establish measurement accuracy.

The [Pro 3/9A348 descriptor capture](research/MACOS-CASE-CAPTURE-2026-10-12.md#sensor-descriptions)
identifies services 14=`activity`, 16=`devmotion6`, 18=`SPL0`, 19=`HostLibHID`
and 20=`HeartRate` from device-supplied dictionaries. This firmware differs
from fixed service labels in the community dissector. Its HeartRate HID
descriptor confirms the 18-byte report and BPM at byte 1; the confidence and
status interpretations above still depend on observed records. The [version 1 power layout](research/WINDOWS-AIRPODS-CONTROL-EVIDENCE.md#spl0-acquisition-and-interpretation)
comes from a separate 9B47 comparison. NTPods recognizes the captured
`devmotion6`, `HeartRate` and `SPL0` dictionary/layout pairs to discover report
service IDs; heart-rate activation still uses the separately tested IDs 84/19.
SPL0 recognition does not start a stream or expose a sound-level reading.

Descriptor restarts or mapping changes clear partial sensor data and queue
recovery of user-enabled streams on the existing channel. Disabled sensors stay
disabled. NTPods retires changed motion addresses without writing to them; a
withdrawn mapping waits for a new descriptor. Firmware fallback applies only when
no native mapping has been discovered. The sensor worker sends queued refreshes under the control
locks; newer mappings replace queued older ones. Heart-rate refreshes retain the
user's request generation and cannot restart an active enable campaign from its
own descriptor announcements.

The Tahoe SPL0 experiment confirmed a feature setting without receiving live
samples. Native Windows delivery remains unverified.

## ATT settings

The [ATT reader](../windows/daemon/src/att_settings.rs) discovers characteristics
by UUID in service `7798082B-B7B7-45A6-9933-563492EFE04E`. Handles can change.
A characteristic advertising Write uses a Write Request (`12`) and requires
the exact reply `13`. Write Without Response alone uses a Write Command
(`52`). Read-only characteristics stay read-only. Read back the value after a
write. An ambiguous timeout invalidates the ATT session because later replies
may lack handles. The driver expects complete values in one response.

| Characteristic | Value |
| --- | --- |
| [Loud Sound Reduction](../windows/daemon/src/hearing.rs) `A48FEC08-3921-43DB-82AA-AFBCE8EBB4FB` | One byte, `00` off or `01` on |
| [Custom Transparency](../windows/daemon/src/transparency.rs) `D5621CC1-F7AB-45DB-9403-9EAF744D5390` | 104 bytes starting with a float32 enable flag |
| [Hearing settings](../windows/daemon/src/hearing.rs) `A4120005-95C5-4D6F-9098-0F0B41457E0A` | 104 bytes starting with the V2 header |

Loud Sound Reduction checks the original value again before a change. It
writes at most once, then reads up to five times at 75 ms intervals. On
Pro 3 / 9A348 the declaration advertises Read and Write Without Response.
A successful write on hardware still needs verification. Over USB the
[worker](../windows/daemon/src/dongle_health.rs) requires Pro 2 or Pro 3.
It checks the pair token, connection and model, then discovers the
characteristic and verifies the result under one settings lease.

The two 104-byte layouts share offsets. Their gain conversions and curve
meanings differ. Body values are little-endian float32.

| Byte offsets, left / right | Custom Transparency | Hearing settings |
| --- | --- | --- |
| 0–3 | Enabled, 0 or 1 | V2 header |
| 4 / 52 | Eight curve values per ear | Eight thresholds per ear |
| 36 / 84 | Amplification | Amplification |
| 40 / 88 | Tone | Tone |
| 44 / 92 | Conversation Boost | Conversation Boost |
| 48 / 96 | Ambient-noise reduction | Ambient-noise reduction |
| 100 | Own voice | Own voice |

The [host identity guide](BLUETOOTH-HOST-IDENTITY.md) covers installation and
restoration. An ATT `0x0E` error alone cannot identify its cause. See
[declarations and paired captures](research/WINDOWS-AIRPODS-CONTROL-EVIDENCE.md#hearing-settings-and-host-identity)
for firmware and platform limits.

### Custom Transparency

Both Direct Bluetooth and the [USB worker](../windows/daemon/src/dongle_health.rs)
support Custom Transparency on models with that capability. The editor starts
from a confirmed value for this session. The caller's `expected` record must
match current settings and a fresh ATT read. Preserve both eight-band curves,
untouched fields and signed zero. Readback must match all 104 bytes. Retry
only a read still showing the original record, up to four times at 75 ms
intervals. Other mismatches and invalid replies fail immediately.

Amplification accepts −1 to 2, tone −1 to 1, Conversation Boost 0 or 1,
ambient-noise reduction and own voice 0 to 1. On hearing-capable models
both Hearing Aid and Media Assist must report Off before Custom Transparency
can be enabled. Opening the page never writes a setting. The older 100-byte
layout remains unsupported.

The native five-slider editor combines the two amplification values differently
from a constant-average pan. In iOS 27.0.1 PersonalAudio, UUID
`FC2D1EB8-2D5F-3C86-AC56-E49F730A76DD`,
`transparencySettingsv4ForAddress:` (`0x2949106D8`) converts normalized host
preferences to amplification `a` and balance `b`, each in `[-1, 1]`:

```text
left  = clamp(a - min(b, 0), -1, 2)
right = clamp(a + max(b, 0), -1, 2)
```

The calculation is at `0x294910858–0x29491086C`; the clamps and float32 stores
at offsets 36/84 are at `0x29491093C–0x294910958`. Captured native positive
Balance movement changed only the right gain; Amplification changed both by
the same amount. For records representable by these controls,
`a = min(left, right)` and `b = right - left`. Preserve other valid per-ear
records without silently forcing them into the combined sliders' range.
These are normalized configuration values, not a calibration in decibels.

### Hearing Aid and Media Assist

Hearing Aid uses control `0x2C`: its first value byte is enrollment and its
second is enabled (`1`/`2`). Mode changes preserve enrollment. Control `0x33`
is the shared gate: on while Hearing Aid or Media Assist is on. Disabling one
must preserve the other. Hearing Aid enable selects Transparency; Media Assist
keeps the current listening mode. These controls remain outside the generic
setting allowlist. On Pro 3, the complete `09/2C` value `02 00 00 00` is a
recognized unenrolled, inactive state. No other enrollment value permits
an unset enabled byte.

The hearing settings record accepts `02 00 60 00`, `02 00 64 00`,
`02 02 60 00` or `02 02 64 00`. Only the `02 02` forms qualify for editing
an existing fitting. Writes use `02 02 64 00`. Keep the provisioned profile
and every untouched body byte. The [Apple enrollment path](research/WINDOWS-AIRPODS-CONTROL-EVIDENCE.md#apple-audiogram-and-enrollment-paths)
does not establish fresh enrollment on Windows.

The eight audiogram slots are 250, 500, 1000, 2000, 3000, 4000, 6000 and
8000 Hz, in that order. iOS 27.0.1 (24A446)'s native
`HMHealthKitUtilities.frequencyBins` independently confirms this mapping.

A mode change never writes `A4120005` or subscribes to notifications.
An enable reads the enrolled fitting, checks that Custom Transparency is
inactive and verifies the unchanged fitting afterward. Disable remains
available during recording and after read failure. A successful Hearing Aid
request can stay visible and reversible before a device report arrives.
A pending or sent request never authorizes a fitting edit. Use current
mode reports for confirmation. No dedicated mode query is known. A failed
enable can request a same-session disable. Keep the recovery action available
until the device reports Off. A reconnect discards the old command template.

The native worker schedules a hearing read on connection. The same validated
value supplies the editor and the legacy Audiogram source. A fitting edit
needs an editable read from this connection, both eight-band curves,
confirmed Hearing Aid On and a Media Assist report. The USB worker also
requires an enrolled, active fitting and preserves the current modes.
Changing an audiogram does not change the [PME curves](#pme-record-aacp-0x53).

A write compares the editor's baseline with the latest settings and a fresh
read. Readback must have a fitted header and match the 100-byte target body.
An unchanged original body allows up to four more reads at 75 ms intervals.
Never repeat the write. A switch-only Conversation Boost edit can preserve a
stem gain adjustment by patching just the two Boost flags in a fresh fitting
with unchanged thresholds. If only those flags remain unchanged after five
valid reads, the native editor can keep the requested switch state separate
from the reported fitting. A malformed read cannot establish that state.

Control `09/2F` requires a current scalar `1` or `2`, the selected device,
enrollment, confirmed Hearing Aid and shared gate On, an idle microphone and
no conflicting hearing adjustment. A silent write stays requested until a
fresh report or session reset. The USB route in this edition does not send
this control. The extended USB settings snapshot can report `09/37` on
Pro 3. The [USB reader](../windows/daemon/src/dongle_features.rs) asks for
`[2, 1]` first and falls back to `[2]` only when the board explicitly rejects
the extended selector. The legacy response omits both settings.

The fitting editor starts from confirmed per-ear values. Scalar edits retain both
audiograms and untouched per-ear controls, including noise reduction and own
voice. Only **Apply audiogram** submits threshold changes. Tuning gestures use
the reported thresholds, with a 150 ms UI coalescing interval and one transaction
in flight. A Conversation Boost reversal goes first, even if the device never
echoed the previous switch position. The editor sends the latest queued tuning
against the full profile returned by that transaction. Failure, a conflicting
report or a change of connection owner discards the queued edit.
The 150 ms interval is a UI choice. Empty or
incomplete curves are rejected. Amplification accepts
−1.5–1.5, tone −1–1, thresholds 0–90 dB HL, and noise reduction and own voice 0–1.
The amplification slider uses `A = 2a - 1` for normalized position `a`; signed
balance `B` produces left gain `A - B/2` and right gain `A + B/2`. This matches
Apple's [gain conversion](https://github.com/EthanArbuckle/iPhone18-3_26.1_23B85_Restore/blob/90aa0cfe59d9682b4265e1354c8b19ec3c7823ab/System/Library/PrivateFrameworks/HearingModeService_Private.framework/HearingModeService_Private/HMDeviceManager.mm#L1904-L1938),
also corroborated by Tahoe 25G241 and iOS 27.0.1 (24A446)'s native writers. Existing gains
remain unchanged until a gain slider is edited. Tone and Conversation Boost
apply to both ears; untouched asymmetric values remain intact.

### Hearing-test mode

The normal app rejects `ProbeHearingTestMode`. A research build checked a
silent `0 → 1 → 0` cycle on Pro 3 / 9A348. It established neither acoustic
calibration nor an end-to-end hearing test. See the [experiment and limits](research/WINDOWS-AIRPODS-CONTROL-EVIDENCE.md#hearing-test-mode).

Keep `NTPODS_GATT_PROBE` unset for normal operation and baseline captures.
The [active diagnostic](../windows/daemon/src/gatt.rs) can enable hearing
assistance, write seven fixed subscriptions and collect raw replies. It
blocks normal reception for about 15 seconds and does not restore prior
settings or subscriptions. Treat its output as private.

### Diagnostic and dosimetry records

These records belong to service `7798082B-B7B7-45A6-9933-563492EFE04E`.
On Pro 2 and Pro 3, NTPods reads saved results automatically for the
**Hardware checks** card. While the microphone is idle, the reader discovers
`A4120002` by UUID and reads its handle. This operation sends no test, clock,
subscription or hearing-mode writes. Replaced-session
results are discarded. Measurement and first-use dates remain device times,
separate from the time NTPods read them.

The separate metadata reader retrieves the raw test-mode byte, dosimetry
sensitivity and 17-point volume curve in one bounded discovery. Missing
characteristics remain unavailable. Malformed lengths and non-finite floats
reject the bundle. The reader does
not write test mode or tone information, or convert the raw values into SPL.

**Run in-case check** is restricted to the verified Pro 3 / 9A348 combination.
It requires explicit confirmation, a recent report of both buds in the case,
and idle playback and microphone use. After a fresh baseline read, it sends
`31` once to the discovered write-request characteristic. A lost reply does
not cause another write. The app asks the user to close the case, let any sweeps
finish, then reopen it. It waits up to two minutes across same-pair reconnects
and compares each ear's nonzero measurement timestamp with its own baseline.
Both timestamps must change before it reports new results; an aborted
measurement also counts as new data, not a health pass. **Stop waiting** ends
host observation; no firmware cancellation command is established. This app
flow remains unverified on hardware.

The offline decoder also reads saved 71-byte records without connecting:

```powershell
cargo run --locked --manifest-path windows/daemon/Cargo.toml --example decode_hearing_diagnostics -- record.bin 2027
```

The optional final argument is the hexadecimal product ID. Without it, component
flags remain uninterpreted. The formats below come from captured traffic and pinned Apple-framework decompilations;
they are not a published protocol specification.

| Characteristic UUID | Value format |
| --- | --- |
| `A4120001-95C5-4D6F-9098-0F0B41457E0A` | Hearing-test mode: `01` enable, `00` disable, `02` heartbeat; separate state readback |
| `A4120002-95C5-4D6F-9098-0F0B41457E0A` | Hardware diagnostic status; observed version 8 is 71 bytes |
| `A4120003-95C5-4D6F-9098-0F0B41457E0A` | Tone information: Float32 frequency, Float32 level, UInt32 side; 12 bytes LE |
| `A4120004-95C5-4D6F-9098-0F0B41457E0A` | On-demand diagnostic request: ASCII `1` (`31`), Write Request |
| `82F6BC0A-1BCA-4873-AFC9-EC5890E3469A` | Dosimetry Sensitivity: one little-endian float32, 4 bytes |
| `D5F96AFA-2F2C-41BB-A7E6-F54ABE6235B4` | Dosimetry Volume Curve: 17 consecutive little-endian float32 values, 68 bytes; no header or count |

The [diagnostic parser](https://github.com/EthanArbuckle/iPhone18-3_26.1_23B85_Restore/blob/90aa0cfe59d9682b4265e1354c8b19ec3c7823ab/System/Library/PrivateFrameworks/HearingModeService.framework/HearingModeService/HMDeviceDiagnosticRecord.mm#L2112-L2235)
identifies the first 41 bytes; the [matching 18.2 reader](https://github.com/EthanArbuckle/iPhone17-1_18.2_22C152_Restore/blob/e26ed4563f78871c59d2d96856756a65d62517e5/System/Library/PrivateFrameworks/HearingModeService.framework/HMDeviceDiagnosticRecord.m#L1726-L1765)
confirms the packed field widths. Offsets are relative to the characteristic value:

| Offset | Field |
| --- | --- |
| 0 | Version byte |
| 1 / 9 | Left/right last diagnostic measurement time, uint64 LE Unix seconds |
| 17 / 21 | Left/right diagnostic result words, uint32 LE |
| 25–32 | ANC-loss score structure; individual score units remain unresolved |
| 33 / 37 | Left/right first-use time, uint32 LE Unix seconds |
| 41–70 | Opaque version-8 tail |

Read-only inspection of Tahoe 25G241's `HMDeviceDiagnosticRecord` confirms these
enum names and model gates:

| Raw value | General status, bits 0–2 | Measurement status, bits 3–5 |
| --- | --- | --- |
| 0 | `Pass` | `SuccessHarmonic` |
| 1 | `Fail` | `SuccessNonHarmonic` |
| 2 | `NoDataOutOfFactoryLessThanAYear` | `LidOpenAbort` |
| 3 | `NoUTPConnection` | `MotionAbort` |
| 4 | `NoDataOutOfFactoryMoreThanAYear` | `TempAbort` |
| 5 | Unmapped | `NoiseAbort` |
| 6 | Unmapped | `SystemAbort` |
| 7 | Unmapped | `NoStatus` |

Component flags cover distortion, frequency accuracy, speaker, vents and
microphones. Their raw `0`/`1` labels are `Pass`/`Fail`. NTPods exposes them only
for measurement status `0` or `1`, a nonzero measurement timestamp, and product
IDs `0x2014`, `0x2024` or Pro 3 `0x2027`. The same products pass Apple's
occlusion-support gate, but an occlusion assessment also needs accumulated
fault history and indication state. A cached failure flag does not establish a
current hardware fault. Device-clock alignment remains uncertain, so NTPods
preserves the reported seconds without applying timezone or age corrections.
A zero timestamp cannot produce a completed-check label.

The [diagnostic evidence](research/WINDOWS-AIRPODS-CONTROL-EVIDENCE.md#diagnostic-interpretation)
covers the request, Apple parser, product-specific ANC scores and unknown
tail. Keep the saved diagnostic date distinct from a Hearing Test date.

## PME record: AACP 0x53

NTPods retains complete subtype-2 reports for the Media Assist switch. It is separate from ATT hearing
settings and opcode `0x63` EQ. The [version-2 Apple writer](https://github.com/EthanArbuckle/iPhone18-3_26.1_23B85_Restore/blob/90aa0cfe59d9682b4265e1354c8b19ec3c7823ab/System/Library/PrivateFrameworks/HearingModeService_Private.framework/HearingModeService_Private/HMDeviceManager.mm#L1046)
builds a 132-byte body after `04 00 04 00 53 00 84 00`:

| Body offset | Full packet offset | Field |
| --- | --- | --- |
| 0 | 8 | Version `2` |
| 1 | 9 | Enroll PME Voice in host commands; received `00` remains unresolved |
| 2 | 10 | Enable PME Voice; Headphone Accommodations **Phone** switch |
| 3 | 11 | Enable PME Media; Headphone Accommodations **Media** switch |
| 4 | 12 | Voice left: eight float32 LE values |
| 36 | 44 | Media left: eight float32 LE values |
| 68 | 76 | Voice right: eight float32 LE values |
| 100 | 108 | Media right: eight float32 LE values |

The writer uses `01` for enabled/enrolled and `02` for disabled. A zero input
configuration field preserves its existing byte; this does not establish a
meaning for received wire value `00`. Media Assist changes only the voice/media
enable bytes, using both on as Apple's initial enrollment default and both off when
disabled. Enrollment and all curve bytes are preserved; missing profiles are
never synthesized. The aggregate state requires `0x33` on and either enable
flag on. Apple's [configuration policy](https://github.com/EthanArbuckle/iPhone18-3_26.1_23B85_Restore/blob/90aa0cfe59d9682b4265e1354c8b19ec3c7823ab/System/Library/PrivateFrameworks/HearingModeService.framework/HearingModeService/HMDeviceConfigurations.mm#L1354-L1425)
keeps that shared gate on while either hearing mode needs it.

### Headphone Accommodations

Keep received enrollment zero opaque. A legacy plan requires complete current
`2C`/`33` Off reports and a received enrollment of `00` or `02`, constructs a
separate command with byte 9 set to `02`, and expects the original received
byte exactly after the edit. Every other header, destination and curve byte
must match the intended complete report. Do not ignore enrollment, convert the
saved received snapshot, accept clinical enrollment `01` as legacy, or infer
clinical Off from missing reports. No-change and restoration use reported
settings rather than the command-only header difference.

A successful PME send stays Sent until a fresh, matching report arrives.
A later local edit composes against the requested target without changing
received bytes or advancing the device revision. A different owner or a
conflicting report retires the request. Editing does not automatically
reconnect the device. A separate settings refresh can interrupt playback.

The Headphone Accommodations editor retains the newest live edit through
identical polls. Its own completed transaction rebases any queued successor;
a conflicting received revision or failed transaction replaces the draft,
including when changed custom curves still project to an unnamed preset.
Read-only controls display received flags and tuning directly. Remembered
Phone/Media choices apply only to writable editing with the master Off; they
do not replace actual read-only flags. Backend session/revision checks still
reject stale writes independently of this display behavior.

The [Tahoe capture](research/MACOS-ACCOMMODATIONS-CAPTURE-2026-10-24.md) verified all three discrete Optimization levels
(Slight, Moderate, Strong) for Balanced Tone, Vocal Range and Brightness.
Each preset produces separate speech/media arrays for both ears. All nine
captured 128-byte blocks match the corresponding private PersonalAudio preset
resources from iOS 27.0.1 (24A446); shape IDs are 1, 2 and 3 respectively.
The resource band keys are 250, 500, 1000, 2000, 3000, 4000, 6000 and 10000 Hz.
They are tuning inputs, not a newly measured audiogram. Keep these blocks
separate from the clinical AHPS thresholds, whose last slot is 8000 Hz.
For every stock preset, native Custom Transparency write targets also contain
the PME voice-left bytes at ATT offsets 4–35 and voice-right bytes at 52–83.
Only five presets have matching native ATT reads. All four PME arrays within
each stock preset are identical; this does not establish that mapping for
personal curves. A named-preset implementation must coordinate both records,
preserve all other Transparency bytes and verify a full ATT readback. An AACP
send alone neither completes the preset nor confirms its PME record.
See [the native capture findings](research/MACOS-ACCOMMODATIONS-CAPTURE-2026-10-24.md)
for packet references, the listening setup and remaining implementation checks.

Legacy Audiogram uses an explicitly selected, complete enrolled stored-AHPS
profile as its source, without changing that clinical record. Apply the native
legacy normalizer rather than the clinical per-ear bridge: compare double PTAs
at 500/1000/2000/4000 Hz, average ears below a difference of 15, otherwise choose
the lower-PTA ear. Target 10000 Hz uses the 8000 Hz upper endpoint. The native
zero-sentinel pass replaces exact-zero interior targets with that endpoint;
250 Hz zero remains zero. The final float32 common curve repeats in all four
PME slots; both CT arrays use the same curve clamped to `[0,80]`, preserving
every other CT byte. See the [normalizer and source limits](research/MACOS-ACCOMMODATIONS-CAPTURE-2026-10-24.md#audiogram-from-an-explicitly-selected-stored-profile).

NTPods requires a current-session enrolled-profile read for
Audiogram availability, the full strict AHPS validation, independent clinical
Off reports and session ownership. An absent availability field from an older
backend or a missing source keeps the choice disabled. All 104 source bytes
must match before and after the transaction. Exact CT readback preserves all 40
unrelated bytes and verifies the ATT update; if PME is silent, the overall edit
remains Sent rather than Confirmed. This choice neither writes AHPS nor imports
HealthKit data. It has no fourth stock tuning ID or Optimization level. Unknown
curves remain unnamed; only a validated source and its derived target identify
Audiogram. Missing profiles must not become zero curves.

Subtype 1 (`01 01` or `01 02`) is a separate Apple audio-route property.
NTPods does not send it. The [platform comparison](research/WINDOWS-AIRPODS-CONTROL-EVIDENCE.md#headphone-accommodations-and-media-assist)
distinguishes confirmed storage from audible changes and host processing.

## Evidence and comparison gaps

See [hardware validation](WINDOWS-VALIDATION.md) for tested models, firmware
and limits. The [capture procedure](research/MACOS-PROTOCOL-CAPTURE.md) describes how
to compare control traffic with a known action. Keep unidentified fields raw.

## Regression entry points

The daemon tests sit beside the [AACP parser](../windows/daemon/src/aap.rs),
[pending settings](../windows/daemon/src/device_settings.rs),
[BLE battery decoder](../windows/daemon/src/battery_ble.rs),
[motion tracker](../windows/daemon/src/head_tracking.rs),
[hearing transactions](../windows/daemon/src/hearing.rs) and
[diagnostics decoder](../windows/daemon/src/hearing_diagnostics.rs).
[DeviceSettings tests](../windows/tests/DeviceSettings) cover model gates and
presentation. Follow the [Windows test guide](../windows/tests/README.md)
for the commands.
