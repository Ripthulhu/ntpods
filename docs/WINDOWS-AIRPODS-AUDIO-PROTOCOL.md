# Audio between Windows, the Pico and AirPods

## Playback

For stereo, the player outputs to **Headphones (AirPods Dongle)**. The
Windows USB audio driver sends PCM to the Pico. For surround the bundled
[renderer](../windows/spatial/src/bin/windows-surround) receives the Steam
Streaming Speakers mix, applies the room layout and head pose, and outputs
stereo to the same headphones. [Spatial setup](PICO-DONGLE.md#spatial-audio)

The standard board accepts 48 kHz stereo S16, PCM32 and IEEE float32.
The source file format and selected Bluetooth codec do not identify which
USB format Windows negotiated. The Pico handles Bluetooth encoding, packet
scheduling and microphone decoding. [Firmware documentation](https://github.com/Ripthulhu/airpods-dongle/blob/main/docs/README.md)

Automatic codec selection prefers Apple AAC-ELD. The board can fall back
to AAC or SBC. Check the active codec before interpreting packet counts
or testing Game Mode.

## USB reports and audio ownership

Windows can expose the dongle headphones while another host owns the
AirPods. A connected board, a selected Windows output and an active input
each describe a different part of the route. See [connection lifecycle](PICO-DONGLE.md#connection-lifecycle).

| [USB feature](../windows/daemon/src/dongle_control_protocol.rs) | What Windows can establish |
| --- | --- |
| 9, audio profile | The 20-byte version 1 reply includes requested and active codec and bitrate, Game Mode request and state, and the reported delay. Input byte 14 distinguishes idle (0), USB (1) and phone (2). |
| 20, routing status | The 32-byte version 1 reply reports whether the board owns audio for the selected AirPods. It cannot identify another owner. |
| 29, Game Mode buffer | The two-byte reply contains version 1 and the saved target in milliseconds. This preference can survive a power cycle even though Game Mode starts off. |

The [parser](../windows/daemon/src/dongle_features.rs) requires the selected
peer, a nonzero control session and revision, known ownership, A2DP and
control readiness. Pending transfers and microphone or call activity leave
ownership unknown. The [daemon](../windows/daemon/src/dongle_health.rs)
checks the current session and can take one follow-up reading after a
stream change. Never infer a handoff from the audio profile alone.

## Game Mode and recovery

Use **Game Mode** to switch during playback (feature 4). Save **60 ms**
(default), **30 ms** or **15 ms** while playback and capture are idle.
Even a silent USB stream can block a save. The [Windows helper](../windows/firmware/dongle/airpods.py)
checks feature 29 before writing and reads back the result. A board can
support the switch without supporting target changes.

The Pico separately maintains a 20 ms running USB reserve. Turning Game
Mode off requests the normal 150 ms receiver target. A reply can still
say **Restoring** after the requested switch is off. Check the subsequent
state for completion or failure.

Feature 9 carries delay in tenths of a millisecond at bytes 16–17,
little-endian. `0xffff` means unavailable. Zero cannot confirm a write.
The board needs a valid new report within two seconds after transmission.
The report can still reflect the prior buffer depth. A confirmed transition
does not measure acoustic delay. See [Game Mode on the Pico](https://github.com/Ripthulhu/airpods-dongle/blob/main/docs/GAME-TRANSITION.md#game-mode-receiver-target).

**Restart Audio** (feature 27) requires active AAC-ELD playback, board
ownership and an idle microphone. The helper sends the request once and
queries the same request ID. Success means the Pico submitted a new
program packet. Listen to verify recovery. A changed input can cancel
the restart. See [the restart protocol](https://github.com/Ripthulhu/airpods-dongle/blob/main/docs/USB-CONTROL.md#restart-audio).

## High-quality microphone uplink

On compatible pairs the Pico decodes the AACP `0x58` uplink. The mono
AAC-ELD configuration signals 48 kHz and 480 samples per unit. The
[board's USB microphone](https://github.com/Ripthulhu/airpods-dongle/blob/main/src/tinyusb/usb_descriptors.h)
presents mono signed 16-bit PCM at 64 kHz. Keep these clocks separate
when comparing traces. The spatial player requires an idle microphone.

[Feature 32](https://github.com/Ripthulhu/airpods-dongle/blob/main/docs/USB-CONTROL.md#microphone-timing)
reads timing counters without recording content. Compare counts only
within the same boot, control session and microphone session. A change
in primary bud can break the sequence of timing comparisons.

The [original uplink reference](https://github.com/Ripthulhu/ntpods/blob/93419b876d5cb438c8b589fdeff7f51cce948c96/docs/WINDOWS-AIRPODS-AUDIO-PROTOCOL.md#high-quality-microphone-uplink)
documents the packet format. Its native host timing and recovery results
apply to that earlier implementation.

## Volume

The [daemon](../windows/daemon/src/dongle_volume.rs) matches the selected
dongle to a Windows volume endpoint. In the spatial route the [renderer](../windows/spatial/src/bin/windows-surround/volume_link.rs)
links the Steam endpoint to that output. Verify the pair, endpoint and
route before comparing a hardware swipe with a Windows slider. A new
selection invalidates a pending change. See [volume behavior](WINDOWS-FEATURES.md#volume)
and [hardware checks](WINDOWS-VALIDATION.md).

## Apple AAC-ELD playback

In the [earlier codec comparison](https://github.com/Ripthulhu/ntpods/blob/93419b876d5cb438c8b589fdeff7f51cce948c96/docs/WINDOWS-AIRPODS-AUDIO-PROTOCOL.md#apple-aac-eld-playback)
the category-7 value for 256 kb/s began `00 FF` followed by

```text
4C 00 00 00  01 80  00 80 00 84 00 83 E8 00
```

The first six bytes encode vendor `0x004C` and codec `0x8001` little-endian.
The low 23 bits of the final three bytes encode the bitrate big-endian.
For 48 kHz stereo, a 480-sample audio unit advances the media clock by
10 ms. Count units separately from outer RTP packets when comparing
[Mac captures](research/MACOS-AUDIO-CAPTURE-2026-10-12.md) with the dongle.
