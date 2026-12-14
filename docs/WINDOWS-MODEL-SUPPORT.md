# AirPods model support

The [model catalog](../windows/device-models.json) identifies devices and
limits which settings NTPods can offer. The dongle must connect and the pair
must report the relevant capability. A row here means the software recognizes
the model. Hardware checks cover a smaller set.

## Controls and AirPods updates

**Standard** covers noise control without an Adaptive selector. **Adaptive**
means the catalog also permits Adaptive. **Transparency** in the hearing
column means the separate Custom Transparency settings. A dash means the
corresponding feature has no mapping in this build.

| Family | Model numbers | Listening modes | Hearing controls | Update catalog |
| --- | --- | --- | --- | --- |
| AirPods (1st generation) | A1523, A1722 | — | — | — |
| AirPods (2nd generation) | A2032, A2031 | — | — | — |
| AirPods (3rd generation) | A2565, A2564 | — | — | — |
| AirPods 4 | A3053, A3050, A3054 | — | — | Buds and A3058 case |
| AirPods 4 (ANC) | A3056, A3055, A3057 | Adaptive | — | Buds and A3059 case |
| AirPods 5 (USB-C case) | A3531, A3532, A3533 | Adaptive | — | Buds and A3530 case |
| AirPods 5 (wireless charging case) | A3439, A3440, A3441 | Adaptive | — | Buds and A3529 case |
| AirPods Pro (1st generation) | A2084, A2083 | Standard | Transparency | — |
| AirPods Pro 2 (Lightning) | A2931, A2699, A2698 | Adaptive | Transparency, Hearing Aid | Buds and A2700 case |
| AirPods Pro 2 (USB-C) | A3047, A3048, A3049 | Adaptive | Transparency, Hearing Aid | Buds and A2968 case |
| AirPods Pro 3 | A3063, A3064, A3065 | Adaptive | Transparency, Hearing Aid | Buds and A3122 case |
| AirPods Max (Lightning) | A2096 | Standard | — | — |
| AirPods Max (USB-C) | A3184 | Standard | — | — |
| AirPods Max 2 | A3454 | Adaptive | — | — |
| Powerbeats Pro 2 | A3157 | Standard | — | — |

The [updater](PICO-DONGLE.md#airpods-firmware) checks the accessory identity
and active component versions on the current connection. The number in the
last column identifies the case. Its catalog can use a separate identifier. The Windows flow
has software tests for all seven mappings. Live installation and personalized
case signing still need verification on the target hardware.

## Features with narrower support

- The [spatial room](PICO-DONGLE.md#spatial-audio) currently accepts A3063,
  A3064 and A3065. The shared catalog also describes motion hardware in
  other families. The Windows renderer requires a compatible USB motion
  report and a calibration for the reporting bud.
- **Charge to Full** and **Save hearing profile** use the Pro 3 / 9B47
  workflow in [Dongle tools](PICO-DONGLE.md#dongle-tools).
- Listening controls, microphone support and codec availability depend on
  what the board negotiates. Check the [feature guide](WINDOWS-FEATURES.md)
  before assuming that two models with similar artwork support the same
  operations.

## Sources

The following sources informed the original catalog. Current control gates
are in the shared model file and the firmware helper’s
[Apple catalog mapping](../windows/firmware/dongle/airpods_catalog.py).

- [LibrePods model numbers and base capabilities](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/android/app/src/main/kotlin/me/kavishdevar/librepods/devices/AirPods.kt).
- [Recorder, EQ and setting gates](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/android/app/src/main/kotlin/me/kavishdevar/librepods/presentation/screens/apple/AppleSettingsScreen.kt).
- [BLE model identifiers](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/linux/ble/blemanager.cpp#L8) and [separate Max battery decoding](https://github.com/librepods-org/librepods/blob/34076c85f0fc2eaf32ad1d5cad1bb7315df9c89c/linux/battery.hpp#L157).
- [AirPods 5 BLE family identifiers](https://github.com/SpriteOvO/AirPodsDesktop/blob/71fbb5e961991dd614e2c58bbadfb918b9441e92/Source/Core/AppleCP.cpp) and [sanitized battery captures](https://github.com/SpriteOvO/AirPodsDesktop/blob/71fbb5e961991dd614e2c58bbadfb918b9441e92/Tests/AirPodsDomainTests.cpp).
- [Powerbeats Pro 2 features](https://www.beatsbydre.com/earbuds/powerbeats-pro-2) and [A3157 AAP research](https://github.com/mahdi-salmanzade/BeatsBar/blob/c74476694f84cd75e9cbd9e44c7bd5c135541ce0/research/PROTOCOL.md#L42).
