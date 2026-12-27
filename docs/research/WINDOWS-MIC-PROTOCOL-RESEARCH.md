# Microphone protocol sources and open questions

Sources and unresolved questions behind the
[microphone implementation](../WINDOWS-AIRPODS-AUDIO-PROTOCOL.md).

## Pinned sources

| Source | Revision | Contribution |
| --- | --- | --- |
| [LibrePods Linux PR 655](https://github.com/librepods-org/librepods/pull/655) | [99b0e580](https://github.com/LuanAdemi/librepods/tree/99b0e580a93f2a26647f89816895ca1e5f70a3ec) | Control sequence, demux, FFmpeg decoder and Linux recovery |
| [Android rewrite](https://github.com/librepods-org/librepods/tree/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c) | `34076c85` | Matching commands, timestamp field and in-app recording |
| [Android PR 723](https://github.com/librepods-org/librepods/pull/723) | [5afad4dc](https://github.com/IvanChanPing/librepods/tree/5afad4dc4de5016a57c1e521b27d044d2e738047) | Bounded decoder worker; author reported compile/unit checks only |
| [Linux PR 774](https://github.com/librepods-org/librepods/pull/774) | [96344dae](https://github.com/injkgz/librepods/tree/96344dae683465e4b5ca036b62d1d08c79be9aff) | FDK-AAC/PipeWire implementation; author reported Pro 3 start/stop coexistence |
| [USBPods two-way fork](https://github.com/han-um/USBPods-Pico2W-2-way-audio-implement/tree/d18d083bc52de3143d8d922c4abaae865cc0dc28) | `d18d083b` | AACP uplink and AAC-ELD playback on Pico 2 W |
| [NTPods upstream](https://github.com/arctumn/ntpods/tree/188e45df20259b616ce155be812086259d1a2488) | `188e45df` | Baseline Windows transport |
| [FFmpeg AAC decoder](https://github.com/FFmpeg/FFmpeg/blob/n7.1/libavcodec/aac/aacdec.c) | `n7.1` | ELD format, frame size and flush behavior |

## Coding rate and presentation clock

The Linux, Android and Pico sources agree on PSM `0x1001`, AACP opcode `0x58`,
the start/stop packets, a 22-byte uplink header and AU records containing
`timestamp:u32le, length:u8, data:length`. They use ASC `F8 E6 30 00`:
AOT 39 / ER AAC ELD, mono, 48 kHz coding configuration, 480 samples per AU.

The [Linux decoder](https://github.com/LuanAdemi/librepods/blob/99b0e580a93f2a26647f89816895ca1e5f70a3ec/linux-rust/src/audio/eld.rs)
presents those samples at 64 kHz. The other Linux decoder and Pico follow the
same assumption. NTPods resamples to a 48 kHz Windows input, producing roughly
360 samples per AU after resampler delay: 7.5 ms per AU, or 30 ms for four AUs.

Source agreement and local speech pitch/speed checks support this conversion.
They do not establish exact clock calibration or long-run drift. The ASC
establishes the coding format, not the presentation clock. FFmpeg's
`decode_eld_specific_config` and `aac_decode_er_frame` support validating
480 mono float samples at 48 kHz before resampling.

## Packet time and audio positions

The [Pro 3 / 9B47 uplink writer](https://github.com/Ripthulhu/librepods/blob/36bd93db73230db9a80fe48bd24f0927693e5b34/docs/airpods-pro3-9b47/evidence/audio/microphone/FINDINGS.md)
collects four access units (AUs) per complete batch. At 180 source ticks per
AU and 24,000 ticks per second, each AU spans 7.5 ms. The batch contains
30 ms of audio. End-to-end microphone delay and the playback buffer target
are separate measurements.

The [Android comparison](https://github.com/Ripthulhu/librepods/blob/36bd93db73230db9a80fe48bd24f0927693e5b34/android/HQ-COMMUNICATION.md#comparing-packet-arrivals-and-microphone-clocks)
and [Pico timing report](https://github.com/Ripthulhu/airpods-dongle/blob/main/docs/USB-CONTROL.md#microphone-timing)
use offsets from the start of the received `0x58` subtype 1 packet.

| Offset | Interpretation on Pro 3 / 9B47 |
| --- | --- |
| 18 | Little-endian 32-bit packet clock. Both clients compare steps in milliseconds. The writer trace alone leaves the underlying clock's units and epoch open. |
| 22 onward | Each AU starts with a little-endian 32-bit position, a byte count and encoded data. The nominal position step is 180 ticks. |

The writer can adjust positions after a batch. Compare gaps within a packet
and across packet boundaries separately. An unusual step alone cannot prove
loss. Host callback timing includes scheduling delay. Neither measure resolves
how 180 source ticks correspond to 480 decoded samples, or whether another
firmware uses the same clocks.

The Windows [packet parser](../../windows/daemon/src/aap/microphone.rs)
checks every record before decoding. It accepts variable batch sizes and
requires at least two encoded bytes per AU for the initial 14 bits of mono
ELD fields. That minimum cannot detect every truncated payload.
NTPods counts position deltas, repeats and backward steps without saving
audio. These counters never reorder, discard or conceal audio.

The older Linux and USBPods demuxers skip the AU position. Android's
[MicrophoneFrame](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/android/app/src/main/kotlin/me/kavishdevar/librepods/data/audio/MicrophoneFrame.kt)
exposes it, but the recording service passes only the AU to the decoder.
PR 723's [decoder](https://github.com/IvanChanPing/librepods/blob/5afad4dc4de5016a57c1e521b27d044d2e738047/android/app/src/main/java/me/kavishdevar/librepods/audio/AacEldAudio.kt)
generates timestamps in 7,500 µs steps.

## Stereo coexistence and recovery

Recovery depends on the host audio path:

| Source | Stop/recovery behavior |
| --- | --- |
| PR 655 | Schedules an A2DP reset after start and stop; restarts after two seconds without SDUs |
| Android rewrite | Sends Stop, disconnects A2DP, waits 500 ms and reconnects |
| PR 774 | Author reported Pro 3 playback retained across toggles without a service reset |
| USBPods | Owns the Bluetooth stack and AAC-ELD playback; uses the same mic commands and a two-second watchdog |
| NTPods native playback | Bounded AVDTP suspend/restart with fresh encoder state; endpoint stays present |

These implementations provide no alternate Stop packet or acknowledgment that
confirms stereo recovery. Quiet uplink proves only that microphone packets
stopped. PR 774's report and the Pico
[coexistence report](https://github.com/librepods-org/librepods/pull/655#issuecomment-4980170555)
show that a full Bluetooth-service reset is not universal.

The older Windows/Alternative A2DP path had two recovery failures:

| Failure | Recovery |
| --- | --- |
| Quiet uplink after a long recording, but only one audible playback channel | Audio-service reset restored both channels |
| Static after reinsertion; decoder/resampler resets were insufficient | Stop with both buds out, recover playback, then start a fresh stream |

Check audible left/right playback after capture; endpoint presence and decoder
success cannot confirm it. See [Windows validation](../WINDOWS-VALIDATION.md) for
current native-playback results and limits.

## Conversation Awareness during capture

PR 655 optionally disables device Conversation Awareness through control
`0x28=2`, then restores it after capture. NTPods restores host volume ducking and
ignores host ducking events during capture; it does not change that device
setting. No capture establishes that this difference caused reinsertion static.

Any temporary device override must own its restoration: override only a known
enabled state, preserve explicit user changes, and restore only on the same
connection. Do not persist a temporary disabled value. Process or power loss
cannot guarantee restoration, so a blind off/on pair is insufficient.

## Decoder and buffering constraints

[NTPods upstream PR 7](https://github.com/arctumn/ntpods/pull/7) reported Pro 3 SDU
arrival gaps of roughly 26 ms median, 56 ms p95, 78 ms p99 and 91 ms maximum.
A 32 ms cushion underran and a 64 ms watermark discarded bursts. The microphone
buffer normally trims a backlog above 160 ms back to 100 ms. Measure the current
producer before reducing either.

NTPods validates complete SDUs and fixed decoder output, rejects corrupt or
nonfinite samples, bounds resampler output, and clears old audio after invalid
input or a two-second packet gap. A five-second decoded-PCM watchdog stops a
stalled capture through bounded recovery. Valid silent PCM counts as progress.
These checks cannot detect every acoustically wrong but valid signal.

Preserve the [FFmpeg send/receive contract](https://ffmpeg.org/doxygen/7.1/group__lavc__encdec.html):
an input can produce zero or multiple outputs, and output must be drained to
`EAGAIN`. The [resampler API](https://ffmpeg.org/doxygen/7.1/group__lswr.html)
provides capacity, delay and compensation queries. Clock compensation needs a
measured error before it can improve this path.

Long-run calibration needs wall time, decoded/delivered sample counts,
underrun/overflow counts and an acoustic reference. Keep arrival delay,
decoder delay, driver buffering and recovery time separate. Repeat both-bud
reinsertion, single-bud handoff, case closure, sleep/resume and capture failures
on each supported microphone profile.
