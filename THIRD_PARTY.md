# Third-party provenance and redistribution notes

This Windows USB dongle build derives from NTPods commit
`188e45df20259b616ce155be812086259d1a2488`. NTPods and its LibrePods-derived
application/protocol code carry the repository's GPL-3.0 license. Keep `LICENSE`
with binaries and provide the corresponding source and build instructions.

The native three-band EQ and additional AirPods control mappings use protocol
research from LibrePods' Android rewrite at
[`34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c`](https://github.com/librepods-org/librepods/tree/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c),
licensed GPL-3.0-or-later. See the [protocol guide](docs/AIRPODS-PROTOCOL.md)
for the dongle transport and supported controls.

The WinUI settings redesign follows that rewrite's Apple appearance and the
gesture geometry in `presentation/components/apple/NoiseControlSettings.kt`.
The three `ic_adaptive`, `ic_transparency`, and `ic_noise_cancellation` PNGs in
`windows/winui/NTPods.WinUI/Assets` come from its `android/app/src/main/res/drawable`
directory at the same pinned commit. They are rendered as monochrome icons by
WinUI; source pixels are preserved. The island's `island_airpods_pro_buds.png`
is an unchanged copy of `res-apple/drawable/img_airpods_pro_2_buds_cropped.png`
from that commit. Its layout follows `presentation/overlays/IslandContent.kt`.
`airpods_max.png` is an unchanged copy of that revision's
`res-apple/drawable/img_airpods_max.png`.
The settings hero's `settings_*` part images are unchanged copies of the matching
`android/core/src/main/res-apple/drawable-nodpi/img_*` files in the LibrePods rewrite
fork at `2272d3d94ee75daee38bd94ba8da569243298816`. Separate parts retain independent
left/right availability dimming. Other AirPods artwork remains from the original
NTPods asset set.

The bundled `Assets/Fonts/RobotoFlex.ttf` is the unchanged font used by that
rewrite, SHA-256 `2bd17942bba38048b2f86e00cdd6fb2242035c0b2c843d5979bb24f13d5512ef`.
Copyright 2017 The RobotoFlex Project Authors (TypeNetwork/Roboto-Flex). It uses
the SIL Open Font License 1.1; `Assets/Fonts/OFL.txt` carries that notice and the
[upstream license](https://github.com/googlefonts/roboto-flex/blob/main/OFL.txt).

The pairing card's `pairing_spin.mp4` and `pairing_spin_poster.png` are unchanged
copies from the LibrePods rewrite fork at
[`3303ba76b7cb484e97947be3f922159fb7f61856`](https://github.com/Ripthulhu/librepods/commit/3303ba76b7cb484e97947be3f922159fb7f61856),
under `android/app/src/main/res/raw` and `res/drawable-nodpi`. The silent H.264
loop is 178 frames at its original 30 fps; it reuses Pro-style artwork for known
Pro models without changing their identity or capabilities. The fork trimmed
two opening frames from upstream's `res/raw/connected.mp4` and added a matching
poster. Playback lifecycle follows its GPL-3.0-or-later `PairingArtwork.kt`.
The movie SHA-256 is
`80974daff740fc4cb718b2c6f360e46293dc88b02b047e265a959230cfa26ead`;
the poster SHA-256 is
`d338cf9295f5bcf66dbf183e548767f8c099203d8060207026bb114904d2fca8`.
Apple product artwork remains Apple's property; these files are not covered by
a separate asset license in that source tree.

The shared `GroupExpander` and `SettingToggle` templates adapt the WinUI `Expander` template in
`Microsoft.WinUI/Themes/generic.xaml` from the pinned
[Microsoft.WindowsAppSDK 1.7.260224002 package](https://www.nuget.org/packages/Microsoft.WindowsAppSDK/1.7.260224002).
Its native header and clipping behavior follow the WinUI 1.7
[template](https://github.com/microsoft/microsoft-ui-xaml/blob/a37e4e2c44582980aad0f9d91b11230a119cffac/src/controls/dev/Expander/Expander.xaml)
and [control source](https://github.com/microsoft/microsoft-ui-xaml/blob/a37e4e2c44582980aad0f9d91b11230a119cffac/src/controls/dev/Expander/Expander.cpp).
Copyright (c) Microsoft Corporation. All rights reserved. The MIT notice from
that source revision is retained in `licenses/Microsoft-UI-Xaml-MIT.txt`.

The listening selector's rounded-rectangle refraction, depth, seven spectral
samples and directional rim follow AndroidLiquidGlass (Backdrop) 2.0.1,
[`65ab177e90e5c1d8c62e70cf7755841982da65f6`](https://github.com/Kyant0/AndroidLiquidGlass/tree/65ab177e90e5c1d8c62e70cf7755841982da65f6).
`ListeningModeLens.cs` adapts `backdrop/src/commonMain/kotlin/com/kyant/backdrop/internal/Shaders.kt`;
`ListeningModeGlass.cs` implements the material with Win2D displacement maps.
Copyright 2025 Kyant. The original code is licensed under Apache-2.0; its license
is retained in `licenses/AndroidLiquidGlass-Apache-2.0.txt`. The listening selector port precomputes
the three resting widths and interpolates their fields during width transitions.
It preserves the original negative 36-DIP refraction, 12-DIP edge depth and
spectral weights.

`TransparencySliderThumb.cs` reuses that lens field at 40 by 24 DIP, following the
white resting surface and press-driven blur, lens and highlight in LibrePods
`StyledSlider.kt`. Its backdrop is the local track and group fill. Native WinUI
Slider retains input and automation. Neither implementation ships the Android library.

Microsoft.Graphics.Win2D 1.3.2 supplies the GPU drawing layer and is pinned in
the WinUI project and lock file. This version supports the existing Windows
App SDK 1.7; Win2D 1.4.0 requires the newer App SDK 1.8 WinUI package. Microsoft's
Win2D source license is retained in `licenses/Win2D-MIT.txt`. The NuGet package's
legacy license URL currently redirects to an unrelated Microsoft Learn page;
confirm the binary package's distribution terms before a public release.

Paired-device BLE battery parsing follows `linux/battery.hpp`,
`linux/ble/bleutils.cpp`, and `linux/airpods_packets.h` at that same LibrePods
revision. The Windows implementation uses Windows CNG for AES and current-user
DPAPI for key storage. Its address-resolution test uses a public input/output
fixture from CAPod's `RPACheckerTest`; no CAPod implementation is included.
Island motion follows the staged content and non-bouncing expansion in
`presentation/overlays/IslandContent.kt` and `IslandWindow.kt`.

The motion decoder and graph follow the same rewrite's `AppleDevice.kt` service
selection, `AACPManager.kt` RTBuddy motion decoding and `HeadTrackingScreen.kt`
graph. The [spatial renderer](windows/spatial) uses the dongle's USB motion reports
and a separate calibration for each primary earbud.

## AirPods updater and service tools

The Windows package includes a subset of the
[AirPods Dongle host tools](https://github.com/Ripthulhu/airpods-dongle/tree/main/tools)
adapted for this branch. The Apple catalog, case personalization and USB
transfer code derives from the dongle and LibrePods projects. Matching source,
changes and tests are in [windows/firmware](windows/firmware/README.md).

The portable runtime is CPython 3.13.12 for Windows x64 (Python Software
Foundation license, including bundled library notices in
`firmware/LICENSE.txt`) and pySerial 3.5 (BSD license in
`licenses/pySerial-3.5.txt`). The helper includes the public [Apple Inc. Root](https://www.apple.com/certificateauthority/)
certificate for connections to the case signing service. The SHA-256 fingerprint
matches the Apple Root CA entry in [Apple’s published list](https://support.apple.com/en-us/121672).
The ZIP contains no Apple
firmware packages, private signing keys or device tickets.

## Legacy Windows audio code

The portable dongle build uses Windows USB audio and HID drivers. The dongle
handles Bluetooth encoding and decoding. The ZIP contains no custom Windows
drivers, FFmpeg DLLs or FDK-AAC worker.

The [original NTPods driver](https://github.com/arctumn/ntpods/commit/48ce5c4f092c7d0138a9d6e810305060cae51218)
used Microsoft's ACX AudioCodec sample. The [sample license](https://github.com/microsoft/Windows-driver-samples/blob/d5569c08aa2818c6240744bb47a00f67f20fdb54/LICENSE)
is reproduced in `licenses/Microsoft-Public-License.txt`. The original sample
revision is unknown and the combined driver's licensing remains unresolved.

The daemon's optional `experimental-playback` code links against
FFmpeg 7.1 LGPL-3.0-or-later shared libraries, pinned to
the BtbN monthly build `autobuild-2026-07-31-14-10`, source revision
`n7.1.5-12-g1fdbca85aa`, and archive SHA-256
`0f376f96fb38554ccefb1b2ae9c7c6a7b351f0e60a372b38262c320e8392c5d0`.
`windows/daemon/fetch-ffmpeg.sh` verifies the archive and cached extracted files.
If distributing those DLLs, retain the LGPL text and this notice, keep the DLLs
replaceable and supply the exact corresponding FFmpeg source and build scripts.
`windows/fetch-release-sources.ps1` retrieves and verifies the pinned FFmpeg
source and BtbN build recipes. See the [source archive notes](docs/FFMPEG-SOURCES.md)
for dependencies and limitations.

The legacy AAC-ELD packet framing follows
[USBPods' macOS capture research](https://github.com/wasdwasd0105/USBPods-Pico2W/blob/6286ab1618ec1143d828b1fc377d8e22c449e567/aac-eld-apple.md).
The implementation uses that protocol description; it does not include
Alternative A2DP code or binaries.

## Other dependencies and assets

The dongle preview includes a separate Windows spatial renderer built with
[AudioNimbus](https://github.com/MaxenceMaire/audionimbus) and
[Valve Steam Audio](https://github.com/ValveSoftware/steam-audio). The build
packages the Apache 2.0 license and the SDK's third-party notices with the
runtime. The build verifies and includes the SADIE II ear profiles.
[Profile credits](windows/spatial/HRTF-CREDITS.md)

The sensor test fixture selects public announcement frames from
[MousePods by Matteo Gaudioso (starman-tech)](https://github.com/starman-tech/mousepods/tree/79736c79ae5f86d62a137e5747b658431b8c3d9e).
Its documentation/captures are [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
We selected eight frames and added marked synthetic vectors; no MousePods
implementation code is included. Attribution and evidence limits are recorded
in [the shared sensor contract](docs/SENSOR-PROTOCOL.md) and fixture metadata.

Cargo.lock and the WinUI project pin application dependencies. Preserve their
license notices when creating a public release. Apple product names and
artwork remain their owners' property.
This build is not affiliated with Apple, Microsoft, or LibrePods.
