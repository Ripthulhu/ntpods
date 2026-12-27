# AirPods audio protocol

For direct Bluetooth playback, Windows supplies PCM to the NTPods AudioSink
driver. The daemon encodes AAC or Apple AAC-ELD and sends it over AVDTP.
The high-quality microphone returns AAC-ELD over a separate AAP channel.
With the [Pico dongle](PICO-DONGLE.md), the board handles Bluetooth and
Windows uses USB audio.

| Topic | Reference |
| --- | --- |
| Bluetooth packet layouts | [AVDTP](#playback-negotiation), [AAC](#aac-playback), [AAC-ELD](#apple-aac-eld-playback), [microphone](#high-quality-microphone-uplink) |
| Windows behavior | [Connection](#native-connection), [phone interruptions](#return-from-phone-playback), [microphone recovery](#microphone-lifecycle-and-playback-recovery), [Game Mode](WINDOWS-AUDIO-LATENCY.md#automatic-receiver-buffer-policy) |
| Evidence and limits | [Models](WINDOWS-MODEL-SUPPORT.md), [hardware checks](WINDOWS-VALIDATION.md), [microphone research](research/WINDOWS-MIC-PROTOCOL-RESEARCH.md), [other transports](#le-audio-classic-lc3-and-vision-pro-hdr) |

## Channels and ownership

| Path | L2CAP PSM | What crosses it |
| --- | --- | --- |
| AAP/AACP control and microphone | `0x1001` | Settings, notifications, microphone start/stop and compressed uplink |
| AVDTP signaling | `0x0019`, first channel | Endpoint discovery, codec configuration, stream state |
| AVDTP media | `0x0019`, separate channel | RTP and compressed stereo playback |
| ATT | `0x001F`, separate channel | Other device features |

The [AAP kernel driver](../windows/drivers/aap/L2cap.c) opens separate
[playback channels](../windows/drivers/aap/Playback.c) through the Windows
Bluetooth stack. Both require authentication and encryption. Signaling
requests an infinite flush timeout. Media normally requests 200 ms, or
60 ms for all three Game Mode targets. The timeout limits packet lifetime.
The negotiated media MTU limits packet size. The host requests a receive
MTU of at most 8,192 bytes.

The v4 [AudioSink bridge](../windows/drivers/aap/PlaybackContract.h) carries 48 kHz Float32. It copies stereo and 5.1/7.1
float samples and expands stereo PCM16 input to float. Older PCM16 bridges
remain supported. AAC-LC takes planar float and AAC-ELD uses the Q31 encoder
build for float input. Both codecs are lossy. The microphone returns audio
through a separate 48 kHz mono signed 16-bit PCM endpoint. These PCM formats and
Windows engine periods do not describe the Bluetooth wire format.

## Playback negotiation

NTPods opens signaling, sends `DISCOVER`, then queries unused audio sink SEIDs
with `GET_ALL_CAPABILITIES`, falling back to `GET_CAPABILITIES` when unsupported.
The selected sink SEID comes from the reply. The local source SEID is 1.

The sequence is `SET_CONFIGURATION` → `OPEN` → open media channel → `START`
when Windows playback starts. `SUSPEND` pauses the stream when playback stops.
Cleanup sends `CLOSE` for an open stream or `ABORT` for partial configuration,
then closes both channels. Codec or bitrate changes open a new stream on the
same Windows output.

| Signaling byte | Meaning |
| --- | --- |
| 0 | High nibble holds the transaction label. Bits 3–2 must be zero for single packets. Bits 1–0 select command (0), general reject (1), accept (2) or reject (3) |
| 1 | Signal ID in low six bits. Reserved upper bits must be 0 |
| 2 onward | Signal payload. SEIDs occupy the upper six bits of their byte |

Implemented signal IDs are `01` Discover, `02` Get Capabilities, `03` Set
Configuration, `04` Get Configuration, `05` Reconfigure, `06` Open, `07` Start,
`08` Close, `09` Suspend, `0A` Abort, `0C` Get All Capabilities and
`0D` [Delay Report](WINDOWS-AUDIO-LATENCY.md#earbud-delay-and-buffer-control).
Requests wait up to two seconds for a matching label and signal. Fragmented signaling is
rejected. Peer commands are handled while awaiting replies and while streaming.
Close and Abort end the session. Suspend keeps the media channel and Windows
output open. NTPods drops buffered audio, keeps polling signaling and waits for
a peer Start or fresh local routing evidence. A peer Start already accepted in
the open state must not cause a duplicate Start request.

Capabilities use `[category:u8, length:u8, value:length]` records. Category 1 is
empty Media Transport. Category 7 begins with media type `00` and codec type
`02` for AAC or `FF` for vendor codecs. Truncated records and duplicate known
categories are rejected before configuration.

AAC-ELD is the default codec when no preference is saved. NTPods uses it only
when a sink advertises the implemented profile. Otherwise it tries AAC after
examining all sinks. An invalid manual ELD bitrate, malformed response or
transport error fails playback. Best effort selects the highest implemented
rate within the advertised limit and packet budget.

See [session.rs](../windows/daemon/src/playback/session.rs),
[protocol.rs](../windows/daemon/src/playback/protocol.rs),
[AAC capabilities](../windows/daemon/src/playback/aac_protocol.rs) and
[codec policy](../windows/daemon/src/playback/codec.rs).

## AAC playback

| Item | NTPods value |
| --- | --- |
| Encoder | FFmpeg AAC-LC, 48 kHz, stereo, 1,024 samples/channel per AU |
| AudioSpecificConfig | `11 90`. Encoder output may append `56 E5 00`, explicitly declaring no SBR |
| Bitrate range | 96–512 kbps in 1 kbps steps, limited by peer capability |
| Codec capability data | Six bytes for object type, frequency/channel bits and bitrate. 48 kHz stereo requires byte 2 mask `84` |
| Object type choice | `80` when offered, otherwise `40`. MPEG-4-only encoder tools are disabled |
| Bitrate field | Lower 23 bits of bytes 3–5, big-endian. Zero peer limit means unspecified |
| RTP | Version 2, payload type 96, sequence starts at 0, SSRC 1 |
| RTP clock | 90 kHz. Timestamp advances 1,920 per AU, wrapping at 32 bits |
| Frame duration | 1,024 / 48,000 seconds, about 21.33 ms |

The payload is a LATM AudioMuxElement. NTPods repeats StreamMuxConfig for each
AU with `useSameStreamMux=0`, `audioMuxVersion=0`, one program/layer/subframe,
`allStreamsSameTimeFraming=1`, ASC `11 90`, `frameLengthType=0`, fullness `FF`,
no other data and no CRC. The payload length uses repeated `FF` bytes followed
by the remainder, then the AU bits. The final byte is zero padded.

An element larger than the media MTU is split after the 12-byte RTP header.
Fragments share the timestamp. Sequence increments for every packet and the
marker bit is set only on the final fragment. One AU is bounded to 1,536 bytes.
NTPods uses the RTP clock and fragmentation described by
[RFC 6416](https://www.rfc-editor.org/rfc/rfc6416.html).

See [aac_protocol.rs](../windows/daemon/src/playback/aac_protocol.rs),
[AAC encoder](../windows/daemon/src/playback/aac_shim.c) and
[encoder tests](../windows/daemon/tests/aac_shim_test.c).

## Apple AAC-ELD playback

At 256 kbps, category 7 contains `00 FF` followed by 14 bytes of vendor data.

```text
4C 00 00 00  01 80  00 80 00 84 00 83 E8 00
```

`4C 00 00 00` is vendor `0x004C` and `01 80` is codec `0x8001`, both
little-endian. The parser requires data byte 7 bit `80`, byte 9 mask `84`, and
byte 11 bit `80`. The low 23 bits of data bytes 11–13 carry the big-endian
bitrate. NTPods copies the remaining profile bytes from the Pro 3-tested
[USBPods implementation](https://github.com/han-um/USBPods-Pico2W-2-way-audio-implement/blob/d18d083bc52de3143d8d922c4abaae865cc0dc28/src/btstack/btstack_avdtp_source.c).
Some reserved bits remain unexplained.

| Item | NTPods value |
| --- | --- |
| Encoder | FDK AOT 39 / ER AAC ELD, 48 kHz stereo, 480 samples/channel per AU |
| AudioSpecificConfig | `F8 E6 50 00`, no SBR |
| Bitrate | CBR 128–256 kbps in 1 kbps steps or optional experimental VBR up to 256 kbps |
| RTP header | `80 60`, big-endian sequence and timestamp, SSRC `0x11223344` by default |
| RTP clock | 48 kHz sample counter advancing 480 per AU |
| AU geometry | 480 samples = 10 ms, one AU per packet by default |
| Bounds | One to three AUs, each nonempty and at most 321 bytes. The entire packet must fit the media MTU |

Each access unit (AU) follows a four-byte header.

```text
0xB0 | ((au_sequence >> 8) & 0x0F), au_sequence & 0xFF,
0x10 | ((au_length   >> 8) & 0x0F), au_length   & 0xFF
```

The AU sequence starts at 1 and wraps at 12 bits. RTP sequence starts at 0 and
wraps at 16 bits. There is no LATM wrapper or AAC fragmentation on this path.
The `B` and `1` high nibbles follow USBPods. SSRC zero matches the captured macOS
sender, but NTPods retains the tested `0x11223344` default.

The maximum bitrate allowed by the MTU is
`min(floor((MTU - 12 - 4 * n) / n) - 1, 320) * 800` bits/s for `n` AUs,
with subtraction clamped at zero. The extra byte allows CBR rounding. One
321-byte AU fits in 337 bytes, two in 662 bytes and three in 987 bytes. If Best effort needs a
lower rate after opening media, NTPods sends `RECONFIGURE` before Start.
Manual settings that do not fit fail.

On Suspend/restart, the ELD packetizer discards pending AUs and resets its
AU sequence and timestamp counter. The RTP sequence continues within the session.

The [timestamp overrides](WINDOWS-AUDIO-LATENCY.md#packet-and-source-reserve-overrides)
are diagnostic only. Both millisecond formats caused a peer Suspend on Pro 3
firmware 9A348. See the [clock comparison](WINDOWS-AUDIO-LATENCY.md#rtp-clock-comparison)
for test conditions.

### Windows encoder settings

NTPods enables FDK afterburner. Fixed 256 kbps and unrestricted Variable
mode use a 20 kHz bandwidth. FDK's automatic setting selected 16 kHz at
fixed 256 kbps and attenuated a 19 kHz test tone in Variable mode. Lower
fixed rates use automatic bandwidth. The [encoder tests](../windows/playback/encoder/test.py)
measure decoded signals in software. Earbud acoustic output remains unmeasured.

Constant bitrate is the default. Variable mode negotiates a 256 kbps peak
and fails if the full packet budget is unavailable. It normally uses FDK
quality mode 5, with a nominal stereo rate of 192 kbps. Actual bitrate
depends on the signal. [Wi-Fi coexistence](WINDOWS-AUDIO-LATENCY.md#saved-frame-limits)
can lower the frame budget, bandwidth and quality setting. The ASC,
framing and 321-byte AU bound stay the same.

See [protocol.rs](../windows/daemon/src/playback/protocol.rs),
[packetizer clocks](../windows/daemon/src/playback/codec.rs),
[stream loop](../windows/daemon/src/playback/mod.rs) and
[encoder settings](../windows/playback/encoder/encoder.c).

## High-quality microphone uplink

The ordinary AAP session performs its handshake, feature declaration and
notification subscription before microphone use. [aap.rs](../windows/daemon/src/aap.rs)
defines the start and stop commands.

```text
START: 04 00 04 00 58 00 00 00 09 00 00 01 82 00 00 00 04 96 00
STOP:  04 00 04 00 58 00 00 00 02 00 03 01
```

NTPods recognizes microphone messages by prefix `04 00 04 00 58 00`. Bytes
6–7 of an uplink audio packet are `01 00`. The parser skips the rest of the
22-byte header and reads consecutive records from offset 22.

| Relative offset | Value |
| --- | --- |
| 0–3 | Unsigned 32-bit little-endian audio position |
| 4 | AU byte length, 2–255 accepted |
| 5 onward | One raw AAC-ELD AU. The next record follows immediately |

NTPods validates every record before delivering any AU. A partial record or
a length under two bytes discards the entire SDU. A single byte cannot hold
the 8-bit global gain and 6-bit `max_sfb` of the mono ELD profile. Passing
this length check does not guarantee a decodable frame. The record count
varies. Upstream captures included four AUs per SDU.
There is no decoded microphone-start or microphone-stop acknowledgement.
Successful command transmission proves only transport acceptance. Valid decoded
PCM confirms readiness. Silence after Stop cannot verify stereo playback.

The decoder uses ASC `F8 E6 30 00` (AOT 39, mono, 48 kHz coding configuration,
480 samples per decoded AU). FFmpeg output must be mono float at 48 kHz with 480
finite samples and no corruption flags. The resampler assumes a 64 kHz
presentation clock and produces about 360 samples per AU at the 48 kHz
Windows input rate, or 7.5 ms, after resampler delay. The ASC alone does
not establish that clock. Local speech pitch/speed checks support it.
A calibrated long recording and macOS trace are still needed.

Resampling can produce peaks between the original sample positions. NTPods
measures each resampled block before converting it to 16-bit PCM. It boosts
quiet input by a factor of three and ramps gain down just fast enough to
leave 6% headroom at each output peak. Gain recovers by at most 0.12 per
AU. This needs no extra queued audio.

On [Pro 3 / 9B47](research/WINDOWS-MIC-PROTOCOL-RESEARCH.md#packet-time-and-audio-positions),
successive AU positions normally advance by 180 ticks. They can rebase
between packets. The separate packet clock starts at byte 18. NTPods
counts AU position deltas without using them to discard, reorder or
conceal audio. An unusual step alone cannot establish loss.

A two-second packet gap, invalid SDU or decode failure clears decoder and
resampler history and queued PCM.
A fresh decoder primes 3,840 silent output samples (80 ms). Valid silent PCM
counts as progress regardless of amplitude.

See [demux](../windows/daemon/src/aap/microphone.rs),
[decoder wrapper](../windows/daemon/src/eld.rs),
[decoder/resampler](../windows/daemon/src/eld_shim.c),
[format validation tests](../windows/daemon/tests/eld_shim_test.c) and
[receive integration](../windows/daemon/src/main.rs).

## Native connection

On explicit Connect, the daemon enables the selected pair's HFP service
and requests its control connection before AAP setup. HFP remains available
even when NTPods owns AudioSink. See [Windows endpoint startup](WINDOWS-AVRCP-VOLUME.md#startup-and-lifetime)
for the difference between enabling a service, connecting it and opening audio.

On startup or reconnect, the daemon checks the selected pair's live Windows
Classic Bluetooth link. A Windows restart requires a fresh audio request.
A nearby advertisement alone cannot start playback. See [automatic return](WINDOWS-FEATURES.md#automatic-return).

If Windows has no Classic link, [case wake](../windows/daemon/src/case_wake.rs)
can authorize one AAP-only attempt. Fresh reports must match the selected
bond and show a noncharging bud removed after docking. At sign-in an in-ear
report can establish removal without a previous PC session. The older case
ticket can supply docking evidence for a same-boot app restart for up to five
minutes. It never grants an audio request or survives a Windows reboot.

The idle reports must span at least one second with gaps of at most three
seconds. Reject duplicates and callbacks older than two seconds. Activity
other than disconnected or idle holds the attempt for at least five seconds.
The same passive request generation is checked again immediately before AAP
connect. This step does not request HFP or audio ownership.

Before stereo adoption, require a healthy AAP session, current Classic link,
native driver, fresh idle `0x0E` source report and no phone or handoff veto.
The daemon retries the `0x0D` source read a few times on the same connection.
If the first inventory is missing, it renews the notification subscription
and sends one bodyless `0x2D` host list query. It retries missing capabilities
separately. During passive monitoring, a fresh remote stereo report schedules
one further source read after ten healthy status ticks. Silence ends polling.
Missing replies cannot grant playback. If phone media started during the
handshake, a matching idle report can prepare an output that stays suspended.
An anonymous idle counts only after media from the sole known peer alongside
the PC. This leaves the media hold intact until normal handoff. Silence alone
cannot trigger a request for ownership. NTPods Disconnect persists per user
and pair until explicit Connect, independently of any case ticket.
Cold-start removal after a full Windows reboot still needs hardware checks.

AVDTP setup waits for a healthy AACP handshake. If the initial signaling channel
is rejected with Windows error 71 after its bounded retries, NTPods permits one
full control-session repair per explicit Connect intent. The receiver drains
microphone, hearing-test and ATT work before closing AACP. Playback can reopen
only after a successful close and fresh handshake. Advertisements and repeated
codec attempts cannot rearm this repair.

When the driver reports a closed playback channel (Windows error 1167), the
backend treats it as a transport disconnect and retries with a fresh session
while the pair remains connected. The automatic buffer policy passes that
failure to session cleanup instead of attempting another media reopen.

## Return from phone playback

On takeover, the daemon keeps the Windows output available and drains PCM
without replaying the old samples. It refreshes route notifications and
checks [audio activity](WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#smart-routing-and-audio-activity).
An idle reply can contain the querying PC's address. Neither that reply nor
a successful ownership write grants the PC the route.

1. After an identified second host has been idle for 350 ms, Windows can
   request ownership once for that idle transition. This needs meaningful
   PCM from the current producer within the last 150 ms, a quiet microphone
   and Windows permission to stream. A timed-out write still spends the request.
2. A single ownership loss between media reports from the same phone adds a
   check before the request. The previously used stream needs a fresh,
   PC-addressed idle reply to the current producer's source query.
3. Without a grant, the daemon waits at least 500 ms after a successful
   request. A fresh PC idle reply after the write permits a Start attempt
   on the previously used, still-open channel. This requires the same idle
   transition from the sole known media peer. A new producer needs another
   source read. A rejected Start stays parked.
4. If the peer accepted Start but capture or a producer change interrupted
   it, a successful local Suspend permits one more attempt. That requires
   new PCM and a fresh PC idle reply to a new query. The daemon cannot
   repeat the ownership write for this idle transition.

A call, a new denial, changed hosts or renewed phone activity invalidates
the pending return. The daemon checks the route around Start and before
sending media. A late reply cannot override an intervening peer Suspend.
After a valid grant or accepted Start, the daemon restores the normal
media timeout before releasing playback or capture. This path sends no
player keystrokes. See the [return policy and tests](../windows/daemon/src/playback/phone_return.rs),
[signaling](../windows/daemon/src/playback/session.rs) and
[playback loop](../windows/daemon/src/playback/mod.rs).

## Microphone lifecycle and playback recovery

The lifecycle is `Idle → Starting → Capturing → Stopping → Recovering → Idle`
with an Error state for failed starts, PCM stalls or failed recovery.
Automatic mode follows capture-client count and an optional stop delay. Keep
active retains the stream without clients. Manual follows explicit intent.
Disabling the feature, losing permission or both buds being confirmed out closes
the PCM gate immediately. The Windows input stays present and supplies silence.
One worn bud permits capture. Unknown wear reports retain confirmed wear state.

Starting and Capturing require decoded PCM progress within five seconds. The
first deadline begins after Start leaves the Bluetooth queue. A failure sends
Stop and performs bounded cleanup. It cannot restart indefinitely while the
same capture request remains active.

New capture waits for [receiver restoration](WINDOWS-AUDIO-LATENCY.md#automatic-receiver-buffer-policy)
and a ready native playback path. Pending hearing edits or hardware checks
can also block a new uplink. Windows profile suspension waits for the
[microphone to go quiet](WINDOWS-AVRCP-VOLUME.md#startup-and-lifetime).

Stop waits for 500 ms without uplink, allowing a two-second drain window. If
audio continues, NTPods retries Stop once with one further two-second window.
Receiver timeouts are capped by those deadlines. Cancelling before Start reaches
Bluetooth returns directly to Idle when no uplink or playback cleanup is pending.
After an attempted start, even quiet uplink requires one playback recovery.
With NTPods native playback, recovery suspends AVDTP, recreates the encoder,
clears queued PCM and restarts the stream if playback was active. The request
has an eight-second bound. It keeps the AudioSink driver and endpoint present.
The older Windows/Alternative A2DP path uses a targeted audio-service reset.

After recovery, the lifecycle again allows queued SDUs to drain. Failed recovery
or continued uplink triggers one targeted reconnect and requires an explicit
microphone retry. Device identity and request generation prevent a delayed
recovery from acting on a newly selected pair.

Removing both buds while recording stops the stream. Automatic and Keep active
may restart after reinsertion and completed recovery. Manual intent is cleared
on removal. The stop/recovery/new-start sequence fixed reinsertion static on
the Alternative A2DP setup. A decoder reset alone did not. Reinsertion remains
unverified with native playback. See [validation](WINDOWS-VALIDATION.md#microphone-checks-with-alternative-a2dp).

When capture starts, NTPods releases any temporary Conversation Awareness
volume reduction and skips further reductions during capture. It leaves
device setting `0x28` unchanged. See [volume ownership](WINDOWS-AVRCP-VOLUME.md#gain-and-mute).

See [mic_lifecycle.rs](../windows/daemon/src/mic_lifecycle.rs),
[main.rs](../windows/daemon/src/main.rs), [recovery routing](../windows/daemon/src/bt.rs),
[native reset](../windows/daemon/src/playback/mod.rs),
[PCM bridge tests](../windows/drivers/mic/tests/mic_bridge_test.cpp) and
[playback transport tests](../windows/drivers/aap/tests/playback_transport_test.cpp).

## Hardware evidence and macOS comparison

Native-driver checks with NTPods 0.2.11–0.2.15 used Intel AX200.

| Pair | Coverage |
| --- | --- |
| Pro 3, firmware 9A348 | AAC 256 kbps and AAC-ELD 128/192/256 kbps stereo, short microphone coexistence and post-stop recovery with both codecs |
| Pro 1, firmware 6F21 | The same playback rates with the high-quality microphone disabled |

Both pairs completed 70 seconds of AAC-ELD at 256 kbps, crossing the 12-bit AU
sequence wrap. See [validation](WINDOWS-VALIDATION.md#native-playback-driver-and-bitrate-controls)
for recovery timings and later coverage. Other models, long sessions,
reinsertion with native playback, sleep/resume and repeated failure recovery
remain unverified. AAC-ELD playback support does not establish microphone support.

The [Tahoe capture](research/MACOS-AUDIO-CAPTURE-2026-10-12.md#microphone-and-return-to-playback)
used AAC-ELD playback and CVSD HFP recording. On return it reset RTP
sequence to 1 along with its AU and timestamp counters on the retained
media channel. AAP `0x58` recovery remains unverified on this Mac.

For future comparisons, record the pair, firmware, OS, adapter and app.
Compare codec selection, packet grouping, MTU, timing and control messages
around start, pause, capture, bud handoff and reinsertion. Check microphone
acknowledgements, timestamps, side, gain and Conversation Awareness against
an unchanged baseline. Keep raw captures, recordings, addresses and keys
outside the repository. Use reviewed field descriptions and synthetic fixtures.

## LE Audio, Classic LC3 and Vision Pro HDR

Standard LE Audio on the examined Pro 3 pair remains unverified. Static analysis of iOS
27.0.1 / 24A446 and visionOS 27.0.1 / 24M372 establishes executable PACS/ASCS,
LC3 codec-ID `0x06`, CIG/CIS and ISO data-path handling. Intel Tahoe 25G241 also
contains the gated host stack. Host implementation does not establish that the
earbuds expose those services or accept that transport.
The iOS activation chain resolves standard hearing/common-audio services. The
corresponding Intel Tahoe peripheral activation remains unproven.

The examined `bluetoothaudiod` entry points require `Accessibility/LeAudio`, or
`enableHALEAudio` in `com.apple.bluetooth` together with a successful developer-mode
check returning 1. The iOS TMAS/live-on predicate additionally checks internal
diagnostics, `LEAudioLiveOnEnable` and host/controller support. CAS/ASCS can
instead pass the HAP gate. Its “Should Launch”
state comes from host connection option `kCBConnectOptionDetectAndLaunchLEAudio`;
it is not proof of peer authentication. No preference or feature gate was changed.

LC3 names alone do not establish LE Audio. visionOS `bluetoothd` separately maps
LC3 `0x7F` and LC3-Stereo `0xFF` in its HFP/SCO setup path. Its HDR eSCO choice
requires remote proprietary capability plus a local controller predicate. Those
codec IDs and packet sizes are not this reference's AVDTP codec or media format.
The local predicate checks Apple's internal controller kind and revision. Its
ACI, BCM and SRS proprietary-feature queries use different vendor commands.
Neither that mapping nor those commands establish Intel HDR support.

The Pro 3 [HDR RF report](https://fccid.io/BCG-A3063/Test-Report/Bluetooth-HDR-Test-Report-8575658)
tests separate 4 and 8 Mbps modes in the 2.4 GHz band on A3063 firmware 8A357.
These are radio test rates, not NTPods codec bitrates. Their required Intel
radio/baseband support and control interface remain unestablished.

The traced Vision Pro ULLA route uses an AudioAP firmware image and a `durant`
driver/plugin/controller interface. That requirement does not establish Intel
compatibility or rule out other HDR routes. [Apple's Vision Pro support page](https://support.apple.com/en-us/118522)
confirms lossless and ultra-low-latency support for Pro 3 without identifying it
as standard LE Audio.
Its peer eligibility bit is decoded in [Fast Connect discovery](APPLE-FAST-CONNECT.md#framing).
Advertising that bit does not establish the UHI control or media transport.
The Vision Pro `VirtualAudio` HAL plug-in prefers the ULLA device kind and
selects it through a private CoreAudio property. That identifies profile
selection. Its PCM transfer, codec, sample format and clock remain unresolved.

Positive AirPods LE Audio evidence needs identity-bound earbud PACS `0x1850` and
ASCS `0x184E`, LC3 configuration, accepted CIS setup and corresponding ISO traffic.
Local controller features, remote peer features and actual streaming are separate
checks. Existing reconnect captures lack controller initialization. Missing ISO
traffic in them does not prove unsupported hardware. The current NTPods playback
and HQ microphone paths remain the Classic transports described above.
