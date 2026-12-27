using NTPods.WinUI.Ipc;
using NTPods.WinUI.Popup;
using NTPods.WinUI.Services;

internal static class IslandTakeoverChecks
{
    public static void Run(Action<bool, string> check)
    {
        const string first = "001122334455";
        const string second = "aabbccddeeff";
        CheckActivity(check, first, second);
        CheckFilters(check, first, second);
        var snapshot = Nearby(first);
        var policy = new IslandTakeover();
        policy.ObserveSnapshot(snapshot, 0);
        check(policy.State(snapshot, 0) == IslandConnectState.Ready,
            "AACP control without an audio output still offers Connect.");
        snapshot.BatterySource = "ble_case";
        check(policy.State(snapshot, 0) == IslandConnectState.Hidden && !policy.BeginConnect(snapshot, 0),
            "A case-layout battery association cannot offer an audio-takeover invitation.");
        snapshot.BatterySource = "ble";

        policy.PairingSucceeded(first);
        check(!policy.MayShow(snapshot), "Pairing suppresses a duplicate connection island for that pair.");
        check(policy.ObserveLid(new DaemonEvent.PairedLid(second, false, 1), snapshot, 1) is null,
            "Another pair cannot clear suppression or fold this island.");
        check(policy.ObserveLid(new DaemonEvent.PairedLid(first, false, 1), snapshot, 2) == false,
            "An owned close with no visible island is accepted.");
        check(!policy.MayShow(snapshot), "A closed case cannot display stale nearby batteries.");
        check(policy.ObserveLid(new DaemonEvent.PairedLid(first, true, 2), snapshot, 3) == false &&
            policy.MayShow(snapshot), "A fresh open after pairing can display the nearby island.");
        policy.Shown(snapshot);
        check(policy.ObserveLid(new DaemonEvent.PairedLid(first, false, 2), snapshot, 4) is null,
            "A stale close cannot fold a newer opening.");
        check(policy.ObserveLid(new DaemonEvent.PairedLid(first, false, 3), snapshot, 5) == true,
            "A newer owned close folds its visible nearby island.");
        check(!policy.MayShow(snapshot), "A closed case ignores the following stale battery snapshot.");

        snapshot.AudioOutputReady = true;
        policy.ObserveSnapshot(snapshot, 100);
        policy.ObserveLid(new DaemonEvent.PairedLid(first, true, 4), snapshot, 101);
        policy.ObserveSnapshot(snapshot, 102);
        policy.Shown(snapshot);
        check(policy.ObserveLid(new DaemonEvent.PairedLid(first, false, 5), snapshot, 103) == true,
            "Closing a connected local pair folds its battery island.");
        snapshot.AudioOutputReady = false;
        policy.ObserveSnapshot(snapshot, 104);
        policy.ObserveLid(new DaemonEvent.PairedLid(first, true, 6), snapshot, 105);
        check(policy.InGrace(105) && policy.State(snapshot, 105) == IslandConnectState.Hidden,
            "A local close/reopen hides Connect during reconnect grace.");
        policy.ObserveLid(new DaemonEvent.PairedLid(first, false, 7), snapshot, 106);
        policy.ObserveLid(new DaemonEvent.PairedLid(first, true, 8), snapshot, 107);
        policy.Shown(snapshot);
        check(policy.State(snapshot, 4_105) == IslandConnectState.Ready,
            "Rapid close/reopen does not extend the original grace deadline.");

        check(policy.BeginConnect(snapshot, 4_106), "Connect starts once the grace period expires.");
        check(!policy.BeginConnect(snapshot, 4_107) && policy.State(snapshot, 4_107) == IslandConnectState.Connecting,
            "Repeated taps do not issue duplicate connect requests.");
        check(policy.State(snapshot, 34_106) == IslandConnectState.Failed,
            "An output that never appears produces a bounded Retry state.");
        check(policy.BeginConnect(snapshot, 34_107), "Retry can issue a new request.");
        snapshot.AudioOutputReady = true;
        policy.ObserveSnapshot(snapshot, 34_108);
        check(policy.State(snapshot, 34_108) == IslandConnectState.Hidden && !policy.NeedsTimer(34_108),
            "The selected audio output completes the request and hides Connect.");

        snapshot.AudioOutputReady = false;
        policy.ObserveSnapshot(snapshot, 34_109);
        check(policy.BeginConnect(snapshot, 34_110), "A later nearby session can start another request.");
        policy.MessageReplaced();
        check(policy.State(snapshot, 34_111) == IslandConnectState.Ready,
            "A mode notice retires the old interactive request.");
        policy.Shown(snapshot);
        check(policy.BeginConnect(snapshot, 34_112), "A new island can reconnect the same pair.");
        var switched = Nearby(second);
        policy.ObserveSnapshot(switched, 34_113);
        check(policy.State(switched, 34_113) == IslandConnectState.Ready &&
            !policy.BeginConnect(switched, 34_113),
            "A pair switch retires the old request and cannot connect from stale artwork.");
        policy.SessionLost();
        policy.ObserveSnapshot(switched, 34_114);
        check(policy.State(switched, 34_114) == IslandConnectState.Ready,
            "A different pair and daemon session cannot inherit the previous request.");
        CheckAutomaticReturn(check, first, second);
        CheckCloseOwnership(check, first);
        Console.WriteLine("Island takeover checks passed.");
    }

