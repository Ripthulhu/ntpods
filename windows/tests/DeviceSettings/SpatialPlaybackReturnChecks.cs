using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;

internal static class SpatialPlaybackReturnChecks
{
    public static void Run(Action<bool, string> check)
    {
        DongleState Route(string serial = "PICO-A", string? pair = "AABBCCDDEEFF", ulong session = 1) =>
            new() { Present = true, Serial = serial, Connected = true, Selected = true,
                PairedDeviceId = pair, Session = session, PairToken = session, UsbAudioAvailable = true,
                Health = new() { Model = "A3063" } };
        var setup = Route();
        check(SpatialPlaybackReturn.ReadySerial(setup) == setup.Serial, "The selected Pro 3 pair supports spatial setup.");
        setup.MicrophoneActive = true;
        check(SpatialPlaybackReturn.ReadySerial(setup) is null, "Taking the microphone makes setup unavailable.");
        setup.MicrophoneActive = false;
        setup.Health.Model = "A2564";
        check(!SpatialPlaybackReturn.Supports(setup) && SpatialPlaybackReturn.ReadySerial(setup) is null,
            "Native head tracking support alone cannot enable USB spatial audio.");
        check(SpatialPlaybackReturn.ReadySerial(Route(pair: null)) is null &&
            SpatialPlaybackReturn.ReadySerial(Route(pair: "FFFFFFFFFFFF")) is null &&
            SpatialPlaybackReturn.ReadySerial(Route(session: 0)) is null,
            "Missing, erased and expired pair identities cannot start the renderer.");
        var recovery = new SpatialPlaybackReturn();
        var old = Route();
        var returned = Route(session: 2);
        recovery.Arm(old);
        recovery.Exited(100);
        recovery.Observe(old, 200);
        check(!recovery.Take(old), "An ordinary renderer exit cannot immediately relaunch playback.");
        recovery.Observe(new DongleState(), 700);
        check(recovery.Waiting && !recovery.Take(new()), "A missing dongle keeps Stop available while waiting.");
        recovery.Observe(returned, 800);
        returned.MicrophoneActive = true;
        check(!recovery.Take(returned) && recovery.Waiting, "Microphone use defers the return.");
        returned.MicrophoneActive = false;
        returned.UsbAudioAvailable = false;
        check(!recovery.Take(returned) && recovery.Waiting, "A missing Windows endpoint defers the return.");
        returned.UsbAudioAvailable = true;
        check(recovery.Take(returned) && !recovery.Take(returned),
            "The same hardware and pair can resume once across a changed USB session and pair token.");
        recovery.Arm(old);
        recovery.Observe(new(), 0);
        recovery.Observe(Route(pair: null, session: 2), 500);
        check(!recovery.Take(Route(pair: null, session: 2)), "Unknown headphones cannot resume a saved route.");
        recovery.Observe(Route(pair: "001122334455", session: 2), 600);
        check(!recovery.Armed && !recovery.Take(returned), "Seeing another pair cancels the old route.");
        recovery.Arm(old);
        recovery.Observe(Route(serial: "PICO-B", session: 2), 100);
        check(!recovery.Armed, "Another selected Pico cancels recovery.");
        recovery.Arm(old);
        recovery.Observe(new() { Ambiguous = true }, 200);
        check(!recovery.Armed, "An ambiguous selection cannot inherit an active session.");
        recovery.Arm(old);
        recovery.Observe(new(), 0);
        recovery.Clear();
        recovery.Observe(returned, 800);
        check(!recovery.Armed && !recovery.Take(returned), "Stop or shutdown cancels a pending return.");
        recovery.Arm(old);
        recovery.Exited(100);
        recovery.Observe(new(), 5000);
        check(!recovery.Armed, "A subsequent unplug must not restart an unrelated failed renderer.");
        recovery.Arm(Route(pair: null));
        check(!recovery.Armed, "Unknown pair identity cannot arm automatic return.");
        recovery.Arm(Route(pair: "ffffffffffff"));
        check(!recovery.Armed, "An erased pairing record is not an identity.");
    }
}

