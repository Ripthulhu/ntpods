# Offline AAC-ELD playback and microphone replay

Compare stereo playback with a direct decode of the same access units, or [replay a synthetic microphone uplink](#replay-a-microphone). The tool opens no audio devices or Bluetooth links. It requires no installed drivers or AirPods and includes no Apple firmware or recordings.

## Run

Use an x64 Visual Studio developer PowerShell with Rust, Python 3.11+ and NumPy. Build the [normal encoder](../../windows/playback/encoder/README.md) first. From the repository root, build the test decoder and run the checks.

~~~powershell
$bin = Join-Path $env:TEMP NTPodsReceiver
./tools/virtual_receiver/build_decoder.ps1 -OutDir $bin
$env:NTPODS_ELD_ENCODER = (Resolve-Path windows/playback/encoder/build/Release/ntpods-eld-encoder.exe).Path
$env:NTPODS_LAB_DECODER = Join-Path $bin fdk_decode.exe
$env:NTPODS_LAB_MIC_ENCODER = Join-Path $bin fdk_mic_encode.exe
$tests = Get-ChildItem tools/virtual_receiver/test_*.py | ForEach-Object { "tools.virtual_receiver." + $_.BaseName }
python -B -m unittest @tests
$workers = @('--encoder', $env:NTPODS_ELD_ENCODER, '--decoder', $env:NTPODS_LAB_DECODER)
python -B -m tools.virtual_receiver @workers --mode normal --signal band --hold both:250:85000 --out "$bin/normal"
python -B -m tools.virtual_receiver @workers --mode game60 --signal band --hold both:250:85000 --out "$bin/shared"
python -B -m tools.virtual_receiver @workers --mode game60 --signal band --hold left:250:85000 --out "$bin/left"
~~~

The shared hold delays packet 250 for 85 ms. With 150 ms of assumed delivery margin it arrives in time. With 60 ms remaining after startup, three packets miss their deadlines. The first two request concealment and the third produces silence. The last example applies the same fault to one ear as a detector check. It makes no claim about how physical earbuds forward packets.

## Check spatial playback

After a [Windows build](../../docs/BUILD-WINDOWS.md), point the test at the
folder containing `ntpods_spatial.dll` and `phonon.dll`. Keep the encoder and
decoder settings from above.

~~~powershell
$env:NTPODS_SPATIAL_TEST_DIR = (Resolve-Path windows/build-output/spatial).Path
python -B -m unittest -v tools.virtual_receiver.test_spatial
~~~

The test renders synthetic 300–3,400 Hz noise through the default ear profile
for stereo, both 5.1 speaker masks and 7.1. It checks each speaker after
AAC-ELD decoding, including centered bass, turns of 45° in both directions
and a return to center when orientation is absent. It replays the same packets
with an 85 ms left-ear hold under normal and 60 ms Game Mode timing. The
orientations and delivery times are synthetic. This does not measure sensor
accuracy, acoustic latency or a listener's perception of direction.

## Replay a microphone

The build above includes a mono FDK encoder. Generate 12 seconds of synthetic
tones, vowels, a sweep and silence. The fixture contains 1,600 AAC-ELD access
units (AUs) and a reference WAV. Use fresh output directories for each run.

~~~powershell
python -B -m tools.virtual_receiver.mic_fixture --encoder $env:NTPODS_LAB_MIC_ENCODER --out "$bin/mic-input"
python -B -m tools.virtual_receiver.mic --input "$bin/mic-input/mic.eld" --out "$bin/mic-packets"
~~~

For Windows decoding, prepare the [daemon's FFmpeg libraries](../../CONTRIBUTING.md#build-and-test)
first. Run these commands in the same x64 developer PowerShell.

~~~powershell
./tools/virtual_receiver/build_mic_decoder.ps1 -OutDir $bin
$env:NTPODS_LAB_MIC_DECODER = Join-Path $bin mic_decode.exe
python -B -m unittest tools.virtual_receiver.test_mic_fixture tools.virtual_receiver.test_mic
foreach ($case in 'clean','single','loss','hold','gap','duplicate','malformed','short','corrupt') {
    python -B -m tools.virtual_receiver.mic --input "$bin/mic-input/mic.eld" --case $case --decoder $env:NTPODS_LAB_MIC_DECODER --out "$bin/mic-$case"
}
~~~

The fault cases change the middle packet, zero-based index 200 of 400.

| Case | Delivery |
|---|---|
| clean | Four AUs per packet every 30 ms throughout. |
| single | One AU per packet every 7.5 ms throughout, 1,600 packets in total. |
| loss | Omit one packet. Keep the remaining times and payloads. |
| hold | Delay one packet by 85 ms. Release queued packets in order at the same instant. |
| gap | Shift this and all later arrivals by two seconds. |
| duplicate | Repeat the same packet 5 ms later. |
| malformed | Truncate the last AU by one byte without changing its declared length. |
| short | Replace the last AU with a single byte, too short for the mono ELD header. |
| corrupt | Replace the last AU with `FF FF`. The packet parses but FFmpeg reports an invalid band count. |

Each run writes `summary.json` and `mic.frames`. Each record holds a relative
arrival time in microseconds (u64 little-endian), packet size (u16 little-endian)
and one [AAP 0x58 packet](../../docs/WINDOWS-AIRPODS-AUDIO-PROTOCOL.md#high-quality-microphone-uplink).
Only the packet goes to the host parser. Opaque header bytes are zero. The
device timestamp holds the AU index as a test label. Its real units are unknown.
The model assumes 480 samples per AU at a 64 kHz presentation clock despite
the 48 kHz coding configuration. A direct FDK decode of `mic.eld` returns
480 mono float32 samples per AU.

With `--decoder`, the Windows parser, FFmpeg decoder, limiter and resampler
write mono 48 kHz signed 16-bit little-endian audio to `mic.s16`. The summary
includes accepted AUs, rejected packets, decoder errors, resets and sample count.
The tests compare audio before and after each fault, aligning the end to account
for lost or repeated data and resampler delay. Replay uses arrival times for
decoder resets. It skips driver priming, timed reads and Bluetooth recovery,
so equal PCM after a hold cannot rule out a live underrun.

## Replay a sender

For comparison across Windows, Android and the USB dongle, export consecutive synthetic packets **before** injecting loss. Each record consists of a two-byte little-endian length and that many RTP bytes. Use the 12-byte RTP header (version 2, PT 96, marker clear), a four-byte Apple header and one 1–321 byte 48 kHz stereo AAC-ELD frame. Omit drain frames. Preserve each sender's initial sequence, timestamp, SSRC and AU index. The reader checks continuity across 16-bit sequence, 32-bit sample timestamp and 12-bit AU counter wraps. It rejects grouped units and discontinuities.

~~~powershell
python -B -m tools.virtual_receiver --decoder $env:NTPODS_LAB_DECODER --mode game60 --packets game60.frames --trace game60.csv --reserve-ms 60 --out "$bin/replay"
~~~

External packets without a trace use nominal 10 ms pacing. A supplied trace must have one row per packet. The mode selects an assumed margin and labels the run. It cannot determine which setting a sender used. Include the same primer in both inputs. If the sender accumulates a 70 ms startup delay, use an initial margin of 130 ms to compare it at 60 ms after settling. A sender that gets 10 ms ahead needs 50 ms initially for the same comparison. These are controlled assumptions. Neither a requested target nor a delay report measures acoustic latency.

## Check mixed packet widths

The separate timing helper accepts one row per RTP packet before loss. Provide
ordered FIFO delivery times in microseconds, the number of 10 ms units in each
packet (one or two), and zero-based indices of omitted packets. Keep the first
two and the last packet. The returned positions give the start of each packet
at the decoder in 480-sample units. A missing packet has position -1.

~~~python
from tools.virtual_receiver.grouped import schedule_packets
from tools.virtual_receiver.timeline import decisions

line, positions = schedule_packets([0, 10000, 30000, 40000, 50000], [1, 1, 2, 1, 1], [3])
assert positions.tolist() == [0, 1, 2, -1, 6]
assert decisions(line).tolist() == [0, 0, 0, 0, 1, 1, 0]
~~~

The 9B47 fixture infers two missing units when a single packet is lost
immediately after a received pair. Its next enqueue position shifts by one
extra unit. Repeated such losses can add further shifts. Here the timeline
counts the **inferred** missing units, including those extra slots. This
helper models positions and render decisions only. It assumes continuous AU
numbers, ordered packets and gaps under 500 ms. It cannot determine whether
the earbuds later correct the shift. The main decoder CLI still takes one
unit per packet.

## Timing and inputs

| Option | Meaning |
|---|---|
| --signal wide, mono or band | Deterministic near-center stereo noise, identical broadband noise, or identical 300–3,400 Hz noise. The default is wide. |
| --mode | Default game60. Use normal for nominal pacing, or game30 to reproduce the earlier 30 ms experiments. |
| --prime | Silence the first 20 ms in Game Mode or 100 ms in normal mode. This synthetic input keeps the total duration fixed. For exact source queuing, provide externally primed packets. |
| --seconds N | Generate 1–3,600 seconds at 100 packets/s. Long trials need memory for at least two uncompressed stereo streams. |
| --report-ms N | Model one fresh post-request delay report for generated Windows Game Mode pacing. The default 136 ms report at packet 54 schedules 66 slower intervals of 11 ms at the 60 ms target, then returns to 10 ms. Startup negotiation and refill are outside the model. |
| --reserve-ms N | Assumed delivery margin after the finite shift, or initial margin with supplied packets or a trace. Defaults to 150 ms for normal playback and 60 or 30 ms for the Game Mode presets. |
| --trace FILE | Replace generated pacing with a CSV containing only send_us, one nondecreasing integer timestamp per consecutive single-AU packet, first value zero. Reserve now means the initial margin. A supplied trace already includes sender pacing. |
| --hold EAR:INDEX:US | Hold the specified packet until its original submission time plus US microseconds. Later packets queue behind it and release in order, without modeling radio service time. |
| --outage EAR:START_US:DURATION_US | Block all deliveries during a fixed time interval measured from trace start. The interval includes its start and excludes its end. Repeat this option for multiple outages. Use the same times across traces to compare different send schedules. |
| --loss EAR:INDEX:COUNT | Omit COUNT consecutive packets. Events are repeatable. EAR is left, right or both. Indices start at zero. |
| --left-ppm N, --right-ppm N | Constant rate errors relative to the sender. Positive rates consume audio sooner. These are open-loop sensitivity inputs. |
| --project-clock | Also project right-channel samples onto left-channel time with a tapered sinc interpolator. The projection assumes a linear clock within each frame. Missing samples at the edges are silent. |
| --out DIR | Use a fresh directory per run. Writes summary.json and timeline.csv. The optional --pcm flag also writes raw little-endian 48 kHz interleaved stereo float32 samples. No sound plays. |

## What the comparison covers

For generated input the encoder receives Float32 stereo with the 256 kbps variable link budget. The Rust writer is compiled directly from [protocol.rs](../../windows/daemon/src/playback/protocol.rs). The harness chooses one 480-sample access unit per RTP packet. It checks every counter, timestamp and payload, including the final encoder drain. The selected interval excludes the drain. The modeled sender never opens the Windows audio endpoint.

The fast model starts with anchored 480-sample output requests and assumes one request every 10 ms at nominal rate. Arrival at the deadline succeeds. A stale packet cannot delay the next current packet. On a miss the model requests concealment up to twice. Short isolated gaps also raise a score. At a score of ten, further gaps get silence until ten consecutive successful renders. A discontinuity with a queued frame 500 ms or more ahead needs separate handling. Fractional changes to packet sample labels, queue overflows, role switches and reconnections are outside this model.

The FDK decoder receives the entire stereo frame, a concealment request or a command to supply silence without advancing codec state. Identical decision sequences share one deterministic decode. Divergent sequences each have their own codec history. Both the clean and impaired paths use FDK. A match checks the transport and render decisions but cannot certify Apple's decoder or the encoder's fidelity to the source.

The stereo comparison counts 10 ms blocks with any unequal left and right errors in `side_changed_frames`. It also reports the largest block RMS error in (left − right) / 2 and its first frame index. Shared concealment can affect that signal too. Compare these values with the per-ear decisions before interpreting a stereo change.

The summary counts whole 10 ms blocks with any changed sample. Tiny differences count. Correlation is normalized zero-lag cross-correlation. Peak balance change compares left/right RMS ratios in non-silent blocks. A silent channel is counted separately. The aligned comparison uses frame indices. Only the optional clock projection includes continuous relative sample timing. These measurements have no audibility threshold.
