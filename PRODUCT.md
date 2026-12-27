# Product

<!-- impeccable:product-schema 1 -->

## Platform

Native Windows desktop (WinUI 3).

## Users and purpose

NTPods lets people control AirPods on Windows 11 22H2 or newer, x64.
They can pair through a [Pico 2 W](docs/PICO-DONGLE.md) or use
[Direct Bluetooth](docs/WINDOWS-FEATURES.md) on a test PC. Keep playback,
hearing settings and sensors specific to the [model](docs/WINDOWS-MODEL-SUPPORT.md),
firmware and active connection.

## Capabilities and constraints

Keep the Rust daemon, driver interfaces and WinUI behavior. Track confirmed settings, pending changes, unsupported features and errors separately. Use control availability and accessible help for routine status. Keep active microphone use, recovery and actionable errors visible.

App-only setup uses Windows USB drivers. The Pico handles Bluetooth and
can play audio without NTPods running. The optional Direct Bluetooth drivers
require Test Mode and replace the supported AirPods playback driver.
Installation backs up the previous driver for restoration on uninstall.
AAC and AAC-ELD share one output and stereo continues during high-quality
microphone use. Visual changes must leave connections, audio, startup
registration and device settings untouched.

## Appearance

Use LibrePods' Android rewrite with Apple appearance as the reference: one centered settings page, existing device artwork and grouped controls. Keep the NTPods name and native Windows keyboard, focus and accessibility behavior.

## Operating context

Users open the app to check their earbuds or change a setting, then return to listening. Support light, dark and system appearance. Put less-used settings in expandable groups.

## Reference

The LibrePods rewrite reference is commit `62ef33582c1d11fd25458fb686730bcd9e41e31a`. Device state and commands use the shared Rust/C# IPC contract. Visual tests must not send settings changes to the earbuds.
