# Pro 3 case and sensor protocol findings

Evidence: AirPods Pro 3 firmware 9A348, captured on 2026-10-12 with the
[Tahoe Intel AX200 VM](MACOS-PROTOCOL-CAPTURE.md). These host-to-bud traces cover
battery, charging, lid, sensor and settings traffic. They do not expose all
communication between the buds and case. Run A covers bud removal, return and
charging; run B covers charging with the lid open, then closed.

## Battery and case results

| Observation | Evidence | NTPods coverage |
| --- | --- | --- |
| Individual buds leave and return to the case | AAP battery/wear reports and identity-matched BLE reports | Existing component charging and wear handling |
| Case reading becomes unavailable while both buds are out | AAP reports both `0/status 4` and `255/status 4` | Unavailable status preserves the last known percentage |
| Case starts charging | A: AAP case 91%, status changes from `2` to `1` | Existing AAP charging flag |
| Charger connected with lid open | B: BLE case 93%, charging bit changes to true | Existing BLE case charging flag |
| Lid closes while charging | B: BLE closed-lid flag changes to true | Existing BLE lid interpretation |

All Apple manufacturer reports resolved to the paired identity key were type
`0x07`; no other type matched in either run. Address resolution preceded filtering
by advertisement type.

Production [battery_ble.rs](../../windows/daemon/src/battery_ble.rs) decoded the
captured manufacturer data through Windows BCrypt and matched an independent
interpretation of the fields:

| Run | Apple manufacturer reports checked | Reports accepted for the paired buds | Disagreements |
| --- | ---: | ---: | ---: |
| A | 816 | 106 | 0 |
| B | 742 | 96 | 0 |

This validates the decoder on these captures, not the Windows watcher or UI.
AAP battery and wear results also match [aap.rs](../../windows/daemon/src/aap.rs).

## Closed-case reporting

| Run | Last matching BLE report | Subsequent evidence |
| --- | --- | --- |
| A | About 255 ms before the AAP case-charging report | Charging remained observable over the live control connection |
| B | 2.737 seconds after the lid-closed report | No matching report for 103 seconds; scanning still received other devices |

Active scan windows were 30 ms every 300 ms, without duplicate filtering. This
10% duty cycle cannot establish radio silence or sustained closed-case updates.
Keep fresh reports distinct from cached battery data.

## Messages beyond current coverage

Both runs contained the following traffic. Frame references use the A/B run
labels above. Upstream names remain reference-derived unless independently
established by the captured fields.

| Message | Current coverage or unresolved question |
| --- | --- |
| AAP `0x02`, capabilities | 41 entries, identical across both runs; names and multi-valued fields need individual validation |
| AAP `0x08`, bud role | First byte identifies the primary side in LibrePods; a later flag changes before secondary disconnection |
| AAP `0x23`, CaseInfo | Identical 25-byte response to `0x22`; decoded v3 model/version/name metadata, no established battery or lid field |
| Control `0x09/0x38` | Reports 82; reference calls it PPE cap-level configuration, but units and writable range are unknown |
| AAP `0x4C`, Adaptive Volume | Same two DRC mode/version reports in both runs; user-setting mapping unknown |
| AAP `0x4E`, proximity card | Eight zero bytes during setup in each run; no state change observed |
| AAP `0x53` | Matches the eight-band Headphone Accommodation layout; disabled flags and zero EQ in both runs |
| AAP `0x54` | Radio-band configuration; distinct from audio EQ |
| AAP `0x55` | Four unchanged bytes; meaning unknown |
| RTBuddy `0x17` | Device-authored service names and HID descriptors; no live sensor samples in these runs |
| UARP `0x4F` | Accessory information, metadata and small assets; no firmware apply command |
| ATT handle `0x0018` on this device | Custom Transparency configuration, matched by UUID discovery and LibrePods' layout |

### Capability, role and case messages

The capability bodies at A1199/B1405 contain 41 entries in 98 bytes. Values are
not uniformly boolean: ID `0x18` reports 3, for example. Reference labels include
heart rate (`0x26`), dynamic end of charge (`0x29`), hearing protection (`0x30`),
hearing aid V2 (`0x31`) and preference EQ (`0x37`), each reporting 1 here. A
capability report alone does not validate the feature or its control sequence.
NTPods retains the reported values in its capability inventory; feature availability
still follows its shared model catalog.

Role `0x08` has a four-byte body. LibrePods maps body byte 0 as 1=left primary,
2=right primary; only 1 occurs in the two case runs. The body changes from
`01 00 01 00` to `01 00 00 00` just before secondary-disconnected wear reports
(A4550/4559, B3821/3826). Byte 2 may describe the secondary link, but these
captures do not establish all its values. NTPods' current pause and microphone
policies treat the two wear slots symmetrically and do not need this role map.

