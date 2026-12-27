# Product

<!-- impeccable:product-schema 1 -->

## Platform

Windows 11 x64, WinUI 3 and the USB AirPods Dongle.

## Users and purpose

NTPods helps people pair AirPods with a Pico 2 W, choose an audio profile,
adjust [listening and hearing settings](docs/WINDOWS-FEATURES.md) and check
earbud and case updates. People using Pro 3 with Steam Streaming Speakers
can calibrate head tracking and place virtual speakers. The experimental
[heart rate view](docs/WINDOWS-FEATURES.md#heart-rate) requires an explicit
start each time. Check [model support](docs/WINDOWS-MODEL-SUPPORT.md)
and [hardware coverage](docs/WINDOWS-VALIDATION.md) separately.

## Capabilities and constraints

Windows provides USB audio, HID and serial drivers. The Pico owns the Bluetooth
connection. Keep the selected board, connected AirPods, audio route and control
availability distinct. A change of Windows audio device can occur while the
same board is attached. Preserve the selected board across that change.

Show the difference between a pending change, a confirmed setting, an unavailable
control and a failed request. Give the user a next step when an action fails.
Visual tests must leave audio, pairing, firmware, startup and settings untouched.

## Appearance

Follow the [design guide](DESIGN.md) and the LibrePods Apple appearance.
Use a centered settings column, existing AirPods artwork and grouped controls.
Preserve native keyboard, focus and accessibility behavior.

## Operating context

Support light, dark and system appearance. Keep listening controls and battery
levels easy to find. Put less-used tools in expandable groups. Closing the
window should leave the app available in the tray.

## Reference

The LibrePods visual reference is commit `62ef33582c1d11fd25458fb686730bcd9e41e31a`.
The [Windows client and daemon](windows/docs/daemon-ipc/PLAN.md) share the
Rust/C# IPC contract.
