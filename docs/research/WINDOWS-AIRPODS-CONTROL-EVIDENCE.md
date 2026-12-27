# Windows control protocol evidence

Use the [Windows control guide](../WINDOWS-AIRPODS-CONTROL-PROTOCOL.md)
for supported operations, validation and confirmation rules. These observations
describe saved captures and specific Apple binaries. An Apple sender or a
successful local write alone cannot establish support on another host, model
or firmware. Keep raw traffic and personal hearing records private.

## Smart Routing

The iOS 27.0.1 (24A446) Bluetooth service names the `0x0E` activity values
0 stopped, 1 SCO and 2 A2DP. On Pro 3 build 9B47 the field can combine six
bits. Keep mixed reports separate. A short alert and a music track can both
use A2DP. A response to `0x0D` can carry the requester's address at idle
without granting ownership. Treat `0x2B` as Bluetooth event history and
`0x52` as multimodal context. Neither supplies a verified notification flag.

The iOS service also sends Smart Routing information via `0x44`. Its body
starts with a little-endian 16-bit byte count followed by a little-endian
16-bit tag included in that count. The 9B47 handler at `rkof+e3ba0` checks
the following sizes. Byte positions are relative to the tag.

| Tag | Body bytes | Observed handling |
| --- | ---: | --- |
| 1 | 3 | Byte 2 goes to the peer record at offset `0x81` |
| 2 | 4 | Byte 2 goes to `0x80` and byte 3 to `0x81` |
| 3 | 14 | Four bytes and two 32-bit words passed to `ce3d8` |
| 4, 5 | 3 | Separate one-byte handlers |

In one proximity advertising path, `f6d22` and `f6db2` read the two
peer records and `f6e3e` packs their low nibbles into byte 10 of the
16-byte proximity block. Mirrored state can replace this byte. NTPods
reports changes only on existing matched Pro 3 9B47 scans. Slot order
does not identify the PC. These diagnostics cannot trigger a handoff.

Saved Tahoe logs give examples of local scores 100 (idle), 201 (Settings)
and 301 (WebKit). The captured `02 00 03 08` body accompanied disabled
Smart Routing. No conversion between these scores and the two bytes has
been verified. NTPods never writes speculative scores.

## Host clock and diagnostic dates

