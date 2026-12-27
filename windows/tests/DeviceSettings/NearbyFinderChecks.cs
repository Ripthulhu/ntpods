using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

internal static class NearbyFinderChecks
{
    public static void Run(Action<bool, string> check)
    {
        const string first = "001122334455", second = "aabbccddeeff";
        var view = new NearbyFinderPresentation();
        view.Update(new Snapshot { DeviceId = first }, 0);
        check(!view.CanStart(true) && view.StatusKey(true, 0) == "NearbyFinder.Unavailable",
            "Older daemons must not offer a finder command they do not support.");
        view.Update(State(first, identity: false), 0);
        check(!view.CanStart(true) && view.StatusKey(true, 0) == "NearbyFinder.NoIdentity",
            "A selected pair without an identity key cannot start a search.");
        view.Update(State(first), 0);
        check(view.CanStart(true) && !view.CanStart(false) && view.Target is null,
            "Snapshots may enable Start, but must never start a search themselves.");
        view.Started(10);
        check(view.Target == first && view.Starting && !view.CanStart(true),
            "A pending Start belongs to its selected pair and disables duplicate starts.");
        view.Update(State(first), 20);
        check(view.Starting, "A preceding idle snapshot must not cancel an unacknowledged Start.");
        check(!view.StartDue(true, 2_009) && !view.StartDue(false, 2_010) && view.StartDue(true, 2_010),
            "An unacknowledged Start should retry only after two seconds with a ready client.");
        view.Started(2_010);
        check(!view.StartDue(true, 4_009) && view.Stop() == first && view.Stop() is null,
            "Repeating Start cannot cause repeated Stop commands.");
        view.Started(6_000);
        check(view.Update(State(second), 6_001) == first && view.Target is null,
            "Changing pairs must stop the previous target without transferring ownership.");
        view.Update(State(first), 7_000);
        view.Started(7_001);
        view.Update(State(first, active: true, rssi: -55, age: 100, trend: "stronger"), 7_002);
        check(!view.Starting && view.Target == first && view.StatusKey(true, 7_002) == "NearbyFinder.Strong" &&
            view.Buds.TrendKey(7_002) == "NearbyFinder.Stronger", "An acknowledged verified sample may show signal guidance.");
        check(view.Buds.Age(7_902) == 1_000 && view.Buds.LastHeardText(7_902) == "NearbyFinder.SecondsAgo 1",
            "Last-heard age must advance monotonically between snapshots.");
        check(view.Buds.Age(7_000) == 100, "A backwards timer must not invent a newer observation.");
        check(view.Buds.Reading(16_902) == -55 && view.Buds.Reading(16_903) is null &&
            view.Buds.TrendKey(16_903) == "" && view.Buds.Strength(16_903) == 0,
            "After ten seconds, the earbud strength, reading and trend must clear.");
        check(view.StatusKey(true, 67_002) == "NearbyFinder.NoRecentSignal" &&
            view.Buds.LastHeardText(67_002) == "NearbyFinder.MinutesAgo 1",
            "A quiet closed case must retain its real age without a lost-device claim.");
        view.Update(State(first, active: true, paused: true, rssi: -55, age: 0, trend: "stronger"), 70_000);
        check(view.StatusKey(true, 70_000) == "NearbyFinder.Paused" && view.Buds.Reading(70_000) is null &&
            view.Buds.TrendKey(70_000) == "" && !view.StartDue(true, 80_000),
            "Microphone pauses must not leave live guidance on screen.");
        view.Update(State(first, active: true, rssi: 127, age: 0, trend: "weaker"), 80_000);
        check(view.Buds.Reading(80_000) is null && view.Buds.Strength(80_000) == 0 && view.Buds.TrendKey(80_000) == "",
            "Unavailable RSSI values must not appear as maximum signal strength.");
        view.Update(State(first, active: true, rssi: -127, age: 0), 80_001);
        check(view.Buds.Reading(80_001) is null,
            "Windows' synthetic out-of-range RSSI must not count as a fresh signal.");
        view.Update(State(first, active: true, rssi: -126, age: 0), 80_002);
        check(view.Buds.Reading(80_002) == -126, "The lowest valid RSSI remains usable.");
        view.Update(State(first, active: true, rssi: -90, age: ulong.MaxValue, trend: "future"), 90_000);
        check(view.Buds.Age(100_000) == ulong.MaxValue && view.Buds.TrendKey(100_000) == "",
            "Invalid ages must not overflow into fresh readings or invent trend labels.");
        check(view.Stop() == first && view.Stop() is null && view.Target is null,
            "Collapse, unload and navigation may only release this view's session once.");
        check(view.StatusKey(true, 100_000) == "NearbyFinder.Busy" && !view.CanStart(true),
            "An active session without local ownership must not expose another client's Stop action.");
        view.Update(State(first), 110_000);
        view.Started(110_001);
        view.Update(State(first, active: true, rssi: -55, age: 100, revision: 2), 110_002);
        view.Update(State(first, revision: 1), 110_003);
        check(view.Target == first && !view.Starting && !view.CanStart(true),
            "A delayed inactive snapshot must preserve the owned session's Stop action.");
        check(view.Buds.Reading(110_003) == -55 && view.Buds.Age(110_003) == 101,
            "An older revision must not replace signal data or reset its age.");
        view.Update(State(first, active: true, revision: 3), 110_004);
        check(view.Target == first && view.StatusKey(true, 110_004) != "NearbyFinder.Busy" &&
            !view.StartDue(true, 120_000),
            "A later active snapshot must remain locally owned after an older inactive report.");
        check(view.Stop() == first && view.Target is null,
            "The retained session must still stop explicitly with its original device ID.");
        view.Update(State(first, revision: 2), 110_005);
        check(!view.CanStart(true), "Explicit Stop must retain the daemon's revision watermark.");
        view.Started(110_006);
        view.Update(State(first, active: true, revision: 4), 110_007);
        check(view.Update(State(first, revision: 5), 110_008) == first && view.Target is null && view.CanStart(true),
            "A newer inactive state releases the foreground request even if the user leaves before a retry.");
        view.Reset();
        view.Update(State(first, revision: 1), 110_009);
        check(view.CanStart(true), "The same pair must accept lower revisions after the daemon connection resets.");
        view.Started(110_010);
        check(view.Update(State(second), 110_011) == first && view.CanStart(true),
            "Changing pairs must accept its state even with a lower revision.");
        view.Update(State(""), 120_000);
        check(!view.CanStart(true), "An empty selection cannot start a search.");
        CheckCase(check);
        Console.WriteLine("Nearby finder presentation and ownership checks passed.");
    }

