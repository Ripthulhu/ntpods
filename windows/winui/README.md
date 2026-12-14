# NTPods WinUI client

The [portable build](../../docs/BUILD-WINDOWS.md) packages
`ntpods-winui.exe` with its resources, runtime, daemon, spatial renderer
and AirPods update helper. Use Visual Studio’s MSBuild through the build script
so the Windows App SDK also generates the resource index.

Launch the executable normally to see the window or use `--tray` to start
hidden. Closing the window hides it in the tray. Choose **Quit** to exit
before replacing the extracted folder.

- [DevicePage](NTPods.WinUI/Pages/DevicePage.xaml.cs) routes settings pages.
- [DongleCard](NTPods.WinUI/Controls/DongleCard.xaml) groups board selection,
  automatic connection, firmware and diagnostics.
- [HeadTrackingCard](NTPods.WinUI/Controls/HeadTrackingCard.xaml.cs) connects
  the renderer to the [3D room](NTPods.WinUI/Assets/SpatialRoom).
- [DaemonClient](NTPods.WinUI/Ipc/DaemonClient.cs) starts the dongle daemon
  and opens the [named pipes](../docs/daemon-ipc/PLAN.md). Keep the daemon
  and app versions together.

Follow the [design guide](../../DESIGN.md). Run the [UI checks](../tests/README.md)
and inspect the affected view with both themes, reduced motion and a narrow
window. Keep device writes out of visual fixtures.
