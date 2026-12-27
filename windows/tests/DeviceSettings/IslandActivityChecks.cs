using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Popup;
using NTPods.WinUI.Services;

internal static class IslandActivityChecks
{
    public static void Run(Action<bool, string> check)
    {
        var source = new Snapshot();
        var board = source.Dongle;
        board.Present = board.Selected = true;
        board.Session = board.Generation = 1;
        board.PairedDeviceId = "001122334455";
        board.Capabilities = 0x0843;
        var takeover = new IslandTakeover();
        var presence = new IslandPresence();
        Snapshot SnapshotAt(long t) => SelectedDevicePresentation.Project(source, (ulong)t);
        bool Show(long t, bool nearbyVisible = false)
        {
            var s = SnapshotAt(t);
            var change = takeover.ObserveSnapshot(s, t);
            if (change == IslandTakeover.LidChange.Closed) presence.OnPairedLidClose();
            return presence.Update(s, true, takeover.MayShow(s), change == IslandTakeover.LidChange.Opened, nearbyVisible);
        }

        board.BatteryPresent = board.BatteryCaseSource = 4;
        board.Battery.Case = 77;
        board.BatteryAgeMs[2] = 50;
        check(!Show(100), "A separate case battery update never means the lid just opened.");
        board.Capabilities |= 0x1000;
        check(Show(200) && !Show(300), "Announce a verified opening once before the audio link.");
        var open = SnapshotAt(400);
        takeover.ObserveSnapshot(open, 400);
        check(open.NearbyCaseOpen && takeover.State(open, 400) == IslandConnectState.Ready,
            "An identified lid can offer Connect before fresh bud levels.");
        board.Connected = board.ControlsReady = true;
        check(!Show(500, nearbyVisible: true), "Nearby to connected updates the existing capsule.");
        board.Capabilities = 0x2843;
        check(!Show(600) && !takeover.MayShow(SnapshotAt(600)), "Close wins over stale connected status.");
        board.Capabilities = 0x1843;
        check(Show(700) && !Show(800), "Opening is an event even when already connected.");
        board.Capabilities = 0x0843;
        board.Connected = false;
        check(!Show(810), "The old opening cannot reappear when the link drops.");
        board.Capabilities = 0x2843;
        check(!Show(820), "Closing the case clears the invitation.");
        board.Capabilities = 0x0843;
        check(!Show(830), "A battery packet after close is silent.");
        board.Connected = true;
        check(Show(840), "A new connection still appears if scanning missed the open.");
        takeover.SessionLost();
        board.Connected = false;
        board.Capabilities = 0x1843;
        var waiting = SnapshotAt(850);
        takeover.ObserveSnapshot(waiting, 850);
        takeover.Shown(waiting);
        check(takeover.BeginConnect(waiting, 860), "A verified opening can initiate Connect.");
        board.Capabilities = 0x0843;
        takeover.ObserveSnapshot(waiting, 10_000);
        check(waiting.NearbyCaseOpen && takeover.State(waiting, 10_000) == IslandConnectState.Connecting,
            "A pending Connect survives the end of the opening pulse.");
        takeover.ObserveSnapshot(waiting, 31_000);
        check(!waiting.NearbyCaseOpen && takeover.State(waiting, 31_000) == IslandConnectState.Hidden &&
            !takeover.NeedsTimer(31_000), "An expired Connect cannot keep the island pinned.");
        board.Ambiguous = true;
        check(board.LidPulse == null, "Ambiguous boards cannot issue lid events.");
        board.Ambiguous = false;
        board.Capabilities = 0x3843;
        check(board.LidPulse == null, "Conflicting pulses are invalid.");
        var rapid = new IslandTakeover();
        board.Capabilities = 0x1843;
        check(rapid.ObserveSnapshot(SnapshotAt(0), 0) == IslandTakeover.LidChange.Opened &&
            rapid.ObserveSnapshot(SnapshotAt(200), 200) == IslandTakeover.LidChange.None,
            "Older firmware and repeated open samples announce once.");
        board.Capabilities |= 0x8000;
        check(rapid.ObserveSnapshot(SnapshotAt(1000), 1000) == IslandTakeover.LidChange.Opened &&
            rapid.ObserveSnapshot(SnapshotAt(1100), 1100) == IslandTakeover.LidChange.None,
            "An opening counter change renews the invitation even if the close was missed.");
        board.Capabilities = 0x8843;
        check(rapid.ObserveSnapshot(SnapshotAt(1200), 1200) == IslandTakeover.LidChange.None,
            "An opening toggle alone carries no event.");
        board.Capabilities = 0x43;
        board.Connected = false;
        check(new IslandPresence().Update(SnapshotAt(900)), "Older firmware retains nearby battery discovery.");
        board.Connected = true;

        foreach (var time in new[] { 500, 4_320, 4_400, 6_000 })
        {
            var motion = new IslandMotion();
            var notices = new IslandPresence();
            var nearby = new Snapshot { DeviceId = "pair", NearbyCaseOpen = true };
            check(notices.Update(nearby), "Show the initial nearby notice.");
            motion.Show(0, true);
            motion.Advance(320);
            if (time > 4_320) motion.Advance(4_320);
            if (time == 6_000) motion.Advance(time);
            nearby.AudioOutputReady = true;
            check(notices.Update(nearby, nearbyVisible: motion.AcceptsUpdate(time)) == (time != 500) &&
                !notices.Update(nearby), "Only an open, unexpired nearby notice can absorb the connection.");
        }

        var activity = new IslandActivity();
        var prefs = new IslandPreferences();
        IslandMessageIcon? Read(long now, byte mode)
        {
            board.Anc = mode;
            return activity.Update(SnapshotAt(now), now, prefs)?.Icon;
        }
        check(Read(1000, 0) == null && Read(1010, 2) == null && Read(1020, 2) == null,
            "No initial, invalid or duplicate mode announcements.");
        board.Health.DeviceControlsPending[13] = 4;
        check(Read(1100, 2) == null, "A setting request does not announce a change.");
        board.Health.DeviceControlsPending.Clear();
        check(Read(1200, 4) == IslandMessageIcon.Adaptive && Read(1300, 3) == IslandMessageIcon.Transparency &&
            Read(1400, 1) == IslandMessageIcon.Off && Read(1500, 2) == IslandMessageIcon.NoiseCancellation,
            "Each confirmed listening mode has a distinct icon.");
        board.Capabilities |= 0x4000;
        check(Read(1600, 3) == null, "Conversation Awareness transparency stays quiet.");
        board.Capabilities = 0x43;
        check(Read(1700, 3) == null && Read(3000, 2) == null, "A delayed conversation restore stays quiet.");
        board.Capabilities |= 0x4000;
        board.Health.DeviceControlsPending[13] = 3;
        check(Read(3100, 2) == null, "Wait for the manual request.");
        board.Health.DeviceControlsPending.Clear();
        check(Read(3200, 3) == IslandMessageIcon.Transparency, "An explicit change during speech can still be confirmed.");
        board.Capabilities = 0x43;
        board.Generation++;
        check(Read(3500, 4) == null, "A replacement link requires a new baseline.");

        board.Health.AudioOwned = true;
        board.UsbPlayback = board.Streaming = true;
        check(Read(4000, 4) == null, "Starting audio is not a return.");
        board.UsbPlayback = board.Streaming = false;
        board.PhoneConnected = true;
        check(Read(4100, 4) == null, "A pause or relay link is not a handoff.");
        board.Health.AudioOwned = null;
        check(Read(4200, 4) == null, "Missing ownership evidence stays quiet.");
        board.Health.AudioOwned = false;
        check(Read(4300, 4) == IslandMessageIcon.Moved && Read(4400, 4) == null,
            "Announce loss of ownership only once.");
        board.Health.AudioOwned = true;
        check(Read(4500, 4) == null, "Wait for playback before announcing a return.");
        board.UsbPlayback = board.Streaming = true;
        check(Read(4600, 4) == IslandMessageIcon.Returned && Read(4700, 4) == null,
            "The same pair returned to PC playback.");
        board.UsbPlayback = false;
        check(Read(4701, 4) == null, "An open stream with no input evidence cannot announce a relay.");
        board.Health.Audio = new() { Streaming = true, Input = 0 };
        check(Read(4702, 4) == null, "An idle phone on a retained stream is not a handoff.");
        board.UsbPlayback = true;
        check(Read(4703, 4) == null, "Resuming a paused PC is not a return.");
        board.UsbPlayback = false;
        board.Health.Audio = new() { Streaming = true, Input = 2 };
        check(Read(4710, 4) == IslandMessageIcon.Moved && Read(4720, 4) == null,
            "The phone relay can own the AirPods without PC playback.");
        board.UsbPlayback = true;
        check(Read(4730, 4) == IslandMessageIcon.Returned, "Relay to USB is a PC return.");
        prefs = new(Handoffs: false);
        board.Health.AudioOwned = false;
        check(Read(4740, 2) == IslandMessageIcon.NoiseCancellation && Read(4741, 2) == null,
            "A disabled handoff cannot swallow a simultaneous mode change.");
        board.Health.AudioOwned = true;
        check(Read(4750, 4) == IslandMessageIcon.Adaptive, "A disabled return also preserves the mode notice.");
        prefs = new(ListeningModes: false);
        check(Read(4760, 1) == null, "Disabled mode notices still update the baseline.");
        prefs = new();
        check(Read(4770, 1) == null, "Re-enabling notices cannot replay either event.");
        board.Health.AudioOwned = false;
        check(Read(4780, 2) == IslandMessageIcon.Moved && Read(4781, 2) == null,
            "An enabled handoff takes priority over a simultaneous mode notice.");
        board.PairedDeviceId = "112233445566";
        board.Health.AudioOwned = false;
        check(Read(4800, 2) == null, "A different pair cannot inherit the last route or mode.");
        board.ControlsReady = false;
        check(Read(4900, 3) == null, "A stale control session cannot announce.");
        board.ControlsReady = true;
        check(Read(5000, 3) == null, "Reopening control silently establishes state.");
        board.Generation++;
        board.Capabilities |= 0x4000;
        check(Read(5100, 3) == null, "A session can begin in temporary Transparency.");
        board.Capabilities = 0x43;
        check(Read(5200, 3) == null && Read(5300, 2) == null &&
            Read(5400, 4) == IslandMessageIcon.Adaptive,
            "The restored mode establishes the baseline after speech. The next change still announces.");
        board.Capabilities |= 0x4000;
        check(Read(5500, 3) == null && Read(6000, 4) == null && Read(6500, 3) == null,
            "The original listening mode can return between phrases during a single conversation.");
        board.Capabilities = 0x43;
        check(Read(7000, 3) == null && Read(7500, 4) == null &&
            Read(8000, 3) == IslandMessageIcon.Transparency,
            "Only the final restore ends suppression of temporary Transparency.");
        check(Read(8100, 2) == IslandMessageIcon.NoiseCancellation, "Establish a new listening mode.");
        board.Capabilities |= 0x4000;
        check(Read(8200, 3) == null && Read(8300, 2) == null, "A restore can precede the end of ducking.");
        board.Capabilities = 0x43;
        check(Read(8400, 2) == null && Read(8500, 3) == IslandMessageIcon.Transparency,
            "A repeated baseline when ducking ends releases the temporary mode guard.");
    }
}
