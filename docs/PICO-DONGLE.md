# Pico dongle integration

Use [app-only setup](../README.md#installing-on-windows) with a
[Pico 2 W running AirPods Dongle firmware](https://github.com/Ripthulhu/airpods-dongle#set-up-usb-audio).
Windows supplies the USB audio and HID drivers. The Pico handles Bluetooth,
stereo playback and microphone capture. Test Mode is unnecessary.

1. Plug in the board. Open **AirPods Dongle** and select it if several are attached.
2. Pause playback and recording. Put the AirPods in pairing mode and choose
   **Pair AirPods…**. For a saved pair choose **Connect**.
3. Select **Headphones (AirPods Dongle)** in Windows. If you also use a
   phone, pair it directly with the AirPods. Standard and diagnostic
   firmware do not accept phone audio over Bluetooth.

This app can adjust listening modes, change playback settings and show
nearby earbud signals. In this edition, heart rate requires
[Direct Bluetooth](WINDOWS-FEATURES.md#sensors-and-hearing).
For Pro 3 USB head tracking, a receiver buffer
picker, case search or AirPods firmware installation, see the separate
[dongle-only preview](https://github.com/Ripthulhu/ntpods/tree/dongle-only).

## Connection lifecycle

The Pico boots as control-only `CAFE:4005`. It exposes `CAFE:4015` with USB
audio after the selected AirPods' audio link opens. Both modes retain the same
serial and vendor usage `FF31:0001`. NTPods discovers that collection and validates
the 64-byte `APDG` status instead of relying on interface numbers.

Switching USB modes briefly disconnects the board. The daemon reopens HID, starts a new
host session, retires old commands and reloads settings. A board remains attached
when USB headphones are absent. The app distinguishes the board, AirPods link,
control readiness and USB audio availability. None proves that Windows selected
the dongle output or that the board owns the AirPods audio route.

Selection follows the board's serial across USB reconnects. If you unplug it,
NTPods waits for the selected board. Attaching a dongle pauses automatic
connections over the PC's Bluetooth adapter. An existing Direct Bluetooth
connection takes precedence on the device page.

## Settings and confirmation

NTPods reads current settings automatically. It retries initial reads after
temporary errors. It does not replay a write after a timeout or lost session.
A successful send can still be waiting for confirmation from the AirPods.

Enable **Settings → Experimental → Show experimental features** for
[hearing controls](WINDOWS-FEATURES.md#hearing-settings) and hardware checks.
Open **Accessibility → Headphone Accommodations → Transparency** for
custom adjustments. **Hearing Aid** requires an existing fitting and current
readings. A USB `.nthearing` backup can only be compared on the same PC
with the same Windows account, board and pair. Direct Bluetooth backups use
a separate identity. Saved checks and hearing metadata are read-only.
Running an in-case check requires a separate confirmation on Pro 3 with
firmware 9A348.

Pause playback and recording before changing codec or bitrate. The Pico
renegotiates its audio connection. **Game Mode** can change during playback
on compatible Pro 3 pairs using AAC-ELD. It starts off after a power cycle.
The [Pico's saved target](https://github.com/Ripthulhu/airpods-dongle/blob/main/docs/CLI.md#game-mode-receiver-buffer)
defaults to 60 ms and is independent of the Direct Bluetooth setting.

### Battery status

The [status parser](../windows/daemon/src/dongle_protocol.rs) reads the left,
right and case independently. Capability `0x0040` enables presence and case
source masks in bytes 44 and 45 of status v1 (left/right/case bits 1/2/4).
Without that capability, both bytes must be zero. Bytes 46–63 are reserved.
A present component needs a percentage and sample age. A missing component
can retain a case source flag but cannot claim charging. The app receives
`battery_present`, `battery_case_source` and `battery_age_ms` in the dongle state.
The optional `battery_age_as_of_ms` keeps repeated updates from refreshing
an old reading. Missing components retain their last percentage and age.
Case-sourced readings expire at 90 seconds and others after 30 seconds.
A present bud stays bright during a quiet interval while audio and controls
remain connected. That exception never extends charging or proximity status.

## Firmware gaps and acceptance

If Windows shows the output while a phone still owns audio, press **BOOTSEL**
once on the powered Pico to request the route. Two short presses toggle Game
Mode. The [USB protocol](../windows/daemon/src/dongle_rpc.rs) defines a
Pico firmware version query through feature 24.
The app's connection status alone cannot confirm which host owns audio.

The Pico accepts 48 kHz stereo in S16 or Float32. The microphone uses S16.
Descriptor support, an audio file's format and output codec do not prove the
selected USB alternate. Typed feature 11 offers a bounded diagnostic readback,
not a reason to continuously poll its 512-byte trace. The app does not change the
Windows default output or its volume merely by discovering the board.

Offline tests cover board selection, session changes, timeout and retry
handling, app messages and presentation. Listening quality, latency, current
draw, hearing adjustments and volume stability need separate hardware checks.
