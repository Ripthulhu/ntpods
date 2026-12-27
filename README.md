# NTPods for the AirPods Dongle

Control AirPods from **Windows 11 x64** through a **Raspberry Pi Pico 2 W**.
The dongle handles Bluetooth. Windows supplies the USB audio, HID and serial
drivers. Stereo playback works even when NTPods is closed.

**[Download the Windows preview](https://github.com/Ripthulhu/ntpods/releases/download/dongle-nightly/NTPods-Dongle-Windows-x64.zip)** ·
[Checksums and source](https://github.com/Ripthulhu/ntpods/releases/tag/dongle-nightly) ·
[Get the dongle firmware](https://github.com/Ripthulhu/airpods-dongle#airpods-dongle) ·
[Check your AirPods model](docs/WINDOWS-MODEL-SUPPORT.md) · [Guides](docs/README.md)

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
| [Listening controls](docs/WINDOWS-FEATURES.md) | Check batteries, change listening modes and customize supported stem actions. |
| [Game Mode](docs/PICO-DONGLE.md#dongle-tools) | Toggle during supported Pro 3 AAC-ELD playback. While idle, choose a 60 ms (default), 30 ms or 15 ms receiver buffer. |
| [Head-tracked surround](docs/PICO-DONGLE.md#spatial-audio) | Use AirPods Pro 3 with Steam Streaming Speakers to place virtual speakers in a 5.1 or 7.1 room. |
| [Heart rate](docs/WINDOWS-FEATURES.md#heart-rate) | Request a live reading on eligible Pro 3 pairs while the page is open. Experimental. USB delivery still needs a hardware test. |
| [Hearing settings](docs/WINDOWS-FEATURES.md#hearing-settings) | Enable experimental features for Headphone Accommodations, Custom Transparency and controls for an existing Hearing Aid fitting. |
| [Find nearby](docs/WINDOWS-FEATURES.md#find-nearby) | Check the earbud signal. Pro 3 on 9B47 can also show the matching case. |
| [Dynamic Island](docs/PICO-DONGLE.md#dynamic-island) | See battery levels when you open a supported case, where audio moved and which listening mode is active. Choose which notices appear in Settings. |
| [PC and phone audio](docs/PICO-DONGLE.md#phone-paired-directly-to-the-airpods) | Pair the phone directly with the AirPods. PC playback can return after a phone interruption on compatible pairs. |
| [AirPods firmware updates](docs/PICO-DONGLE.md#airpods-firmware) | Check and verify updates for the earbuds or case on seven model variants. Live Windows installation remains unverified. |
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