    private static void CheckAutomaticReturn(Action<bool, string> check, string first, string second)
    {
        CheckActivity(check, first, second);
        var snapshot = Nearby(first);
        snapshot.PlaybackMode = "aac_eld";
        snapshot.PlaybackState = "starting";
        var policy = new IslandTakeover();
        policy.ObserveSnapshot(snapshot, 0);
        policy.Shown(snapshot);
        check(policy.State(snapshot, 0) == IslandConnectState.Hidden && policy.InGrace(0),
            "An automatic playback start does not flash Connect before its output is ready.");
        check(!policy.BeginConnect(snapshot, 1), "Hidden automatic-start actions cannot send Connect.");
        policy.ObserveSnapshot(snapshot, 17_999);
        check(policy.State(snapshot, 18_000) == IslandConnectState.Ready && !policy.NeedsTimer(18_000),
            "Repeated startup snapshots cannot keep Connect hidden indefinitely.");
        check(policy.BeginConnect(snapshot, 18_001), "The bounded startup grace leaves a manual recovery action.");
        check(!policy.PairingSucceeded(second) && policy.State(snapshot, 18_002) == IslandConnectState.Connecting,
            "Another pair's success neither dismisses this island nor retires its connect request.");

        snapshot.AudioOutputReady = true;
        snapshot.PlaybackState = "ready";
        policy.ObserveSnapshot(snapshot, 18_003);
        check(policy.State(snapshot, 18_003) == IslandConnectState.Hidden && !policy.InGrace(18_003),
            "A ready output immediately completes automatic-start presentation grace.");
        check(policy.PairingSucceeded(first) && !policy.MayShow(snapshot),
            "Pairing suppresses the matching visible island even after audio becomes ready.");
        policy.ObserveLid(new DaemonEvent.PairedLid(first, true, 1), snapshot, 18_004);
        check(!policy.MayShow(snapshot), "An open report alone cannot end pairing-card suppression.");
        policy.ObserveLid(new DaemonEvent.PairedLid(first, false, 2), snapshot, 18_005);
        policy.ObserveLid(new DaemonEvent.PairedLid(first, true, 3), snapshot, 18_006);
        check(policy.MayShow(snapshot), "A real close and reopen ends suppression for the paired device.");

        policy = new IslandTakeover();
        snapshot.AudioOutputReady = false;
        snapshot.PlaybackState = "starting";
        policy.ObserveSnapshot(snapshot, 20_000);
        snapshot.PlaybackState = "error";
        policy.ObserveSnapshot(snapshot, 20_001);
        check(policy.State(snapshot, 20_001) == IslandConnectState.Ready && !policy.InGrace(20_001),
            "A failed automatic start restores Connect without a misleading Retry state.");
        snapshot.PlaybackState = "starting";
        policy.ObserveSnapshot(snapshot, 21_000);
        policy.SessionLost();
        snapshot.PlaybackState = "disconnected";
        policy.ObserveSnapshot(snapshot, 21_001);
        check(!policy.InGrace(21_001), "A daemon session cannot inherit old playback-start grace.");
    }

