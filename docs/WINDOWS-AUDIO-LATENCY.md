# Windows audio latency

**Game Mode** starts enabled at **60 ms** for direct Bluetooth playback.
Choose 15, 30 or 60 ms under **Audio → Advanced Audio**. The target is a
request to the AirPods. To measure sound at the ear, use the
[acoustic procedure](#measurement). The [Pico](PICO-DONGLE.md) manages
its own buffering and Bluetooth timing.

| Quantity | Native playback | Where to check |
| --- | --- | --- |
| Windows engine period | Requests 5 ms when supported | [Shared-engine probe](#manual-checks) |
| PCM source reserve | 20 ms for AAC-ELD, 30 ms for AAC | [Scheduling and priming](#implementation) |
| Receiver target | 60 ms by default in Game Mode, 150 ms on restoration | [Automatic policy](#automatic-receiver-buffer-policy) |
| Media flush timeout | 60 ms for all Game Mode targets, 200 ms normally | [Channel setup](#earbud-delay-and-buffer-control) |
| Receiver delay | Latest AVDTP report in tenths of a millisecond | [Report fields](#earbud-delay-and-buffer-control) |
| Local sender delay | Time lost between successful submissions | [Playback windows](#playback-windows) |

These values describe overlapping work, limits or observations. Adding
them together cannot predict listening delay. For stream setup and packet
layouts, see the [audio protocol](WINDOWS-AIRPODS-AUDIO-PROTOCOL.md).

## Earbud delay and buffer control

NTPods requests `GET_ALL_CAPABILITIES`, falls back to `GET_CAPABILITIES` when
unsupported, and negotiates Delay Reporting category `08 00` when offered.
It acknowledges valid `0x0D` reports addressed to the local SEID in Configured,
Open and Streaming states, including reports received while waiting for Open
or Start. [AVDTP 1.3, section 8.19](https://www.bluetooth.org/DocMan/handlers/DownloadDoc.ashx?doc_id=260860)
requires the initial report after configuration, before Open. IPC exposes
negotiation through `playback_delay_reporting` and the latest report through
`playback_delay_tenths_ms`. The latter preserves the big-endian 16-bit value in
0.1 ms units. Null means no report. [WinUI](../windows/winui/NTPods.WinUI/Controls/PlaybackReport.cs)
omits zero and `0xffff` from the displayed delay. It never substitutes the
requested AACP buffer target for a missing reading. See
[session.rs](../windows/daemon/src/playback/session.rs) and
[peer_response](../windows/daemon/src/playback/protocol.rs).

The [buffer controller](../windows/daemon/src/playback/buffer.rs) sends AACP
control `0x0B` with a four-byte little-endian millisecond target. The AAP
write and AVDTP delay report have no shared request ID. A new report may
still describe the previous buffer depth. No remote setting readback has
been established.

Before a coordinated write, the daemon drains signaling until an empty
read, then saves the report counter. Each poll handles at most eight
packets. A full batch defers the write. A subsequent report can repeat a
value, but it must have a new serial to count. Zero and `0xffff` cannot
confirm a target.

The [Windows driver](../windows/drivers/aap/README.md) sets media flush
timeout at channel open. Changing it requires a brief stop to reopen
the stream. Signaling and the Windows audio device remain available.
The inspected BthPort version marks finite-timeout media flushable and
protects reliable traffic on controllers with nonflushable packet support.

### Automatic receiver-buffer policy

You can change the target while Game Mode is off. NTPods saves the switch,
target and [Adaptive buffer](#adaptive-buffer) preference together in
`playback-game-mode.json`.

[Preference loading](../windows/daemon/src/playback/selection.rs) preserves
a saved Off switch and valid manual targets. A missing, malformed or
unsupported saved target falls back to 60 ms. Selecting 60 ms clears
adaptation. Invalid commands fail without changing the saved choice.

While Game Mode is on, NTPods requests the selected target during native playback
with the microphone idle. Turning it off waits for restoration before saving
the choice. Game Mode preserves the PCM format, codec, bitrate and volume.

NTPods reads the paired device's cached SDP PnP record once per playback
session. Bit 20 of the 64-bit Apple attribute `0xA001` enables this policy for
AAC-ELD. A cleared bit disables it. Missing or invalid records retain the existing
Pro 3 (A3063/A3064/A3065) fallback. Pro 3 also retains its tested AAC path.
The query uses the Windows cache without starting an over-air SDP lookup.

Game Mode requires a live control session, no conflicting audio route,
negotiated Delay Reporting and compatible clock and flush drivers. The first
request needs a valid positive delay report. NTPods reopens the media channel
with a 60 ms flush timeout before the first audio packet or, if the stream
becomes eligible later, during a coordinated restart. It waits at least
500 ms after Start before sending the first AACP buffer request.

A short initial delay can come from the previous stream. For all three Game
Mode targets, an initial report of 0.1–60 ms (DelayReport values 1–600)
triggers a refill, even if it matches the selected target. Higher valid
reports skip the refill.

1. NTPods requests 150 ms and waits up to two seconds for a fresh, valid delay
   report. If the receiver still reports less than 150 ms, NTPods temporarily
   shortens the host clock interval to 0.9 times normal to fill the gap.
2. Once the driver confirms the adjustment has finished, or if no adjustment
   was needed, NTPods waits another 500 ms at the normal rate.
3. NTPods sends the game target on the same media channel and waits
   up to two seconds for a fresh delay report. A microphone request,
   handoff or teardown cancels any pending reduction.

For a missing or invalid target report after a successful automatic
write, the clock stays at nominal and adaptation stops for the hold.
Refill and restoration still need their own reports. The driver caps
each adjustment at ten seconds. Entry, including a refill, has a
15-second deadline. Restoration has its own 15-second deadline.
A settled automatic target can remain active throughout playback.

### Coordinated 30 ms Game Mode

With native AAC-ELD and one frame per packet, a fixed 30 ms request
follows any startup refill. An adaptive 30 ms minimum starts at 60 ms.
Changing between 60 and 30 ms can retain the media channel, RTP sequence
and 480-sample packet size. Both targets use the same 60 ms flush timeout.

For coordinated changes, truncate the new report to whole milliseconds
and take its absolute difference from the target. Subtract 10 ms if the
difference exceeds 10 ms, except for a 150 ms target. A longer interval
(1.1×) drains a full receiver and a shorter one (0.9×) fills a shortfall.
The driver returns to its normal rate after the finite change.

| Single-frame AAC-ELD policy | Handling of excess reported delay |
| --- | --- |
| Saved 30 ms, including adaptive changes | Apply the finite adjustment. A 150 ms report at a 30 ms target calls for 110 ms of drift over about 1.21 seconds. |
| Fixed 60 ms at startup | Apply the same adjustment. A 140 ms report at a 60 ms target calls for 70 ms of drift over about 770 ms. |
| Fixed 60 ms after a live refill | Keep the extra headroom. |
| Saved 15 ms, including a temporary adaptive 30 ms target | Skip slowdown. The separate [fractional controller](#fractional-clock-control) is opt-in. |

Grouped packets and AAC also skip automatic slowdown when the report
meets or exceeds the target. The 150 ms startup refill can speed up a
short receiver. Restoration uses the full difference at 150 ms.

### Adaptive buffer

**Adaptive buffer** is off by default. WinUI offers it for native AAC-ELD
with a saved target of 15 or 30 ms. Choosing 60 ms clears the preference.
The [policy](../windows/daemon/src/playback/adaptive.rs) uses the saved
target as a minimum and measures the spacing of successful local sends
once Game Mode settles. It requires one AAC-ELD access unit per packet.

When a gap reaches the current target, NTPods can request a larger buffer
with 5 ms to spare, capped at 60 ms. From 15 ms, a gap of 15–25 ms selects
30 ms and a longer gap selects 60 ms. From 30 ms, a gap of at least 30 ms
selects 60 ms. Gaps over one second reset the observation period. After a
minute with every gap below the next lower step, the target can drop one
step toward the saved minimum. Proposals are at least two seconds apart.

Adaptive changes keep the media channel open. The live request appears
in `playback_buffer_target_ms`, while `playback_game_target_ms` keeps the
saved minimum. After a successful write, allow up to two seconds for a
fresh nonzero report and another 500 ms to settle. A write failure or
missing feedback stops adaptation for that hold. The daemon still needs
to restore 150 ms on exit.

### Live refill and restoration

After the automatic target settles, AAC-ELD can repeat the refill on the
same channel. The daemon rechecks ownership, microphone state, clock and
render generation. Refill precedes any adaptive change and returns to the
current target with the same 60 ms flush timeout.

| Evidence | Response |
| --- | --- |
| New zero delay report | Check for refill as soon as the target settles. A newer report supersedes the zero. A low positive report alone is insufficient. |
| Accumulated [sender delay](#playback-windows) above the larger of 30 ms and the current target | Check for refill. At fixed 30 ms only, a delay below 40 ms gives queued or due frames up to 30 ms to catch up. |
| Single-frame AAC-ELD at 15 ms | Also check a late packet leaving more than 15 ms of sender delay for at least 250 ms. A burst that catches up needs no extra correction. |

At fixed 30 or 60 ms with single-frame AAC-ELD, the daemon sends an
already encoded frame before processing the next due PCM block. Applying
an unchanged preference leaves the current stream alone.

At 15 ms, or at 30 ms with a saved 30 ms target, another live refill
requires a new incident, 60 seconds since the last refill and 30 seconds
of regular single-frame submissions. A same-channel Suspend and Start after
an overrun can also require these targets to settle and refill again with
fresh reports. Other targets retain the one-refill limit.

Pause, mic demand and playback-setting changes restore an explicit 150 ms target
and the normal 200 ms flush timeout before playback is re-primed. During a
[phone handoff](WINDOWS-AIRPODS-AUDIO-PROTOCOL.md#return-from-phone-playback),
NTPods keeps the paused media channel open. Once the AirPods release
audio to Windows, NTPods restores the 200 ms timeout before allowing playback
or microphone capture.

Keep active and pending manual mic requests block automatic entry.
While a worker waits for restoration, Stop, Disconnect and volume commands
remain available. Another start or route change must wait. Stop and
Disconnect supersede the pending command.

After successful restoration the policy can apply again. A session with
a previous successful hold may resume on a zero report without the initial
refill. A clock change still needs a fresh nonzero report. [Manual trials](#buffer-trial)
disable automation for the session.

If entry fails, ordinary playback resumes only after restoration and
priming. Automation remains disabled for the session. A failed restore or
uncertain media reopen stops playback. See [the receiver tests](#receiver-tests)
for hardware and simulation limits.

## Playback continuity

The current playback and microphone drivers check the stream generation under
the ring lock. A rapid stop and restart invalidates queued work from the previous
client. Older playback drivers cannot catch every change between polls. The
daemon requires a [microphone driver](../windows/drivers/mic/README.md#control-bridge)
that reports the capture generation and checks it on every PCM write.

The daemon retains partial reads until it can assemble a complete frame
and waits for encoder capacity before consuming more input. A quick
restart cannot join a partial frame to audio from a different producer.

A PCM overrun or a frame more than 100 ms late can trigger a suspend and
restart on the existing AAC-ELD channel. This requires continued ownership,
the same running producer, a settled clock and an idle microphone. NTPods
discards the backlog, restarts the encoder and primes the output again.
This can interrupt playback. The media channel must still have its expected
flush timeout, 200 ms normally or 60 ms during a settled Game Mode hold.
Another attempt on the same stream requires at least 60 seconds since the last
attempt and 30 seconds of sustained playback with at most 30 ms of accumulated
sender delay. Failed transport writes are never replayed.

If a local stall requires a new session and cleanup succeeds, NTPods keeps
the muted render reader open for existing Windows clients during the
one-second retry delay. Playback waits for a fresh link check. Disconnect,
cancellation or endpoint loss releases the reader. A failed receiver restore
blocks automatic retry. See the [native port map](WINDOWS-NATIVE-PARITY.md)
for the driver, encoder and recovery tests.

After parked silence, the daemon preserves the first accepted sound separately.
The [playback loop](../windows/daemon/src/playback/mod.rs) keeps the new
backlog only if the drop count is unchanged and the queued frames,
source reserve and two 480-frame periods total less than 4,800 frames.
One period covers the skipped read for the retained onset, the other a
late first read. With a 20 ms reserve, a 65 ms backlog is discarded.
A short retained onset is padded before new audio resumes.

## Windows requirements

Follow Microsoft's [Low Latency Audio](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/low-latency-audio)
and [ACX streaming](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/acx-streaming)
guidance. Query `IAudioClient3` for periods. Keep each packet index with
its QPC timestamp and preserve ownership and completion notifications.
Register time-sensitive threads with [MMCSS](https://learn.microsoft.com/en-us/windows/win32/procthread/multimedia-class-scheduler-service)
and [revert on the same thread](https://learn.microsoft.com/en-us/windows/win32/api/avrt/nf-avrt-avrevertmmthreadcharacteristics).
WASAPI clients can use event callbacks. The daemon needs its own driver
PCM notifications.

The circuits and driver INF audio interfaces publish a RAW 5 ms quantum
(50,000 HNS, zero sample count) with a 4 ms absolute minimum. Tests compare the
full INF property bytes with the circuit declaration and check short-packet
delivery and clock arithmetic. See Microsoft's
[packet constraints](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ksmedia/ns-ksmedia-_ksaudio_packetsize_constraints2)
and [processing-mode fields](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ksmedia/ns-ksmedia-_ksaudio_packetsize_signalprocessingmode_constraint).

### Automatic period request

When an app starts playback through the native AirPods output, NTPods requests
a supported 5 ms shared-engine period using
[`IAudioClient3::InitializeSharedAudioStream`](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient3-initializesharedaudiostream).
It selects the endpoint by the current pair's Bluetooth identity and native
driver, uses its existing mix format, and checks the negotiated period. A faster
supported period is retained. Unsupported periods, exclusive use and other
initialization failures leave ordinary playback working.

The client stays initialized without submitting audio or increasing the
running-stream count. It releases on idle or session end so it cannot
obstruct [exclusive access](https://learn.microsoft.com/en-us/windows/win32/coreaudio/exclusive-mode-streams).
A new playback start or render generation renews the request. Default
output, volume and routing remain unchanged.

### Manual checks

Use [test-audio-periods.ps1](../windows/playback/test-audio-periods.ps1) from a
source checkout with VS2022 C++ tools. Supply the exact Windows render endpoint
ID. The probe does not select or change the default output.

```powershell
# Query supported and current periods, without opening a stream.
./windows/playback/test-audio-periods.ps1 -EndpointId '<render-endpoint-id>'

# Request 5 and 10 ms in default/RAW mode, without starting audio.
./windows/playback/test-audio-periods.ps1 -EndpointId '<render-endpoint-id>' -Initialize

# Keep a silent shared client at 5 ms for 30 seconds while other apps play music.
./windows/playback/test-audio-periods.ps1 -EndpointId '<render-endpoint-id>' -HoldSeconds 30
```

After a driver timing change, run `-Initialize` while the earbuds have reported
their delay. Check each supported probe's `initialize` result for `0x00000000`.
The tool's exit code alone does not establish successful initialization.
Default and RAW 10 ms playback must still initialize when 5 ms is unavailable.

The hold accepts 1–120 seconds. It supplies silence to the existing
mixer and checks the active period before and after the hold. Release
does not force the previous period. Other clients can change it at any
time. `-SelfTest` checks the tool without hardware. See the [period checks](#period-checks)
for tested combinations and limits.

## Implementation

The playback loop, encoder IPC threads and both encoder workers request
MMCSS Audio scheduling. If unavailable, playback continues at ordinary
priority. The encoder reader and driver [PCM notifications](../windows/drivers/mic/README.md#shared-playback-bridge)
wake playback before its next frame or control deadline. Old drivers,
notification failures and active clock adjustments use a 1 ms polling
fallback. Control checks stay within 20 ms.

Both circuits report zero FIFO bytes and zero delay through the
[ACX latency callback](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/acxstreams/nc-acxstreams-evt_acx_stream_get_hw_latency).
Publishing receiver delay there can cause `AUDCLNT_E_BUFFER_SIZE_ERROR`.
WinUI reads it through IPC. See [endpoint startup](WINDOWS-AVRCP-VOLUME.md#startup-and-lifetime)
for the separate HFP connection wait.

The sample clock preserves AAC's 1,024 samples per frame (21.333… ms)
and AAC-ELD's 480 samples (10 ms). AAC can assemble an available frame
in three reads without waiting. The driver checks producer generation
before removing samples. Older post-read checks can lose the next
producer's first packet.

### Priming and playback queues

Codec negotiation determines the source reserve, so AAC fallback keeps
30 ms. The 100 ms ring is a capacity limit. Startup priming is separate.

| Single-frame AAC-ELD with Game Mode enabled | Priming |
| --- | --- |
| Start or return from parked silence at any target | Up to two 10 ms frames. Silent input counts toward both. |
| Media reopen after delay reporting becomes usable | Short primer at 30 or 60 ms |
| Same-channel recovery with the same render generation | Short primer for settled fixed 30 or 60 ms |
| Other recovery, including microphone reset | 100 ms |

A normal start discards negotiation backlog. The daemon keeps source
samples in order during priming. An empty read can produce scheduled
silence, which cannot prolong playback after the producer stops. On a
normal stop the daemon drains retained samples for up to 250 ms without
reading the stopped driver. A new producer, cancellation or Bluetooth
suspension clears retained audio.

### Render scheduling

Windows refills each of two ACX render slots after the [driver](../windows/drivers/mic/Common/RenderPackets.h)
announces completion. If the next completion is already due and the freed slot is
still empty, the driver allows a quarter period for refill, capped at 1 ms.
This only affects the next timer. The driver also keeps the original schedule
for slips of up to a quarter period, capped at 5 ms, so small recurring slips
cannot permanently consume the sender's reserve. A larger stall shifts the
schedule forward. Capture uses a separate timer.

After the daemon acknowledges a completed 1.1× interval adjustment, the
driver can gradually recover up to 20 ms of that shift. For a single
4–10 ms render stream, each completion can shorten the next wait by at
most 1% of the period, leaving at least 90% for Windows. The driver
counts only the delay past the following deadline. A slip over 25 ms or
a queue over 960 frames discards the outstanding recovery. A reset,
new rate request or missing, partial or dropped input disarms it. An
early timer recheck never spends the same adjustment twice.

These adjustments affect Windows completion timing and presentation
position. Sample counts and RTP timestamps stay intact. The driver does
not know the requested receiver target. It cannot recover an already
concealed packet or adjust the two earbuds independently.

### Playback windows

[Playback timing](../windows/daemon/src/playback/timing.rs) tracks queue
depth, late frames, encoder waits and gaps between successful local sends.
A send finishing at least ten seconds after the window began queues a
`playback window` summary. A failed send closes the window early. A new
Start discards a partial window and resets gap timing. Totals survive
a restart on the same channel. Check `skipped` for omissions. These
summaries contain no audio or device identifiers.

[Sender delay](../windows/daemon/src/playback/continuity.rs) accumulates when
the time between successful submissions exceeds the audio duration sent.
Faster submissions can make up the shortfall. A new Start resets the count.
The calculation uses completed audio frames, so a grouped AAC-ELD packet
counts every access unit and a fragmented AAC frame counts only at its final
fragment. The sender cannot confirm delivery to the earbuds.

| Field | Interpretation |
| --- | --- |
| `group_gap_us_max`, `nominal_group_us` | Compare complete packet groups, including the gap across windows. For two AAC-ELD units, 20 ms is normal and `gaps_ge_15ms` can rise. |
| `accepted_gap_us_max` | Includes individual AAC fragments. |
| `sender_debt_us_max`, `sender_debt_us_last` | Accumulated local delay for settled single-frame AAC-ELD, excluding intentional clock drift. Saturates one frame above the refill threshold. |
| `sender_debt_peak_au`, `sender_debt_peak_call_us` | First peak's one-based AU position and time in its local send call. Ignore when `sender_debt_samples=0`. |
| `render_missing`, `render_zero`, `render_gated` | Missing input replaced with silence, zeros submitted by Windows and packets silenced for mute or volume setup. Gated packets can overlap the first two counts. |
| `pcm_zero_frames` | Silent encoder frames, including priming. |
| `send_us`, `response_wait_us` in signaling logs | Driver send completion and reply wait including peer-command handling. |

ACX counter snapshots come from the first successful send and each
ten-second window boundary. A missing snapshot, reset or generation
change invalidates the interval. No PCM is saved.

### Saved frame limits

**Audio → Advanced Audio → Wi-Fi coexistence** applies only to AAC-ELD
Variable with its negotiated 256 kbps ceiling. The daemon saves the
selection in `playback-link.json`. AAC and fixed bitrate ignore it.

| Setting | Frame budget |
| --- | --- |
| Off (default) | Normal Variable mode |
| Automatic | 174 kbps on verified 2.4 GHz Wi-Fi. A verified absence removes the cap. Unknown or changing status retains the session's last budget. |
| Custom | 128–256 kbps in whole steps. Select Apply to save. |

Changing the active limit restarts the stream under the same mic and
trial guards as bitrate changes. Failed validation or persistence leaves
the previous stream and choice intact. Automatic checks run before
initial encoding and first Start, on return from idle or parked silence,
and when recovery or microphone use restarts the encoder. A Wi-Fi change
midstream waits for one of these boundaries. FDK changes quantizer and
pre-echo configuration when the budget changes.

At 174 kbps the worker caps each 10 ms frame at 217 bytes. Bandwidth is
15.5 kHz at 128 kbps, 17.5 kHz at 129–160 and 20 kHz above that. FDK
quality falls from 5 to 4 below 192 kbps. The worker verifies settings
and the daemon checks each AU. This limit does not specify average
bitrate. See [the Mac comparison](research/MACOS-AUDIO-CAPTURE-2026-10-12.md#host-encoder-link-adaptation)
and [worker tests](../windows/playback/encoder/README.md).

Band detection uses Microsoft's location-free
[`wlan_intf_opcode_realtime_connection_quality`](https://learn.microsoft.com/en-us/windows/win32/api/wlanapi/ne-wlanapi-wlan_intf_opcode#constants)
and connected-link frequencies. It does not scan or read SSIDs or BSSIDs.
Malformed and truncated replies are rejected. A confirmed 2.4 GHz link
takes precedence over unknown reports from other links. The policy
has no Bluetooth packet-loss feedback.

### Playback clock interface

NTPods applies one [render-clock mapping](../windows/drivers/mic/Common/RenderClock.h) to ACX packet scheduling, presentation
position and daemon frame deadlines. The microphone retains its normal clock.
The adjustment starts at a PCM packet boundary. The driver compares completed
frames with nominal elapsed frames. It caps the change in virtual time at the
requested drift, even between packets. A late packet can confirm completion
once the full PCM span has passed. A query alone cannot confirm completion.
A local ten-second limit restores the normal rate even if the daemon stops
responding. Expiry is reported as a failure, not achieved drift. Cancellation,
producer changes and provider closure preserve the accumulated clock offset, so
presentation position does not jump backward.

The exclusive playback provider handle exposes three clock IOCTLs.
Existing PCM, status and provider requests retain their layouts. All integer
fields are little-endian. Definitions are in
[RenderPipe.h](../windows/drivers/mic/Common/RenderPipe.h).

| Request | Input | Output |
| --- | --- | --- |
| `0x0022A40C`, set clock | Four `u32`: version 1, render generation, interval in tenths, drift in ms | None |
| `0x00226410`, query clock | None | 64-byte version 1 clock snapshot |
| `0x0022A424`, set rate | Two `u32` fields for version 1 and render generation, then signed `i32` ppm | None |

A nonzero rate requires one current producer and a submitted source packet
within 250 ms. It expires after 15 seconds without renewal. Zero cancels the
rate on the matching generation even if the producer stalled. The finite clock
command supersedes fractional control. The snapshot keeps the existing layout
and reports the resulting virtual time. Its phase describes finite adjustments.

Intervals 9 and 11 accept a drift of 1–500 ms and require one running render
stream. Interval 10 with zero drift cancels continuously. A generation mismatch
rejects the write. The snapshot reports real and virtual time in 100 ns units,
requested and effective intervals, completed and nominal frame counts, expiry,
and phase: idle (0), armed (1), active (2), completed (3), expired (4) or cancelled
(5). Packet completion timestamps remain real QPC timestamps.

### Fractional clock control

The ten-second AAC-ELD playback log includes the latest [timed WX estimates](SENSOR-PROTOCOL.md#framing-and-validation).
With clock control off, playback only samples reports already arriving.
With clock control set to `auto`, eligible playback requests timing reports
independently of the head tracking switch. The earbuds send timing and motion
together. A timing-only subscription uses the device timestamp and buffer
estimate, discards the pose and sends no motion events to apps. It does not
enable spatial rendering. The sensor traffic may increase battery use.

| Log fields | Interpretation |
| --- | --- |
| `wx_samples`, `wx_ms_min`, `wx_ms_mean`, `wx_ms_max` | Distinct estimates aged at most 100 ms in the range 1–500 ms. A window with none shows `wx_ms=unavailable`. |
| `wx_zero`, `wx_outliers` | Separate counts for ambiguous zero and values over 500 ms. |
| `wx_stale` | Distinct estimates already older than 100 ms when first polled. Repeated polls of the same timestamp do not increase this count. |
| `wx_short`, `wx_unavailable` | Accepted timed WX trailers and the subset marked unavailable (`0xffff`). One trailer per envelope, even for a pair. |
| `motion_other`, `wx_long` | Accepted poses without timed estimates and the subset in long packed WX format. |
| `motion_rejected`, `motion_busy` | Native timestamps rejected by the tracker and playback polls that could not acquire the tracker lock. |
| `clock_source`, `clock_ppm`, `clock_error` | Last fractional policy, requested rate and optional driver error code. Zero error means no failure was observed. |
| `clock_ppm_mean` | Measured change in virtual minus real time divided by elapsed driver time, in parts per million. Finite adjustments or missing snapshots invalidate this average. |
| `wx_decision_median_ms`, `wx_decision_slots`, `wx_decision_slots_le_5ms` | Most recent five-second decision when the window ends in Feedback. Median of the last valid reading per occupied slot, occupied slot count and number of those slots at or below 5 ms. |
| `wx1_median_ms`, `wx1_slots`, `wx1_dips`, `wx1_guard`, `wx1_ppm` | First covered decision in the log window. Dips count slots containing any 1–5 ms reading, even if a later sample replaced it. Guard is 1 when protection raised the requested rate. Subsequent decisions use `wx2_` and `wx3_`. |

An estimate describes the receiver's buffer at one sampling instant. It cannot
confirm delivery of any packet, acoustic latency or the origin of a stereo glitch.
The separate AVDTP delay report uses tenths of a millisecond and may be infrequent.

The motion counters measure reports received between tracker snapshots.
The clock samples only the latest fresh estimate, so `wx_samples` can be
smaller than the number of usable trailers. If `wx_long` rises and
`wx_short` stays zero, check the host's Device ID advertisement first.
With the native NTPods Audio driver running, the [daemon](../windows/daemon/src/wx_host.rs)
checks the local Bluetooth database before device discovery and periodically
afterward. On a single radio with one compatible primary Apple Device ID
and no conflicting record it advertises A001 bit 3. It reads back the result,
rechecks after radio changes and releases its own registration at shutdown.
The primary identity stays intact. The compact supplement keeps the captured
9B47 seven-field query within its 64-byte response budget.

The advertisement is host-wide and does not start head tracking or initiate
a connection. The earbuds may need a fresh Classic link to query it again.
The separate AACP Fast Connect command affects sensor discovery and is
unnecessary for this advertisement.

To try the experiment, set `NTPODS_ELD_CLOCK_CONTROL=auto` in the daemon's
environment before launch. Use the matching ACX driver, Pro 3 firmware 9B47,
native Game Mode at 15 ms, Adaptive buffer off, one AAC-ELD access unit per
packet and the 48 kHz RTP clock. The default `off` leaves diagnostics active.
The [controller](../windows/daemon/src/playback/fractional.rs) only starts after
a fresh 15–500 ms AVDTP report for that target and 500 ms of settling.

The sensor worker shares one verified native service with manual and spatial
users. Each eligible send renews a 300 ms lease for that playback session,
including while the requested correction is zero. A pause, handoff, mic request
or teardown releases playback ownership without stopping another owner.
If the timing stream alone produces no 1–500 ms estimate for five seconds, the
worker stops it and the driver can continue using its fallback rate.

* With no motion readings, the initial estimate gives a small positive rate
  capped at 100 ppm. The model uses 0.735 ppm per millisecond above 20 ms,
  allowing 5 ms for the midpoint of each 10 ms packet.
* Every five seconds, the controller takes the median of at least 20 of 25
  occupied 200 ms slots, including the final slot. Above 20 ms it slows by
  25 ppm per millisecond of excess. From 20 down to 15 ms it gradually restores
  the initial positive rate. A 140 ms startup report gives +88 ppm at 15 ms
  and +44 ppm at 17.5 ms. Below 15 ms it adds 25 ppm per millisecond of
  shortfall. The absolute limit remains 1,000 ppm.
* Repeated dips can raise the rate to +300 ppm for the next five seconds.
  This advances the sender by 1.5 ms relative to nominal time. It leaves the
  15 ms receiver request and any stronger positive correction intact. Each
  qualifying decision needs a median at or below 23 ms and a new 1–5 ms
  reading. Two such dips must be separated by at least one intervening
  200 ms slot, within the current window or across it and the preceding
  covered window with a median at or below 23 ms. A clean window releases
  the guard. High medians, insufficient coverage or a sensor reset discard
  the history. Zero readings do not count as dips.
* Sparse readings return to a bounded 0–100 ppm estimate. After valid
  feedback, this fallback includes 15 ppm of extra margin to reduce underrun
  risk at the cost of potentially higher delay. While slowing down or guarding, a stopped
  motion subscription or over 500 ms without useful readings triggers the
  fallback early. A change of primary earbud cancels steering.
* The driver and encoder use the same timeline. Positive ppm advances both.
  Each packet still contains 480 samples per channel and advances RTP by 480.
  Sender delay accounting subtracts intentional clock drift. Changing rate
  requires no suspend, new buffer request, sample edit or encoder restart.
* A new START invalidates the previous observations. A handoff, mic request,
  refill or teardown cancels the rate. A rejected rate disables further
  steering for that session. An older driver can therefore continue playback.

The coefficients come from offline modeling of 9B47. Validate both passive
and controlled runs at the same target, codec and volume over a long session.
Compare the measured rate, WX coverage, send gaps, Windows render counts and
any audible glitches. A requested 15 ms buffer alone cannot establish that it
stayed there.

### Packet and source-reserve overrides

The [daemon settings](../windows/daemon/src/playback/settings.rs) read these process variables.

| Variable | Default | Diagnostic override | Effect |
| --- | --- | --- | --- |
| `NTPODS_ELD_AUS_PER_PACKET` | `1` | `2`, `3` | Group two or three 10 ms AAC-ELD frames instead of sending each frame immediately |
| `NTPODS_PLAYBACK_RESERVE_MS` | `20` for AAC-ELD, `30` for AAC | `20`, `30`, `50` | `20` requires AAC-ELD. `30` and `50` work with either codec |
| `NTPODS_ELD_RTP_CLOCK` | `48000` | `monotonic`, `1000` | Sample-count clock, or elapsed host milliseconds with `monotonic` |
| `NTPODS_ELD_CLOCK_CONTROL` | `off` | `auto` | Enable [fractional clock control](#fractional-clock-control) on supported 15 ms streams |
| `NTPODS_ELD_RTP_SSRC` | `0x11223344`, or `0` with an explicit `monotonic` clock | `0`, `0x11223344` | Isolate the RTP source identifier |

Invalid values reject playback. Values are read when the backend opens a playback
session. They are not saved in app settings. Codec selection, saved bitrate
preferences and Bluetooth flush settings stay unchanged. The selected packet count is
included in MTU checks on initial setup and every media reopen.
The reserve applies to both wall-clock and driver-clock scheduling, including
pause/resume and microphone recovery.

Quit NTPods from its tray menu first. Closing the window only hides it.
To compare packet grouping in PowerShell 7.4 or later, start a separate
session with one change.

```powershell
$app = 'C:\Program Files\NTPods\winui\ntpods-winui.exe'

Start-Process -FilePath $app -Environment @{ NTPODS_ELD_AUS_PER_PACKET = '2' }
```

The child app passes these values to its backend. Check the startup diagnostic
in `%LOCALAPPDATA%\NTPods\daemon.log` to confirm the selected values. To restore
the defaults, quit and open NTPods normally outside the override process.
No user or machine environment variables are written. An explicit `20` override
rejects an AAC fallback. Omit it to use the codec's default.
Completing an earbud-buffer trial does not clear these process values. Its
restoration covers only the earbud target, clock adjustment and Bluetooth flush.

One 321-byte AU plus headers takes 337 bytes. Two need 662 bytes and
three need 987. Initial setup and media reopen enforce the negotiated
MTU and bitrate limit. Larger groups hold the first AU longer. Keep
track, codec, bitrate and volume fixed between runs.

The default advances the AAC-ELD timestamp by 480 per 480-sample frame and uses
SSRC `0x11223344`. The `1000` override advances by 10 per frame. The explicit
`monotonic` override uses SSRC zero and stamps elapsed host milliseconds immediately
before media submission. Its epoch begins before Start and resets with the encoder
on pause/resume, microphone recovery and media reopens. It does not count
wall-clock adjustments or time spent paused. Timestamps wrap at 32 bits. RTP
packet sequence continues within the session.

The SSRC can be overridden independently. These choices preserve audio payloads,
packet deadlines and the Windows render clock. AAC retains its 90 kHz sample
clock, including when selected as a fallback.

Both millisecond overrides caused a peer Suspend in [Pro 3 tests](#rtp-clock-comparison).
Stop the test if playback suspends or delay rises. Quit and reopen without
overrides to restore the tested 48 kHz clock and default SSRC. Test
pause/resume and microphone recovery separately.

### Buffer trial

The diagnostic IPC command `set_playback_buffer` requires compatible
AAP and playback drivers. The [controller](../windows/daemon/src/playback/buffer.rs)
restores automatic settings and disables automation for the session.
It leaves saved preferences unchanged.

| Input | Requirements |
| --- | --- |
| `target_ms` | 15, 30, 60, 80, 100, 120 or 140 |
| `restore_ms` | Explicitly choose a higher value from 80, 100, 120, 140, 150, 300 or 500. The daemon cannot read the original setting. |
| Playback | Native stream, accepted Start at least 500 ms ago, a delay report in this session and idle microphone |

The media channel reopens with a flush timeout equal to the trial target
or 60 ms, whichever is greater. After Start and 500 ms of settling, the
daemon drains signaling, sends AACP `0x0B` and waits two seconds for a
fresh delay report. Invalid reports do not extend the deadline. The drift
limit is 500 ms. At 15 and 30 ms, the whole-millisecond difference must
also be within 500 ms, even if the trial skips slowdown. These two trials
keep normal cadence when delay meets or exceeds the target. Other targets
and restoration use the [finite clock calculation](#coordinated-30-ms-game-mode).

The trial ends on missing feedback, unexpected clock reset or timeout.
Codec, bitrate and manual mic changes stay blocked. Restore after 30 seconds,
or earlier for cancellation, capture demand or connection changes. On a
live stream, finish the clock adjustment and settling interval, reopen at
200 ms and prime the encoder and PCM queues before microphone startup.

On teardown the playback thread cancels the clock adjustment and attempts
restoration before closing AAP, without waiting for another report or
reopening the stream. Even a failed target write requires a restore
attempt. A failed restore blocks further trials and capture until the
connection closes. The driver resets its clock on provider loss. A crash
or Bluetooth loss can prevent the restore command from arriving.

IPC publishes the requested target in `playback_buffer_target_ms` and failures
in `playback_buffer_error`. Sending `target_ms: null` cancels the trial. With a
test build running and audio playing, the
[trial client](../windows/playback/test-buffer.ps1) displays delay reports and
requests restoration when it exits. It plays no audio and does not adjust volume.

```powershell
pwsh -File windows/playback/test-buffer.ps1 -TargetMs 60 -RestoreMs 150
```

The trial keeps the Windows output, codec, bitrate, packet grouping
and source reserve unchanged. See [the Pro 3 checks](WINDOWS-VALIDATION.md#earbud-buffer-control).
Windows hardware coverage of the 15 and 30 ms trials remains open.

## Measurement

Compare timestamped Windows loopback with a wired microphone beside an AirPod.
Use each capture packet's first-sample QPC value, which
[WASAPI returns in 100 ns units](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudiocaptureclient-getbuffer).
Reject clipping, bad timestamps, discontinuities within markers and weak matches.
The wired capture path contributes an uncalibrated offset. Use unique markers
for longer tests so repeating tones cannot hide a whole-period delay.

Record queue age, encode/send time, negotiated period and missed deadlines
alongside acoustic results. Use Microsoft's
[WPR media tracing procedure](https://learn.microsoft.com/en-us/windows-hardware/test/wpt/optimizing-windows-devices-for-multimedia-experiences-exercise-2)
to investigate glitches. Keep recordings and device identifiers outside the repo.

Run sustained playback under load and with the high-quality mic active. Check
mic stop/recovery, repeated playback starts, sleep/resume and Pro 1 and Pro 3. Measurements are in the
[validation record](WINDOWS-VALIDATION.md#playback-latency-investigation).

## Evidence and limits

### Receiver tests

Offline AAC-ELD replays used the 0.3.20 Windows package. With 48 kHz
stereo after startup, a virtual receiver with a settled 60 ms margin
accepted simulated 55 and 60 ms holds. An 85 ms hold made three packets
late per affected ear. The model concealed two and emitted silence for
one. With a 150 ms margin, none arrived late. A left-only 85 ms hold
produced three different decisions between ears at 60 ms. These are
model outcomes. They cannot establish radio reliability, actual earbud
concealment or an acoustic latency bound.

The six-minute stereo encoder comparison produced identical bytes on
0.3.19 and 0.3.20. Separate software checks covered handoff, parked restarts,
automatic Wi-Fi budget refresh and saved target validation. They did
not exercise live playback or hardware.

On Pro 3 / 9A348 and Intel AX200, NTPods 0.2.40 logged the automatic
60 ms request with clean stereo AAC-ELD and unchanged volume. An earlier
0.2.35 preview at 120 ms covered pause/resume and restoration before
capture with AAC-ELD Variable, a 256 kbps peak and 20 ms reserve.

The [hardware record](WINDOWS-VALIDATION.md#earbud-buffer-control)
includes the earlier 60 ms trial, with an uncalibrated wired-input offset.
A small change in the measured median did not establish a latency benefit.
The current refill policy still needs testing with microphone transitions,
other models and sustained system load.

### Period checks

On Pro 3 A3063 / 9A348 and Intel AX200, read-only queries with 0.2.35
reported 5 ms during AAC and AAC-ELD playback and after mic recovery.
The [hardware record](WINDOWS-VALIDATION.md#playback-latency-investigation)
covers earlier 240-frame initialization checks at 48 kHz, including
shared, exclusive and capture modes. The 528-frame shared WASAPI capacity
adds no fixed delay. The shared range changed between checks for an
unresolved reason. Verify negotiation per PC. Long runs, load, sleep,
exclusive takeover and other models still need testing.

### RTP clock comparison

The [macOS capture](research/MACOS-AUDIO-CAPTURE-2026-10-12.md#aac-eld-playback-comparison)
and [USBPods analysis](https://github.com/wasdwasd0105/USBPods-Pico2W/blob/6286ab1618ec1143d828b1fc377d8e22c449e567/aac-eld-apple.md#rtp-timestamp-is-millisecond-based-not-sample-based)
show approximately millisecond-based AAC-ELD timestamps. The 48 kHz default passed
a listening check without the startup hitch on NTPods 0.2.48, Pro 3 A3063 / 9A348,
native Windows playback, fixed 256 kbps AAC-ELD, one AU per packet, a 20 ms source
reserve and the automatic 60 ms receiver target.

On 0.2.48–0.2.50 previews, both millisecond formats caused peer Suspend after
about three seconds. SSRC zero, two-AU packets, VBR, explicit Mac source identity
and an isolated Mac capability bit did not resolve it. USB captures confirm
that Windows sends the timestamps unchanged, with valid framing and successful
60 ms controller flush settings.

A 0.2.50 preview also replayed identical captured macOS audio frames on Pro 3
A3064 / 9A348, with SSRC zero, one AU per packet and the same buffer settings.
The 48 kHz clock played clearly for 5472 packets. Changing only the clock to
host milliseconds caused peer Suspend after 273 packets (2.964 seconds), with
reported delay rising to 2698 ms. This rules out different encoder output as
the sole cause under those conditions. Connection setup and receiver behavior
remain unresolved. Delay reports are not acoustic latency measurements.
Both formats remain diagnostic overrides. Other models are untested.

The [macOS gaming capture](research/MACOS-AUDIO-CAPTURE-2026-10-12.md#working-gaming-transition)
also used a different RTP source identifier.

| Sender | Timestamp progression | RTP source identifier (SSRC) |
| --- | --- | --- |
| NTPods default | 480 ticks per 10 ms AU | `0x11223344` |
| NTPods monotonic override | Elapsed monotonic milliseconds at media submission | `0` |
| NTPods 1 kHz override | 10 ticks per AU | `0x11223344` |
| Captured macOS | Tracks elapsed host time, usually 20/40 ms for three-AU packets | `0` |
| USBPods revision `6286ab1` | Run-loop milliseconds, stored after sending for the next packet | `0` |

The [USBPods patch](https://github.com/wasdwasd0105/USBPods-Pico2W/blob/6286ab1618ec1143d828b1fc377d8e22c449e567/sdk-patches/btstack-usbpods.patch#L28-L39)
changes SSRC independently of the codec configuration. Its
[send path](https://github.com/wasdwasd0105/USBPods-Pico2W/blob/6286ab1618ec1143d828b1fc377d8e22c449e567/src/btstack/btstack_avdtp_source.c#L491-L641)
also differs from both NTPods' sample counter and macOS's observed timing.
SSRC zero worked with the 48 kHz sample counter. Two-AU packets did not fix the
millisecond failure. No clock-selection field has been identified in codec
negotiation. Neither comparison establishes lower latency.

A [controlled Tahoe comparison](research/MACOS-AUDIO-CAPTURE-2026-10-12.md#connection-setup-and-rtp-clock)
retains audible millisecond-clock AAC-ELD with ordinary AVDTP and the host's
advertised Dynamic Latency bit cleared. FastConnect is not a prerequisite in
that Mac setup. Changing only its advertised DID version to the Windows value
`0A00` also retained five minutes of clean playback. These controls do not
establish which remaining difference causes the Windows failure.

Short Pro 3 / 9A348 tests in 0.2.73 covered a static 174 kbps frame
limit with pause/resume and return to fixed 256 kbps. Three-frame
playback, pause/resume and high-quality microphone recovery also passed
short checks. Automatic operation during real 2.4 GHz Wi-Fi traffic
remains unverified.

### Other host implementations

The [working Tahoe gaming capture](research/MACOS-AUDIO-CAPTURE-2026-10-12.md#working-gaming-transition)
shows a 60 ms buffer request and controller timeout during active AAC-ELD
playback, followed by restoration to a 150 ms target and 200 ms timeout.
Immediate earbud reports were 28 and 90 ms. The patched AX200 VM completed both
Pro 3 transitions without stopping playback. These observations identify the
command sequence. Minimum buffer size and acoustic latency remain unmeasured.

[Apple Profile Fast Connect](APPLE-FAST-CONNECT.md#a2dp-descriptors)
supplies receiver-delay metadata during profile setup. Three decoded Pro 3
connections carry a 150 ms delay. macOS stores it in the same field as AVDTP
DelayReport. Those traces contain no subsequent audio or Game Mode transition
and establish no additional buffer-control command.

LibrePods names AACP control `0x0B`
[JITTER_BUFFER](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/android/app/src/main/kotlin/me/kavishdevar/librepods/bluetooth/aacp/types/ControlCommand.kt#L51).
The [saved macOS sender](research/MACOS-AUDIO-CAPTURE-2026-10-12.md#buffer-control-encoding-in-the-saved-daemon)
connects millisecond targets to this control and has an AACP implementation
that writes a four-byte little-endian value. Its host mode table includes
discrete targets from 30 to 300, and separate configuration paths send 500.
The inspected macOS getter reads cached host state. No remote read request was
established. The original buffer target and any universal default remain unknown.
USBPods defines [90/60 ms gaming profiles](https://github.com/wasdwasd0105/USBPods-Pico2W/blob/6286ab1618ec1143d828b1fc377d8e22c449e567/src/settings.h#L90),
but also changes the host queue, startup priming and ELD bitrate. Its
[playback code](https://github.com/wasdwasd0105/USBPods-Pico2W/blob/6286ab1618ec1143d828b1fc377d8e22c449e567/src/btstack/btstack_avdtp_source.c#L1426)
defers an active-stream jitter change until 500 ms after Start is accepted.
The comment records crashes when changing it immediately before suspension or
a bitrate change. The public Lite build
[stubs out the sender](https://github.com/wasdwasd0105/USBPods-Pico2W/blob/6286ab1618ec1143d828b1fc377d8e22c449e567/src/lite_stubs.c).
These profiles do not isolate the buffer's effect or verify a universal default.

A developer's [macOS Game Mode logs](https://developer.apple.com/forums/thread/764070)
show a reported latency change from 151 to 60 ms, a 60 ms flush timeout and
a temporary sampling-speed parameter of 1.1. The post supplies logs, not packet
bytes or an Apple protocol specification. The
[saved daemon and HAL implementation](research/MACOS-AUDIO-CAPTURE-2026-10-12.md#coordinated-audio-adjustment)
use a finite host-clock adjustment. Multiplier 1.1 lengthens the interval for a
fixed sample quantum, slowing the source while the earbuds drain their buffer.
HAL compares nominal elapsed samples with submitted samples to determine when
the requested adjustment is complete. It then notifies the daemon, which
restores multiplier 1.0. This is not evidence of faster packet delivery.

In the inspected iOS 27.0.1 (24A446) Bluetooth service, the 30 ms request
occurs during Advanced Sniff setup from a 60, 80 or 100 ms mode. The exit
branch returns to 60 ms. These are offline code observations. Windows uses
its shared QPC-based audio clock. The documented [Bluetooth request blocks](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/bthioctl/ni-bthioctl-ioctl_internal_bth_submit_brb)
provide no equivalent for synchronizing to Apple's controller clock or
configuring that radio policy. A successful hold shows the host finished
its transition. Measuring acoustic latency requires a separate recording.
