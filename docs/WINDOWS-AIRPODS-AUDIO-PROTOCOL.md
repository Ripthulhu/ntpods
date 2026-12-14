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
[Mac captures](MACOS-AUDIO-CAPTURE-2026-10-12.md) with the dongle.

## Game Mode and recovery

The [USB features](../windows/daemon/src/dongle_control_protocol.rs) separate
the live request (4), profile state (9), saved target (29) and a manual
restart (27). The current default target is 60 ms. The user can save 30 or
15 ms while idle. The Pico maintains a separate 20 ms running USB reserve.

A delay reply can describe the old receiver depth at the moment of a
change. Treat zero as unknown. Compare the reply, transition and subsequent
stream state before interpreting a hitch. Even a fresh report cannot
measure end-to-end acoustic latency. For pacing and resume details, see
[Game Mode on the Pico](https://github.com/Ripthulhu/airpods-dongle/blob/main/docs/GAME-TRANSITION.md#game-mode-receiver-target).

**Restart Audio** suspends and restarts stereo on the current connection
when playback is active and the microphone is idle. Record the active
source, selected Game Mode and whether playback restarted before comparing
two runs.

## High-quality microphone uplink

On compatible pairs the Pico handles the AACP `0x58` uplink and publishes
S16 microphone PCM through USB. Feature 32 reads timing counters without
recording content. Keep microphone state in the test report, especially
when comparing a pause, phone takeover or role change. The spatial player
requires an idle microphone.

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
