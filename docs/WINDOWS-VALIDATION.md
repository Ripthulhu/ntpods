# Checking the Windows dongle preview

The [build](BUILD-WINDOWS.md) runs offline regression tests and the packaged
renderer’s self-test. A passing build verifies the software against its
fixtures. Record hardware results separately for each model and firmware.

| Area | Software coverage | What to check on a device |
| --- | --- | --- |
| USB connection | Status parsing, pairing receipts, generation changes, timeouts and selection | Unplug the selected board with another attached. Reconnect it and check that commands still target the original board. |
| Find nearby | Simulated ATT discovery and USB replies, independent case and bud signals, lease ownership, stale readings, opt-in and timer expiry | Open the matching case and another same-model case. Check that only the matching case updates its signal. Verify foreground exit, sleep and a close and reopen after expiry. Measure battery use separately. |
| Playback | Profile, buffer and recovery state, settings readback, volume routing | Start with the microphone idle. Check a pause that stops Bluetooth, a phone interruption and Game Mode On and Off. Record sound at the instant playback returns and after it settles. |
| Equalizer | Report validation, changed bands, microphone activity, pair and generation changes | Check one band and Recommended sound on a supported pair. Check readback after reconnect and the audible result separately. Restore the original values. |
| Spatial audio | Motion and calibration handling, independent audio clocks, room geometry and gestures | Check 5.1 and 7.1, directional cues, switching the reporting bud, a reconnect and returning to stereo. |
| Hearing settings | Fitting checks, pending changes, read-only settings and mismatched reports | Check that switching the board or pair clears pending edits. Opening a page or comparing a backup must leave the fitting unchanged. Keep files and readings private. |
| AirPods update | Simulated catalog, package validation, signing replies, transfers, interrupted Apply and version checks | A live Windows install and personalized case ticket remain unverified. Confirm active builds on the same pair after reconnect. |
| Reports and tools | Known record layouts, rejected malformed inputs and simulated service operations | Verify the intended component, current generation and readback. Omit identifiers, hearing records and report contents from issue logs. |

## Controls, batteries and sensors

Compare the tooltip, right-click menu and **Show batteries** with the device
header while connected, after disconnect and after switching boards. Opening
the popup must leave the audio route alone. Check that the tray disables noise
controls until the selected pair reports a current mode.

Play music on the PC, switch briefly to a phone paired directly with the
AirPods and let PC music return.
Check for one handoff notice in each direction. Pause and resume the PC
player on its own and check that neither notice appears. During reconnect,
check that volume and mute stay disabled until the pair and output level
are known. A pending slider change must expire if Windows loses the output.

Check all three battery readings and ages before and after the case stops
reporting. Verify that cached percentages stay tied to the same pair. Test
listening controls only on supported models. For spatial audio, calibrate
each primary separately and check that switching sides invalidates old motion
samples. Check that opening the microphone suspends motion, then that
fresh samples arrive after closing it. A requested rate alone cannot
demonstrate live head tracking.

[Heart rate](WINDOWS-FEATURES.md#heart-rate) still needs a live USB test.
Check that unsupported pairs and older dongles hide the control. On an
eligible pair, opening the page must leave monitoring off. With the
wearer's consent, start monitoring and check for a fresh reading. Verify
that changing windows, switching pairs or starting a call clears the
value and that returning does not restart monitoring. Keep readings
and sensor payloads out of test reports.

## Reporting a result

Include the preview revision, Windows version, board firmware, AirPods model
and firmware. For audio, include the Windows output, player, negotiated codec,
Game Mode target, microphone and head-tracking state. Record what you heard
alongside any counters. Receiver delay reports and host packet timing do
not measure acoustic latency.

The [previous Windows hardware record](https://github.com/Ripthulhu/ntpods/blob/93419b876d5cb438c8b589fdeff7f51cce948c96/docs/WINDOWS-VALIDATION.md)
uses a different Bluetooth transport. Its captures remain useful for comparing
packet fields. Repeat the relevant checks on a Pico before claiming USB coverage.