Empty CaseInfo requests at A1201/B1407 receive identical 25-byte replies at
A1229/B1487, 213/158 ms later. The iOS 27.0.1 (24A446) wire parser establishes
vendor/product fields, color, name, a split uint64 version and a reserved value;
see the [current layout](../WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#implemented-message-families).
No observed change ties these fields to the charger or lid. They supply neither
a battery report nor a verified unique case BLE identity.

Adaptive Volume `0x4C` carries a little-endian length of 3 followed by either
`04 02 00` or `04 3A 01` (A1211/1215, B1426/1429). Tahoe 25G241's native
consumer identifies these as subtype `04`, DRC mode/version pairs `02/00` and
`3A/01`. Both occur during setup, before notification registration. They provide
no demonstrated mapping to Personalized Volume (`0x09/0x26`) or Adaptive strength
(`0x09/0x2E`); see the [current decoder](../WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#implemented-message-families).

### Sensor descriptions

RTBuddy descriptor field 5 contains a service ID and an
[OSSerializeBinary dictionary](https://github.com/apple-oss-distributions/xnu/blob/main/libkern/libkern/OSSerializeBinary.h).
The names below come from the buds' dictionaries. The two runs agree:

| Service ID (decimal) | Device-supplied name | MaxReportSize | HID descriptor bytes | Frames A / B |
| --- | --- | ---: | ---: | --- |
| 14 | `activity` | 183 | 65 | 1251 / 1493 |
| 16 | `devmotion6` | 191 | 96 | 1242 / 1482 |
| 18 | `SPL0` | 57 | 33 | 1251 / 1493 |
| 19 | `HostLibHID` | 70 | 313 | 1258 / 1505 |
| 20 | `HeartRate` | 601 | 126 | 1258 / 1505 |

The pinned community decoder assigns SPL0/HostLibHID/HeartRate to 17/18/19;
those fixed labels differ on this firmware. NTPods discovers matching descriptors
before using firmware fallbacks; see the [sensor reference](../WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#sensors).

The HeartRate HID descriptor independently confirms report ID 1 as 17 data
bytes plus the ID, matching NTPods' 18-byte record. Its first data field is
standard Sensors usage `0x04B8`, heartbeats per minute, at record byte 1.
The confidence and status fields used by NTPods remain vendor-defined in HID.
Report ID 2 is 601 bytes including its ID, explaining the larger MaxReportSize;
these captures contain no live report of either kind.

SPL0 declares a 57-byte input report and a 13-byte feature report. Both contain
vendor-defined fields without a decibel unit or scale. Its name suggests sound
level, but the descriptor alone cannot support a sound-level display.

The HeartRate dictionary also names `com.apple.hid.heartrate-access` as a
macOS HID entitlement. That metadata does not establish an over-the-air
authorization requirement for NTPods. Serial and configuration identifiers in
the dictionaries are omitted from this report.

### Custom Transparency and accommodation

Pairing discovery identifies service `7798082B-B7B7-45A6-9933-563492EFE04E` and
characteristic `D5621CC1-F7AB-45DB-9403-9EAF744D5390`, at value handle `0x0018`
on this pair. Its properties allow Read, Write Without Response and Notify.
The pairing capture establishes the UUID at frames 5001/5106 and the CCCD
at 5362. Fixed handles must not be assumed on another model or firmware.

Across pairing and both case runs, all 118 read responses and 37 Write Commands
carry the same 104 bytes: 25 float32 little-endian zeros followed by 0.5.
This matches LibrePods' custom Transparency layout:

| Value offset | Reference-derived field |
| --- | --- |
| 0 | Enabled, float32 |
| 4–35 / 52–83 | Left/right eight-band EQ, float32 |
| 36 / 84 | Amplification |
| 40 / 88 | Tone |
| 44 / 92 | Conversation Boost |
| 48 / 96 | Ambient-noise reduction |
| 100 | Optional own-voice amplification |

Only this unchanged value was observed; individual field effects need
controlled testing. The similar hearing-assistance layout at `0x002A` has a
different header, so its encoder cannot be reused unchanged. NTPods'
[experimental implementation](../WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#att-settings)
uses UUID discovery, bounds and finite-float checks, preservation of unknown
bytes and readback after writes. See [current Windows hardware coverage](../WINDOWS-VALIDATION.md#controls-batteries-and-sensors)
for read/write and acoustic results.

AAP `0x53` carries a two-byte length followed by 132 bytes: a four-byte prefix
and four blocks of eight float32 values. These match LibrePods' Headphone
Accommodation format. Both captures have zero EQ and both phone/media flags
disabled. Upstream's sender and receiver reverse the phone/media labels at
packet offsets 10/11; equal captured values cannot resolve that discrepancy.
This is separate from NTPods' implemented three-band EQ at `0x63`.

Radio configuration `0x54` begins with a one-byte count, then seven three-byte
records: band index, low edge, high edge. The reference names ISM 2.4 GHz and
UNII bands; every edge byte here is 255. Their units and sentinel meanings
remain unknown. `0x55` contains `01 01 00 19` in both runs, with no verified
interpretation.

### UARP information and assets

AAP `0x4F` carries a little-endian uint16 length followed by UARP. Its header
uses big-endian uint16 message type, body length and sequence. Type `0x1B`
wraps a big-endian uint16 downstream endpoint and another UARP message. Both
runs negotiate version 6 after macOS requests 7, at the root and downstream
endpoints 1/2. Those endpoint IDs have not been assigned to physical buds or case.

Each run has 21 information requests and 21 successful responses across those
three endpoints. Reference labels include manufacturer, model, serial and
current/staged firmware. Identity values remain private.

| Asset | Direction | Observed structure in each run |
| --- | --- | --- |
| `MTIC` | B → H | 18 assets in A, 10 in B; small SuperBinary assets, 206–1124 bytes |
| `HSML` | B → H | 2171 bytes, format 2, 23 metadata-only rows |
| `VERS` | B → H | 132 bytes, format 2, top-level metadata, no rows |
| `HSML` | H → B | 145 bytes, format 3, one metadata-only row |

All assets reassemble with complete offset coverage and valid bounded
header/row/TLV fields. The UARP template labels HSML metadata types
`0x608B0E00/01/02/03/07/08` as Hey Siri model type, locale, hash, role, engine
version and engine type. These source-derived labels support a Siri model
inventory and selection exchange; their behavior was not tested here.
MTIC's field meanings need a matching event schema, and VERS semantics remain
incomplete. Neither run contains an Apply Staged Assets request or response,
including nested messages. These exchanges do not establish a firmware
installation or another battery path after the control connection closes.

### Primary-bud handoff

A separate wearing/movement capture contains a left-to-right primary handoff
(reference role mapping) without an HCI disconnect:

| Evidence | Result |
| --- | --- |
| Role `0x08`, frame 2144 | `01 00 01 00` → `02 00 01 01` |
| Sensor announcements, frames 2174–2210 | Sequence restarted; log type changed from 3 to 1 |
| Battery records, frame 2177 | Records reordered; right 95% and left 93% unchanged |
| All five HID report descriptors | Byte-identical to the case captures; ancillary properties including LocationID changed |
| Adaptive Volume | Same two setup payloads repeated |
| Transparency | 21 reads and eight writes matched the earlier 104-byte configuration; no new ATT discovery changed the UUID mapping |

Descriptor restarts do not require a new Bluetooth connection. Parse batteries
by component ID, not position. Log type 1 also carries descriptor announcements;
it alone cannot identify a live sample. All 13 RTBuddy packets lacked field-7
reports, field-8 stream-setting requests and field-3 opaque streams. None occurred
during marked head movements. Passive wearing and movement produced no sensor
measurements; a sensor comparison needs a verified service-start request.

HSML/VERS assets matched the case runs; MTIC lengths varied without established
field meanings. Incomplete transfers cannot establish unchanged contents, and
reused asset IDs require separating transfers by announcement. No firmware apply
command appeared.

### Active SPL0 probes

Native IOHID access on Tahoe reaches SPL0 through macOS's existing AAP
connection. `IOHIDDeviceGetReport` with feature type 2 and report ID 1 returned
five bytes, `01 00 00 00 00`, despite the descriptor's 13-byte feature capacity.
The remaining eight descriptor bytes are unexplained.

The read maps to SensorDataWX field 10: nested field 1 is service 18, field 2
is report type 2, and field 3 is report ID 1. The reply uses field 11, with
service 18 in nested field 1 and report bytes in nested field 3. A feature
write maps to field 8 with service 18, type 2 and the complete report bytes;
field 9 acknowledges it.

| Probe | Observed result |
| --- | --- |
| Open/close for 12 seconds | No RTBuddy traffic |
| Write `01 40 42 0F 00`, both buds worn | Exact readback; nonzero setting retained for 13.20 seconds between writes |
| Native input listener for 12 seconds during that setting | Zero callbacks; no wire field-7 reports, field-3 streams or alternate AAP payloads |
| Restore `01 00 00 00 00` | Native and wire readback matched; no samples in the following 11.39 seconds |
| Input report 1 read, 57-byte buffer | Timeout with no wire reply |

`01 40 42 0F 00` encodes 1,000,000 µs for other sensors; SPL0's units and
effect remain unverified. Acknowledged settings alone do not establish a stream
or justify a sound-level display.

SetReport returned before device acknowledgment, with occasional macOS retries
after 200 ms. Feature GetReport failures coincided with outstanding write ACKs
despite wire replies; their cause remains unknown. A one-second delay between
write and readback succeeded. Input report timeouts above had no wire reply.

### Native head-tracking comparison

An authorized CoreMotion headphone-motion request produced live service-16
reports in two captures. The probe's JXA callback counter did not advance;
measurements below come from Bluetooth packets.

Both runs use field-8 feature writes with report type 2:

| Action | Report bytes | Descriptor-derived meaning |
| --- | --- | --- |
| Start, first write | `04 01 00 00 00` | Feature 4, Maximum FIFO Events = 1 |
| Start, second write | `01 20 4E 00 00` | Feature 1, Report Interval = 20,000 |
| Stop, first write | `04 0A 00 00 00` | Feature 4, Maximum FIFO Events = 10 |
| Stop, second write | `01 00 00 00 00` | Feature 1, Report Interval = 0 |

The devmotion6 descriptor assigns feature 4 to Sensors usage `0x20:031A`.
The HID Usage Tables label it Maximum FIFO Events; the effect of Apple's
writes on batching has not been measured. SPL0 does not declare feature 4.

Field-3 reports carry 58 bytes: `10 00` followed by 56 bytes of report data
beginning `01`. Log type 5 adds a two-byte `FF FF` trailer after the protobuf,
included in the outer RTBuddy length. Treating it as protobuf causes false
truncation errors. One field-3 report shares a log-type-1 envelope with an
acknowledgment and has no trailer.

| Native-motion capture | Reports | Stop behavior |
| --- | --- | --- |
| First | 599 field-3 reports over 11.99 seconds, about 50 Hz | None after the zero-interval write; capture continued for 3.41 seconds |
| Second | 581 field-3 reports; one field-7 service-16 report with 56 data bytes | Field-7 report 5.10 ms after the zero-interval write, before its ACK; none after the ACK in the remaining 3.38 seconds |

The [sensor implementation](../WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#sensors)
accepts these macOS envelopes. The two-byte service prefix must not
shift sensor offsets when comparing the 58-byte packed form with the
56-byte report data. Their field units and pose interpretation remain
unverified. Neither capture has drops, truncation or RTBuddy parse errors.
Each has 11 native Wireshark Read Clock warnings on fully captured HCI frames; those
warnings remain unresolved and do not concern the sensor payloads.

### Sources

- [Apple Wireshark dissectors, pinned revision](https://github.com/pabloaul/apple-wireshark/tree/2e9822247195fad2f79c729010308c33a29546ea), especially AACP enums and RTBuddy/UARP parsers.
- [LibrePods Transparency layout](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/android/app/src/main/kotlin/me/kavishdevar/librepods/bluetooth/att/types/Transparency.kt) and [ATT mapping](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/android/app/src/main/kotlin/me/kavishdevar/librepods/bluetooth/att/ATTManager.kt).
- [LibrePods AACP parser and accommodation writer](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/android/app/src/main/kotlin/me/kavishdevar/librepods/bluetooth/aacp/AACPManager.kt).
- [USB HID Usage Tables](https://usb.org/sites/default/files/hut1_6.pdf), Sensors page; report framing follows the [HID 1.11 specification](https://www.usb.org/sites/default/files/hid1_11.pdf).
- [UARP SuperBinary template](https://github.com/dhinakg/templates/blob/main/uarp.tcl), compared with the reconstructed asset bounds.

## Capture quality and limits

The two case traces have 9,146 and 8,808 frames, with no capture drops or
truncation. Fresh FastConnect setup supplies channel mappings. Local empty-tail
guards were needed for the pinned Lua dissectors; bounded parsers checked
capabilities, RTBuddy dictionaries, HID sizes and complete UARP assets. The
wearing and native-motion captures include unresolved Wireshark Read Clock
warnings on complete HCI frames, outside the AAP fields analyzed here.

The captures show traffic between this host and the buds. They do not expose
all bud-to-bud or bud-to-case radio traffic, prove every field's meaning, or
establish coverage for other AirPods models. Raw traces and unredacted logs stay
outside Git.
