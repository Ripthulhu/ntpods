# NTPods for the AirPods Dongle

Control AirPods from **Windows 11 x64** through a **Raspberry Pi Pico 2 W**.
The dongle handles Bluetooth. Windows supplies the USB audio, HID and serial
drivers. Stereo playback works even when NTPods is closed.

**[Download the Windows preview](https://github.com/Ripthulhu/ntpods/releases/download/dongle-nightly/NTPods-Dongle-Windows-x64.zip)** ·
[Checksums and source](https://github.com/Ripthulhu/ntpods/releases/tag/dongle-nightly) ·
[Get the dongle firmware](https://github.com/Ripthulhu/airpods-dongle#airpods-dongle) ·
[Check your AirPods model](docs/WINDOWS-MODEL-SUPPORT.md)

## Connect and play

1. [Set up the Pico](https://github.com/Ripthulhu/airpods-dongle#set-up-usb-audio)
   and plug it into the PC. Extract the entire Windows ZIP and open
   `ntpods-winui.exe`.
2. Open **AirPods Dongle** and select your board if several are attached.
   For a new pair, put the AirPods in pairing mode and choose **Pair AirPods…**.
   For a saved pair, choose **Connect** or press the dongle button once.
3. When the headphones appear, select **Headphones (AirPods Dongle)** as the
   Windows output. To reconnect when the AirPods come into range, enable
   **Connect automatically** while audio is idle.

## What you can do

| Feature | Availability in the dongle preview |
| --- | --- |
| [AirPods firmware updates](docs/PICO-DONGLE.md#airpods-firmware) | Check Apple’s catalog, download and verify an update for the earbuds or case, request case signing when required and check the active build after reconnect. Seven model variants have catalog entries. The Windows installation flow still needs a live update test. |
| [Head-tracked surround](docs/PICO-DONGLE.md#spatial-audio) | On AirPods Pro 3, render 5.1 or 7.1 audio through Steam Audio, compare ear profiles and place virtual speakers in a 3D room. Requires the Steam Streaming Speakers device. |
| [Game Mode](docs/PICO-DONGLE.md#dongle-tools) | Switch during playback. Set a 60 ms (default), 30 ms or 15 ms receiver target while paused. Use **Restart Audio** to restart stereo on the current connection. |
| [Listening controls](docs/WINDOWS-FEATURES.md) | Check individual batteries, switch listening modes, change stem actions and adjust supported hearing settings. Available controls depend on the pair and its firmware. |
| [Dynamic Island](docs/PICO-DONGLE.md#dynamic-island) | See battery levels when you open a supported case, where audio moved and which listening mode is active. Choose which notices appear in Settings. |
| [PC and phone audio](docs/PICO-DONGLE.md#connection-lifecycle) | Let PC playback return after a phone interruption on compatible pairs, or pair a phone to the dongle as a Bluetooth music source. |
| [Diagnostics](docs/PICO-DONGLE.md#airpods-reports) | Enable experimental features to read timing counters and inspect supported AirPods reports. |

The updater and newer tools need compatible [dongle firmware](docs/PICO-DONGLE.md#airpods-firmware).
This table describes the source on `dongle-only`. The nightly ZIP can lag behind.
[Validation and remaining work](docs/WINDOWS-VALIDATION.md)

## Update your AirPods

Open **AirPods Dongle → AirPods firmware**. Choose **Earbuds** or **Charging case**
and select **Check for updates**. The app shows installed and staged versions
separately. Read the [update steps](docs/PICO-DONGLE.md#airpods-firmware)
before choosing **Install**. Updating the Pico itself uses a separate UF2 file.

## Set up spatial audio

1. Configure **Steam Streaming Speakers** for 5.1 or 7.1 in Windows. Choose
   that output in your game or player. For games that follow the Windows
   default, set it as the default output before launching the game.
2. Open **Spatial audio → Calibrate head tracking** and follow the guide.
   Choose **Start head tracking**, then play audio. The listening room
   recenters when playback resumes.
3. Drag speakers to move them. Ctrl-click to select several. For stereo
   music, try **Soundstage width** at 500% to place the default front
   speakers directly to either side.

[Calibrate each bud and tune the room](docs/PICO-DONGLE.md#spatial-audio) ·
[Build from source](docs/BUILD-WINDOWS.md) · [Contribute](CONTRIBUTING.md) ·
[USB protocol](docs/AIRPODS-PROTOCOL.md) · [Licenses and credits](THIRD_PARTY.md)
