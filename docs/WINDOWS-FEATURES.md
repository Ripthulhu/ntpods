# AirPods controls on Windows

NTPods reads the selected board and its connected AirPods. Check the
[model table](WINDOWS-MODEL-SUPPORT.md) and [setup guide](PICO-DONGLE.md)
if a control is missing. Keep the dongle selected until a change finishes.

| Task | Where to look | What to expect |
| --- | --- | --- |
| Check batteries | Device header or tray | Left, right and case can report at different times. A retained case reading may be older than the earbud readings. |
| Change listening mode | Listening controls | Supported models show Noise Cancellation and Transparency. Adaptive and Off depend on the pair and its settings. |
| Adjust bass, midrange and treble | Equalizer | Appears after a [supported pair](WINDOWS-MODEL-SUPPORT.md#features-with-narrower-support) reports its EQ. Stop recording before editing. Changes apply live. **Use recommended** resets all three bands to 50. |
| Customize stems | Device settings and [Triple Press](#triple-press) | Hold actions depend on the connected model. Triple-press shortcuts are saved on this PC for this pair. |
| Change output codec or bitrate | Playback controls | Pause playback and close the microphone. The dongle may reconnect to negotiate a new profile. |
| Reduce buffering | Playback → Game Mode | Toggle during supported Pro 3 AAC-ELD playback. Set a saved target under [Dongle tools](PICO-DONGLE.md#dongle-tools) while idle. |
| Track head motion | [Spatial audio](PICO-DONGLE.md#spatial-audio) | Use Steam Streaming Speakers and Pro 3. Calibrate each bud separately. Keep the dongle microphone idle. |
| Check heart rate | [Heart Rate](#heart-rate) | Request a live reading for the selected Pro 3 pair. No history is saved. |
| Use the microphone | Windows sound input | Select the dongle input in the recording app. [Microphone timing](PICO-DONGLE.md#dongle-tools) reads counters without opening the microphone. |
| Find your AirPods or charging case | [Find nearby](#find-nearby) | Check signal strength and the age of each reading separately. |
| Adjust hearing settings | [Hearing Aid and Headphone Accommodations](#hearing-settings) | Check the selected pair before editing. The app sends valid adjustments live. |
| Save or compare a hearing profile | [Hearing profile backup](#hearing-profile-backup) | Windows backups and LibrePods files use separate tools. Neither restores a fitting. |
| Review saved checks | [Hardware checks](#hardware-checks) | Read per-ear results separately from [receiver reports](PICO-DONGLE.md#airpods-reports). |

## Heart rate

This experimental view requires AirPods Pro 3 with 9-series firmware
and a dongle that reports support. Live readings over USB still need
[hardware verification](WINDOWS-VALIDATION.md#controls-batteries-and-sensors).

Wear the AirPods and keep the dongle in control of audio. Playback can
be paused. Stop head tracking and close the microphone first.
Open **Heart Rate** on the device page and turn on **Monitor heart rate**.
Opening the page alone leaves monitoring off. A dash means there is no
fresh reading. The app shows beats per minute without saving readings
or sending alerts.

Turn the switch off to stop. Monitoring also stops if you leave the page,
switch windows, take a call, change devices or lose the connection.
Returning to the page leaves the switch off.

## Find nearby

Open **Find nearby** on the device page. Move slowly and watch for a
stronger Bluetooth signal. Each reading shows how recently the dongle
heard that device. Signal strength cannot establish direction or distance.
The search is local and silent. Pause PC playback and stop microphone
use if signals stop updating. Scanning can pause with Game Mode on or off.

The charging case search currently requires AirPods Pro 3 on firmware
9B47 and a matching dongle preview. With the AirPods connected, open
the case nearby so the dongle can identify it. Once identified, the
dongle can recognize the case even when the earbuds disconnect. After
the dongle loses power, connect the AirPods again to repeat identification.

While Find is in the foreground, the dongle tries to keep your matching
case detectable. To continue after leaving Find, turn on **Keep case
awake for 24 hours**. This optional setting is off by default and saved
on this PC for this pair. It uses more case battery. Keep the PC awake,
NTPods running and the dongle plugged in.

The countdown starts on a fresh case signal. It continues during sleep
or disconnection. After it expires, close and reopen the case near the
dongle and wait for a fresh signal to start another day. Opening the case
during an active countdown leaves its deadline unchanged. Turn the switch
off and leave Find to stop both requests.

## Hearing settings

Open **Hearing Protection** on AirPods Pro 2 or Pro 3 to read **Loud Sound
Reduction**. Stop recording first. If the setting has no current value,
choose **Refresh**. A disabled switch shows a read-only or busy setting.
After an edit, the switch waits for a new reading. USB operation still
needs a hardware check.

AirPods Pro 3 can also show **EN 352 Protection** after the selected
pair reports its current value. A sent request can remain visible until
the next report.

For the following controls, turn on **Settings → Experimental → Show experimental features**.
Close the microphone and wait for the selected AirPods to report their
settings. If a setting changes on another device, wait for a fresh reading.

- **Accessibility → Headphone Accommodations** lets you choose Phone and
  Media separately. Choose Balanced Tone, Vocal Range or Brightness with an
  Optimization level. **Audiogram** uses a complete hearing profile already
  on the AirPods and leaves the saved thresholds unchanged.
- Open **Transparency** on that page for amplification, balance, tone,
  ambient noise reduction, own voice amplification and Conversation Boost.
  The listening-mode selector only switches modes.
- **Hearing Health → Hearing Aid** lets you switch an existing fitting
  and Media Assist on supported Pro 2 and Pro 3 pairs. **Valid edits to
  adjustments and audiogram thresholds send automatically.** Wait for the
  AirPods to confirm the new values before changing the connection.

### Hearing profile backup

Wait for the AirPods to confirm the fitting and any recent changes.
Both tools compare saved values without editing the AirPods.

| File | Where to open it | Limits |
| --- | --- | --- |
| NTPods `.nthearing` | **Hearing Aid → Hearing profile backup → Save backup** or **Open and compare** | Windows protects the file for this account on this PC. Reconnect the same board and pair. |
| LibrePods `.bin` | [AirPods Dongle → Save hearing profile or Compare hearing profile](PICO-DONGLE.md#dongle-tools) | Pro 3 on 9B47 with the same pair. The file is unencrypted. Choose a private folder. |

## Hardware checks

Enable experimental features, stop microphone use and open **Hardware checks**
on Pro 2 or Pro 3. Saved results and available device data load automatically.
Viewing the results does not start a check. Keep these records private.
**Run an in-case check** requires a separate confirmation, both buds in the
open case and Pro 3 firmware 9A348. **Stop waiting** ends observation on
the PC. This flow still needs a hardware test.

## Swipe to control amplification

On AirPods Pro 2 or Pro 3 with Hearing Aid already set up, enable **Show
experimental features** in **Settings → Experimental**. Open **Hearing Aid**
on the device page, turn it on, then enable **Swipe to control amplification**.
The switch becomes available when the AirPods report the gesture setting.
With **Transparency** on and playback stopped, swipe up or down on the
stem to adjust amplification. During playback the gesture controls media
volume. NTPods leaves **Swipe for volume** and the saved profile unchanged.

If Windows keeps the sound output open while paused, give the dongle a
few seconds of silence. With this option active in Transparency, the
matching firmware can suspend Bluetooth playback while staying connected.
Background audio and microphone use can keep the stream active.

If the AirPods don’t reply, NTPods shows the last choice it sent on this
connection. A new report replaces it.

## Triple Press

Use matching NTPods and dongle previews with AirPods Pro 2 or Pro 3. In
**Settings → Experimental**, turn on **Show experimental features**. On the
device page, open **Triple Press**. Choose **Left** and **Right** independently
or turn on **Stem Shortcuts** to apply the following pair.

| Triple press | Default shortcut when enabled |
| --- | --- |
| Left stem | Hearing Aid with a confirmed fitting, otherwise Previous Track. Turn off Custom Transparency before enabling Hearing Aid. |
| Right stem | Toggle Conversation Awareness. |

Either side can use **Previous Track**, **Hearing Aid** or **Conversation
Awareness**. Both sides can use the same action. Conversation Awareness alone
requires no hearing profile. NTPods saves the choices on this PC for this pair.
The [dongle CLI](https://github.com/Ripthulhu/airpods-dongle/blob/main/docs/CLI.md#triple-press-shortcuts)
can read and edit these choices while NTPods is running.

Shortcuts apply while NTPods is running and the PC controls the AirPods.
If neither shortcut is ready, both stems keep their usual controls.
If the dongle confirms sending the Hearing Aid controls but the AirPods
stay silent, another triple press reverses that request. This also works
if switching to Transparency failed afterward. A new control connection
requires fresh readings. New readings take precedence over earlier requests.
Single and double presses, holds and volume swipes keep their normal behavior.
Wait for a change to finish before pressing again. The shortcuts pause during
calls, microphone use and phone handoffs. Turn off **Stem Shortcuts** to
restore the usual triple press. If NTPods stops unexpectedly, the dongle
requests native controls again after three seconds.

## Automatic return

**Connect automatically** saves a board preference. The dongle can open its
PC audio connection before the AirPods release audio from a phone. After
a phone interruption, return depends on fresh route information and active
PC audio. [Pair the phone directly with the AirPods](PICO-DONGLE.md#phone-paired-directly-to-the-airpods).

## Volume

Select the correct board and Windows endpoint. For stereo, adjust the
headphone endpoint or the NTPods slider. A supported stem swipe can update
Windows. During [spatial playback](PICO-DONGLE.md#spatial-audio), the app
also links the Steam endpoint to the selected dongle. Check both the player’s
own volume and its Windows output if the two routes sound different.

## Firmware and diagnostics

The [AirPods updater](PICO-DONGLE.md#airpods-firmware) appears on the
dongle card. Experimental features control [diagnostics and saved reports](PICO-DONGLE.md#airpods-reports)
separately. For other firmware functions, see [CLI coverage](PICO-DONGLE.md#cli-coverage).

[Protocol and packet sources](AIRPODS-PROTOCOL.md) · [Validation scope](WINDOWS-VALIDATION.md)
