# Native Windows port map

For direct Bluetooth playback, Windows owns the AirPods AudioSink endpoint.
The [daemon](../windows/daemon/src/playback/) reads PCM from ACX, runs the
encoders and manages AVDTP. [WinUI](../windows/winui/NTPods.WinUI/) sends
commands and displays snapshots. A [USB receiver](PICO-DONGLE.md) owns its
Bluetooth stream. The separate [dongle-only app](https://github.com/Ripthulhu/ntpods/tree/dongle-only)
renders surround from Steam Streaming Speakers. It requests [heart rate](https://github.com/Ripthulhu/ntpods/blob/dongle-only/docs/WINDOWS-FEATURES.md#heart-rate)
separately from Pro 3 motion.

## What to compare

| Reference source | Native Windows behavior and limits |
| --- | --- |
| LibrePods Android `AppleSettingsScreen.kt`, `NoiseControlSettings.kt` and the `dongle-only` WinUI controls | Follow the [Apple settings layout](../DESIGN.md) in `Pages/DevicePage.xaml`. Keep the battery readings separate. In `Controls/ListeningModeRequest.cs`, queue the mode before Adaptive strength and discard pending edits when the pair or session changes. Gate controls with [device capabilities](../windows/device-models.json). |
| Android `NativeSpatialAudioSetting.kt` and `SpatialPoseConverter.kt`, dongle-only `SpeakerRoomCard.xaml.cs` | Windows uses its own [binaural renderer](../windows/spatial/src/renderer.rs). The [room editor](../windows/winui/NTPods.WinUI/Controls/SpeakerRoomCard.xaml.cs) follows the active Windows channel mask. USB receiver commands and Android's platform spatializer are outside this path. |
| Android stem controls and Windows [Triple Press](WINDOWS-FEATURES.md#triple-presses) | [Resolve](../windows/daemon/src/stems.rs) saved choices before applying enrollment-based defaults. Both ears share a gesture mask. Check both actions, PC audio ownership and player eligibility before taking over a triple press. |
| Android `AudioSettings.kt`, `NativeGameModePolicy.kt` and `LiveGameBuffer.kt` | Android's slider spans 15–60 ms in 1 ms steps when the build allows adjustment. Windows defaults to a fixed 60 ms. Its optional [adaptive buffer](WINDOWS-AUDIO-LATENCY.md#adaptive-buffer) uses 15, 30 and 60 ms targets for native AAC-ELD with one access unit per packet. `selection.rs` saves the minimum. Keep [live readings](../windows/winui/NTPods.WinUI/Controls/PlaybackReport.cs) separate from saved preferences. |
| Android `NativeAudioRestart.kt` and `dongle-only/windows/firmware/dongle/airpods.py` | Android checks Stop and Start on the same media channel. The USB client checks a request ID and a new packet submission. Windows must recheck the selected pair, audio request and render generation before resuming. Keep USB service commands and Android player controls out of native recovery. |

## Sample precision and timing

The [ACX render pin](../windows/drivers/mic/Common/RenderCircuit.cpp) defaults
to 48 kHz stereo Float32. It also accepts stereo PCM16 and Float32 5.1
(back or side) and 7.1. The [ring](../windows/drivers/mic/Common/RenderRing.h)
expands PCM16 exactly. Its multichannel read returns a 16-byte header with
version, generation, channel count and WAVE mask. [Validate the header](../windows/daemon/src/playback/render.rs)
before using the samples. Only an unsupported first request allows a retry
through the stereo interface. A stale or malformed read might have consumed PCM.
The stereo view uses eight bytes per frame on bridge v4 and four on v3.

The [playback path](../windows/daemon/src/playback/spatial_path.rs) requires
the Float32 bridge for spatial processing. Legacy PCM16 stays stereo.
The [spatial stage](../windows/daemon/src/playback/spatial.rs) produces stereo
before encoding. Off passes stereo through and downmixes surround. Fixed and
Head Tracked use a 240-frame block (5 ms at 48 kHz) in the daemon process.
Include that block in the latency budget. The [backend](../windows/daemon/src/playback/spatial/backend.rs)
loads `ntpods_spatial.dll` and `phonon.dll` from the daemon's `spatial` directory.
The renderer uses audionimbus and Steam Audio with the built-in HRTF or
[SADIE II H3 or H20](../windows/spatial/HRTF-CREDITS.md). A missing optional
profile falls back to the built-in HRTF. Renderer failure leaves a stereo mix.

[Settings](../windows/daemon/src/spatial_settings.rs) store mode and profile
per pair and a room per channel mask. A stopped stream has no known mask and
previews stereo. The raw movement graph can operate without a usable pose.
[Pose tracking](../windows/daemon/src/head_pose.rs) requires fresh timed
attitude reports. Orientation expires at 250 ms. A change of primary earbud
resets the [tilt calibration](../windows/daemon/src/head_calibration.rs).

AAC-LC feeds planar float to FFmpeg. The [AAC-ELD worker](../windows/playback/encoder/encoder.c)
saturates and rounds float directly to signed Q31 and checks the FDK library's
PCM width. Compare Android's `cpp/eld/owned_fdk.cmake` and `encoder_interface.cpp`.
The current `airpods-dongle` firmware also feeds Q31 to FDK for AAC-ELD.
In `src/btstack/btstack_avdtp_source.c`, codec 4 selects `encoder_pcm.q31`.
The 16-bit branch handles other codecs. Keep the Windows Float32 path intact
through mixing to avoid losing quiet samples. Both Bluetooth codecs are lossy.

One AAC-ELD access unit spans 480 samples per channel (10 ms). Count samples
across grouped packets and RTP rollover. Keep startup silence, the PCM reserve
and receiver buffering separate when [measuring latency](WINDOWS-AUDIO-LATENCY.md#measurement).
The AirPods delay reading covers only the receiver.

For long sessions, compare the dongle's `playback_continuity.h` with
[continuity.rs](../windows/daemon/src/playback/continuity.rs). Both track
how far accepted media falls behind elapsed time. Windows counts each AAC
frame once, at its final fragment. Never replay a failed media write.
Follow [playback recovery](WINDOWS-AUDIO-LATENCY.md#playback-continuity)
through `playback/mod.rs`, `session.rs` and `buffer.rs`. Check microphone
demand and handoff before restarting a stream.

## Device workflows and remaining gaps

| Reference | Direct Windows support | Remaining gap |
| --- | --- | --- |
| Android `AudioDiagnosticsScreen.kt`, dongle-only `dongle_reports.rs` | [Receiver history](../windows/winui/NTPods.WinUI/Controls/ReceiverHistory.cs) reads saved 9B47 MTIC and LibrePods JSON reports. Local playback windows summarize sender timing. | No general live receiver report browser, listening markers or side-by-side session comparison. |
| Android `BatteryHealthScreen.kt` and `ChargeToFull.kt` | On Pro 3 / 9B47, [battery health](../windows/daemon/src/battery_health.rs) reads selected MTIC records and [Charge to Full](../windows/daemon/src/charge_to_full.rs) requests a four-hour exception. | Fields can be absent. Sending the exception gives no confirmation that charging reached 100%. |
| Android `HearingBackupSection.kt` and `AudiogramImportScreen.kt`, dongle-only `airpods_hearing.py` | [Hearing backups](../windows/winui/NTPods.WinUI/Controls/HearingProfileBackup.cs) compare confirmed settings for the same pair and Windows user. | No raw fitting restore or Apple Health PDF and JSON audiogram import. |
| Android `AcousticSealScreen.kt` and `SpeakerCheckSection.kt` | [Hardware checks](WINDOWS-FEATURES.md#hardware-checks) read saved results. The in-case test is limited to Pro 3 / 9A348. | No acoustic seal test or 9B47 speaker score history. |
| Android `FindMyServiceCheck.kt` and `FindMyRegistrationCheck.kt` | [Find](WINDOWS-FEATURES.md#finding-the-case) uses local signal strength and optional [case keep-awake](../windows/daemon/src/case_awake.rs). | No Find My registration checks, network enrollment or remote location. |
| Android `MicrophoneSettingsScreen.kt`, `RecordingScreen.kt` and `HeartRateScreen.kt` | Windows exposes a [recording endpoint](WINDOWS-FEATURES.md#microphone), a [Pro 3 heart rate graph and saved sessions](WINDOWS-FEATURES.md#sensors-and-hearing). | No built-in WAV recorder, per-burst microphone timing view or heart rate threshold alerts. |
| Android `FirmwareUpdateControls.kt`, dongle-only `firmware/service.py` | [Firmware](WINDOWS-FEATURES.md#firmware) checks the catalog and verifies a downloaded earbud ZIP. | No earbud or case installation. The battery reader cannot upload firmware. |

Model recognition and driver binding are separate. Check the [model list](WINDOWS-MODEL-SUPPORT.md)
and [AudioSink hardware IDs](../windows/drivers/audio/NTPodsAudio.inf) before
assuming a recognized pair supports native playback.

## Validation

- Run [DeviceSettings, ListeningMode, IslandMotion and IPC checks](../windows/tests/README.md).
  Check a narrow window in both themes, keyboard input, reduced motion, delayed
  reports during a drag, pair changes and AAC fallback with AAC-ELD selected.
- Use the [Windows build](BUILD-WINDOWS.md) for the render bridge, AAP transport,
  encoder round trips and Rust playback tests. The
  [playback_buffer harness](../windows/tests/README.md#playback-restoration)
  simulates a fresh zero report, accumulated sender delay, microphone demand
  and restoration failure.
- Check [speaker selection and room gestures](../windows/tests/SpatialRoom/),
  [block boundaries and fallback](../windows/daemon/src/playback/spatial/tests.rs)
  and [triple-press defaults](../windows/tests/DeviceSettings/StemShortcutChecks.cs).
  On hardware, send one channel at a time for stereo, both 5.1 masks and 7.1.
  Compare Off, Fixed and Head Tracked. Check recentering, tilt calibration,
  primary ear changes and missing motion reports.
- On hardware, compare sustained playback under load with Game Mode off, at
  each fixed target and with Adaptive buffer enabled at 15 and 30 ms. Exercise pause,
  microphone start/stop, handoff and sleep/resume.
  Record build, adapter, model, firmware, codec, duration, drops, send gaps and
  audible interruptions in the [validation record](WINDOWS-VALIDATION.md).
  A successful local send cannot establish when sound reached the listener.

Multichannel playback, tracked rendering, stem defaults, battery reports,
charging exceptions and case hold still need hardware validation.
