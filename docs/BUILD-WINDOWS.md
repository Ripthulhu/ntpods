# Build the Windows dongle preview

Install PowerShell 7, Python 3.11 or later, Rust via rustup, the .NET SDK pinned in
`global.json` and Visual Studio 2026 Build Tools with the WinUI workload.
Rust uses the version pinned in `rust-toolchain.toml`. A Visual C++ toolchain
and the Windows SDK are required for the bundled SQLite build. Install x64
LLVM with libclang for the spatial renderer. Set `LIBCLANG_PATH` to its
`bin` directory if bindgen cannot find it.

Use Node.js for the two listening-room checks that run separately in CI.
From the root of the `dongle-only` checkout, run both steps in PowerShell 7.

```powershell
./windows/build.ps1
node --test windows/tests/SpatialRoom/geometry.test.cjs windows/tests/SpatialRoom/gestures.test.cjs
```

The script checks the firmware protocol lock, localization, daemon and
WinUI settings, and the Rust/C# IPC contract. It builds a portable x64 ZIP
under `windows/build-output`. Extract the ZIP before launching
`ntpods-winui.exe`.

The build also runs the offline AirPods update suite. Packaging downloads
the Windows x64 CPython 3.13.12 embeddable distribution and pySerial 3.5,
checks the pinned SHA-256 values and caches them under
`%LOCALAPPDATA%\NTPods\BuildTools`. Keep the entire `firmware` folder next to
the app. Users do not need a system Python installation or a second checkout.
[Updater source and tests](../windows/firmware/README.md)

The portable ZIP contains the app runtime, `ntpodsd-dongle.exe`, licenses
and the `spatial` and `firmware` folders. Extract to a fresh folder. Quit
the previous instance from the tray before starting this one. The [named
pipes](../windows/docs/daemon-ipc/PLAN.md) belong to the dongle edition.

The build compiles and tests the Windows spatial renderer from `windows/spatial`
using its Cargo lockfile. On first build, AudioNimbus downloads the matching Steam
Audio SDK. The ZIP includes the renderer, its runtime and both verified SADIE II
profiles so comparison works without a separate download. [Spatial audio setup](PICO-DONGLE.md#spatial-audio)

The 3D listening room loads its bundled HTML, JavaScript and shaders through
WebView2. The Node.js tests above cover coordinates, picking and group dragging.
For a release screen check, open Spatial audio in the extracted preview, orbit
the room, move one speaker, and confirm its native azimuth and elevation
follow. **Reset view** should return the camera and keep that placement.
