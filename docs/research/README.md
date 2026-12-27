# AirPods protocol research

These notes cover Bluetooth exchanges on earlier hosts. Check the
[USB protocol](../AIRPODS-PROTOCOL.md) and [dongle validation](../WINDOWS-VALIDATION.md)
before attributing a result to the Pico. A host capture cannot show
everything exchanged between the earbuds and case. A stored setting alone
cannot establish an audible change.

## Captures

| Question | Evidence |
| --- | --- |
| How was a comparison made? | [macOS procedure and limits](MACOS-PROTOCOL-CAPTURE.md) and [packet inspection](../../windows/docs/aap-packet-discovery.md) |
| Which codec, buffer and clock did the host use? | [Tahoe playback and recording](MACOS-AUDIO-CAPTURE-2026-10-12.md) |
| Which reports followed charging, wear and motion changes? | [Pro 3 case and sensor captures](MACOS-CASE-CAPTURE-2026-10-12.md) |
| Which fields control Phone and Media? | [Headphone Accommodations and stock presets](MACOS-ACCOMMODATIONS-CAPTURE-2026-10-24.md) |
| Which settings survived readback? | [Android hearing and Custom Transparency writes](NOTE8-ATT-WRITES-2026-10-24.md) |

Keep raw captures, device identifiers, hearing records and audio private.
Publish only sanitized results with the model, firmware, host and test conditions.

## Packet tables and sources

The [LibrePods observations](../AAP%20Definitions.md) retain their original
attribution. Look up an [opcode](../opcodes.md) first, then a
[control ID](../control_commands.md) for opcode `0x0009` or the
[device information fields](../device-info.md) for `0x001D`.
A catalog entry alone does not establish support for a write.