The [host clock](../WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#captured-host-clock-aacp-0x1b)
uses a 16-byte header and `N` text bytes. Apple's sender uses `gettimeofday` and
formats the same whole second as RFC3339 text in the host's local time zone.
An offset such as `+02:00` belongs to that text representation; it is not added
to the numeric seconds. A separate periodic sender supplies no text (`N = 0`,
16 bytes). Preserve both forms when present. The pinned [Wireshark decoder](https://github.com/pabloaul/apple-wireshark/blob/2e9822247195fad2f79c729010308c33a29546ea/plugins/aacp/aacp_parse_message.lua#L150-L159)
displays the fractional field as nanoseconds, so its displayed fraction is
1,000 times too small. Decode that field as microseconds.

This is calendar time, separate from audio sample timestamps. The inspected sender
checks local submission status, with no identified clock-specific acknowledgment
or device-clock readback.

Pro 3 / 9A348 in-case comparisons sent current numeric UTC with equivalent
RFC3339 text, then requested a self-check through `A4120004`. With `+02:00`
text, one ear's new measurement date was 7,223 seconds after the clock send;
with `+00:00` text it was 29 seconds after. Both followed audible case sweeps;
cached dates stayed unchanged immediately after the messages. This strongly
supports a formatted-time offset affecting new diagnostic dates. The receiver
implementation is unverified, and neither run established a new successful
measurement in the other ear. Keep raw dates; do not apply a blanket correction
or infer a completed check from an ATT acknowledgment.

## Stem actions and call handling

The cached macOS Tahoe `25G241` sender establishes `1 = Siri/Assistant` and
`5 = NoiseManagement`. Its enum table at `0x100AA90F0` maps those indices to
CFStrings `0x100AD5EE8` and `0x100AD5F68`. The hold sender packs `left << 8 | right`
and passes that value unchanged to the generic control `0x16` setter at
`0x10008EE7C`; there is no action-value remapping. For example, left Noise
Control/right Assistant sends `01 05 00 00`, while the reverse sends
`05 01 00 00`. The binary SHA-256 is
`93f3afbf2bb7d84855ae1f2b24c9a222250f33c2808a7b80094bae15c0f62f65`.
These assignments come from the sender. Audible behavior needs a separate check.

All 16 hold-action and 32 cycle-mask packets in the 45 saved Tahoe captures are
host-to-AirPods writes. The initialization capture
`20261015T184734Z-91b4ace1` has outgoing `0x16` at frame 4158 and `0x1A` at
4169/4488, alongside genuine incoming reports for other controls. No marked stem
configuration change was recorded. In the pinned `25G241` binary, receive
dispatcher `0x1002A1DD0` handles `0x16` at `0x1002A2284`, but routes `0x1A` to
Unsupported control type at `0x1002A269C`. Its cycle getter `0x1004B9BAE` reads
the host cache at device offset `0x334`; it does not request a Bluetooth value.
Neither these captures nor that getter establishes cycle-mask readback.

On Pro 3 A3063 / 9A348, LibrePods Pixel89 with Android 17 (SDK 37) and the
stock Phone app reported legacy `00 03`. Double press ended a call. Single
press left mute unchanged, even after manual mute and unmute. The two-minute
application log contained Call Management and no Software Mute (`0x27`)
report. Only a complete HFP capture could identify the underlying request.

The pinned
[Android 17 HFP implementation](https://android.googlesource.com/platform/packages/modules/Bluetooth/+/c77db469de80f86660bc053bec4dee0c5d4b947c/android/app/src/com/android/bluetooth/hfp/HeadsetStateMachine.java#1974)
maps microphone gain zero to mute and nonzero to unmute. That source alone does
not establish which request these AirPods sent or the Pixel's shipped behavior.
Apple's [WWDC23 session 10233](https://developer.apple.com/videos/play/wwdc2023/10233/)
also distinguishes host handling: iOS mutes uplink and informs the calling app;
macOS requires the app to mute its input. Storing the preference is not a mute
implementation. NTPods does not integrate these gestures with Windows calling
apps, and ordinary playback mute and HQ microphone recording are separate paths.

## Case sound and bonding

Apple's supported [Find My setup](https://support.apple.com/en-lamr/guide/airpods/dev8e8b93d71/web)
requires initial pairing with an iPhone or iPad signed in to the Apple Account;
the enrolled pair can then appear and play sounds in Find My on a same-account
Mac. Mac-only enrollment is unproven. NTPods implements local signal finding;
Apple-account enrollment, cloud location, case ringing and UWB navigation remain
unimplemented.

The pinned [apple-wireshark decoder](https://github.com/pabloaul/apple-wireshark/tree/2e9822247195fad2f79c729010308c33a29546ea/plugins/cldurian)
labels its ClDurian command table `airtag_tasks`. Magnet's `0x91` dispatch and
AirTag sound entries do not establish AirPods sound commands. AirPods-specific
captures must verify the transport, authentication and target before adding a
case-ringing writer.

### DULT

On a Pro 3 case (Apple PnP `2029`, Windows 11 / AX200), an unpaired DULT
connection accepted Start `00 03`, then Stop `01 03` after two seconds.
A second experiment used iOS Short Start `1A 03` with the same Stop on
PnP `01/004C/2029/0001` and Pro 3 / 9A348. The iOS `trackingShort` context
adds no payload byte. Both experiments verified ATT success and notification
restoration. Only Stop produced a typed response with status zero. Neither
produced a Start response, a Sound Completed event or audible output.
These observations cannot establish sound authorization or a Find My
registration prerequisite.

### Hawkeye

The iOS 27.0.1 (24A446) Hawkeye configuration writer uses `01 00 02` for Start
and `01 01 02` for Stop on service `FD44`, characteristic
`4F860002-943B-49EF-BED4-2F730304427A`. These are three-byte values: prefix `01`
and a uint16 LE opcode. They are distinct from the two-byte DULT commands above.
Its configuration response is seven bytes: `01 0B 02`, acknowledged opcode
uint16 LE, then status uint16 LE; `01 0D 02` is a separate completion event.
The native non-owner characteristic is `4F860003-943B-49EF-BED4-2F730304427A`,
with `01 00 03` / `01 01 03` sound values. These native layouts do not prove
that the tested case accepts either sound route.

On the user-identified Pro 3 case, Apple PnP `2029`, Windows 11 / AX200,
indication subscription before BLE pairing failed with ATT `0x05`
(Insufficient Authentication); no sound command was sent in that check.
Retaining the same connection through ordinary ConfirmOnly pairing allowed
encryption, subscription and both configuration sound writes. The BTHPORT trace
confirmed Encryption Change success with encryption enabled, ATT success for
Start/Stop, and notification-setting restoration. No protocol acknowledgment
or completion was decoded, and the listener heard no sound. A separate API-level
repeat after the pairing light stopped also produced no sound; that repeat
has no HCI capture.

A fresh bonded reconnect failed before GATT discovery. HCI Encryption Change
returned status `0x13` with encryption disabled, followed by disconnection
without an ATT exchange. This localizes the failure to connection/encryption
setup; it does not identify a missing key or establish a Find My registration
requirement. The retained-session trace references are records 1131
(encryption), 1262/1264 (Start), 1298/1302 (Stop), and 1365–1373 (restoration);
the separate reconnect uses records 194–198. Raw traces remain private.

The native Hawkeye hello path includes a separated-key latch, opcode `0x0206`.
Its activation and firmware requirements remain unresolved. Posh/DULT discovery
has a separate subscription path and does not run that Hawkeye latch; finding
both services does not establish a shared initialization recipe. The inspected
iOS `ClassicPlaySoundPayload.case` path uses Find My server/push handling and
does not establish a local AACP case-sound command. NTPods implements none of
these initialization or sound writers. The next prerequisite is a verified
initialization/authorization sequence and a working Start, Stop and completion
exchange on the identified case.

The native source is AccessoryInteraction UUID
`A7BDB20B-24BB-31B5-8C52-C204DE92D00D`; `startSoundHawkeyeTask` at `0x236a72d68`
and `sendHelloSequenceWithConfiguration:` at `0x236ac06a0` identify the separate
sound and initialization boundaries.

## SPL0 acquisition and interpretation

An [active SPL0 probe](MACOS-CASE-CAPTURE-2026-10-12.md#active-spl0-probes)
read and wrote feature report 1 through Tahoe's native IOHID API. The device
returned five bytes despite its 13-byte feature capacity. Feature reads use
top-level field 10 with nested service/type/report-ID fields 1/2/3; field 11
returns the service in field 1 and report bytes in field 3. Writing
`01 40 42 0F 00` through field 8 was acknowledged and read back unchanged,
but produced no samples during a 12-second listening window with both buds
worn. Restoring `01 00 00 00 00` was confirmed. This setting alone did not
start SPL0. Additional enable conditions, configuration and firmware support
remain unresolved.

The iOS 27.0.1 / 24A446 HearingTest consumer matches SPL0's vendor collection
`0xFF00:0x60` and 57-byte input report 1. It reads eight little-endian Float32
values at report offsets 9–40, applies `10 * log10(value)`, then interpolates
adjacent log-power values into 16 bands. Only eight powers are measured.

The LibrePods Android `SplNoise` parser and `docs/protocol/hearing.md` describe
the Pro 3 / 9B47 version 1 layout. Offsets start at the report ID.

| Offset | Field |
| --- | --- |
| 0, 1, 3, 5 | Report ID 1, uint16 LE version 1, uint16 LE sequence, `00 00 2C 00` |
| 9–40 | Eight positive, finite little-endian float32 powers |
| 41 | Auditory estimate, already logarithmic |
| 45 / 49 | Instantaneous / stationary levels, already logarithmic |
| 53–56 | Uninterpreted |

Apply the log conversion only to powers. Keep them separate from the
eight audiogram thresholds. Windows matches the 57-byte descriptor but has
no verified live acquisition or calibrated ambient noise meter.

## Hearing settings and host identity

For Loud Sound Reduction the Pro 3 / 9A348 declaration in
`20261024T150956Z-00aee364`, frame 1424, identifies UUID
`A48FEC08-3921-43DB-82AA-AFBCE8EBB4FB` with properties `0x06` (Read and
Write Without Response). The captured handle `0x001B` is connection-specific.
The declaration alone cannot confirm a successful write.

Two [public listening-mode captures](https://github.com/BorgoGustavo/airpods-ctl/tree/b42f4e8a944d39fdd9fa25533ae262bf647ddb3b/docs/captures)
(`control-center-mode-changes.pklg` and `mode-transitions-2026-05-28.pklg`,
author-reported Pro 2 / 8B39) contain six ATT reads of handle `0x0018` after
mode changes. All six return identical 104-byte values with nonzero eight-band
curves matching [Custom Transparency](../WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#custom-transparency).
The files omit UUID discovery, so they do not
establish the characteristic identity or a fitted hearing profile by themselves.
The request/response traffic is not motion telemetry and gives no evidence
that mode changes alter these settings. The preservation regression uses
distinct synthetic left/right curves, including signed zero, to check that
editing another control leaves all curve and own-voice bytes unchanged. A
separate regression restores a changed full record to its exact original bytes.

Pro 3 / 9A348 captures from Tahoe 26.7.1 (25G241) on AX200 contain successful
104-byte reads of Custom Transparency and hearing settings. The four unenrolled
hearing values have identical zero per-ear curves. These captures contain no
hearing-settings writes. The pairing trace establishes:

- Encryption completed before ATT opened on BR/EDR PSM `0x001F`.
- Tahoe subscribed before reading each characteristic.
- Both requests and the hearing response preceded AACP Connect.
- Both reads succeeded before the buds' `0x2C`/`0x33` reports, without either
  hearing-enable control from the host.

The four unenrolled hearing reads across connection, case and wearing captures
return header `02 00 60 00`. After iPhone Hearing Test setup, Pro 3 / 9A348
returned `02 02 60 00` with nonzero per-ear curves while Hearing Aid and Media
Assist were off. The value persisted through a Windows control refresh.

Apple's iOS 26.1 [writer](https://github.com/EthanArbuckle/iPhone18-3_26.1_23B85_Restore/blob/90aa0cfe59d9682b4265e1354c8b19ec3c7823ab/System/Library/PrivateFrameworks/HearingModeService_Private.framework/HearingModeService_Private/HMDeviceManager.mm#L1630-L1652)
builds a 104-byte V2 record. Its [prefix serializer](https://github.com/EthanArbuckle/iPhone18-3_26.1_23B85_Restore/blob/90aa0cfe59d9682b4265e1354c8b19ec3c7823ab/System/Library/PrivateFrameworks/HearingModeService_Private.framework/HearingModeService_Private/HMDeviceManager.mm#L1755-L1803)
copies the existing prefix, keeps version 2, and sets the next fields to 2 and
100, producing `02 02 64 00`.

The iOS 27.0.1 (24A446) native writer independently retains the 100-byte
prefix and 104-byte V2 record, with own voice at offset 100. Its receiver's
100-byte prefix read does not explain the fitted-read `0x0060` field.

In the Tahoe pairing capture, the buds requested the host's SDP Device ID before the
first successful read; Tahoe replied with Apple vendor `0x004C` and vendor source
`0x0001`. No hearing-enable command preceded that read.
[LibrePods main](https://github.com/librepods-org/librepods/blob/efccc4499b2c1fd2ac243e975ae1f42d8e828ffd/README.md#vendorid-spoofing)
requires Apple Device ID spoofing for these settings, and its
[connection code](https://github.com/librepods-org/librepods/blob/efccc4499b2c1fd2ac243e975ae1f42d8e828ffd/android/app/src/main/java/me/kavishdevar/librepods/services/AirPodsService.kt#L2659)
opens ATT only with `vendor_id_hook` enabled. Direct Bluetooth setup configures Windows'
[Device ID record](https://learn.microsoft.com/en-us/windows-hardware/drivers/bluetooth/bluetooth-host-radio-support#how-to-change-the-device-id-profile-record-published-by-windows);
there is no app toggle.

The [LibrePods maintainer reports identity caching](https://github.com/librepods-org/librepods/issues/558#issuecomment-4360325275).
A reconnect alone may leave the cached identity unchanged. The
[Windows comparison](../BLUETOOTH-HOST-IDENTITY.md#hardware-coverage) records
the tested adapter, restart and ATT outcome. ATT `0x0E` is a generic Unlikely
Error and cannot identify the cause by itself.

Tahoe subscribes before reading, but that sequence does not establish that
subscription is required. The
[GATT specification, section 3.3.3.3](https://www.bluetooth.com/wp-content/uploads/Files/Specification/HTML/Core-62/out/en/host/generic-attribute-profile--gatt-.html)
defines CCCD state per client, shared across ATT bearers and persistent for bonded
devices. Closing a diagnostic socket therefore does not guarantee restoration
of an unknown previous subscription.

For swipe-to-adjust amplification, rithvikvibhu's September 2025
[packet examples](https://gist.github.com/rithvikvibhu/45e24bbe5ade30125f152383daf07016/2bbf210b36c8266d7e52972729f8674ea5ac0f40#swipe-to-control-amplification)
report control `0x2F` with a one-byte value: `1` on, `2` off. The gist does not
identify the tested model or firmware. These examples do not verify swipe behavior on Pro 3 / 9A348.

## Apple audiogram and enrollment paths

The native audiogram importer reads per-ear thresholds in dB HL. It requires
250, 500, 1000, 2000, 4000 and 8000 Hz for both ears. If 3000 Hz is absent, it
averages the 2000/4000 Hz values; if 6000 Hz is absent, it averages 4000/8000 Hz.
Each ear is handled separately, using float32 values and arithmetic. Supplied
3000/6000 Hz thresholds are retained. The input selection prefers the first
available per-ear `clampedSensitivity`, falling back to `sensitivity`; that
property's numerical range has not been traced.

`updateHMSettingsStruct:fromAudiogram:` (`0x2808f6954`) stores these thresholds
directly in the profile. The traced construction/upload chain adds the scalar
adjustments and writes the record to `A4120005`; it does not calculate a filter
bank or compression prescription. The firmware's ambient fitting algorithm
remains unknown. NTPods still requires complete eight-band input and retains
its existing validation bounds.

The iOS native new-audiogram selection path resets normalized amplification,
balance, own voice and tone to 0.5, and beamformer/noise suppression to zero.
That policy applies to selecting a new audiogram; ordinary edits preserve
untouched settings. HearingTest's recovered B698/B788 stimulus-calibration
tables do not establish personal fitting or on-bud DSP coefficients.

The current native enrollment callbacks select an audiogram, request Hearing
Assist enrollment, enable Hearing Aid, then enable the media/voice settings.
They are not a complete fresh-enrollment procedure: earlier prerequisites and
error recovery remain unverified. The writer gets its version from the device
record; with no saved record and version zero, its fallback is V1. NTPods keeps
its provisioned-profile requirement rather than synthesizing a fitted V2 record.

Apple starts AHPS discovery before audiogram selection, subscribing to and
reading the settings, protection and diagnostic characteristics. Its record
decoder stores the received version before checking enrollment state; an
unenrolled V2 record can therefore supply the writer's version. This is a
source-derived path, not a verified fresh-enrollment procedure. The native
decoder's fixed-size copies do not establish safe handling of short records.

HealthKit availability also affects enrollment state. In
`_deviceUpdateRegionStatus:` (`0x2808FDDD8`), a Hearing Assist status change to
3 invokes `_deviceRescindHearingAssist:`. The underlying country, age and other
eligibility requirements remain unresolved; the UI's region analytics alone
do not describe that policy.

The iOS 27.0.1 findings use iPhone19,2 build 24A446, with native framework UUIDs
`43CA5DAE-B9BD-329B-9CA3-590BE7BAA8A6` (HearingModeService_Private),
`D0838E2A-D9A3-3F7F-8059-14BC86742EF6` (HearingModeService), and
`312AF164-11A5-363E-AEC3-523B6D1767C5` (HearingTest).
The enrollment caller is HearingModeUI UUID
`EA6FB41F-1E7B-39A7-80BA-5F20FD4E005E`, `enrollHearingAid` at `0x28096f398`.

## Hearing-test mode

The iOS 27.0.1 / 24A446 HearingTest code writes `01` to enable and `00` to
disable `A4120001-95C5-4D6F-9098-0F0B41457E0A`, using Write Without Response.
It separately reads the characteristic until the expected state appears;
completed writes alone do not prove the mode changed. Sustained operation sends
`02` to the same characteristic every second, followed by a state read.
States 0–4 are distinct native values; only 0/off and 1/enabled are verified
here. Intermediate values have no established labels.

The research-only `ProbeHearingTestMode` command discovers the UUID and write
property, requires an initial off state, then verifies `0 → 1 → 0`. This silent
cycle passed on Pro 3 / 9A348, with Hearing Aid and Media Assist off and playback
and microphone use paused. Playback and normal volume were confirmed afterward.
The command plays no tones and writes no hearing profile. Cancellation still
attempts same-session disable; a timeout or changed connection cannot certify
restoration. The normal build rejects this command.

`A4120003` carries a separate 12-byte Write Without Response record:
Float32 frequency in Hz at offset 0, Float32 original requested dB HL at offset
4 and UInt32 side at offset 8 (1 left, 2 right), all little-endian. The firmware
level is separate from the calibrated dBFS used to generate PCM. Native enable
also blocks host handoff before the mode write and starts its heartbeat only
after state 1. Cleanup stops the heartbeat before the disable write, then
releases handoff blocking. This sustained sequence has not been verified on
Windows. Neither tone metadata nor a successful mode check establishes acoustic
calibration.

The native category-volume request is 0.8125. Under the Bluetooth HAL's
software-volume policy, its 17-point curve maps that knob value to −10 dB;
the separate remote-volume path sends `trunc(127 × knob)`, or 103 for an
unchanged 0.8125. Route/category limits can alter the knob upstream. The active
HearingTest route's gain policy remains unverified, so neither a PCM multiplier
of 0.8125 nor combined local/remote attenuation reproduces calibration by
itself.

## Diagnostic interpretation

The [UUID table](https://github.com/EthanArbuckle/iPhone18-3_26.1_23B85_Restore/blob/90aa0cfe59d9682b4265e1354c8b19ec3c7823ab/System/Library/Frameworks/CoreBluetooth.framework/CoreBluetooth/CBUUID.mm#L523-L528)
names the dosimetry fields. Apple's [audio reader](https://github.com/EthanArbuckle/iPhone18-3_26.1_23B85_Restore/blob/90aa0cfe59d9682b4265e1354c8b19ec3c7823ab/System/Library/Audio/Plug-Ins/HAL/BTAudioHALPlugin.driver/BTHearingHealthObject.mm#L560-L654)
establishes their float layout. The [iOS 18.2 volume-map reader](https://github.com/EthanArbuckle/iPhone17-1_18.2_22C152_Restore/blob/e26ed4563f78871c59d2d96856756a65d62517e5/Library/Audio/Plug-Ins/HAL/VirtualAudio.plugin/VirtualAudio_4.m#L13582-L13688)
pairs the entries with equally spaced points across the audio device's reported
minimum/maximum volume range: 17 entries give 16 intervals. The ATT value does
not encode that range. Reference stimulus and weighting remain unverified;
these are not personal hearing thresholds or enough information for an absolute
SPL meter.

Apple [documents periodic quiet in-case sounds](https://support.apple.com/en-euro/guide/airpods/devd9aac5b42/web)
to help ensure microphone and speaker performance. In a controlled Pro 3 / 9A348
check, an on-demand request coincided with audible case sweeps and a fresh
left-ear diagnostic result. Whether Apple's periodic sounds use the same request,
or change firmware calibration, remains unverified.

Apple's [ANC-score reader](https://github.com/EthanArbuckle/iPhone18-3_26.1_23B85_Restore/blob/90aa0cfe59d9682b4265e1354c8b19ec3c7823ab/System/Library/PrivateFrameworks/HearingModeService.framework/HearingModeService/HMDeviceDiagnosticRecord.mm#L3167-L3202)
assigns bytes `27/28` to full-loss left/right, `29/30` to clean-loss left/right,
and `31/32` to severe-loss left/right. Bytes `25/26`, score units and thresholds
remain unresolved. The offline decoder exposes these raw scores only for
product `0x201B` with a dated, completed measurement; Apple's version gate is
at least 4, while NTPods accepts only the observed version 8. Pro 3 does not
pass this product gate. Result bit 15 is retained without assigning an ANC-loss
name, and the app does not display the scores.

[Later source changes](https://github.com/blacktop/ipsw-diffs/blob/af456047befbab058df4c3d7c7094462ad4753d6/iOS/26_5_23F77_vs_27_0_24A5355q/DYLIBS/System/Library/PrivateFrameworks/HearingModeService.framework/HearingModeService.md#L85-L158)
name mileage, model version, test-start time, attempt hash and pre-check flags;
their offsets and widths in this tail are unverified. Diagnostic times must not
be labelled Hearing Test dates.

Apple's [on-demand request](https://github.com/EthanArbuckle/iPhone18-3_26.1_23B85_Restore/blob/90aa0cfe59d9682b4265e1354c8b19ec3c7823ab/System/Library/PrivateFrameworks/HearingModeService_Private.framework/HearingModeService_Private/HMDeviceAHPSConnectionManager.mm#L1000-L1125)
writes `31` with response. The saved Tahoe pairing capture
`20261012T211811Z-048041f7` confirms handle `0x0028`, request frame 5473 and
ACK frame 5507. Its [completion callback](https://github.com/EthanArbuckle/iPhone18-3_26.1_23B85_Restore/blob/90aa0cfe59d9682b4265e1354c8b19ec3c7823ab/System/Library/PrivateFrameworks/HearingModeService_Private.framework/HearingModeService_Private/HMDeviceAHPSConnectionManager.mm#L805-L861)
confirms the write only. Fresh per-ear diagnostic timestamps/results are needed
to establish a new measurement. The inspected host path does not establish
firmware requirements for lid state, playback or microphone use, or prove that
all internal calibration remains unchanged.

## Headphone Accommodations and Media Assist

Headphone Accommodations is a separate use of this record. On Pro 3 / 9A348,
macOS 26.7.1 (25G241) sent enrollment byte `02` with Phone/Media enable bytes
`01`, without enabling clinical gate `09/33`. Four isolated native actions
(Phone off, Media off, Phone on, Media on) changed body bytes 2/3 independently;
the 128 curve bytes stayed identical. The main switch off set both enable bytes
to `02`, while the Mac retained its checked Phone/Media preferences locally.
These observations do not authorize changing enrollment or interpreting legacy
accommodations as clinical Media Assist.

The full incoming records retain enrollment byte `00`, while legacy host
commands use `02`. Later same-peer reconnect evidence establishes this
direction-specific difference: `060195f7` host frame 5157 → received 7780 and
`816495a0` host 3397 → received 6256 match in every other byte of the full
140-byte record, with no intervening full host PME write. Fresh `2C`/`33`
reports at 7726/7738 in `060195f7` establish clinical hearing paths off; the
second capture independently binds both channels to the same peer but lacks
those guards. The first capture's pre-write connection began before recording.

The native Mac sequence provides a counterexample to a required restart:
`00aee364` Start 4800 / acceptance 4809 is followed by PME frames 4859, 6059,
6651, 7283, 8244 and 8605 on unchanged ACL `0100` / AACP CID `0509`, with no
intervening Suspend or channel reopen. Frames 6059–8605 change only the
destination flags, preserving all curve bytes. The next Suspend is 29230;
disconnect 8293 belongs to unrelated handle `0E01`. This native sequence proves
transport continuity only and does not locate music DSP. The wizard's actual
codec is unverified because its capture starts after configuration. See the
[native capture limits](MACOS-ACCOMMODATIONS-CAPTURE-2026-10-24.md#pme-changes-on-an-established-audio-transport).

On Windows the listener reported continuous music and a difference between
Audiogram and Brightness / Strong on Pro 3 A3064 / 9A348 with AAC-ELD at
256 kbps. The final Audiogram change remained Sent. The received PME still
showed Brightness / Strong. The stored hearing profile and clinical Off states
matched before and after the test. On Android the Note8 test confirmed storage
and exact Custom Transparency readback, but the listener heard no difference.
See the [Windows comparison](MACOS-ACCOMMODATIONS-CAPTURE-2026-10-24.md#windows-acceptance-2026-10-25)
and [Note8 comparison](MACOS-ACCOMMODATIONS-CAPTURE-2026-10-24.md#note8-storage-succeeds-audible-processing-unresolved-2026-10-25)
for packet references and limitations.

A separate `0x53` subtype-1 body `01 01`/`01 02` controls Apple's `PME On Buds`
audio-route property. NTPods does not write that gate; its activation policy
remains unresolved. On Windows with AX200 and an iPhone-fitted Pro 3 / 9A348,
the listener reported a music change with Media Assist on and Hearing Aid off.
That observation does not establish where processing runs or whether every
configuration needs the separate gate.
In iOS 27.0.1 (24A446), PersonalAudio's `lossArrayFromDictionary:`
(`0x29491116C`) reads dB HL loss keys in order 250, 500, 1000, 2000, 3000,
4000, 6000 and 10000 Hz. `onBudsMediaSettings` transfers four such arrays to
the PME writer. The native AHPS-to-PersonalAudio bridge feeds the eighth
AHPS value into the `10000` key directly; no 8000-to-10000 Hz resampling occurs
in that bridge. These are host-source assignments, not measured per-band
responses from the buds or evidence of a 24-band fitting transform.

PME and AHPS contain separate curves, with separate updates in Apple's host.
While shared Hearing Assist is active, the traced PersonalAudio bridge uses
the AHPS ear-loss arrays; otherwise it uses the separate stored media/voice
arrays. That host policy does not establish the buds' selection policy.
NTPods' audiogram editor writes AHPS only; Media Assist mode changes preserve
the stored PME curves. Synchronization after an AHPS edit remains unverified.
A coordinated curve update still needs device readback and restoration checks.

The PersonalAudio source is UUID `FC2D1EB8-2D5F-3C86-AC56-E49F730A76DD`;
its configuration bridge is `0x29490D570`. The separate host `hear` Audio Unit
in `libAudioDSP.dylib` (UUID `E5A8D405-69F6-3D20-A574-CC3AD83CE646`) calculates
gain targets by interpolating hearing-loss rows and frequencies, with separate
media and speech biases. These host DSP coefficients and bounds do not establish
the AirPods' ambient fitting algorithm or change NTPods' input limits.
