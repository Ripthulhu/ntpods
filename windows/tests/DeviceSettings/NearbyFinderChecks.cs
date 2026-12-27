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
        check(view.ExpireStart(5_009) is null && view.ExpireStart(5_010) == first && view.ExpireStart(5_011) is null,
            "A timed-out Start must return its target for Stop exactly once.");
        view.Started(6_000);
        check(view.Update(State(second), 6_001) == first && view.Target is null,
            "Changing pairs must stop the previous target without transferring ownership.");
        view.Update(State(first), 7_000);
        view.Started(7_001);
        view.Update(State(first, active: true, rssi: -55, age: 100, trend: "stronger"), 7_002);
        check(!view.Starting && view.Target == first && view.StatusKey(true, 7_002) == "NearbyFinder.Strong" &&
            view.TrendKey(7_002) == "NearbyFinder.Stronger", "An acknowledged verified sample may show signal guidance.");
        check(view.Buds.Age(7_902) == 1_000 && view.Buds.LastHeardText(7_902) == "NearbyFinder.SecondsAgo 1",
            "Last-heard age must advance monotonically between snapshots.");
        check(view.Buds.Age(7_000) == 100, "A backwards timer must not invent a newer observation.");
        check(view.Fresh(16_902) && !view.Fresh(16_903) && view.TrendKey(16_903) == "" && view.Buds.Rssi == -55,
            "After ten seconds, guidance must dim while retaining the last known signal.");
        check(view.StatusKey(true, 67_002) == "NearbyFinder.NoRecentSignal" &&
            view.Buds.LastHeardText(67_002) == "NearbyFinder.MinutesAgo 1",
            "A quiet closed case must retain its real age without a lost-device claim.");
        view.Update(State(first, active: true, paused: true, rssi: -55, age: 0, trend: "stronger"), 70_000);
        check(view.StatusKey(true, 70_000) == "NearbyFinder.Paused" && !view.Fresh(70_000) && view.TrendKey(70_000) == "",
            "Microphone pauses must not leave live guidance on screen.");
        view.Update(State(first, active: true, rssi: 127, age: 0, trend: "weaker"), 80_000);
        check(view.Buds.Rssi is null && view.Buds.Signal == 0 && view.TrendKey(80_000) == "",
            "Unavailable RSSI values must not appear as maximum signal strength.");
        view.Update(State(first, active: true, rssi: -127, age: 0), 80_001);
        check(view.Buds.Rssi is null && !view.Fresh(80_001),
            "Windows' synthetic out-of-range RSSI must not count as a fresh signal.");
        view.Update(State(first, active: true, rssi: -126, age: 0), 80_002);
        check(view.Buds.Rssi == -126 && view.Fresh(80_002), "The lowest valid RSSI remains usable.");
        view.Update(State(first, active: true, rssi: -90, age: ulong.MaxValue, trend: "future"), 90_000);
        check(view.Buds.Age(100_000) == ulong.MaxValue && view.TrendKey(100_000) == "",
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
        check(view.Buds.Rssi == -55 && view.Buds.Age(110_003) == 101,
            "An older revision must not replace signal data or reset its age.");
        view.Update(State(first, active: true, revision: 3), 110_004);
        check(view.Target == first && view.StatusKey(true, 110_004) != "NearbyFinder.Busy" &&
            view.ExpireStart(120_000) is null,
            "A later active snapshot must remain locally owned after an older inactive report.");
        check(view.Stop() == first && view.Target is null,
            "The retained session must still stop explicitly with its original device ID.");
        view.Update(State(first, revision: 2), 110_005);
        check(!view.CanStart(true), "Explicit Stop must retain the daemon's revision watermark.");
        view.Started(110_006);
        view.Update(State(first, active: true, revision: 4), 110_007);
        view.Update(State(first, revision: 5), 110_008);
        check(view.Target is null && view.CanStart(true), "A newer inactive state must release local ownership.");
        view.Reset();
        view.Update(State(first, revision: 1), 110_009);
        check(view.CanStart(true), "The same pair must accept lower revisions after the daemon connection resets.");
        view.Started(110_010);
        check(view.Update(State(second), 110_011) == first && view.CanStart(true),
            "Changing pairs must accept its state even with a lower revision.");
        view.Update(State(""), 120_000);
        check(!view.CanStart(true), "An empty selection cannot start a search.");
        CaseAvailability(check, first);
        IndependentCaseSignal(check, first, second);
        ForegroundAndKeepAwake(check, first, second);
        Console.WriteLine("Nearby finder presentation and ownership checks passed.");
    }

    private static void ForegroundAndKeepAwake(Action<bool, string> check, string first, string second)
    {
        var view = new NearbyFinderPresentation();
        var pair = State(first);
        pair.Model = "A3063";
        pair.Firmware = "9B47";
        pair.CaseFinder = new();
        view.Update(pair, 0);
        check(!view.StartDue(true, 0) && !view.ShowAwake, "Older daemons retain explicit search.");
        pair.CaseKeepAwake = new();
        pair.NearbyFinder = new();
        view.Update(pair, 0);
        check(!view.StartDue(true, 0), "Opening Find cannot start a scan without a verified bud identity.");
        pair.NearbyFinder = new() { AvailableIdentity = true };
        pair.Firmware = "9A348";
        view.Update(pair, 0);
        check(!view.StartDue(true, 0), "Unsupported case firmware retains explicit earbud search.");
        pair.Firmware = "9B47";
        view.Update(pair, 1);
        check(!view.StartDue(false, 1) && view.StartDue(true, 1) && view.BeginEdit(true, 1) is null,
            "Only foreground Find can start the verified bud scan to identify a case.");
        view.StartFailed(2);
        check(!view.StartDue(true, 2_001) && view.StartDue(true, 2_002), "Start retries must be rate limited.");
        view.Started(2_002);
        check(!view.StartDue(true, 2_003) && view.Stop(byUser: true) == first && !view.StartDue(true, 10_000),
            "A manual Stop must survive timer ticks and focus changes.");
        view.Opened();
        check(view.StartDue(true, 10_000), "Reopening Find allows another search.");
        view.Started(10_000);
        pair.NearbyFinder = new() { Active = true, AvailableIdentity = true };
        pair.CaseKeepAwake = new() { Revision = 1, Supported = true, Active = true };
        view.Update(pair, 10_001);
        check(!view.ShowAwake && !view.ForegroundAwake && view.BeginEdit(true, 10_001) is null,
            "Support alone cannot establish a case match.");
        pair.CaseFinder = new() { AvailableIdentity = true, Active = true };
        view.Update(pair, 10_002);
        check(view.ForegroundAwake && view.CanEdit && !view.KeepAwake,
            "Foreground activity alone never opts a user into background checks.");
        pair.CaseKeepAwake = pair.CaseKeepAwake with { Active = false };
        view.Update(pair, 10_002);
        check(!view.ForegroundAwake, "An expired activity report clears the foreground hint independently of the preference.");
        var command = view.BeginEdit(true, 10_003)!;
        check(command.DeviceId == first && command.Enabled && command.RequestId != 0 &&
            view.KeepAwake && !view.CanEdit && view.BeginEdit(false, 10_004) is null,
            "An edit belongs to one pair and blocks duplicate requests.");
        view.Update(pair, 10_005);
        check(!view.CanEdit && view.KeepAwake, "An older snapshot cannot complete a pending edit.");
        pair.CaseKeepAwake = new() { Revision = 2, Supported = true, Enabled = true, RequestId = command.RequestId };
        view.Update(pair, 10_006);
        check(view.CanEdit && view.AwakeText(10_006) == "NearbyFinder.AwaitCase" && view.Stop() == first &&
            !view.ForegroundAwake && view.KeepAwake, "Leaving Find must preserve the separate saved preference.");
        pair.CaseKeepAwake = pair.CaseKeepAwake with { Revision = 3, RemainingMs = 60_001 };
        view.Update(pair, 10_007);
        check(view.AwakeText(10_007) == "NearbyFinder.TimeLeft 0 2", "A partial minute rounds up.");
        view.Update(pair, 20_007);
        check(view.RemainingMs(20_007) == 50_001 && view.AwakeText(70_008) == "NearbyFinder.NextOpening",
            "Replaying an unchanged countdown cannot extend the 24-hour window.");
        pair.CaseKeepAwake = pair.CaseKeepAwake with { Revision = 4, RemainingMs = 86_400_000 };
        view.Update(pair, 70_009);
        check(view.AwakeText(70_009) == "NearbyFinder.TimeLeft 24 0",
            "A verified renewal can start another 24-hour window.");
        pair.CaseKeepAwake = new() { Revision = 3 };
        view.Update(pair, 70_010);
        check(view.KeepAwake && view.RemainingMs(70_010) == 86_399_999,
            "An older revision cannot disable a newer timer.");
        pair.CaseFinder = new();
        pair.CaseKeepAwake = new() { Revision = 5, Enabled = true };
        view.Update(pair, 70_011);
        var disable = view.BeginEdit(false, 70_012)!;
        check(!disable.Enabled && view.ShowAwake, "A saved preference can still be disabled after losing the case match.");
        pair.CaseKeepAwake = pair.CaseKeepAwake with { Revision = 6, SaveFailed = true, RequestId = disable.RequestId };
        view.Update(pair, 70_013);
        check(view.SaveFailed && view.KeepAwake && view.CanEdit, "A failed save restores the confirmed setting.");
        view.BeginEdit(false, 70_014);
        check(!view.ExpireEdit(75_013) && view.ExpireEdit(75_014) && view.KeepAwake && view.SaveFailed,
            "An unanswered request must time out without changing the saved preference.");
        view.BeginEdit(false, 75_015);
        view.Update(State(second), 75_016);
        check(!view.ShowAwake && !view.SaveFailed && !view.ExpireEdit(90_000) && view.RemainingMs(90_000) is null,
            "The next pair cannot inherit the first case's timer, preference or pending edit.");
    }

    private static void CaseAvailability(Action<bool, string> check, string id)
    {
        var pair = State(id);
        pair.Model = "A3063";
        pair.Firmware = "9B47";
        check(!NearbyFinderPresentation.ShowCase(pair), "The daemon must report support for case search.");
        pair.CaseFinder = new();
        check(NearbyFinderPresentation.ShowCase(pair), "A compatible pair can show case identification instructions.");
        pair.Firmware = "9A348";
        check(!NearbyFinderPresentation.ShowCase(pair), "Unsupported firmware cannot identify a case.");
        pair.Firmware = "";
        pair.Model = "A3047";
        check(!NearbyFinderPresentation.ShowCase(pair), "Other models cannot identify the Pro 3 case.");
        pair.Model = "";
        check(!NearbyFinderPresentation.ShowCase(pair), "Missing model metadata alone cannot offer case identification.");
        pair.CaseFinder = new() { AvailableIdentity = true };
        check(NearbyFinderPresentation.ShowCase(pair), "Disconnected earbuds must not hide a matched case.");
    }

    private static void IndependentCaseSignal(Action<bool, string> check, string first, string second)
    {
        var view = new NearbyFinderPresentation();
        var pair = State(first, identity: false);
        pair.CaseFinder = new() { AvailableIdentity = true };
        view.Update(pair, 0);
        check(!view.CanStart(true), "Case metadata alone must not enable an earbud scan.");
        view.Update(State(first), 1);
        view.Started(2);
        pair = State(first, revision: 1);
        pair.CaseFinder = new()
        {
            AvailableIdentity = true, Active = true, Revision = 8,
            Rssi = -85, LastHeardAgeMs = 100, Trend = "weaker",
        };
        view.Update(pair, 3);
        check(view.Starting && !view.Fresh(3, true), "A case report cannot acknowledge the selected pair's Start.");
        pair.NearbyFinder = State(first, active: true, revision: 2, rssi: -54, age: 0).NearbyFinder;
        view.Update(pair, 4);
        check(view.StatusKey(true, 4) == "NearbyFinder.Strong" && view.StatusKey(true, 4, true) == "NearbyFinder.Weak" &&
            view.TrendKey(4, true) == "NearbyFinder.Weaker", "The case and buds need separate strength and trend readings.");
        pair.NearbyFinder = State(first, active: true, revision: 3, rssi: -58, age: 0).NearbyFinder;
        view.Update(pair, 10_000);
        check(view.Fresh(10_000) && !view.Fresh(10_000, true) && view.Case.Age(10_000) == 10_097 &&
            view.TrendKey(10_000, true) == "", "Repeated case snapshots must not revive stale guidance.");
        pair.NearbyFinder = State(first, revision: 1).NearbyFinder;
        pair.CaseFinder = pair.CaseFinder with { Revision = 9, Rssi = -61, LastHeardAgeMs = 0 };
        view.Update(pair, 10_001);
        check(view.Fresh(10_001, true) && view.Buds.Rssi == -58 && view.Target == first,
            "A delayed earbud revision must not discard a newer case reading or end the search.");
        pair.NearbyFinder = State(first, active: true, paused: true, revision: 4).NearbyFinder;
        pair.CaseFinder = pair.CaseFinder with { Revision = 7, Rssi = -45 };
        view.Update(pair, 10_002);
        check(!view.Fresh(10_002, true) && view.Case.Rssi == -61 && view.StatusKey(true, 10_002, true) == "NearbyFinder.Paused",
            "A paused scan stops live guidance and a delayed case update cannot replace its latest signal.");
        check(view.Update(State(second), 10_003) == first && view.Case.Age(10_003) is null && view.Case.Rssi is null,
            "A new pair must never inherit the previous case or its age.");
        var unknown = State(second);
        unknown.CaseFinder = new();
        view.Update(unknown, 10_004);
        check(view.StatusKey(true, 10_004, true) == "NearbyFinder.CaseUnknown" && view.CanStart(true),
            "Missing case identity leaves earbud search available.");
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
