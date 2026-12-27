# NTPods ACX microphone driver

The microphone driver exposes a 48 kHz mono PCM16 capture endpoint on Windows 11
22H2 or newer. The daemon decodes AirPods AAC-ELD audio and feeds the driver;
recording apps use the Windows endpoint. See the
[microphone architecture](../../docs/hires-mic/PLAN.md) for the audio path.

Playback uses the separate `NTPodsAudio` driver on the AirPods AudioSink service.
Its shared render code lives in this directory's `Common/Render*` files; the
microphone device itself has only a capture circuit. See
[AirPods playback](../../playback/README.md).

The upstream [PortCls alternative](../mic-portcls) is retained for reference.
The current daemon and installer do not support it.

## Origin and license

This driver is based on Microsoft's
[ACX AudioCodec sample](https://github.com/microsoft/Windows-driver-samples/tree/main/audio/Acx/Samples),
which provides a ROOT-enumerated software device, a capture circuit and ACX on
KMDF. The sample's Microsoft Public License is retained in
[Microsoft-Public-License.txt](../../../licenses/Microsoft-Public-License.txt).
See [THIRD_PARTY.md](../../../THIRD_PARTY.md) for the unresolved licensing of
NTPods' additions.

NTPods replaces the sample audio source with PCM supplied over an IOCTL. Build
the matching driver, daemon and installer together using
[BUILD-WINDOWS.md](../../../docs/BUILD-WINDOWS.md). The complete installer creates
`ROOT\NTPodsMicACX` and provisions access before loading the driver. The old
single-driver installer refuses to run; [prebuilt](prebuilt/README.md) binaries
do not implement the current contract.

## Control bridge

The installer sets `AllowedUserSid` (REG_SZ) under
`HKLM\SYSTEM\CurrentControlSet\Services\NTPodsMicACX\Parameters`.
The `\\.\NTPodsMic` producer handle permits SYSTEM and that canonical local/domain
account SID. Missing or invalid configuration permits SYSTEM only. This ACL does
not restrict recording apps' ordinary access to the Windows microphone endpoint.
Only one producer handle can be open. If the driver cannot create the control
device, Windows receives the setup error before the capture endpoint opens.

| Request | Input | Output |
| --- | --- | --- |
| `WRITE_PCM` (`0x0022A000`) | 2–8192 bytes, even length, 48 kHz mono PCM16 | None |
| `STATUS` (`0x00226004`) | None | 4-byte activity counter, running stream count at 8 bytes, capture generation at 12 bytes |
| `FLUSH` (`0x0022A008`) | None | None |
| `WRITE_PCM_FOR_CAPTURE` (`0x0022A00C`) | 4-byte capture generation followed by the same PCM as `WRITE_PCM` | None |

The driver rejects invalid sizes. The daemon checks the running stream count to
detect capture demand. `FLUSH` clears queued speech and leaves the endpoint
open. Reads return silence until PCM arrives again. When muting or stopping,
the daemon must stop writes and flush under the producer lock.

The daemon requires a 12-byte status reply and tags every PCM write with the
capture generation observed before decoding. The first capture start and last
capture stop each advance this counter, skipping zero on wrap. Even if both
transitions occur between polls, the driver discards writes tagged for the
previous session and reports success so the producer can keep the uplink open.
A flush preserves the current generation. If the driver returns only four or
eight bytes, the daemon leaves the microphone unavailable until the driver is
updated. `WRITE_PCM` remains available to older producers.

Opening or closing the producer, starting the first capture, and stopping the
last capture also clear the ring. Reads and writes use at most two bounded
copies under the spin lock; underrun silence is filled after releasing it.

The jitter buffer normally trims a backlog above 160 ms back to 100 ms.
For larger capture packets, the target holds at least two packets and the high
watermark at least three. These limits accommodate bursty uplink packets without
allowing clock drift to grow the delay indefinitely. Thanks to
[@Gab4545](https://github.com/Gab4545) for diagnosing the original buffer buildup.

## Capture timing

The capture pin permits one hardware stream (`MaxStreams = 1`). Windows' shared
audio engine distributes it to recording apps. Competing direct kernel-streaming
capture must fail instead of consuming samples intended for another stream.

The timer tracks delay correction in 100 ns units and converts it to PCM byte
position after subtracting it from elapsed time. Position queries cannot move
backwards after a delayed callback. Overdue completions are queued through the
timer rather than called recursively. Packet numbers and start timestamps are
published together. The first packet starts at RUN. After a start or resume,
a query before the first new completion returns `STATUS_DEVICE_NOT_READY`.
The internal 64-bit packet counter continues across pauses.

RT buffers require exactly two nonempty packets aligned to PCM16 samples. Each
packet is at most 9,600 bytes (100 ms). The same maximum is advertised through
`DEVPKEY_KsAudio_PacketSize_Constraints2`; longer periods are rejected. The shared
constraint helper advertises a 4 ms minimum and a 5 ms RAW processing quantum.
These advertised values do not establish the period Windows chooses for a client.

Only event-driven hardware capture is supported. A single timer-driven buffer
returns `STATUS_NOT_SUPPORTED`: this engine does not implement ACX's required
page-aligned storage and incremental filling for that mode. An application's
timer-based WASAPI loop is distinct from the hardware buffer mode used by the
shared audio engine.

The circuit has no hardware volume node. Windows applies microphone levels in
software for shared-mode clients; exclusive-mode clients bypass that processing.

These rules follow Microsoft's [ACX streaming contract](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/acx-streaming),
[packet timestamp contract](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/acxstreams/nc-acxstreams-evt_acx_stream_get_capture_packet),
and [pin stream limit](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/acxpin/ns-acxpin-acx_pin_config).

## Shared playback bridge

`Common/RenderPipe.*` is compiled into the separate AudioSink playback driver.
It exposes one `\\.\NTPodsPlayback_<12-digit-address>` control device per pair,
with an exclusive backend handle and the installed-user/SYSTEM access policy.
Normal applications use the Windows output endpoint.

| Request | Input | Output |
| --- | --- | --- |
| `READ_PCM` (`0x00226400`) | None | Buffer: 8–3840 bytes, divisible by 8; returns available 48 kHz stereo IEEE Float32 frames |
| `READ_CURRENT` (`0x0022641C`) | Two DWORDs for version `1` and the generation from `STATUS` | Same buffer as `READ_PCM`. A changed generation returns zero bytes and leaves the new stream queued. Older drivers only support `READ_PCM`. |
| `READ_MULTICHANNEL_CURRENT` (`0x00226420`) | Three DWORDs for version `1`, generation and maximum frame count (1–480) | Provide exactly `16 + 32 × maximum frames` bytes. Returns a header and interleaved Float32 frames, or zero bytes if empty or stale. |
| `STATUS` (`0x00226404`) | None | Exactly 48 bytes |
| `SET_PROVIDER` (`0x0022A408`) | Two DWORDs: version `1`, ready `0` or `1` | None |
| `SET_CLOCK` (`0x0022A40C`) | Four DWORDs for version `1`, generation, interval in tenths and adjustment in ms | None |
| `QUERY_CLOCK` (`0x00226410`) | None | Exactly 64 bytes |
| `SET_RATE` (`0x0022A424`) | Two DWORDs for version `1` and generation, then a signed 32-bit rate in ppm (−1000 to +1000) | None |
| `WAIT_CHANGE` (`0x00226414`) | Exactly two DWORDs: version `1`, last observed sequence | Exactly one DWORD: nonzero sequence |

The version-4 status layout is eight DWORDs (version, sample rate, channels, bits
per sample, running streams, queued frames, dropped frames, generation), followed
by a 64-bit Bluetooth address and two DWORDs (provider ready, device online).
The backend checks the address before routing audio. Version 4 always describes
the 48 kHz stereo Float32 output of `READ_PCM` and `READ_CURRENT`. Both reads
downmix surround input for older clients. The backend also accepts the older
version-3 PCM16 bridge, using four-byte frames and reads up to 1920 bytes.
The render INF declares the shared-engine stereo Float32 default through
[`PKEY_AudioEngine_OEMFormat`](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/pkey-audioengine-oemformat).

The RAW render pin accepts 48 kHz stereo PCM16 and Float32, plus Float32
5.1 and 7.1. Each format accepts up to 19,200 input bytes per packet. A full
stereo PCM16 packet fills the 100 ms ring after exact conversion to Float32.

Each nonempty `READ_MULTICHANNEL_CURRENT` reply starts with four DWORDs
containing version `1`, generation, channel count and speaker mask.
Samples follow in ascending speaker-bit order. Supported masks are stereo
(`0x3`), 5.1 with back speakers (`0x3F`) or side speakers (`0x60F`), and
7.1 with both pairs (`0x63F`).
The frame count is `(returned bytes − 16) / (4 × channel count)`.
All reads consume the same queue. The mask stays fixed within a generation.

Every queue reset advances its generation; the backend must discard pending PCM
and encoded audio when it changes. The ring holds at most 100 ms and drops oldest
frames on overflow. Reads complete immediately. Provider closure, the last render
pause, power-down and removal clear queued audio. A provider marked unready stops
accepting PCM without removing an already available endpoint during codec changes.

`SET_RATE` adjusts the shared render clock. Positive values advance virtual time
faster. A nonzero rate requires one running stream. The driver must have
completed a packet with ACX data in the current generation within the past
250 ms. The rate expires after 15 seconds without a refresh. Zero cancels the
rate even if the producer stalls. A generation change returns the clock to
normal speed and preserves the accumulated time offset.

`SET_CLOCK` supersedes any fractional rate. An interval of 10 with a zero
adjustment cancels both. While a finite adjustment is armed or active, the
driver rejects `SET_RATE`. In `QUERY_CLOCK`, virtual time reflects both controls
and real time follows QPC. The phase, interval and frame counters track the
finite adjustment only. The driver caps the phase shift at the requested
budget. The effective interval can be 10 while an active adjustment waits
for a PCM completion. At the cap, a late packet must show the expected
direction of drift and fall no more than 1 ms short of the budget after the
full PCM span. The ten-second watchdog still applies to stalled streams.
Older drivers can reject `SET_RATE` without changing
the clock.

`WAIT_CHANGE` returns immediately for sequence zero or a changed sequence;
otherwise it waits for PCM, producer start/stop, provider readiness or online
state changes. It does not consume PCM. The sequence skips zero on wrap. A
manual WDF queue owns at most one pending wait per exclusive provider handle
and handles cancellation. Packet delivery captures the request and its
sequence together, then completes it after releasing both the render and
packet spin locks.
Provider closure and device removal drain pending requests.

The backend cancels and drains its overlapped wait before releasing its buffers
or handle. Older drivers can reject this optional request without changing the
status ABI; the backend then retains 1 ms polling. Runtime notification
failure uses the same fallback.

See [`RenderPipe.h`](Common/RenderPipe.h) for request layouts and
[`RenderRing.h`](Common/RenderRing.h) for the multichannel reply and queue limits.

## Checks

The full Windows build checks capture setup failures, cleanup and retry with
KMDF stubs. It also runs the bridge, render, notification ownership and
packet-constraint tests. Backend tests check cancellation of pending
overlapped I/O using a local Windows pipe, without loading a driver.
A portable microphone check can also run from this driver directory:

```sh
c++ -std=c++17 -Wall -Wextra -Werror -fsanitize=address,undefined \
  tests/mic_bridge_test.cpp -o /tmp/ntpods-mic-bridge-test
/tmp/ntpods-mic-bridge-test
```

It exercises production request/SID validation, stale writes across capture
restarts, ring buffering, timing arithmetic, delayed callbacks, resume offsets
and malformed packet layouts without loading the driver. It cannot measure Bluetooth clock drift or capture glitches.

Installed checks must cover producer ACLs, concurrent shared-mode recording,
level changes, pause/resume, producer exit, sleep/removal and Driver Verifier.
See [WINDOWS-VALIDATION.md](../../../docs/WINDOWS-VALIDATION.md) for hardware coverage.
