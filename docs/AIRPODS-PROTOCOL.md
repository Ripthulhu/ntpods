# NTPods USB protocol

Use this reference when changing how the Windows app talks to a Pico 2 W.
The Pico owns the Bluetooth links. Read [setup and troubleshooting](PICO-DONGLE.md)
for instructions on pairing, audio and updates.

## Which interface carries what?

| Interface | Contents | Implementation |
| --- | --- | --- |
| Windows named pipes | Commands and snapshots between the app and daemon | [IPC contract](../windows/docs/daemon-ipc/PLAN.md) |
| USB HID, usage `FF31:0001` | Board identity, status, commands and transactions | [Discovery](../windows/daemon/src/dongle_hid.rs), [status and receipts](../windows/daemon/src/dongle_protocol.rs) |
| USB Audio Class 2 | Stereo PCM to the Pico, microphone PCM back to Windows | [Audio path](WINDOWS-AIRPODS-AUDIO-PROTOCOL.md) |
| Motion reports in the same HID collection | Orientation, reporting ear and rate requests | [Motion reader](../windows/spatial/src/bin/windows-surround/motion.rs) |
| USB HID and serial | Accessory discovery, package transfer, Apply and version checks | [Update helper](../windows/firmware/README.md) |

The board starts as `CAFE:4005` with control only. In the audio personality
it becomes `CAFE:4015`. Match the serial and HID usage across this change.
Treat the reopened handle as a new session and check the active AirPods
identity and connection generation again. A visible board, an active AACP
link, a Windows output and ownership of playback are separate conditions.

On USB revision `0x0102`, motion shares the audio board's vendor collection.
Read input report `0x04` and request the rate with feature report `0x05`.
The separate motion interface on usage `0x03` belongs to revision `0x0101`.
The control-only board has no motion reports. Check the sample timestamps
to measure the delivered rate. Game Mode caps it at 50 Hz.

## HID feature reports

The [generated Rust definition](../windows/daemon/src/dongle_control_protocol.rs)
contains the exact offsets for this checkout. Offsets below include the
report ID. Control and RPC feature reports are 64 bytes. Bytes 1–4 are
`APDG`, byte 5 is protocol version 1 and byte 6 is length 64. Multi-byte
integers are little-endian.

| ID | Direction | Fields after the header |
| --- | --- | --- |
| 2 | Read status | Byte 7 contains independent flags for the A2DP link, AACP readiness, streaming, phone, mic, phone pairing and USB playback. Generation starts at 8, selected address at 12 and capabilities at 42. |
| 2 | Send command | Opcode at 7, generation at 8, address at 12, sequence at 18 and argument at 22. Match the result in status bytes 36–41 against the pending sequence and opcode. |
| 3 | RPC | Operation at 7, generation at 8, transaction sequence at 12, total length at 16, fragment offset at 18, fragment length at 20, phase at 21 and up to 42 payload bytes at 22. |

Report 2 covers reconnect, AirPods pairing and listening mode. Standard and
diagnostic firmware expect a phone to pair directly with the AirPods.
Opcode 4 opens phone pairing on the dongle only when the board advertises
capability `0x0004`.

[RPC](../windows/daemon/src/dongle_rpc.rs) carries ATT requests, AACP
packets, cached records and typed features. A report ID, capability bit and
typed feature number belong to different namespaces. For example, feature
26 selects the update transport and capability `0x0400` advertises it.

## Triple presses

The [Windows handler](../windows/daemon/src/dongle_stems.rs) probes USB
feature 35 before offering [the shortcuts](WINDOWS-FEATURES.md#triple-press).
It renews a three-second lease only for the selected pair and current
PC audio route. The Pico delivers one classified event at a time. Windows
checks the bud, sequence, session, saved assignment and owner. A repeated
event cannot start a second toggle.

For Hearing Aid, Windows acknowledges the press within 1.5 seconds, before
reading the stored fitting and checking Custom Transparency. Each write
must pass another route and assignment check within three seconds of that
acknowledgment. Renewing with the original sequence cannot acquire a new
lease after a handoff or consume a later press. The fitting stays intact.

Windows requests reports once if it still owns the route. Some AirPods
apply Hearing Aid without echoing either control. After a successful
toggle, the switch and next press can use the last sent value for that
pair and control session. A new report supersedes the request. The
reported values stay separate for profile edits and related controls.

An abort before USB commit keeps the previous reading usable. A partial
send or lost commit reply cannot establish a requested value. Windows
waits for new reports for any controls that may have changed. The other
stem can still use Conversation Awareness or Previous Track.
Selecting Previous Track on both sides releases the lease. In a mixed
assignment, action 3 requests one USB Previous Track key for the exact
pending sequence. It cannot issue a key without a current press.
Older firmware keeps its native gestures.

## Confirming a change

1. Check the selected board, bond, generation and advertised capabilities.
   Reject an old reply even if the command name matches.
2. Serialize transactions for the board. A multi-step hearing or diagnostics
   operation requires a settings lease (capability `0x0020`, feature 10)
   held from baseline through verification and cleanup. Abort on lease loss.
3. Check the receipt and then the relevant device state. For a setting, read
   back the affected fields. For Game Mode, check the fresh receiver report
   and transition state. For an update, read the active build after reconnect.
   Avoid repeating a write just because the reply was lost.

When the board supports primary status, NTPods checks the control session,
primary earbud and role generation around hearing transactions. A switch away
and back counts as a change. Older boards that explicitly report this feature
as unsupported retain the session and lease checks.

In the listening selector, a stem change retires an outstanding selection
and any queued Adaptive strength. A cached report or a recognized earlier
echo cannot confirm the new selection. The dongle checks queued writes
again when Bluetooth is ready to send.

See [setting layouts and evidence](WINDOWS-AIRPODS-CONTROL-PROTOCOL.md)
and [firmware update stages](../windows/firmware/README.md).

## Maintaining compatibility

The [firmware specification](https://github.com/Ripthulhu/airpods-dongle/blob/main/protocol/dongle-protocol.json)
and [USB guide](https://github.com/Ripthulhu/airpods-dongle/blob/main/docs/USB-CONTROL.md)
track the firmware repository. This client pins a particular export in
[dongle-protocol.lock.json](../dongle-protocol.lock.json). Regenerate
bindings, [vectors](../windows/daemon/tests/fixtures/dongle-protocol-vectors.json)
and the verifier together from the firmware checkout. Run
`python tools/check_dongle_protocol.py` and the [regression checks](../windows/tests/README.md).
The Python [maintenance helper](../windows/firmware/README.md) has its own
protocol copy to check during a refresh.

## Bluetooth references

[Apple Profile Fast Connect](APPLE-FAST-CONNECT.md) and the
[native sensor contract](SENSOR-PROTOCOL.md) describe Bluetooth formats
underneath the USB interface. See the [research index](research/README.md)
for packet tables, capture procedures and macOS and Android comparisons.
Use [hardware validation](WINDOWS-VALIDATION.md) for tests on a connected board.
