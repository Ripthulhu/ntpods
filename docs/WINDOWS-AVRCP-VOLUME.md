# Windows AVRCP volume bridge

NTPods uses Windows' existing AVRCP connection to synchronize the AirPods'
absolute volume with the native audio endpoint. The render driver exposes the
local volume interface used by `BthAvrcp.dll`. Windows continues to handle
Bluetooth volume commands, notifications and media controls.

This bridge applies to native Bluetooth playback. With the [Pico](PICO-DONGLE.md),
Windows uses its USB audio driver. The microphone circuit does not use this
bridge. See [RenderCircuit.cpp](../windows/drivers/mic/Common/RenderCircuit.cpp)
and [RenderVolume.h](../windows/drivers/mic/Common/RenderVolume.h).

## Startup and lifetime

Windows must subscribe to the render driver's volume event and send the first
private SET before the driver can forward nonzero PCM. AVDTP can already be
streaming by then. Mute and minimum volume also silence the output.

The [AAP playback driver](../windows/drivers/aap/README.md#windows-profile-coordination)
registers with supported versions of the Windows Bluetooth multiprofile
coordinator after opening AVDTP. It reports the connection and requests
coordination of other profiles, including AVRCP. A coordinator callback
cannot open audio on its own.

The first private SET initializes the bridge even when the value equals the
remembered level. Windows may start with cached AVRCP level 64 or a value
from an early interim response. This write cannot establish the latest earbud
volume. Later equal interims and accepted `SetAbsoluteVolume` replies can
leave the property untouched. The first SET preserves mute and cannot
raise a quieter host level written while waiting for initialization. This
includes an explicit choice of the remembered level or minimum.

Host writes must preserve bridge readiness. Keep initialization, gain
and mute through ordinary render idle and codec changes. Clear initialization
and subscription on removal or teardown. On AVRCP disconnect, Windows
normally destroys the event watcher and closes the KS interface.

### Volume after a phone handoff

The Windows slider can still show the PC level when the earbuds sound
quieter after a phone handoff. Windows suppresses a volume command if the
level matches its AVRCP cache. The [local interface](#discovery-and-requests)
can read that cache but cannot query earbud gain directly or force Windows
to send an equal value.

The [playback worker](../windows/daemon/src/playback/mod.rs) allows one
refresh after a completed native companion transfer to the PC, or after
the retained stereo session observes a takeover, gets a new playback grant
and restores its media timeout. The route records a short alert even if
the new grant precedes the worker's first check. Connecting, starting a
track and restarting the microphone do not grant permission. The check
expires 30 seconds after the return.
The [daemon](../windows/daemon/src/playback/render.rs) checks the selected
pair, local ownership and render diagnostics twice, 500 ms to two seconds
apart. A changed level, mute, renewed subscription, producer replacement
or active Conversation Awareness reduction cancels the check. A new owner,
a change of phone, microphone use or a control session reset revokes the
old request even if playback returns between samples.

The optional provider request `0x0022A428` carries four 32-bit fields in
order. These are version 1, render generation, expected level and one lower
AVRCP step. Both levels use signed 16.16 dB. The
[driver](../windows/drivers/mic/Common/RenderVolumeSync.h) requires a previous
host adjustment during nonzero playback, the same level, 500 ms of stable
volume and a nonzero packet within 250 ms. It rejects mute, minimum volume,
drops above 2 dB and repeat requests within two seconds.

For at most 250 ms, one private GET can return the lower step. The driver
then signals Windows to read the live level again. Neither read changes the
Windows slider or PCM directly. A volume write or stream reset cancels an
unread step. If the worker detects an interruption or exits during this
window, it sends version 2 with the same generation and both levels zero.
This cancels the unread step without another event or a cooldown reset.
Cancellation cannot retract a completed GET. Older drivers may lack one
or both operations.

After the lower GET, the driver guards against delayed replies until the
two-second cooldown ends. A private SET matching the lower step, original
level or its rounded AVRCP step cannot unmute or raise a newer, quieter
choice. Replies carry no origin ID. A genuine increase to one of these
levels can also be ignored. A quieter SET still wins, so a delayed reply
can leave the slider one step lower.

Test at a comfortable low level. Even a step below the slider can be louder
than the earbuds' current level. Hardware checks still need to confirm
whether Windows sends both commands or combines the notifications, and
whether the earbuds return to the expected loudness.

### HFP and endpoint readiness

A connected AVRCP service does not establish HFP control. An explicit
native connection enables the pair's HFP service and requests
[`KSPROPERTY_ONESHOT_RECONNECT`](https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/ksproperty-oneshot-reconnect)
on the [verified HFP filter](../windows/daemon/src/hfp_endpoints.rs)
before AAP setup. This also applies after a companion handoff releases
the service. Passive control connections skip the request.

The daemon checks the connection and audio-request generations and
requests HFP control once per connection intent. Native playback checks
HFP again before publishing readiness. The request and the jack state
have separate results, with cancellation and a two-second deadline.
This step does not open SCO audio. Unsupported requests leave ordinary
playback available. Windows Sound choices and the system timeout stay
unchanged. Startup recovery restores only previously recorded changes.

Windows profile suspension also stops high-quality microphone capture.
[Coordination](../windows/daemon/src/playback/coordination.rs) allows five
seconds for the receiver to confirm quiet, including any reserved start.
Failure leaves the request unacknowledged and HFP services intact.
The daemon checks saved microphone demand again on release. Suspension
alone cannot establish SCO activity.

### Diagnosing silence

The [startup trace](../windows/daemon/src/playback/render.rs) uses optional
read-only request `0x00226418` (version 1, 128 bytes). Compare missing
submissions, source zeros and packets gated by initialization, subscription,
mute or minimum volume. The trace separates the first nonzero source and
forwarded packets. Both packet and volume transition times use QPC-derived
100 ns units. Counters reset with the render generation. Valid volume
transition times survive provider restarts.

The startup trace samples at most once per second for up to 30 seconds.
Older drivers can skip it. The trace saves no PCM and cannot measure
acoustic delay. See [playback timing](WINDOWS-AUDIO-LATENCY.md#playback-windows)
for counters during steady playback.

## Gain and mute

The advertised range is −63.5 to 0 dB in 0.5 dB steps. In 16.16 units the
minimum is `−4161536` (`0xFFC08000`), maximum is `0` and step is `32768` (`0x8000`).
Inbox A2DP clamps writes to this range without rounding them to the
advertised step. Do not round remote values to 0.5 dB before caching them.

Windows uses a nonlinear taper. For AVRCP value `v` in `0..127`, define
`f = 10^(−63.5/35)`.

```text
dB(v) = 35 × log10(f + (1 − f) × v / 127)
v(dB) = round(127 × (10^(dB/35) − f) / (1 − f))
```

Clamp to the stated ranges. The private property carries dB multiplied by
65,536. When Conversation Awareness temporarily reduces volume, the
[daemon](../windows/daemon/src/volume.rs) compares AVRCP steps and mute
state before another change or restoration. This accommodates a rounded
echo of its own write. A user adjustment or a conflicting reading stops
further changes to that endpoint.

There is one shared gain and mute state. Inbox A2DP accepts channels `−1`, `0`
and `1` but advertises two uniform channels. Basic-support member flags
include `KSPROPERTY_MEMBER_FLAG_BASICSUPPORT_MULTICHANNEL` and
`KSPROPERTY_MEMBER_FLAG_BASICSUPPORT_UNIFORM`. Do not advertise independent
left/right gain while implementing one cache.

- Standard volume GET returns the remembered level, including while muted.
  Private GET returns the minimum while muted.
- After initialization, an accepted change above the minimum clears mute.
  A host write of the minimum remembers that level and sets mute.
- A remote minimum write while already muted preserves the remembered level,
  allowing a later unmute to restore it. Otherwise it remembers the minimum
  and sets mute.
- An equal write leaves gain and mute unchanged. During initialization it
  can still record a pending host choice or complete the first SET.
  An explicit mute change preserves the remembered level.

The earbuds apply the gain. Do not apply the same attenuation again to PCM.
Local silence for mute or an unavailable bridge does not implement a second
volume curve.

[Volume tests](../windows/drivers/mic/tests/render_volume_test.cpp) cover
the shared cache, reconnect, mute and handoff transitions.

## Discovery and requests

The local volume interface is unpublished. The following Windows behavior
comes from static inspection of these files and matching public symbols.

| Binary | File version | Matching PDB GUID, age |
| --- | --- | --- |
| `BthAvrcp.dll` | `10.0.26100.9278` | `3C04B769-5D95-56B7-516C-032092E7DB96`, 1 |
| `BthA2dp.sys` | `10.0.26100.7920` | `39745226-31E6-CD26-49EA-7AC2AAA847D1`, 1 |

`VolumeController::CreateA2dpDeviceWatcher` finds the present AudioSink service
devnode by `DEVPKEY_Bluetooth_ServiceGUID` (UUID `0x110B`) and
`DEVPKEY_Bluetooth_DeviceAddress`. `CreateLocalVolumeInterfaceWatcher` then finds
an enabled interface on that same devnode in category
`e630310c-1733-42bb-9847-7e45d1a27490`.

`AcxCircuitInitAssignCategories` replaces the default list. Keep ACX's internal
circuit category, `2c6bb644-e1ae-47f8-9a2b-1d1fa750f2fa`, first, followed by the
audio categories and the volume category. The inspected runtime rejects a
different first category with `STATUS_INVALID_DEVICE_STATE` during startup.

Property and event requests use set
`401e566b-b47e-4e34-b0fc-94826e9e2a1a`, ID `1`.

| Request | Header and data | Direction and meaning |
| --- | --- | --- |
| `IOCTL_KS_PROPERTY` (`0x2F0003`), GET (`1`) | 24-byte `KSPROPERTY` and four-byte signed `LONG` | Windows reads the local cache in 16.16 dB |
| `IOCTL_KS_PROPERTY`, SET (`2`) | Same layout without a channel field | Windows publishes its cached AVRCP volume to the driver |
| `IOCTL_KS_ENABLE_EVENT` (`0x2F0007`) | 24-byte `KSEVENT`, `KSEVENT_TYPE_ENABLE` (`1`) and `KSEVENTDATA` with `KSEVENTF_EVENT_HANDLE` | Driver signals a local cache change for Windows to read |

Native x64 `KSEVENTDATA` is 32 bytes. ACX owns event registration and removal.
The driver must not retain a raw user event handle. The inbox A2DP driver permits
one subscriber and rejects a duplicate with `STATUS_ALREADY_REGISTERED`.

Keep `ACX_EVENT_CONFIG.Type` zero when creating the event. ACX rejects a
nonzero value with `STATUS_INVALID_PARAMETER`. Use `KSEVENT_TYPE_ENABLE`
in the client's subscription request.

Host volume/mute writes update the shared cache immediately and signal the
private event. `OnLocalVolumeChangedInternal` reads it, converts to AVRCP's
0–127 scale and sends `SetAbsoluteVolume` only when it differs from Windows'
cached remote value. Remote cache writes notify the ACX volume/mute controls
so Core Audio can update the slider. The inbox driver also signals the private
event for these writes. Windows suppresses the echo by comparing its cache.

`StartCategory2Controllers` starts the volume-notification controller and then
creates `VolumeController` without waiting for a remote interim response. Its
state machine proceeds through local AudioSink arrival, interface arrival and
event subscription. `EnableResponseProcessingEntry` then unconditionally writes
the cached AVRCP level through the private SET property.

## Hardware evidence

NTPods 0.2.29 passed Pro 3 / 9A348 checks on Intel AX200 for stem-to-Windows
synchronization, audible Windows volume changes, mute/unmute and volume
preservation across AAC-to-AAC-ELD switching. Idle, reconnect, other models and
other Windows builds need testing. See [validation](WINDOWS-VALIDATION.md).

On Pro 3 / 9A348 with Intel AX200 the native AVDTP session was ready while
the endpoint builder waited up to 20 seconds for Bluetooth endpoint
unification. The trace rejected disconnected HFP candidates before mux,
jack or format checks. There was no RFCOMM attempt. Enabling legacy Sound
entries alone did not remove the wait.

The HFP probe negotiated control in 254 ms without SCO. Across five
automatic case returns on a preview build, HFP took 202–760 ms and
Windows supplied audio 1.56–1.99 seconds after provider readiness. The
listener reported clean playback on all five. Endpoint monitoring confirmed
the disabled capture choice on four returns. The fifth had daemon timing
only. A one-second endpoint target remains unverified.

A [companion return](COMPANION-PROTOCOL.md) on Pro 3 / 9A348 completed
HFP negotiation before AAP and retained native audio through an 89-second
idle check. HFP closed and reopened during that interval. Later playback
sounded clean. Test earlier startup, enabled legacy entries, microphone
recovery and Pro 1 compatibility separately.
