# NTPodsAAP Bluetooth driver

The KMDF Bluetooth profile driver lets Windows talk to AirPods over Apple's
Accessory Protocol (AAP). AAP runs on a classic-Bluetooth L2CAP channel at PSM
`0x1001`, which Windows user-mode Bluetooth Winsock cannot open. This driver
opens that channel in kernel mode and bridges it to user space via
`DeviceIoControl`, so NTPods can read battery levels and change listening modes.

## Access and request handling

Build from source; the checked-in prebuilt files are obsolete.
The elevated installer must set the `AllowedUserSid` REG_SZ value under
`HKLM\SYSTEM\CurrentControlSet\Services\NTPodsAAP\Parameters` before binding the
driver. Its protected registry key may be written only by administrators/SYSTEM.
The device permits SYSTEM and that one local/domain account (`S-1-5-21-...`). A
missing, malformed, or unsupported account SID leaves the interface SYSTEM-only.

The IOCTL numbers and packed payloads remain compatible with the daemon. CONNECT
accepts only PSM `0x1001` and the peer reported by the owning BTHENUM service PDO;
SEND/RECEIVE payloads are limited to 8192 bytes. A receive waits at most 100 ms,
including when a caller requests zero or a longer timeout; callers should poll.
Timeouts return an empty receive. Cancellation is checked every 50 ms while a BRB
is pending. Connect has a 10-second deadline, other BRBs a 2-second outer deadline.
On cancellation/deadline, the child request is canceled and must complete before
its buffers are released. A malfunctioning lower driver that never completes a
canceled IRP cannot safely be abandoned by this driver.

Handle cleanup and PnP suspend close all channels, using the address saved for
each channel. ATT is an outbound client; legacy server-status fields
remain zero/unsupported. The driver only opens an outbound ATT client on demand.

A parallel dispatch queue feeds five sequential queues for lifecycle and ATT
writes, AAP writes, AAP reads, ATT reads and cached status. A slow ATT open
leaves the AAP queues available for microphone and playback control. Canceling
an ATT write closes only ATT. A remote AAP disconnect marks ATT unavailable
until reopen. Queued packets carry the AAP connection generation so an old
request cannot use a replacement connection.

Each BRB checks cancellation of its own parent request. Disconnect holds
`OperationLock`, drains AAP sends and takes one receive lock at a time before
closing each channel. Data handlers take their direction lock before the
brief state spin lock. Status and disconnect callbacks only take the spin lock.

With playback enabled, AVDTP transfers use a separate parallel queue and
per-channel direction locks. Each transfer checks the channel generation
captured before forwarding. Closing media invalidates outstanding transfers
even when the replacement channel uses the same listener token.

The Rust transport opens the device with `FILE_FLAG_OVERLAPPED`, using a separate
manual-reset event and `OVERLAPPED` per call. The default 20-second deadline
includes queueing time. Settings and some playback operations use shorter deadlines.
Cancellation drains the request before releasing its buffers. A successful
completion that races cancellation still delivers the packet and byte count.
This requires a completing lower stack, just like the kernel BRB wait.
Synchronous handles would serialize calls before the separate driver queues
could help.

## Checks

Run the C/C++ commands below from this driver directory. Run the Cargo command
from the repository root after fetching FFmpeg as described in
[CONTRIBUTING.md](../../../CONTRIBUTING.md).

Portable boundary check (no driver installation):

```
cc -std=c11 -Wall -Wextra -Werror tests/policy_test.c -o policy_test
./policy_test
```

The host-side concurrency harness compiles the production IOCTL callbacks against
small framework substitutes. It checks independent AAP/ATT reads, AAP writes
during ATT open, cancellation and rejection of packets queued before reconnect.
It also checks AAP close reasons across cleanup, stale indications and reopen.

```
cl /nologo /W4 /WX /EHsc /std:c++17 tests/receive_concurrency_test.cpp
receive_concurrency_test.exe
```

`tests/brb_completion_test.c` checks completion, cancellation and timeout results.
A successful completed CLOSE retires its handle even if cancellation was already
requested. Failed closes retain ownership; OPEN and transfer cancellations remain
failures. The playback transport harness also checks that released handles are
neither restored nor closed twice. All three tests run in `windows/build.ps1`.
Requests that have not completed still retain their BRBs and buffers while draining.

