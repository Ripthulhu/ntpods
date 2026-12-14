# AirPods controls on Windows

NTPods reads the selected board and its connected AirPods. Check the
[model table](WINDOWS-MODEL-SUPPORT.md) and [setup guide](PICO-DONGLE.md)
if a control is missing. Keep the dongle selected until a change finishes.

| Task | Where to look | What to expect |
| --- | --- | --- |
| Check batteries | Device header or tray | Left, right and case can report at different times. A retained case reading may be older than the earbud readings. |
| Change listening mode | Listening controls | Supported models show Noise Cancellation and Transparency. Adaptive and Off depend on the pair and its settings. |
| Customize stems | Device settings | Available actions depend on the current pair. The app waits for device confirmation of a change. |
| Change output codec or bitrate | Playback controls | Pause playback and close the microphone. The dongle may reconnect to negotiate a new profile. |
| Reduce buffering | Game Mode | Toggle during supported playback. Set a saved target under [Dongle tools](PICO-DONGLE.md#dongle-tools) while idle. |
| Check a nearby pair | Find nearby | Uses the selected identity. Signal strength and the age of a reading cannot establish direction or distance. |
| Adjust hearing settings | Hearing Aid, Custom Transparency or Headphone Accommodations | Available controls require compatible reports. A changed baseline requires a fresh read before another edit. |
| Save or compare a hearing profile | [Dongle tools](PICO-DONGLE.md#dongle-tools) | The file is unencrypted. Choose a private folder. Both operations leave the fitting on the AirPods untouched. |

## Automatic return

**Connect automatically** saves a board preference. The dongle can open its
PC audio connection before the AirPods release audio from a phone. After
a phone interruption, return depends on fresh route information and active
PC audio. See [the two phone routes](PICO-DONGLE.md#phone-paired-directly-to-the-airpods).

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
