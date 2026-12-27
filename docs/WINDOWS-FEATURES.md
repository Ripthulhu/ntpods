# Windows AirPods controls

This guide covers **Direct Bluetooth**. For app-only setup, use the
[USB dongle guide](PICO-DONGLE.md). Controls depend on the connected
[model](WINDOWS-MODEL-SUPPORT.md), firmware and settings reported by the
AirPods. See [validation results](WINDOWS-VALIDATION.md) for hardware coverage.

| Area | Controls |
| --- | --- |
| Sound | Noise cancellation, Transparency, Adaptive strength, Conversation Awareness, personalized volume and three-band EQ |
| [Spatial Audio](#spatial-audio) | Fixed or head-tracked playback, ear profiles and speaker positions on the direct Windows output |
| Audio | Game Mode switch and saved buffer target |
| Advanced Audio | Game Mode buffer target, adaptive buffering, AAC/AAC-ELD codec and bitrate, Wi-Fi coexistence and live playback readings |
| Connection | Ear detection, automatic connection, pause on removal and connected devices |
| [Find](#finding-the-case) | Nearby signals, case keep-awake timer and case information |
| [Microphone](#microphone) | Microphone side, Automatic, Keep active, Manual Start/Stop and a keyboard shortcut |
| [Stems](#triple-presses) | Independent triple presses, press-and-hold actions, noise-mode cycle, volume swipe, press speed, hold/swipe duration and stored call gestures |
| Accessibility and [charging](#battery-health-and-charging) | One-bud ANC, tone volume, case sound controls, optimized charging, temporary full charging and battery health |
| [Sensors](#sensors-and-hearing) | Heart rate, saved sessions and live head movement |
| [Hearing settings](#hearing-settings) | EN 352 Protection, Loud Sound Reduction, Hearing Aid, Media Assist, Headphone Accommodations and Custom Transparency |
| [Hardware checks](#hardware-checks) | Saved per-ear self-check results on Pro 2 and Pro 3, plus local review of 9B47 reports |

For direct Bluetooth playback, [Game Mode](WINDOWS-AUDIO-LATENCY.md#automatic-receiver-buffer-policy)
requests a 15, 30 or 60 ms receiver buffer on supported AirPods while the
microphone is idle. It starts enabled with a fixed 60 ms target. For native
AAC-ELD at 15 or 30 ms, you can turn on [Adaptive buffer](WINDOWS-AUDIO-LATENCY.md#adaptive-buffer).
It treats your selection as the minimum and can raise the target to 30 or
60 ms when packets run late. Selecting 60 ms clears Adaptive buffer.

During playback, **Current audio** shows the active codec and bitrate, including
any fallback to AAC. **AirPods delay** shows the receiver's last reported delay.
The saved target and the reported delay can differ. Neither measures the total
time from an app playing a sound to you hearing it.

In **Settings → Dynamic Island**, choose which notices appear for case openings
and connections, audio handoffs and listening mode changes. These choices
affect notifications only.

## Automatic pause

Automatic pause is a local NTPods preference. Taking out a bud starts a 200 ms
delay before pausing. Putting it back during that delay cancels the pause.
NTPods resumes only the media session it paused. A handoff or a call cancels
an outstanding resume, even if audio returns to the PC before the bud goes back in.

When Plexamp does not expose a Windows media session, enable Remote Control
in Plexamp so NTPods can use its local interface. NTPods requires Plexamp audio
on the selected output and leaves it paused if the track changes, playback is
restarted manually, or another Windows media session starts playing.

## Triple presses

Open **Triple Press** in the device settings to choose an action for each ear.
The defaults depend on what the AirPods report.

| Pair with no saved assignment | Left | Right |
| --- | --- | --- |
| AirPods Pro 2 or Pro 3 with an enrolled Hearing Aid fitting | Hearing Aid | Conversation Awareness |
| Other pairs with stems and Conversation Awareness, including those without a confirmed fitting | Previous Track | Conversation Awareness |

Saved choices take precedence for that pair. Turn off the shortcuts or choose
Previous Track on both sides to keep the AirPods' usual controls. Hearing Aid
switches an existing fitting. It cannot create one.

NTPods takes over both triple presses together. Both actions must be available,
the PC must own direct audio and the microphone must be idle. If just one ear
uses Previous Track, the PC also needs an eligible Windows player. While a
required setting is unknown or a USB dongle is attached, the AirPods keep
their normal controls.

Editing an AirPods call or assistant preference does not connect that gesture to
Discord, Windows call controls or a Windows assistant.

## Confirmed and requested settings

Each connection starts with unknown device settings. A valid AirPods report
supplies the confirmed value. A successful Bluetooth write means the request was
sent; the app waits for a matching report before showing it as confirmed.
Some firmware reports settings only when the control connection opens again.
Use **Refresh device settings** for that readback while the microphone is idle.
The backend rejects refresh during recording or recovery rather than queuing it.

Known models allow explicit choices for microphone side, ear detection, both hold
actions, noise-mode cycle and swipe duration without a
current report. NTPods saves these choices per pair without sending them again on
reconnect. Fresh reports take precedence. The case sound switch and volume slider
appear only after a valid reading for each control on the current connection.
A sent request alone cannot establish that the case will chime.
Other controls retain their report
requirements; see the [protocol reference](WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#setting-values-and-confirmation).

**Equalizer** requires an eligible model and AirPods firmware 9 or later.
On USB, the row appears after the selected pair reports all three bands.
Stop recording before editing. The sliders apply changes live.
**Use recommended** selects Recommended sound and sets all bands to 50.
Direct Bluetooth also allows that preset before the first report.
Connecting alone leaves EQ unchanged.

Adaptive strength uses a continuous 0–100 slider. Adaptive mode must be confirmed
before NTPods sends a strength request. Pro 3 firmware 9A348 can save strength
without acknowledging the write, so the app retains the requested position
separately until a fresh report replaces it. Reconnect reports were coarse in the
recorded test; they do not establish the resolution of the audible effect.

Known Pro 3 models also accept **Allow "Off" mode** before reporting that setting.
NTPods saves the last successfully sent choice for that pair and uses it in the
listening controls, tray and stem-cycle options. A real report replaces the saved
choice. Reconnecting restores the choice without sending another command. A
change made on another host can leave this cache stale until reported.

## Conversation volume

**Volume while speaking** lets you choose separate levels for the start of
speech and the rest of the conversation. By default, NTPods caps Windows
volume at 25% and then 15%. Relative mode uses each percentage of your
original volume instead. Neither mode raises quiet playback. With **Pause
media while speaking** on, NTPods first tries to pause the player without
changing the volume. If Windows cannot pause it, the two levels still apply.

When speech ends or the control session closes, NTPods restores the original
output's volume unless you changed it during the conversation. These choices
are saved on the PC. The AirPods' Conversation Awareness switch is separate.
A missing end report releases the temporary reduction after 30 seconds without
speech updates. A delayed second-stage report can still lower the volume when
it follows the start signal on the same pair and output.

## Microphone

Enable **Use NTPods microphone**, then select the input named after your AirPods
with **(NTPods)** at the end in the recording app. Before the endpoint is renamed,
it may appear as **Microphone (NTPods)**.

| Mode | Behavior |
| --- | --- |
| Automatic | Starts when an app records. **Stop after** delays shutdown after the last app closes the input, from zero seconds to one hour. |
| Keep active | Keeps the microphone streaming while connected and enabled, including between recordings. |
| Manual | Start and Stop control the stream directly. Stop holds even if an app still has the input open. |

The mode and delay are saved on this PC. Manual start intent clears on restart,
disconnect and removal of both AirPods. The permission switch silences the input
in every mode. Audio received without a recording client is discarded, and each
new capture starts with an empty buffer.

The optional global shortcut starts/stops the microphone and selects Manual mode.
Microphone changes appear in the Dynamic Island. NTPods must be running for the
shortcut to work. The shortcut requires Ctrl or Alt with a key; Windows-key
combinations and F12 are unavailable.

Stopping the stream runs playback recovery. An idle delay or Keep active avoids
repeating that interruption between nearby recordings. NTPods leaves Windows'
hands-free service and audio endpoints available. Disable unwanted legacy audio
entries manually in the Sound control panel; keep the NTPods output and HQ
microphone enabled. NTPods preserves manual endpoint choices and restores only
changes recorded by its earlier automatic hands-free policy.

## Automatic return

Enable **Start with Windows** to run NTPods at sign-in. With the direct
Bluetooth drivers, NTPods checks for a Windows connection to the selected
pair. If Windows has not connected, NTPods can recognize removal from the
case using the pair's saved Bluetooth identity. If it missed the case while
the PC was off, wear a bud so NTPods can recognize the in-ear signal.

NTPods waits for repeated idle readings, then tries the control connection
once per removal. Opening the lid alone won't trigger it. Phone playback,
calls, Find Nearby, microphone use and an attached NTPods dongle can defer
the attempt. After connecting controls, NTPods waits for the AirPods to
report an idle audio source before starting stereo. If the necessary reports
are missing, use **Connect**.

**Disconnect** in NTPods keeps that pair disconnected from NTPods until you
select **Connect**, even after restarting Windows. Windows can still establish
its own Bluetooth link. **Connect to this PC automatically** changes the
AirPods' Smart Routing preference. It controls what the AirPods initiate.

## Nearby batteries

NTPods can receive exact battery levels from paired AirPods' Bluetooth Low Energy
advertisements after the audio connection ends. It obtains identity and encryption
keys over AAP and protects them with current-user Windows DPAPI. A report must
resolve to the selected pair's identity before updating the readings. This does
not authenticate the entire advertisement: Apple's encrypted payload has no
message authentication code.

Battery scanning is passive and pauses during microphone capture or uplink. By default,
it also pauses while Windows audio or AAP is connected. **Nearby battery updates**
permits scanning during playback; coexistence has only a short AX200 check with
other Bluetooth devices disconnected.

Battery readings alone do not request audio. The automatic-return policy above
can open controls after a verified removal. Windows can also connect
independently when the lid opens. After 90 seconds
without another BLE report, readings become dated and charging indicators
disappear. The timeout is NTPods' policy. Firmware and radio delivery determine
how long the case reports; charger insertion with a sleeping, closed case did not
produce a fresh report in the recorded check.

An unknown component in a later report retains its last known percentage and
original observation time, with dimmed values and no charging indicator.
Reconnecting the same pair retains that cache until new reports arrive. Bud-only
updates cannot make an old case reading look fresh. The cache lasts for the
running daemon session, not across daemon restarts.

The BLE layout follows LibrePods' pinned Linux implementation in `linux/battery.hpp`,
`linux/ble/bleutils.cpp` and `linux/airpods_packets.h`; see the
[model sources](WINDOWS-MODEL-SUPPORT.md#sources).

## Battery health and charging

On AirPods Pro 3 with firmware 9B47, open **About → Battery Health** and choose
**Read battery report** while the microphone and hardware checks are idle.
NTPods requests records for the left earbud, right earbud and case. A report can
include cycle count, capacity, temperature and charging time. These fields are
independent of the live percentage. Some components or fields may be missing.
The timestamp shows when the PC received the report. If NTPods detects another
asset transfer, it disables **Read battery report** until you reconnect the AirPods.

**Charge to Full Now** requires a fresh report that **Optimized Charge Limit**
is on for this pair. It clears the current charging prediction and asks for a
four-hour exception. The regular limit stays enabled. The case does not
acknowledge the request. The displayed end
time records what NTPods asked for. Check later battery readings for the actual
charge. Both features still need hardware checks on this firmware.

## Finding the case

On Pro 3 with firmware 9B47, open **Find** with both earbuds connected and idle.
Keep the case nearby and open its lid if needed. NTPods checks all three
components and matches the case to nearby Bluetooth broadcasts. Once identified,
the case can report a signal independently while the buds are inside. The case
meter expires after ten seconds without a matching report.

During a search, Find can briefly connect to the verified case over Bluetooth
Low Energy to help it keep advertising. Leave Find to stop foreground requests.
**Keep case awake for 24 hours** also allows background requests for this pair.
It uses more case battery. Keep the PC awake, within Bluetooth range and running
NTPods. A case that has already stopped advertising cannot receive a request.
Playback, calls, pairing and hardware checks can delay requests.

The first fresh, matching broadcast that allows a connection starts the timer.
Opening the lid during those 24 hours does not extend it. After expiry, NTPods
must observe the lid go from closed to open and receive another matching broadcast
before a new period begins. Turn off the switch to stop background requests.
The timer is independent of [automatic audio return](#automatic-return).

With the switch on, NTPods protects the pair's identifying fingerprints and
deadline with Windows DPAPI so they can survive a restart. A changed identity
requires another lookup. This local search provides no remote location or UWB
ranging. The effect on case availability and battery life needs hardware testing.

## Spatial Audio

Spatial Audio requires the Float32 driver. The multichannel version of the
direct NTPods output accepts 48 kHz stereo, 5.1 and 7.1 audio. Stereo is the
default Windows format. To position more than two speakers, choose a surround
format in Windows Sound settings if available and play content with those
channels. NTPods renders the mix on the PC and sends stereo AAC or AAC-ELD to
the AirPods.

| Mode | What you hear |
| --- | --- |
| Off (default) | Stereo plays unchanged through this stage. NTPods mixes surround down to stereo. |
| Fixed | Virtual speakers stay in the same positions relative to your head. |
| Head Tracked | As you turn, NTPods adjusts the sound to keep speakers in place relative to the room. This requires a supported model and fresh orientation data. |

Use **Listening room** to move speakers or change their level and the soundstage
width. Ctrl-click to select multiple speakers. NTPods saves the layout separately
for each channel arrangement and pair. When playback stops, the editor previews
stereo. **Ear profile** selects the default Steam Audio response or a measured
[H3 or H20 profile](../windows/spatial/HRTF-CREDITS.md). These are preset
responses. If a selected profile cannot load, NTPods tries the default.

Face the screen and use **Recenter** to set the forward direction. If
**Calibrate head tilt** is available, face forward, raise your chin about
25°, then face forward again. Hold still at each step. This adjusts how
NTPods interprets movement for the current earbud and session. A change
of primary earbud resets calibration. When movement
reports stop, the sound returns to the fixed orientation. If the renderer is
unavailable, playback continues in stereo.

Channel placement, head movement, calibration and performance during sustained
playback still need hardware checks. See the [native playback path](WINDOWS-NATIVE-PARITY.md#sample-precision-and-timing)
for driver compatibility and processing delay.

## Sensors and hearing

On AirPods Pro 3, open **Heart Rate** and turn on **Monitor heart rate**.
Choose **Readings** to see the last minute live or a saved session for this pair.
A dash replaces the current reading after ten seconds without a new sample.
If startup gets no valid sample after four attempts, monitoring turns off.
Otherwise it can resume when the same pair reconnects. Monitoring uses extra
battery. Turn the switch off to stop it. NTPods stores
readings locally in `%LOCALAPPDATA%\NTPods\heart-rate.sqlite3`. Keep this
file private. Measurement accuracy remains unverified. See the
[heart rate guide](../windows/docs/heart-rate.md#saved-readings) for details.

Open **Audio → Spatial Audio** or **Audio → Head tracking**, depending on
the driver and model. Expand **Head tracking** to request movement data.
The graph shows the most recent 100 raw horizontal and vertical samples.
**Pause tracking** freezes the graph. Closing the panel, leaving the device
page, hiding the window or losing the app connection ends the graph's
request. Head Tracked playback can still use the sensor. Removing the AirPods
suspends tracking until you wear them again.

The backend uses an advertised RTBuddy motion service when available. Otherwise
the WX path falls back to service 16 on firmware 8 and later, or 14 on older
firmware. Ordinary AirPods 3 A2564/A2565 uses its exact RemoteHID declaration
instead; see [the shared sensor contract](SENSOR-PROTOCOL.md).
It validates the service, packet envelope and record length before reading the
two signed channels. UI samples arrive separately from ordinary state updates.
The graph follows the
[LibrePods view](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/android/app/src/main/kotlin/me/kavishdevar/librepods/presentation/screens/apple/HeadTrackingScreen.kt).
The graph uses raw sensor units. It can show movement even if the AirPods
do not supply the timed orientation reports required for spatial playback.
NTPods has no nod or shake shortcuts.

## Hearing settings

On AirPods Pro 3, **Hearing Protection** shows **EN 352 Protection** after
the AirPods report its current value over Bluetooth or through the selected
USB dongle. A sent request can remain visible until the next report.

On Pro 2 and Pro 3, open **Hearing Protection** to read **Loud Sound Reduction**
over USB. Stop recording first. If the setting has no current value, choose
**Refresh**. A disabled switch shows a read-only or busy setting. After an
edit, the switch waits for a new reading. USB operation still needs a hardware
check.

For the following controls, turn on **Settings → Experimental → Show experimental features**.
Wait for the AirPods to report the current settings before editing.

- **Accessibility → Headphone Accommodations** lets you choose Phone and
  Media separately. Choose Balanced Tone, Vocal Range or Brightness and
  an Optimization level. **Audiogram** uses a complete profile already
  on the AirPods and leaves its thresholds unchanged.
- Open **Transparency** on that page for amplification, balance, tone,
  ambient noise reduction, own voice amplification and Conversation Boost.
  Changes send as you adjust them.
- **Hearing Health → Hearing Aid** controls an existing fitting. This is
  also where you can edit thresholds and compare a saved profile.

Hearing Aid and Media Assist can switch an existing iPhone-fitted profile
independently. For amplification swipes, use Transparency with Hearing Aid
enabled and media stopped. Swipes during playback can change Windows volume.
If the AirPods stay silent, a sent Hearing Aid, amplification swipe or
Conversation Boost change stays visible and reversible. A later report takes
precedence. Fitting edits require confirmed settings, including Media Assist.

The editor sends amplification, balance, tone and Conversation Boost changes
automatically using the saved thresholds. For the eight-band audiogram,
select **Apply audiogram** to send threshold edits. Profile changes require
matching readback.

[Hardware checks on Pro 3 / 9A348](WINDOWS-VALIDATION.md#controls-batteries-and-sensors)
with the [Apple Bluetooth identity](BLUETOOTH-HOST-IDENTITY.md) covered an
audible Transparency adjustment, both hearing modes, tuning, one audiogram
field and restoration. Complete audiogram replacement and other models remain
untested. See the [control protocol](WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#att-settings).

### Hearing profile backup

Wait for the connected AirPods to confirm their fitting and any recent edits.
**Save backup** writes the reported
thresholds and adjustments to a Windows-protected `.nthearing` file.
**Open and compare** lists differences for the same pair and Windows account
on this PC. [USB backups](PICO-DONGLE.md#settings-and-confirmation) also
require the original board. Compare through the same connection type used
to save the file. Comparison leaves the editor and AirPods unchanged.
These files cannot restore a fitting or transfer it to another pair.

## Hardware checks

With experimental controls enabled, open **Hardware checks** on Pro 2 or Pro 3.
Saved results load automatically while the microphone is idle. You can see each
ear's completion or abort status, reported component flags and available raw
test-mode and dosimetry records. Viewing these records does not start a check
or change hearing settings. The flags describe an earlier check, and the device
time may differ from this PC.

**Run an in-case check**
is limited to Pro 3 / 9A348, requires confirmation with both buds inside the
open case, and waits for new results after a lid cycle. Stop waiting ends host
observation only. This flow still needs hardware verification. See the
[record format](WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#diagnostic-and-dosimetry-records).

**Open saved report** reads a local 9B47 MTIC `.bin` file or LibrePods
diagnostic `.json` export up to 4 MiB. The file may come from another pair.
Report history keeps up to 64 entries from the file in memory. The displayed
time is when you opened it. Counts can wrap, and receiver timing corrections
alone cannot establish whether a dropout was audible or how long audio took
to reach your ears. **Clear history** leaves the file on disk.

## Firmware

Open **About** on a supported, connected pair to check Apple's public catalog.
Download and verify saves an earbud ZIP under %LOCALAPPDATA%\NTPods\Firmware
after checking its size, SHA-256 digest, bundle identifiers and internal build.
Native Windows cannot install firmware on the earbuds or case. This step
leaves both unchanged.

## Limits

Find My network enrollment remains unavailable. SPL0 sensor messages have no
verified measurement scale and no UI. See the
[protocol reference](WINDOWS-AIRPODS-AUDIO-PROTOCOL.md) for decoded messages and
[upstream comparison](research/WINDOWS-UPSTREAM-REVIEW.md) for remaining platform gaps.

## Native EQ protocol

The packet is `04 00 04 00 63 00 05 00 01 mode low mid high`.
Mode 1 selects Recommended; mode 2 selects Custom. Bass, Mid and Treble each
range from 0 to 100, with 50 as neutral. The sources do not establish frequency
or decibel mappings. Incoming reports use the same structure. EQ runs on the
AirPods and does not change the Windows codec or playback driver.

There is no implemented EQ read request in the pinned sources. NTPods uses the
existing notification subscription and validates incoming reports.

The implementation follows LibrePods Android rewrite commit
`34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c`:

- [Custom EQ type](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/android/app/src/main/kotlin/me/kavishdevar/librepods/bluetooth/aacp/types/CustomEq.kt)
- [AACP manager](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/android/app/src/main/kotlin/me/kavishdevar/librepods/bluetooth/aacp/AACPManager.kt)
- [Accessibility controls](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/android/app/src/main/kotlin/me/kavishdevar/librepods/presentation/screens/apple/AccessibilitySettingsScreen.kt)
- [Device settings](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/android/app/src/main/kotlin/me/kavishdevar/librepods/presentation/screens/apple/AppleSettingsScreen.kt)

The manager sends EQ opcode `0x63`; the upstream `CustomEqPacket` class labels it
`0x09`. NTPods uses `0x63`, also documented by the
[Apple Wireshark decoder](https://github.com/pabloaul/apple-wireshark/blob/2e9822247195fad2f79c729010308c33a29546ea/plugins/aacp/aacp_parse_message.lua).