    private static void CheckCase(Action<bool, string> check)
    {
        const string first = "001122334455";
        const string finder = "dongle-finder:17:91";
        var view = new NearbyFinderPresentation();
        var state = State(finder, identity: false);
        var dongle = state.Dongle;
        dongle.Present = dongle.Selected = true;
        dongle.PairedDeviceId = first;
        dongle.Session = 17;
        dongle.PairToken = 91;
        dongle.Capabilities = 0x0200;
        var health = dongle.Health;
        health.CaseKeepAwakeSupported = true;
        view.Update(state, 0);
        check(!dongle.Connected && view.StartDue(true, 0) && view.CanEdit && !view.KeepAwake,
            "A disconnected pair with a capable dongle can seek its case without opting into background use.");
        view.Started(0);
        state.NearbyFinder = new() { Revision = 8, AvailableIdentity = true, Active = true, Rssi = -47, LastHeardAgeMs = 0 };
        health.CaseFinder = new() { Revision = 1, LastHeardAgeMs = 0, Rssi = -46 };
        health.CaseKeepAwakeActive = true;
        view.Update(state, 100);
        check(view.Buds.Reading(100) == -47 && view.Case.Reading(100) == null && !view.ForegroundAwake &&
            view.StatusKey(true, 100, true) == "NearbyFinder.CaseUnknown",
            "Recognizing the AirPods does not identify a case or prove a case signal.");
        health.CaseFinder = new() { Revision = 2, AvailableIdentity = true, Active = true, Rssi = -74, LastHeardAgeMs = 100 };
        view.Update(state, 200);
        check(view.Case.Reading(200) == -74 && view.ForegroundAwake && !view.KeepAwake && !view.StartDue(true, 4_000),
            "An acknowledged foreground lease is independent of the saved 24-hour option.");
        health.CaseFinder = health.CaseFinder with { LastHeardAgeMs = 0 };
        view.Update(state, 10_101);
        check(view.Buds.Reading(10_101) == null && view.Case.Reading(10_101) == -74 && view.Case.Age(10_101) == 10_001,
            "The same case revision cannot refresh its own reading or a stale earbud signal.");
        state.NearbyFinder = state.NearbyFinder with { Revision = 9 };
        view.Update(state, 15_101);
        check(view.Buds.Reading(15_101) == -47 && view.Case.Reading(15_099) == -74 &&
            view.Case.Reading(15_100) == null && view.Case.Strength(15_101) == 0,
            "A new earbud reading cannot extend the case signal past 15 seconds.");
        state.NearbyFinder = new() { Revision = 10 };
        health.CaseFinder = health.CaseFinder with { Revision = 3, Active = false, Paused = true };
        view.Update(state, 16_000);
        check(!view.ForegroundAwake && view.Case.Reading(16_000) == null && !view.StartDue(true, 20_000),
            "A paused case-only search suppresses guidance and repeated Start commands.");
        var edit = view.BeginEdit(true, 20_000)!.Value;
        check(edit.DeviceId == first && view.KeepAwake && !view.CanEdit && view.BeginEdit(false, 20_001) == null,
            "Keep-awake edits go to the paired address, never the temporary finder token.");
        view.FailEdit(edit.RequestId + 1);
        check(!view.ExpireEdit(22_999) && view.ExpireEdit(23_000) && view.SaveFailed && !view.KeepAwake,
            "An unrelated reply cannot resolve an edit, and a timeout restores the saved value.");
        edit = view.BeginEdit(true, 23_001)!.Value;
        health.CaseKeepAwakeEnabled = true;
        view.Update(state, 23_002);
        view.FailEdit(edit.RequestId);
        check(view.CanEdit && !view.SaveFailed && view.AwakeText(23_002) == "NearbyFinder.AwaitCase",
            "A saved preference alone must not show a countdown.");
        health.CaseKeepAwakeRemainingMs = 3_600_001;
        view.Update(state, 24_000);
        view.Update(state, 24_500);
        var old = State(finder);
        old.Dongle.Health.CaseFinder = new() { Revision = 2 };
        old.Dongle.Health.CaseKeepAwakeRemainingMs = 84_000_000;
        view.Update(old, 24_600);
        check(view.RemainingMs(25_000) == 3_599_001 && view.AwakeText(25_000) == "NearbyFinder.TimeLeft 1 0",
            "Duplicate and older reports cannot extend the saved timer.");
        health.CaseKeepAwakeRemainingMs = 1_000;
        view.Update(state, 25_001);
        check(view.RemainingMs(25_002) == 999 && view.AwakeText(26_001) == "NearbyFinder.NextOpening",
            "The daemon can shorten a countdown between case reports.");
        health.CaseKeepAwakeRemainingMs = 3_599_000;
        view.Update(state, 26_002);
        check(view.RemainingMs(26_002) == 0 && view.AwakeText(26_002) == "NearbyFinder.NextOpening",
            "A delayed countdown from the same case revision cannot restart an expired timer.");
        health.CaseFinder = health.CaseFinder with { Revision = 4 };
        health.CaseKeepAwakeRemainingMs = 86_400_000;
        view.Update(state, 26_003);
        check(view.RemainingMs(26_004) == 86_399_999,
            "A fresh case report can start the next day after a verified opening.");
        var afterSleep = new NearbyFinderPresentation();
        afterSleep.Update(state, 0);
        afterSleep.Update(state, 86_400_001);
        check(afterSleep.RemainingMs(86_400_001) == 0,
            "Waking with the previous full-day report cannot renew it.");
        health.CaseFinder = health.CaseFinder with { Revision = 5 };
        afterSleep.Update(state, 86_400_002);
        check(afterSleep.RemainingMs(86_400_003) == 86_399_999,
            "A new opening can report the same initial duration after a day asleep.");
        check(view.Stop() == finder && view.KeepAwake && view.Stop() == null,
            "Closing the page releases the foreground request without editing a saved preference.");
        view.Update(state, 3_624_999);
        edit = view.BeginEdit(false, 3_625_000)!.Value;
        view.Update(State("dongle-finder:17:92"), 3_625_001);
        view.FailEdit(edit.RequestId);
        check(!view.SaveFailed && !view.KeepAwake && !view.CanEdit && view.RemainingMs(3_625_001) == null &&
            view.Case.Age(3_625_001) == null, "A new pair must never inherit a timer, signal or pending edit.");
    }

    private static Snapshot State(string id, bool identity = true, bool active = false, bool paused = false,
        short? rssi = null, ulong? age = null, string trend = "unknown", ulong revision = 0) => new()
    {
        DeviceId = id,
        NearbyFinder = new()
        {
            Revision = revision, AvailableIdentity = identity, Active = active, Paused = paused,
            Rssi = rssi, Trend = trend, LastHeardAgeMs = age,
        },
    };
}
