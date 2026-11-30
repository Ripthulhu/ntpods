# NTPods for the AirPods Dongle

NTPods controls AirPods paired to a USB dongle on Windows 11 x64. Windows supplies the USB audio and HID drivers. [Dongle hardware and firmware](https://github.com/Ripthulhu/airpods-dongle)

## Connect and play

1. Download and extract the entire Windows ZIP, then open `ntpods-winui.exe` from the extracted folder. [Download the dongle nightly](https://github.com/Ripthulhu/ntpods/releases/download/dongle-nightly/NTPods-Dongle-Windows-x64.zip)
2. Plug in the dongle. For a new pair, put the AirPods case in pairing mode and choose **AirPods Dongle → Pair AirPods…** in NTPods. If several dongles are attached, select the one you want.
3. Once the AirPods connect, select **Headphones (AirPods Dongle)** as the Windows output for ordinary stereo playback.

The device page shows battery levels and the listening modes and controls your pair supports. You can toggle Game Mode during playback. Enable **Connect automatically** on the dongle card to reconnect when the AirPods come into range, or press the dongle button once to request playback.

## Head-tracked spatial audio

With AirPods Pro 3, NTPods can render a game's 5.1 or 7.1 soundtrack to the dongle using Steam Audio. The renderer is bundled. Windows also needs the **Steam Streaming Speakers** playback device.

1. In Windows speaker configuration, set **Steam Streaming Speakers** to 5.1 or 7.1. Select that output in the game or player. For a game that follows the system default, set it as the Windows default output before launching the game.
2. In NTPods, open **Spatial audio → Calibrate head tracking** and follow the guide. Choose **Start head tracking** and play audio. The listening room recenters when playback resumes.
3. Drag speakers in the 3D room to change their positions. Ctrl-click to select several, or use **Soundstage width** to widen the front pair. At 500% the default front speakers sit directly to either side, which also works with stereo music.

For ear profiles, calibration of each bud, supported volume controls and Bluetooth source pairing, see the [dongle guide](docs/PICO-DONGLE.md).

[Build the Windows preview](docs/BUILD-WINDOWS.md) · [Direct Bluetooth edition](https://github.com/Ripthulhu/ntpods/tree/main)