`cargo test --manifest-path windows/daemon/Cargo.toml driver::tests` exercises
Windows overlapped completion on local test pipes. One pending read times out and
is drained while another on the same handle remains usable; a closed peer returns
an error without waiting for the deadline. Neither test needs an installed driver.

Before loading a release, run Driver Verifier and the WDK checks on a dedicated
test system. Validate malformed/oversized IOCTLs, cancellation during a receive
and connect, access rejection from another user, repeated open/close and daemon
crash, ATT close/reopen, sleep/resume, radio removal, and driver uninstall. Confirm
ANC/STOP sends remain responsive during idle receive polling, and that the
Windows audio profiles keep working. These hardware checks are not replaced by
the portable policy test.

## Transport constraints

- Microsoft's [L2CAP transfer contract](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/bthddi/ns-bthddi-_brb_l2ca_acl_transfer)
  allows reads and writes simultaneously. Its [channel-open documentation](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/bthddi/ns-bthddi-_brb_l2ca_open_channel)
  states that incoming packets are discarded when the configured MTU queue fills.
  Serializing every operation behind a long ATT open could therefore lose AAP
  microphone frames. Separate receive queues remove that local source of delay;
  they cannot repair radio loss or time spent decoding in user mode.
- [WdfRequestForwardToIoQueue](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdfrequest/nf-wdfrequest-wdfrequestforwardtoioqueue)
  returns queued request ownership to the framework. The forwarding queue must
  remain able to accept the next receive while a control operation is outstanding.
