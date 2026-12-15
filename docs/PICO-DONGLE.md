# Using the AirPods Dongle on Windows

NTPods controls the dongle through its vendor HID collection. Windows' USB audio
driver owns playback and capture. The firmware updater also uses the selected
dongle’s USB serial port for bulk transfer. Pair the AirPods to the dongle.
Windows needs no separate Bluetooth connection to the earbuds.

[Connect and play](../README.md#connect-and-play) · [AirPods firmware](#airpods-firmware) ·
[Game Mode and tools](#dongle-tools) · [Spatial audio](#spatial-audio) ·
[Reports](#airpods-reports) · [Troubleshooting](#troubleshooting)

## Connection lifecycle

The dongle boots as control-only `CAFE:4005`. It exposes `CAFE:4015` with USB
audio after the selected AirPods' audio-profile connection is established, unless
Bluetooth phone input excludes USB audio. Both personalities retain the same
serial and vendor usage `FF31:0001`. NTPods discovers that collection and validates
the 64-byte `APDG` status instead of relying on interface numbers.

A personality change detaches USB briefly. The daemon reopens HID, starts a new
host session, retires old commands and reloads settings. A board remains attached
when USB headphones are absent. The app distinguishes the board, AirPods link,
control readiness and USB audio availability. None proves that Windows selected
the dongle output or that the board owns the AirPods audio route.

With several boards attached, choose one in the dongle card. Selection follows
its serial across re-enumeration. If it is unplugged, another board is not chosen
silently. The main Connect button reconnects the saved AirPods through the
selected dongle. Pair a new set from the dongle card.

Open **AirPods Dongle → Connect automatically** to let that board connect to its
saved AirPods when they come into range. The switch reads the preference from
the board and saves it across power cycles. To change it, stop head tracking
and pause playback and recording. With the switch off, a button press or
**Connect** still requests the AirPods, and a connection initiated by the
AirPods is still accepted.

### Phone paired directly to the AirPods

With two-host switching on a compatible pair, the dongle opens the Bluetooth
audio connection in standby so Windows can offer it as an output. The phone
can interrupt PC music. Once the AirPods report that phone audio has ended,
the dongle can take back the route if Windows is still sending audible samples.
A paused player stays paused.
Earlier firmware with the same switch can reclaim the AirPods as soon as it
connects and may need a button press to return from an interruption.

### Phone paired to the dongle

For a Bluetooth music relay, pause playback and microphone use. Choose
**AirPods Dongle → Pair phone** and select **AirPods Dongle** in the phone’s
Bluetooth settings within two minutes. The phone sends music to the Pico,
which forwards it to the paired AirPods. The USB headphones may disappear
while the phone uses this route. The standard firmware supports music relay.
Bluetooth calls over the relay require experimental firmware.

## Settings and confirmation

Settings read automatically. Transient initial reads retry with bounded backoff.
Writes never replay after timeout or session loss. Live editors retain one
in-flight write and the latest complete choice, preserving untouched fields.
Changes to clinical hearing modes and profiles use the existing firmware workflow
lease, confirmed baselines and restoration checks.

Local command acceptance remains separate from fresh AirPods readback. Firmware
controls model/value support. Unknown settings do not become confirmed defaults.
Last-known battery values retain their independent observation ages. A retained
case percentage never grants charging, presence or audio ownership.

Output codec/profile and Game Mode use firmware typed features. Codec and bitrate
changes require idle audio and renegotiate the output connection. Game Mode can
change live, starts off at firmware boot and has separate pending, sent and
confirmed states. Firmware performs timing adjustments.

## AirPods firmware

For an AirPods update, use the dongle with the USB update bridge. This preview
targets the 0.2.0 protocol. The AirPods updater leaves the Pico firmware alone.
It is available on the device page without enabling experimental features.
Internet access is required to check Apple’s catalog and download updates.
To update the Pico itself, use the [dongle UF2](https://github.com/Ripthulhu/airpods-dongle#set-up-usb-audio).

1. Pause playback and microphone use, stop spatial audio, and keep the dongle
   plugged in. If the board stays busy, close the player to release its stream.
2. Expand **AirPods Dongle → AirPods firmware**. Choose **Earbuds** or
   **Charging case** and select **Check for updates**. Keep the case open.
   The app shows the active build of each responding part and any staged build.
   An unknown version means the part hasn't reported one.
3. Review the build and select **Install**. NTPods checks the connected pair
   and Apple catalog again, downloads the matching package, validates its
   size, SHA-256 and contents, and transfers the image through the dongle.
   Keep the app open. For an earbud update keep both buds near the powered
   case with its lid open.
4. For a **case** update, keep both buds inside the powered case with its
   lid open. If the case needs a personalized image, the app sends
   device identifiers, a nonce hash and image measurements to Apple and
   checks the returned ticket against the request. The case may also clear a
   pending diagnostic report. Close the lid only when the app prompts you.
   After Apply, leave it closed for 15 minutes. Reopen it to reconnect. Automatic
   verification waits up to 20 minutes for that reconnect.
5. Look for **installed and verified**. A transfer or a staged image alone
   cannot confirm installation. If verification times out, reconnect the
   same pair and select **Verify**. After reopening the app, use **Check for
   updates**. An interrupted case installation can offer one explicit retry
   when a new connection still reports an older active build.

The [seven catalog mappings](WINDOWS-MODEL-SUPPORT.md) cover AirPods Pro 2
(Lightning and USB-C),
AirPods Pro 3, AirPods 4 (standard and ANC), and AirPods 5 (standard and
wireless charging case). Only the Pro 2 and Pro 3 case mappings use a
personalized Apple ticket. Model detection and update flows have software
coverage. Windows installation on live hardware remains to be verified.

The [Windows update helper](../windows/firmware/README.md) records installation
attempts locally so that a lost reply cannot trigger a second Apply command.

## Dynamic Island

Open **Settings → Dynamic Island** to choose which notices appear above your
windows. Each category has its own switch.

- **Case openings and connections** shows battery levels for your selected
  pair. Opening the case leaves playback alone. Choose **Connect** if you
  want to move audio to this PC.
- **Audio handoffs** shows when audio leaves the PC and when PC playback
  returns. A pause alone does not count as a handoff.
- **Listening mode changes** shows the mode confirmed by the AirPods,
  including changes made on a stem. With compatible firmware, temporary
  Transparency during Conversation Awareness stays quiet.

Early lid detection requires a paired AirPods Pro 3 case and dongle firmware
that reports lid events. After restarting the dongle, connect the AirPods
once so the dongle can recognize the pair. Game Mode playback and microphone
use can pause scanning, so the island may appear only when audio connects.
Older firmware still supports connection notices and nearby battery readings.
Use **Show batteries** in the tray to check the latest levels at any time.

The AirPods can go several minutes between battery reports. With both
audio and controls connected, a bud that still reports as present keeps
its latest percentage. A dim reading shows how long ago that component
reported. NTPods keeps the last known levels for the selected pair during
the same USB session. A dash means no level is available. The charging
symbol requires a fresh reading.

## Dongle tools

Expand **AirPods Dongle** to find these actions. Toggle Game Mode during
supported AAC-ELD playback using the playback controls or two short button
presses. The switch starts off after a power cycle.

* **Game Mode buffer** reads the saved target. Choose 60 ms (default),
  30 ms or 15 ms. Pause audio before saving. Lower targets can make
  interruptions more noticeable. The target is independent of the 20 ms USB
  reserve and does not measure end-to-end latency.
* **Restart Audio** restarts active stereo playback on the same connection.
  Stop microphone use first. The dongle keeps the selected Game Mode.
* **Microphone timing** reads packet, decode, publication and role-change
  counters without recording audio.
* On AirPods Pro 3 running 9B47, **Charge to Full** requests a four-hour
  charge window when Optimized Battery Charging is on. **Save hearing
  profile** creates a new, unencrypted LibrePods backup in a private folder
  you choose. **Compare hearing profile** compares the file with the same
  pair. Neither action writes settings to the earbuds.

## Spatial audio

Open **Spatial audio** in the device settings for a selected AirPods Pro 3
pair. Start, calibration and ear profile comparison all target the selected
dongle. The room re-centers when media resumes. It requests up to 100 Hz
motion. Current Game Mode firmware caps motion at 50 Hz for all three buffer
targets. Legacy timing builds cap it at 30 Hz.

For turning, nodding and tilting with either AirPod, calibrate each side once.
Wear the left AirPod with the right one in the case, choose **Calibrate head
tracking**, and follow the guide. Repeat with only the right AirPod. If one
side already has a saved calibration, do just the other side. When the AirPods
change which bud supplies motion, the room loads that bud’s calibration
automatically. If it needs calibration, the room names the bud and continues
tracking horizontal turns during playback.

The saved orientation follows the pair and primary bud across changes to
secondary connection and quick disconnect. Managed calibrations also check
the AirPods firmware build when it was available at setup. An older,
unversioned profile can still load if all saved variants agree. After a
firmware change or conflicting older profiles, recalibrate the affected side.
A new session or changed role still requires fresh samples before rendering.

Set Steam Streaming Speakers to 5.1 or 7.1 and route the game or player there.
While the listening room runs, NTPods links the Steam master volume and mute
to the selected dongle. Opening the room adopts the current headphone level.
You can then adjust it with a stem, the Windows volume slider or NTPods.
This link supports Steam Streaming Speakers driver 17.56.13.764. At very low
settings (below about 10%), the renderer keeps some of Steam's attenuation.
Keep the dongle microphone idle. Choose **Start head tracking**, then
start playback in the game or player. To return to ordinary stereo, choose
**Stop head tracking** and route the game or player back to the headphones.
The Spatial audio page guides calibration and previews the bundled ear profiles.
Pause other audio before comparing profiles. Use **Windows sound settings**
to open the system controls for your surround input.

The **Listening room** shows your head and the surround speakers in a 3D studio.
Drag the room to orbit, scroll to zoom, or use **Reset view** to return to
the starting camera. The camera moves independently of the sound. The
speakers respond to the peak level of each Windows input channel. A mixed game soundtrack can light several
markers at once. During a motion interruption, the renderer keeps playing
and watches the selected dongle for fresh reports. The motion-recovery
firmware can restart sensor discovery while the AirPods remain connected.
If the audio connection closes, the room waits for the same AirPods and
dongle. Playback resumes when their Windows audio output returns and the
microphone is idle. Choose **Stop head tracking** to cancel the wait.

Click a speaker or its label to open **Speaker placement**. Ctrl-click to add
or remove speakers, then drag any selected speaker to move the group. The
speaker picker also lets you select channels by name. Azimuth, elevation
and level adjustments preserve the differences between selected speakers.
The low-frequency effects channel supports level adjustment only. Changes
take effect during playback and are saved separately for each Windows layout
(5.1 rear, 5.1 side and 7.1).

**Soundstage width** runs from 50% to 500%. With the default layout, the front
pair sits at ±30° at 100%, ±60° at 300%, and ±90° at 500%. For stereo music,
500% puts left and right directly beside you. Above 300%, only the front pair
moves. In 7.1, click the separate channel labels or use the speaker picker
where the front and side speakers overlap.
**Reset this layout** restores the current layout to its factory placement.
If WebView2 or WebGL is unavailable, the app shows a native top-down
diagram and keeps the placement controls available.

## AirPods reports

Turn on experimental features in Settings and expand the dongle group.
**Read diagnostics** takes one snapshot. On supporting firmware, it includes
the raw value advertised by the buds, the applied motion rate and totals since
boot for accepted poses, poses queued for USB and poses withheld until the
primary bud is known. While the spatial player is running, the Windows rate
counts valid poses that reached the renderer. The last receiver delay estimate
can predate a buffer adjustment. Measuring acoustic latency requires a separate
listening-path test.

**Open saved report** accepts an MTIC SuperBinary (`.bin`) or a LibrePods
diagnostic export (`.json`, version 1 or 2) up to 4 MiB. This works offline
without connecting a dongle. The decoder reads the original records and ignores
the export's summary fields. It recognizes ten layouts for firmware 9B47 from
A3064 and A3122. Keep the original file private. It may contain identifiers.

**Read pending report** is a separate, one-time request. Pause audio and close
the microphone and phone relay first. On firmware with USB feature 31, the
dongle can receive one pending report from the primary AirPod. Confirming
receipt may remove that report from the buds. NTPods acknowledges completion
only after validating every record. Incomplete or unknown layouts stay
unconfirmed. If the final reply is lost on the same connection, NTPods
keeps the validated report with a warning that it might appear again.
The reader does not initiate a firmware update or query the case.

The app keeps up to 64 entries in memory, labels file imports separately and
discards live entries when the selected connection changes. The time shown is
when the app read the report. An older session can arrive during a later one.
Receiver timing bins compare packet and audio frame numbers on the known
stream 2, codec 3 layout. Five zero bins cannot rule out a dropout.

## CLI coverage

The daemon already handles pairing, reconnect, listening modes, stem controls,
Game Mode, Custom Transparency, Hearing Aid and Headphone Accommodations.
These controls use the existing HID session and device readback.

EQ, loud-sound reduction, explicit disconnect
and extended catalog inspection are available through the firmware CLI.
[Firmware CLI guide](https://github.com/Ripthulhu/airpods-dongle/blob/main/docs/CLI.md)

## Troubleshooting

| What you see | What to check |
| --- | --- |
| The board appears without headphones | Reconnect the saved AirPods. The Pico exposes USB audio once the Bluetooth audio link is up and the relay no longer needs it. |
| A player advances silently | Check its output, the phone’s audio route and the selected board. Press the dongle button once to request audio. |
| Game Mode skips | Try the 60 ms target or switch Game Mode off to restore normal buffering. For persistent distortion with the microphone idle, use **Restart Audio** once. |
| The room shows only yaw | Calibrate the bud currently supplying motion. After a firmware change the app may require a new calibration. |
| The spatial renderer is waiting | Stop microphone use, reconnect the same board and pair, and let Windows rediscover the headphones. |
| A firmware tool is busy | Stop head tracking, close apps holding the microphone or USB playback stream and retry the check. Keep the extracted `firmware` folder next to the executable. |

For a reproducible issue, include the [validation details](WINDOWS-VALIDATION.md)
and remove identifiers from logs. See the [USB protocol](AIRPODS-PROTOCOL.md)
for the difference between a command result and a device report.
