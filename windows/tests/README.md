# NTPods dongle checks

Run commands from the repository root in PowerShell 7. The
[portable build](../../docs/BUILD-WINDOWS.md) runs the daemon, IPC, client,
firmware helper and renderer tests. CI runs the two Node.js room tests
separately. These checks do not require a paired set of AirPods.

## Run a focused check

```powershell
python tools/check_dongle_protocol.py
python windows/tests/test-localization.py
python -B -m unittest discover -s windows/firmware/tests
cargo test --locked --manifest-path windows/daemon/Cargo.toml
pwsh -NoProfile -File windows/tests/test-ipc.ps1
node --test windows/tests/SpatialRoom/geometry.test.cjs windows/tests/SpatialRoom/gestures.test.cjs
```

For a single .NET suite, replace `DeviceSettings` below with its folder name.

```powershell
dotnet run --project windows/tests/DeviceSettings --configuration Release
```

| Suite | Coverage |
| --- | --- |
| [DeviceSettings](DeviceSettings) | Model gates, tray status, battery freshness, live editors and dongle commands |
| [ListeningMode](ListeningMode) | Gesture geometry, request ordering and delayed reports |
| [ClientSession](ClientSession) | Named pipes, daemon lifetime, reconnect and maintenance helper behavior |
| [IslandMotion](IslandMotion) | Popup animation state |
| [SensorUi](SensorUi) | Sensor presentation and missing readings |
| [Startup](Startup) | Startup behavior |
| [Hotkey](Hotkey) | Shortcut validation and registration. The test briefly reserves Ctrl+Alt+Shift+F23/F24. |

The [IPC check](test-ipc.ps1) passes serialized events and commands between
Rust and C# using temporary files. For data crossing USB, also exercise the
[protocol vectors](../daemon/tests/fixtures/dongle-protocol-vectors.json).
The [updater](../firmware/README.md) tests use simulated devices and signing
replies. For renderer and independent-clock tests use [build.ps1](../build.ps1),
which arranges the matching Steam Audio runtime and the packaged self-test.

The optional [capture helpers](../docs/aap-packet-discovery.md) have separate
synthetic tests in [test-aap-extract.py](test-aap-extract.py) and
[test-pfc-decode.py](test-pfc-decode.py). For hardware work, see
[validation](../../docs/WINDOWS-VALIDATION.md).