    private static void CheckActivity(Action<bool, string> check, string first, string second)
    {
        var presence = new IslandPresence();
        var snapshot = Nearby(first);
        check(presence.Update(snapshot), "A fresh nearby report can open the battery island.");
        snapshot.Connected = snapshot.AudioOutputReady = true;
        check(!presence.Update(snapshot, nearbyVisible: true) && !presence.Update(snapshot),
            "An on-screen nearby island becomes connected in place without restarting its hold.");
        snapshot.AudioOutputReady = false;
        presence.Update(snapshot);
        snapshot.AudioOutputReady = true;
        check(presence.Update(snapshot), "Connection can be announced after a nearby island has expired.");

        var activity = new IslandActivity();
        snapshot.Anc = 2;
        snapshot.AudioOwned = true;
        check(activity.Update(snapshot, 0) is null, "Initial mode and ownership are silent.");
        snapshot.Anc = 1;
        snapshot.DeviceControlsPending[0x0d] = 1;
        check(activity.Update(snapshot, 1) is null, "A pending setting cannot supply a mode.");
        snapshot.DeviceControlsPending.Clear();
        snapshot.AncUnconfirmed = true;
        check(activity.Update(snapshot, 2) is null, "An unconfirmed mode remains silent.");
        snapshot.AncUnconfirmed = false;
        check(activity.Update(snapshot, 3)?.Icon == IslandMessageIcon.Off && activity.Update(snapshot, 4) is null,
            "Confirmed Off has its own icon and repeated snapshots are silent.");
        snapshot.ConversationDucking = true;
        snapshot.Anc = 3;
        check(activity.Update(snapshot, 50) is null, "Speech-induced transparency is silent.");
        snapshot.ConversationDucking = false;
        activity.Update(snapshot, 100);
        snapshot.Anc = 1;
        check(activity.Update(snapshot, 1099) is null, "A delayed return from speech stays silent.");
        snapshot.Anc = 4;
        check(activity.Update(snapshot, 1100)?.Icon == IslandMessageIcon.Adaptive,
            "A distinct mode change remains visible after speech.");
        snapshot.ConversationDucking = true;
        snapshot.DeviceControlsPending[0x0d] = 3;
        activity.Update(snapshot, 1200);
        snapshot.DeviceControlsPending.Clear();
        snapshot.Anc = 3;
        check(activity.Update(snapshot, 1201)?.Icon == IslandMessageIcon.Transparency,
            "Manually requested transparency still requires a matching confirmation during speech.");

        snapshot.AudioOutputReady = false;
        snapshot.AudioOwned = null;
        check(activity.Update(snapshot, 1300) is null, "Losing output readiness or ownership data is not a handoff.");
        snapshot.AudioOwned = false;
        check(activity.Update(snapshot, 1301)?.Icon == IslandMessageIcon.Moved && activity.Update(snapshot, 1302) is null,
            "Only confirmed ownership loss can report movement away.");
        snapshot.AudioOwned = true;
        check(activity.Update(snapshot, 1400) is null, "Ownership without a usable output cannot report a return.");
        snapshot.AudioOutputReady = true;
        check(activity.Update(snapshot, 1401)?.Icon == IslandMessageIcon.Returned && activity.Update(snapshot, 1402) is null,
            "Returning to the local ready output is announced once.");
        snapshot.DeviceId = second;
        snapshot.AudioOwned = false;
        snapshot.Anc = 2;
        check(activity.Update(snapshot, 1500) is null, "A different pair establishes its own baseline.");
        snapshot.AudioOwned = true;
        activity.Update(snapshot, 1600);
        snapshot.LinkStale = true;
        snapshot.AudioOwned = false;
        check(activity.Update(snapshot, 1601) is null, "A stale link cannot announce a handoff.");
        snapshot.LinkStale = false;
        check(activity.Update(snapshot, 1602) is null, "Recovery starts with a new ownership baseline.");
        snapshot.AudioOwned = true;
        activity.Update(snapshot, 1700);
        snapshot.AudioOwned = false;
        snapshot.Anc = 4;
        check(activity.Update(snapshot, 1701, sessionEpoch: 1) is null,
            "A fast pipe reconnect starts a new baseline even if the old disconnect callback was skipped.");
    }

