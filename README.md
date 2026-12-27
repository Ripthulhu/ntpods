<p align="center"><img src="assets/logo.png" alt="NTPods logo" width="160"></p>

# NTPods

Low-latency AirPods playback, controls, battery levels and a high-quality
microphone for Windows 11 x64.
Based on [arctumn/NTPods](https://github.com/arctumn/ntpods) and
[LibrePods](https://github.com/librepods-org/librepods).

> [!WARNING]
> The optional **Direct Bluetooth** drivers require Windows **Test Mode (test signing)**.
> App-only installation and the USB dongle do not require Test Mode. The direct
> Bluetooth drivers are not Microsoft production-signed; setup signs them locally with a
> test certificate. Test Mode weakens Windows' normal driver-signature checks.
> Enabling it for an everyday or work PC is a bad idea. Use a dedicated test PC.
> Secure Boot can block Test Mode, and changing either setting can trigger
> BitLocker recovery. Save your recovery key before changing boot settings.

[Download](https://github.com/Ripthulhu/ntpods/releases) ·
[Installation](#installing-on-windows) ·
[Low-latency playback](#low-latency-playback) ·
[Model support](docs/WINDOWS-MODEL-SUPPORT.md) · [Guides](docs/README.md)

## Preview

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="docs/images/app-light.png">
    <img src="docs/images/app-dark.png" alt="NTPods with AirPods Pro connected" width="640">
  </picture>
</p>

### Dynamic Island

<p align="center"><img src="docs/images/dynamic-island.png" alt="Dynamic Island showing Adaptive mode and battery levels" width="440"></p>

<details>
<summary>Video preview</summary>

https://github.com/user-attachments/assets/44b47894-22f6-49f1-a891-99ce0b7346bc

</details>

## Features

Choose how the AirPods connect before installing. Both options show battery
levels and offer listening modes, Adaptive strength, Conversation Awareness,
Personalized Volume and hearing settings on [supported pairs](docs/WINDOWS-MODEL-SUPPORT.md).

| Connection | Setup and features |
| --- | --- |
| [Pico 2 W over USB](docs/PICO-DONGLE.md) | Choose **app only** and pair the AirPods with the Pico. Windows uses its own USB drivers. Select the board, connect, change playback settings and check nearby earbud signals. Hardware validation is pending. |
| [Direct Bluetooth](docs/WINDOWS-FEATURES.md) | Choose the optional drivers on a test PC. Get AAC/AAC-ELD playback, three-band EQ, automatic pause and a [48 kHz microphone](docs/WINDOWS-FEATURES.md#microphone) with stereo playback on compatible models. |

For **USB head tracking**, [download the portable Windows x64 edition](https://github.com/Ripthulhu/ntpods/releases/download/dongle-nightly/NTPods-Dongle-Windows-x64.zip).
Tests of this [dongle-only preview](https://github.com/Ripthulhu/ntpods/tree/dongle-only)
on AirPods Pro 3 confirmed head-tracked 7.1 playback and automatic return to PC
music after phone playback paused. It also includes a Game Mode buffer selector
and an AirPods updater.
Its experimental [heart rate view](https://github.com/Ripthulhu/ntpods/blob/dongle-only/docs/WINDOWS-FEATURES.md#heart-rate)
requests live readings without saving them. USB delivery remains unverified.

With **Direct Bluetooth**, try these controls on the device page.

- [Spatial Audio](docs/WINDOWS-FEATURES.md#spatial-audio) offers fixed and head-tracked listening. [Heart Rate](docs/WINDOWS-FEATURES.md#sensors-and-hearing) shows live and saved Pro 3 readings.
- [Hearing Aid and Headphone Accommodations](docs/WINDOWS-FEATURES.md#hearing-settings) use supported settings on the AirPods. Enable experimental features to see them.
- [Triple Press](docs/WINDOWS-FEATURES.md#triple-presses) assigns each stem independently. Defaults depend on the pair and its saved hearing profile.
- [Find nearby](docs/WINDOWS-FEATURES.md#finding-the-case) shows separate signals for the earbuds and a matched Pro 3 case on 9B47. [Battery Health](docs/WINDOWS-FEATURES.md#battery-health-and-charging) reads component reports.
- [About](docs/WINDOWS-FEATURES.md#firmware) can check for updates and verify an earbud download. Direct Bluetooth cannot install firmware.

In Settings, choose whether to start with Windows and which Dynamic Island
notices to show for connections, handoffs and listening modes.

You can switch playback between paired hosts and change local settings,
including stem shortcuts, without linking the apps. The current LibrePods
build does not support new phone links. If a link is saved from an older
version, **App Settings → Phone connection → Unlink phone** removes it.
Your AirPods stay paired. This version cannot recreate the link.

### Low-latency playback

AAC-ELD is the default, with AAC fallback for pairs without a supported AAC-ELD
profile. **Game Mode** reduces the receiver buffer on supported devices and
adjusts for microphone use. Toggle it under **Audio**. Choose the receiver target,
codec, bitrate and Wi-Fi coexistence under **Audio → Advanced Audio**. The
receiver target defaults to 60 ms. You can also save 30 or 15 ms. This covers
only the AirPods buffer. See [audio latency](docs/WINDOWS-AUDIO-LATENCY.md)
for supported devices, technical details and limits.

### Compatibility

Requires Windows 11 22H2 or newer, x64. Hardware testing covers an Intel AX200
with AirPods Pro 3 and first-generation AirPods Pro. Features and test coverage vary by model;
see [model support](docs/WINDOWS-MODEL-SUPPORT.md) and
[validation](docs/WINDOWS-VALIDATION.md).

Stopping or recovering the high-quality microphone briefly interrupts playback.
For Android or Linux, use [LibrePods](https://github.com/librepods-org/librepods).

## Installing on Windows

Download **NTPods.msi** for guided setup or **NTPods-Windows.zip** for manual installation from
[releases](https://github.com/Ripthulhu/ntpods/releases). Both include the app and
drivers. Fresh installations default to **app only**, suitable for the USB dongle.
Select **Direct Bluetooth** during setup to install the optional test-signed
drivers for a PC Bluetooth adapter. Existing driver installations retain their
upgrade choices. Source archives and checksums are included.
See the [installation guide](windows/README.md) and [release notes](docs/WINDOWS-RELEASE-NOTES.md).
Upstream nightly builds do not include this fork's changes.

Direct Bluetooth setup configures an [Apple Bluetooth identity](docs/BLUETOOTH-HOST-IDENTITY.md)
for AirPods features such as Custom Transparency. This affects the PC's identity
to all Bluetooth devices and requires a Windows restart when first applied.
Uninstall restores the original values.

The optional Direct Bluetooth feature includes an experimental playback driver for AirPods 1–4,
Pro 1–3 and the original Max (Lightning and USB-C). See the
[playback model list](docs/WINDOWS-MODEL-SUPPORT.md#native-playback) for test status.
It replaces the paired AirPods output driver. NTPods must stay running for
playback. No extra speaker or per-app routing is needed. Keep the AirPods
connected during uninstall to restore their saved driver, or Windows playback
when no prior binding was saved; see the
[playback test guide](windows/playback/TESTING.md).

NTPods leaves Windows' hands-free service and audio endpoints available.
You can disable unwanted legacy hands-free entries in the Sound control panel;
keep the NTPods playback and high-quality microphone endpoints enabled.
NTPods preserves those manual choices.

## Contributing

Start with [CONTRIBUTING.md](CONTRIBUTING.md) for the code layout and tests,
or [build the app and drivers](docs/BUILD-WINDOWS.md).

## What's in the repo

- `windows/`: the drivers (AAP, playback and virtual mic), the daemon (Rust), the
  WinUI app (C#) and the installer
- `docs/`: [AirPods protocol reference](docs/AIRPODS-PROTOCOL.md), capture procedure and hardware results
- `.github/workflows/ci-windows.yml`: builds, tests and opt-in experimental packages

## Credits

- [arctumn/NTPods](https://github.com/arctumn/ntpods) for the Windows application,
  daemon, drivers and installer this fork builds on.
- [LibrePods](https://github.com/kavishdevar/librepods) by
  [kavishdevar](https://github.com/kavishdevar) and its contributors for the AirPods
  protocol work. NTPods isn't affiliated with LibrePods.
- [@thibaup](https://github.com/thibaup) (heart rate on Android, LibrePods PR #702)
  and [@SAGIRIxr](https://github.com/SAGIRIxr) for their heart-rate findings.
- [@Gab4545](https://github.com/Gab4545) for building the drivers in CI.
- [pabloaul/apple-wireshark](https://github.com/pabloaul/apple-wireshark) for the
  Wireshark dissectors.

## License

NTPods application code is GPL-3.0, with component-specific notices and an
unresolved microphone-driver licensing issue in [THIRD_PARTY.md](THIRD_PARTY.md).
AirPods is a trademark of Apple Inc. This project isn't affiliated with Apple.
