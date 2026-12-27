# AirPods protocol reference

For direct Bluetooth, follow the Windows parser and driver links below.
For USB, start with the [Pico integration](PICO-DONGLE.md) and
[generated HID definitions](../windows/daemon/src/dongle_control_protocol.rs).
Use the [model table](WINDOWS-MODEL-SUPPORT.md) and
[hardware checks](WINDOWS-VALIDATION.md) to verify coverage for each path.

| Reference | Contents |
| --- | --- |
| [Controls, battery and sensors](WINDOWS-AIRPODS-CONTROL-PROTOCOL.md) | AAP setup, settings, accessory reports, nearby BLE battery and signal finding, DULT case information, ATT and sensors |
| [Playback and microphone](WINDOWS-AIRPODS-AUDIO-PROTOCOL.md) | AAC/AAC-ELD negotiation, media packets, mic uplink, recovery, and the limits of LE Audio/HDR findings |
| [Apple Profile Fast Connect](APPLE-FAST-CONNECT.md) | Discovery, channel assignment, profile descriptors and the Windows driver boundary |
| [Sensor contract](SENSOR-PROTOCOL.md) | Motion descriptors, report validation and stream ownership |
| [Heart rate](../windows/docs/heart-rate.md) | Native channel requirements, activation and readings |
| [Audio timing](WINDOWS-AUDIO-LATENCY.md) | Windows buffering, clocks and latency measurements |
| [Windows volume bridge](WINDOWS-AVRCP-VOLUME.md) | Native endpoint/AVRCP synchronization, gain mapping and subscription lifetime |
| [Legacy companion protocol](COMPANION-PROTOCOL.md) | Earlier Windows and Android pilot, separate from ordinary Bluetooth handoff |

## Transport map

| Layer | Traffic | NTPods implementation |
| --- | --- | --- |
| Bluetooth Classic L2CAP, PSM `0x1001` | Apple's accessory protocol, called AAP or AACP in these sources; controls, notifications and HQ microphone packets | [aap.rs](../windows/daemon/src/aap.rs), [AAP driver](../windows/drivers/aap) |
| AVDTP signaling and media | Playback codec selection, stream control and encoded AAC/AAC-ELD | [playback](../windows/daemon/src/playback), [playback guide](../windows/playback/README.md) |
| BLE manufacturer advertisements | Nearby battery, case and identity-verified signal reports without opening audio | [battery_ble.rs](../windows/daemon/src/battery_ble.rs), [nearby_finder.rs](../windows/daemon/src/nearby_finder.rs) |
| BLE GATT, DULT non-owner service | Read-only information from a nearby charging case, separate from the Classic bud connection | [BluetoothCaseInformation.cs](../windows/winui/NTPods.WinUI/Services/BluetoothCaseInformation.cs), [DultCaseProtocol.cs](../windows/winui/NTPods.WinUI/Services/DultCaseProtocol.cs) |
| BLE GATT, FD44 Hawkeye control points | Case sound/configuration research; separate framing and initialization from DULT | No production writer; [sound and bonding limits](WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#case-sound-and-bonding-limits) |
| ATT | Additional settings, including hearing-assistance data | [device settings](../windows/daemon/src/device_settings.rs), [hearing.rs](../windows/daemon/src/hearing.rs) |
| Standard Bluetooth profiles | Service discovery, media controls and hands-free audio can also appear in a host capture | Mostly handled by Windows; NTPods leaves hands-free endpoints available for [manual configuration](WINDOWS-FEATURES.md#microphone) |
| Windows driver/IPC | PCM handoff and application state; these formats are local to NTPods | [IPC](../windows/ipc/src/lib.rs), [driver source](../windows/drivers) |
| USB HID to Pico 2 W | Bounded AACP/ATT settings transactions on the dongle's selected Classic link | [dongle_rpc.rs](../windows/daemon/src/dongle_rpc.rs), [dongle_health.rs](../windows/daemon/src/dongle_health.rs) |

The [USB protocol lock](../dongle-protocol.lock.json) identifies the firmware
definitions used by this branch. Check the board's advertised capabilities
before sending a command. Standard and diagnostic builds expect phones to
pair directly with the AirPods. Only boards advertising capability `0x0004`
offer phone pairing on the dongle.

The USB hearing and diagnostic path reuses the native record parsers and
profile readback checks. It tracks the USB session and Bluetooth generation
separately. A USB receipt alone cannot confirm a setting on the AirPods.

Hearing and diagnostic workflows require the dongle's settings-lease capability
(`0x20`). One client holds it from baseline reads through writes, verification
and mode cleanup. If the lease expires, stop and read a new baseline. Firmware
without lease support cannot run these transactions. Queued typed settings
still need device readback after local transmission.

## How to read the evidence

The [research index](research/README.md) separates capture procedures, dated
hardware observations and source comparisons from current Windows behavior.

An HCI trace shows the host/controller boundary. It can expose L2CAP and media
payloads after Bluetooth link decryption, but it does not reveal all traffic
between the earbuds or the earbuds and case. Case state reported through a bud
is evidence of that report, not a capture of the case's own radio exchange.

| Label | What the evidence establishes |
| --- | --- |
| Implemented | A parser, sender or state machine handles the field. A regression test covers the inputs it supplies. |
| Hardware checked | A validation record identifies the model, firmware and observed outcome. A successful write alone cannot confirm a setting change. |
| Reference-derived | A named implementation or capture supplies the mapping. Check the target device before claiming support. |
| Unknown | The bytes are visible but their meaning remains unresolved. |

For packet lookup, start with [AAP framing](AAP%20Definitions.md) and the
[opcode list](opcodes.md). The [control list](control_commands.md) and
[device information fields](device-info.md) include historical observations
from specific firmware versions.

## Updating a decoded field

Record its direction, transport, opcode, offset, width, byte order, valid values
and length checks. Link the parser or sender and its regression case. For a
hardware claim, add the model/firmware and capture frame numbers to the private
evidence record, then publish a sanitized result in the validation matrix.
Use synthetic fixtures for keys, addresses and audio-bearing packets.

Keep unresolved fields visible in the protocol reference. Do not infer a
field's meaning from one correlated event or copy a dissector label into the
supported-feature list without checking the bytes.
