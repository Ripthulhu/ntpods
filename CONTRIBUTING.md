# Contributing to the USB dongle edition

Target the `dongle-only` branch. The Pico handles Bluetooth and Windows uses
its USB audio drivers. For changes to the encoder, audio scheduling, pairing
policy or the USB specification, see the [AirPods Dongle repository](https://github.com/Ripthulhu/airpods-dongle).

## Code layout

| Area | Where to start |
| --- | --- |
| USB discovery, selection and HID | [dongle.rs](windows/daemon/src/dongle.rs), [dongle_hid.rs](windows/daemon/src/dongle_hid.rs) |
| Commands, settings and reports | [dongle_rpc.rs](windows/daemon/src/dongle_rpc.rs), [dongle_features.rs](windows/daemon/src/dongle_features.rs), [dongle_health.rs](windows/daemon/src/dongle_health.rs), [dongle_reports.rs](windows/daemon/src/dongle_reports.rs) |
| Windows output level | [dongle_volume.rs](windows/daemon/src/dongle_volume.rs) |
| Device families and controls | [device-models.json](windows/device-models.json), shared by Rust and WinUI |
| App and daemon messages | [Named pipes](windows/docs/daemon-ipc/PLAN.md), [Rust types](windows/ipc/src/lib.rs), [C# types](windows/winui/NTPods.WinUI/Ipc/Messages.cs) |
| Windows client | [WinUI guide](windows/winui/README.md), [controls](windows/winui/NTPods.WinUI/Controls), [tray and battery popup](windows/winui/NTPods.WinUI) |
| Spatial audio and motion | [Renderer](windows/spatial/src/bin/windows-surround), [3D room](windows/winui/NTPods.WinUI/Assets/SpatialRoom) |
| AirPods update and maintenance tools | [Windows helper](windows/firmware/README.md) |

## Build and test

Follow the [build guide](docs/BUILD-WINDOWS.md). Run `./windows/build.ps1`
in PowerShell 7 to build the portable app and run its checks. The [test
guide](windows/tests/README.md) lists focused commands and the separate
Node.js room checks.

- Update both IPC definitions and extend the cross-language fixtures together.
- Regenerate [USB protocol exports](docs/AIRPODS-PROTOCOL.md) in the firmware
  checkout. Keep the protocol lock, generated code and test vectors together.
- For interface work, follow [DESIGN.md](DESIGN.md). Check light and dark
  themes, a narrow window, keyboard access and reduced motion. Keep user-facing
  text in localization resources.
- Include a regression case for each bug. Explain the behavior change and
  [which checks ran](docs/WINDOWS-VALIDATION.md). For hardware results,
  include the Windows build, board firmware, AirPods model and firmware,
  routing, codec and active features.
- Keep recordings, device identifiers, hearing profiles, private certificates
  and generated build output out of commits. Preserve copyright and license
  notices.
