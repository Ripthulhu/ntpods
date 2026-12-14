# NTPods AirPods updater

[User guide](../../docs/PICO-DONGLE.md#airpods-firmware) · [Windows build](../../docs/BUILD-WINDOWS.md)

WinUI runs one private helper process per operation. The bundled x64 runtime
reads one JSON request from standard input. Each output line contains either
a progress stage or a final result. The app localizes those values. Paths,
USB data and ticket contents stay out of progress messages.

## Components

- `service.py` matches the selected board, bond and generation before dispatch.
  **Check** reads the live accessory identity and the latest matching public
  Apple catalog entry. **Install** repeats discovery and requires the same
  part, connection, family and build. **Verify** reads only active versions
  and can run on a later connection.
- `dongle/airpods_catalog.py` validates the model, archive and firmware.
  `airpods_update_usb.py` controls the HID session and matches the serial port.
  `airpods_uarp.py` handles component discovery, requests, transfers and Apply.
  `airpods_case.py` handles the case challenge and Apple's signing reply.
  Only the HTTPS connection to `gs.apple.com` uses the bundled public
  [Apple Inc. Root](https://www.apple.com/appleca/AppleIncRootCertificate.cer).
  Its DER digest must match the [published Apple Root CA fingerprint](https://support.apple.com/en-us/121672).
  No Windows trust settings change. Catalog and package downloads use the default trust store.
- `airpods_update.py` saves Apply intent before sending the command. The
  shared dongle CLI journal is under
  `%LOCALAPPDATA%\AirPodsDongle\update-attempts`, keyed by a hash of the
  board and bond, then by build and component. Keep these records across
  updates. A missing reply does not authorize another Apply. An explicit
  case retry requires a different control link and a confirmed older build.
  Before the first data transfer, a repeated route announcement can trigger
  fresh case discovery after five seconds without progress. Recheck the
  identity and versions before offering a new handle, at most twice.
- The other helper functions support restart, Game Mode buffering, microphone
  counters, charging and read-only hearing profile backup and comparison.
  The running daemon continues to handle ordinary settings and audio.

## Maintenance

The Python modules and corresponding transport fixtures derive from the
[AirPods Dongle tools](https://github.com/Ripthulhu/airpods-dongle/tree/main/tools)
at protocol version 0.1.79 and the LibrePods updater. This branch carries a
Windows subset, including app progress, interrupted Apply handling and case
signing retries. Preserve those changes when refreshing the source. Compare
the generated `dongle_protocol.py` with the matching dongle checkout when
updating the Windows protocol lock. See [third-party notices](../../THIRD_PARTY.md).

From the repository root, run the offline suite with Python 3.11 or later.

```powershell
python -B -m unittest discover -s windows/firmware/tests
dotnet run --project windows/tests/ClientSession -c Release
```

The tests use simulated devices and signing replies. The packaging check
starts the isolated interpreter and loads its USB, TLS and serial dependencies.
Neither operation installs firmware. A live test still needs the target board,
the matching AirPods and case, and an eligible Apple build.