    private static void CheckFilters(Action<bool, string> check, string first, string second)
    {
        var defaults = System.Text.Json.JsonSerializer.Deserialize<IslandPreferences>("{}");
        check(defaults is { Connections: true, Handoffs: true, ListeningModes: true },
            "Existing installations announce all three kinds of Island events.");
        var muted = new IslandPreferences(false, false, false);
        check(System.Text.Json.JsonSerializer.Deserialize<IslandPreferences>(
            System.Text.Json.JsonSerializer.Serialize(muted)) == muted,
            "Every Island preference survives a settings round trip.");

        var snapshot = Nearby(first);
        snapshot.AudioOutputReady = true;
        snapshot.AudioOwned = true;
        snapshot.Anc = 2;
        var activity = new IslandActivity();
        activity.Update(snapshot, 0);
        snapshot.AudioOwned = false;
        snapshot.Anc = 4;
        check(activity.Update(snapshot, 1, preferences: muted) is null && activity.Update(snapshot, 2) is null,
            "Enabling notices cannot replay a muted handoff or listening change.");
        snapshot.AudioOwned = true;
        snapshot.Anc = 1;
        var modes = new IslandPreferences(Handoffs: false);
        check(activity.Update(snapshot, 3, preferences: modes)?.Icon == IslandMessageIcon.Off && activity.HandoffObserved,
            "A filtered return allows a simultaneous mode notice without a second connection announcement.");
        check(activity.Update(snapshot, 3, preferences: modes) is null && !activity.HandoffObserved,
            "The handoff filter only affects the matching snapshot.");
        snapshot.AudioOwned = false;
        snapshot.Anc = 2;
        check(activity.Update(snapshot, 4, preferences: muted with { Handoffs = true })?.Icon == IslandMessageIcon.Moved,
            "Listening-mode preferences leave confirmed handoffs independent.");
        snapshot.DeviceId = second;
        snapshot.AudioOwned = true;
        check(activity.Update(snapshot, 5) is null, "Another pair cannot announce the first pair's return.");

        check(OverlayText.IsConnection(OverlayText.Resolve("Disconnected")) &&
            OverlayText.IsConnection(OverlayText.Resolve("Connected  ·  Left 75%")) &&
            OverlayText.IsConnection(OverlayText.Resolve("AirPod in case")) &&
            !OverlayText.IsConnection(OverlayText.Resolve("Case battery low — 10%")) &&
            !OverlayText.IsConnection(OverlayText.Resolve("Microphone ready — high quality")),
            "Connection notices have a separate filter from low battery and microphone events.");
    }

    private static void CheckCloseOwnership(Action<bool, string> check, string deviceId)
    {
        var snapshot = Nearby(deviceId);
        snapshot.AudioOutputReady = true;
        var policy = new IslandTakeover();
        policy.ObserveSnapshot(snapshot, 0);
        snapshot.AudioOutputReady = false;
        policy.ObserveSnapshot(snapshot, 1_000);
        policy.ObserveLid(new DaemonEvent.PairedLid(deviceId, false, 1), snapshot, 3_001);
        policy.ObserveLid(new DaemonEvent.PairedLid(deviceId, true, 2), snapshot, 3_002);
        check(policy.State(snapshot, 3_002) == IslandConnectState.Ready,
            "An old local output does not claim a later case opening from another host.");

        snapshot.AudioOutputReady = true;
        policy.ObserveSnapshot(snapshot, 4_000);
        policy.ObserveLid(new DaemonEvent.PairedLid(deviceId, false, 3), snapshot, 60_000);
        policy.ObserveLid(new DaemonEvent.PairedLid(deviceId, true, 4), snapshot, 60_001);
        check(policy.InGrace(60_001), "An unchanged local output remains owned until it disconnects or the case closes.");
        policy.ObserveLid(new DaemonEvent.PairedLid(deviceId, false, 5), snapshot, 64_002);
        policy.ObserveLid(new DaemonEvent.PairedLid(deviceId, true, 6), snapshot, 64_003);
        snapshot.AudioOutputReady = false;
        check(!policy.InGrace(64_003) && policy.State(snapshot, 64_003) == IslandConnectState.Ready,
            "A stale ready snapshot cannot grant another grace period after its original deadline.");
    }

    private static Snapshot Nearby(string id) => new()
    {
        DeviceId = id,
        Connected = true,
        BatteryLive = true,
        BatterySource = "ble",
        Battery = new Battery { Left = 85 }
    };
}