- [DeviceIoControl](https://learn.microsoft.com/en-us/windows/win32/api/ioapiset/nf-ioapiset-deviceiocontrol),
  [GetOverlappedResultEx](https://learn.microsoft.com/en-us/windows/win32/api/ioapiset/nf-ioapiset-getoverlappedresultex)
  and [CancelIoEx](https://learn.microsoft.com/en-us/windows/win32/api/ioapiset/nf-ioapiset-cancelioex)
  define the per-operation event and completion lifetime used by the daemon.
- [Microsoft bthecho](https://github.com/microsoft/Windows-driver-samples/blob/main/bluetooth/bthecho/bthcli/sys/queue.c)
  reports received bytes from `BufferSize`. [BthPS3 at 2a0de63](https://github.com/nefarius/BthPS3/blob/2a0de63ce48092a20cfe12d0600e3619688de743/BthPS3/L2CAP.Transfer.c)
  uses asynchronous BRBs and explicit rundown, but subtracts `RemainingBufferSize`.
  The deployed byte-count interpretation is retained until a hardware trace
  resolves that discrepancy. No code was copied from either reference.

The receive queue holds ten MTUs. Hardware checks must measure AAP continuity and
send latency during ATT operations and microphone capture; buffering alone cannot
establish whether concurrent traffic remains responsive.

## How it binds

AirPods advertise an SDP service with UUID `{74ec2172-0bad-4d01-8f77-997b2be0722a}`
(taken from LibrePods on Linux). Windows enumerates a devnode
`BTHENUM\{74ec2172-...}_VID&0001004c_PID&2027` for it. Our INF matches that
service UUID, so Windows loads this driver as the function driver for the AAP
service PDO, with the Bluetooth stack as its parent I/O target. It calls
`BthAllocateBrb` and submits `BRB_L2CA_OPEN_CHANNEL` to open PSM `0x1001` outbound.
AirPods advertise the service, so it needs no filter driver. Architecture
references are Microsoft's `bthecho` sample and `nefarius/BthPS3`.

The INF leaves `ProductType` unrestricted so both ordinary Windows 11 and
Enterprise multi-session can select the model. Multi-session reports product
type 3. The INF targets x64 builds from 16299; the complete NTPods package requires
Windows 11 for ACX. See Microsoft's
[TargetOSVersion documentation](https://learn.microsoft.com/en-us/windows-hardware/drivers/install/inf-manufacturer-section).

The native regression test asks SetupAPI to select the real INF for workstation
and multi-session product types, and rejects older builds and other architectures.
From an x64 Developer prompt (read-only; no device installation):

```
cl /nologo /W4 /WX tests/inf_target_test.c /link setupapi.lib
inf_target_test.exe NTPodsAAP.inf
```

## Files

| File | Role |
|------|------|
| `NTPodsAAP.h` | IOCTL contract, device context, prototypes |
| `Driver.c` | `DriverEntry`, device creation, IOCTL queue |
| `Device.c` | PnP: query `BTH_PROFILE_DRIVER_INTERFACE`, get I/O target |
| `L2cap.c` | connect / disconnect / send / receive via BRBs |
| `Ioctl.c` | user-mode bridge (DeviceIoControl → L2CAP) |
| `NTPodsAAP.inf` | binds to the AAP service, installs KMDF service |
| `NTPodsAAP.vcxproj` | KMDF x64 project |

## IOCTL contract (for the user-mode transport)

Device interface GUID: `{C0FFEE00-1337-4A5B-9E6F-A1B2C3D4E5F6}`.
The base IOCTLs use device type `0x8000`, buffered I/O and function numbers
`0x800`–`0x806` for CONNECT, DISCONNECT, SEND, RECEIVE, GET_STATUS, ATT_SEND and
ATT_RECEIVE. Packed inputs and outputs are defined in
[`NTPodsAAP.h`](NTPodsAAP.h); the function numbers are not complete IOCTL values.

[`GET_AAP_CLOSE`](AapClose.h) (`0x8000601C`) requires read access and takes no
input. It returns four little-endian `u32` values in 16 bytes. Older drivers
can reject this optional query. The 32-byte `GET_STATUS` layout is unchanged.

| Offset | Value |
|---|---|
| 0 | Version 1 |
| 4 | AAP generation, incremented on each successful channel open |
| 8 | State (0 disconnected, 1 connecting, 2 connected) |
| 12 | Close reason (0 none recorded, 1 HCI disconnect, 2 L2CAP disconnect request, 3 radio powered down, 4 hardware removal, 5 other disconnect indication, 6 local close requested) |

The driver records the first close of an established AAP channel and clears
the reason when a fresh open begins. A local close request can still fail.
The Bluetooth stack's HCI indication alone cannot identify who ended the link.

## Build

Use the toolchain in [BUILD-WINDOWS.md](../../../docs/BUILD-WINDOWS.md) and run
`windows/build.ps1` from the repository root for the complete package. To compile
only this driver from its directory in a VS2022 Developer prompt:

```
msbuild NTPodsAAP.vcxproj /p:Configuration=Release /p:Platform=x64 /p:WindowsTargetPlatformVersion=10.0.26100.0 /p:NTPodsExperimentalPlayback=true /p:EnableInf2cat=false /p:SignMode=Off
```

The complete build generates catalogs and packages the matching daemon and
drivers. Compiling this project alone does not produce an installer.

## Install and validation

Use the generated MSI or `install.ps1` from a complete Windows ZIP. The
central installer sets the intended user's protected registry value before the
driver is bound, verifies the package, and installs the matching drivers together. The
old single-driver `install.ps1` deliberately fails without changing the machine.
Do not install the upstream `prebuilt/` binaries: they lack this hardening.

AirPods hardware coverage and remaining checks are recorded in
[WINDOWS-VALIDATION.md](../../../docs/WINDOWS-VALIDATION.md).
A test package needs a prepared test system; a
normal release needs Microsoft driver signing and the hardware checks listed above.

The upstream transport uses L2CAP Basic mode. ATT (PSM `0x001F`) opens lazily on the
first ATT send and closes with AAP on disconnect or handle cleanup.

## Experimental playback transport

`/p:NTPodsExperimentalPlayback=true` adds separate AVDTP signaling and media
channels. The Windows build enables it; channels open only when native playback
is selected. Existing AAP/ATT IOCTLs are unchanged.
Both channels use PSM `0x0019`, the paired device belonging to this PDO, and an
authenticated, encrypted link. There is no caller-supplied PSM.

The backend must release the existing playback transport before opening these
channels. This driver cannot control another driver's AVDTP session. It supplies
L2CAP transport; the backend owns AVDTP negotiation, media framing and recovery.

The version-1 ABI uses packed little-endian fields and requires read/write access
to the existing device handle:

| IOCTL | Input | Output |
| --- | --- | --- |
| `0x8000E040` OPEN | `u32 version, u32 channel, u64 address` | `u32 version, u32 channel, u32 tx_mtu, u32 rx_mtu` |
| `0x8000E044` CLOSE | none | none |
| `0x8000E048` SEND | `u32 version, u32 channel`, then packet | none |
| `0x8000E04C` RECEIVE | `u32 version, u32 channel, u32 timeout_ms` | packet bytes |
| `0x8000E050` STATUS | none | `u32 version, u32 signaling_open, u32 media_open, u32 signaling_tx_mtu, u32 media_tx_mtu, u64 address` |

Channel 0 is signaling; channel 1 is media and requires signaling to be open.
Packet buffers are capped at 8192 bytes. Sends must fit the negotiated outbound
MTU; receive buffers must hold the inbound MTU. Receives wait at most 100 ms and
return zero bytes on timeout. The existing BRB cancellation and completion rules
also apply here. Status does not wait for pending Bluetooth I/O.

Media requests a 200 ms outbound L2CAP flush timeout; signaling requires infinite
retransmission. An unexpected negotiated timeout rejects the channel. Windows
owns the HCI packet flags: the BRB transfer API has no per-packet auto-flush flag.
Hardware captures must verify expiry and signaling reliability under congestion.

OPEN also accepts a packed, 20-byte version-2 input:
`u32 version=2, u32 channel=1, u64 address, u32 flush_timeout_ms`. It applies only
to media and accepts 60, 80, 100, 120, 140, 150, 200 or 300 ms. The 16-byte output
has the same layout as version 1 and echoes version 2. Reopening an already open
channel with its current timeout succeeds without replacing it; a different
timeout returns `STATUS_DEVICE_BUSY`. Version 1 always requests 200 ms for media.
SEND and RECEIVE retain version 1. STATUS accepts a 4-byte `u32 version=2` input
as a read-only capability check. It returns the existing 28-byte status layout
with version 2; an empty request still returns version 1. Use this check before
interrupting playback. Older drivers reject version-2 requests, so callers must
not silently fall back to a different timeout.

A packed, 8-byte CLOSE input, `u32 version=2, u32 channel=1`, closes media while
leaving signaling open. Other versions, channels and payload lengths are rejected.
The backend must stop its stream, coordinate AVDTP teardown and negotiate the new
stream before opening media again. Restoring the default requires another media
open at 200 ms; CLOSE alone cannot resume playback or restore a running stream.

The documented [channel-update BRB](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/bthddi/ns-bthddi-_brb_l2ca_update_channel)
changes channel flags, not the flush timeout. The current WDK exposes `FlushTO`
when opening a channel, so changing it through these APIs requires a new media
channel and a playback interruption. `ACL_TRANSFER_TIMEOUT` only limits reads;
it cannot expire outgoing audio. Do not treat it as a media flush control.

Bluetooth's [flushing rules](https://www.bluetooth.com/wp-content/uploads/Files/Specification/HTML/Core-54/out/en/host/logical-link-control-and-adaptation-protocol-specification.html)
apply the controller timeout to the shared ACL transport. Reliable channels must
remain protected from automatic flushing. Static inspection of BthPort
10.0.26100.8655 with matching public symbols shows that a finite `FlushTO` marks
media packets automatically flushable. With nonflushable packet support enabled,
reliable packets remain nonflushable. BthPort selects the largest active finite
timeout for the shared transport, so another channel can limit a reduction.
This establishes the software path, not expiry on a particular adapter; that
still needs a Windows HCI trace.

CLOSE with no input closes media before signaling, leaving AAP and ATT alone. File cleanup,
suspend and removal close all channels. An unexpected signaling disconnect
disables media immediately and queues its closure at passive level. Separate
send/receive locks prevent local close from releasing an in-flight transfer's
channel. Failed closes retain the handle for cleanup retry unless the peer or
radio has already removed it.

`tests/playback_transport_test.cpp` compiles the production transport with WDF
and completing Bluetooth substitutes. It checks access boundaries, MTUs,
flush options and negotiation, concurrent I/O, cancellation, failed opens/closes
and remote disconnect cleanup.
Build it with `cl /W4 /WX /EHsc /std:c++17` like the existing concurrency test.
Codec playback has limited model coverage; congestion, driver stress and
Driver Verifier still require hardware testing. See the validation reference above.

### Selected-peer incoming signaling

The experimental backend arms PSM `0x19` for the selected bonded peer before
priming HFP. This uses a per-address `BRB_L2CA_REGISTER_SERVER`, as documented in
[Accepting L2CAP Connections](https://learn.microsoft.com/en-us/windows-hardware/drivers/bluetooth/accepting-l2cap-connections-in-a-bluetooth-profile-driver),
and does not replace a generic server or register SDP. The server accepts one
signaling channel while the current explicit native playback intent is armed.
An incoming channel remains unclaimed until the backend adopts it; acceptance
does not select an output or start playback. Media channels remain outgoing.

LISTEN (`0x8000E058`) takes the packed 24-byte record `u32 version=1, enabled;
u64 address, generation`. Generation is the backend's nonzero audio intent.
Version 3 OPEN adds `u32 flush_timeout_ms; u64 generation` to the 16-byte base.
Version 3 SEND/CLOSE take `u32 version=3, channel; u64 generation`; SEND appends
payload, RECEIVE appends `u32 timeout_ms`. CLOSE channel `1` closes media and
`2` disarms and closes both channels. Version 3 STATUS takes `u32 version=3`
and returns the 28-byte base plus `u32 flags; u64 generation` (40 bytes).
Flags are unclaimed incoming `1`, listening `2`, and acceptance pending `4`.
Older drivers keep the existing outbound-only ABI; unsupported listening never
fabricates a connected channel.

A dedicated passive lifecycle lock serializes arm/disarm and channel owners.
Callbacks and response completions use only the spin lock and rundown; outgoing
opens reserve the same slot as incoming acceptance. Disarm disables acceptance,
unregisters, drains responses, then closes channels and old disconnect work.
Close reserves its slot until the BRB finishes. A channel reference keeps its
callback context alive independently of the server registration. If unregister
fails, the server handle is retained, rundown stays closed, and rearm fails
until cleanup succeeds; callbacks then return before borrowing the interface.
Scoped transfers and close reject old generations. Session teardown is
synchronous in the single playback manager; same-intent restarts rearm only
after its previous Session has dropped and only while that intent is current.

The production-C substitute tests cover incoming/outgoing slot ownership,
asynchronous response drain, stale ownership, remote disconnect and negotiation
failure. WDK compilation and these substitutes do not prove live BthPort or
AirPods interoperability. The captured pending inbound requests justify testing
this path; adopting an inbound channel remains a hardware hypothesis.

### Windows profile coordination

The backend enables Bluetooth multiprofile coordination after opening AVDTP and
suspending its initial stream. The driver registers profile 1 with `btampm.sys`,
reports the actual connection and requests explicit profile coordination. It
does not register for automatic PnP connection requests. Callbacks cannot open
channels or acquire audio ownership.

This private ABI is guarded by Windows builds 26100 and 26200, the loaded `btampm.sys`
10.0.26100.9444 image (PE timestamp `F7E78AD1`, image size `15000`, checksum
`17FDC`, all hexadecimal), and an explicitly enabled Boot configuration for
feature 62779942, which protects callback rundown. Unknown states return
`STATUS_NOT_SUPPORTED` before registration. The experimental driver targets
Desktop and links six private `btampm.sys` exports; their presence is a loader
requirement, separate from the runtime guard. The backend retains its existing
path with older drivers or an unsupported coordinator image.

IOCTL `0x8000E054` uses packed little-endian words:

| Direction | Layout |
| --- | --- |
| Input, 20 bytes | `u32 version=1, operation, signaling_generation, ack_sequence, actual_flags` |
| Output, 16 bytes | `u32 version=1, signaling_generation, request_sequence, state_flags` |

Operations are Query `0`, Enable `1`, Report `2` and Disable `3`. Query requires
all remaining input words zero and never registers. Other operations must match
the current signaling generation. Actual flags are applied policy suspension
`1` and producer RUN `2`; suspension does not clear the producer's intent.
State flags are enabled `1`, suspend requested `2` and request pending `4`.
Unknown flags and malformed requests are rejected.

Each suspend/resume callback advances a nonzero request sequence, including
repeated values. Report acknowledges only the current pending sequence after
the backend applies the policy; an older acknowledgement still reports actual
state without completing a newer request. Sequences survive disable/re-enable
on the same physical connection. Resume with an idle producer does not START.

A coordinator disconnect closes the channels and latches
`STATUS_CONNECTION_ABORTED` until a fresh signaling open; the backend must not
automatically recover it as radio loss. Ordinary radio loss remains recoverable.
Full close, handle cleanup and removal unregister callbacks before releasing
their context. Failed closes retain their handles and cannot report a completed
disconnect while a handle remains. Cold-start timing and coordinator behavior
still require hardware validation.
