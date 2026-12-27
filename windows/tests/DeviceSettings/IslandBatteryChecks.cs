using NTPods.WinUI.Ipc;
using NTPods.WinUI.Popup;
using NTPods.WinUI.Services;
using NTPods.WinUI.Tray;

internal static class IslandBatteryChecks
{
    public static void Run(Action<bool, string> check)
    {
        CheckObservationTime(check);
        const ulong seen = 1_792_000_000_000;
        DateTimeOffset At(ulong age) => DateTimeOffset.FromUnixTimeMilliseconds((long)(seen + age));
        Snapshot Case() => new()
        {
            DeviceId = "001122334455", BatterySource = "aap", BatteryLive = true,
            BatteryTimestampMs = seen + 80_000,
            Battery = new Battery { Case = 90, CaseCharging = true },
            BatteryFreshness = new BatteryFreshness
            {
                Case = new BatteryObservation { TimestampMs = seen, Live = false, Present = false },
            },
        };
        var state = Case();
        foreach (ulong age in new ulong[] { 0, 89_999 })
            check(IslandBatteryPresentation.IsCurrentForDisplay(state, BatteryPart.Case, At(age)) &&
                IslandBatteryPresentation.CaseGraceExpiresAt(state, At(age)) == At(90_000),
                "A recently absent case stays current until its original timestamp plus 90 seconds.");
        check(!IslandBatteryPresentation.IsCurrentForDisplay(state, BatteryPart.Case, At(90_000)) &&
            IslandBatteryPresentation.CaseGraceExpiresAt(state, At(90_000)) is null,
            "The display grace expires exactly at 90,000 ms, independently of newer bud reports.");
        check(!BatteryPresentation.IsLive(state, BatteryPart.Case) && !BatteryPresentation.IsCharging(state, BatteryPart.Case),
            "Displaying a recent case never changes its transport freshness or charging state.");
        check(state.BatteryFreshness!.Case.TimestampMs == seen && !state.BatteryFreshness.Case.Live &&
            state.BatteryFreshness.Case.Present == false && state.Battery.CaseCharging,
            "Presentation must not rewrite the observation, presence or charging input.");

        state.Connected = true;
        check(IslandBatteryPresentation.FreshnessText(state, BatteryPart.Case, At(1)) == "",
            "The recent case does not show a stale label beside connected buds.");
        check(IslandBatteryPresentation.FreshnessText(state, BatteryPart.Case, At(90_000)) ==
            BatteryPresentation.FreshnessText(state, BatteryPart.Case),
            "An expired case uses its original per-case last-seen text.");
        state.Connected = false;
        check(IslandBatteryPresentation.FreshnessText(state, BatteryPart.Case, At(1)) == "Battery.LiveHelp" &&
            IslandBatteryPresentation.AgeText(state, BatteryPart.Case, At(1)) == "",
            "A recent nearby case uses nearby help without a shared stale line.");
        string caseAge = IslandBatteryPresentation.AgeText(state, BatteryPart.Case, At(90_000));
        check(caseAge == "Battery.AgeMinutes 1" &&
            IslandBatteryPresentation.SharedFreshnessText("", "", caseAge) == "" &&
            IslandBatteryPresentation.SharedFreshnessText(caseAge, caseAge, "") == "" &&
            IslandBatteryPresentation.SharedFreshnessText(caseAge, caseAge, caseAge) == "Battery.LastSeen " + caseAge,
            "Only three matching cached ages get a single last-seen line.");
        check(IslandBatteryPresentation.AgeText(state, BatteryPart.Case, At(3_600_000)) == "Battery.AgeHours 1" &&
            IslandBatteryPresentation.AgeText(state, BatteryPart.Case, At(86_400_000)) == "Battery.AgeDays 1",
            "The island uses short elapsed times for old readings.");

        foreach (string source in new[] { "aap", "ble", "ble_case" })
        {
            state = Case(); state.BatterySource = source;
            check(IslandBatteryPresentation.IsCurrentForDisplay(state, BatteryPart.Case, At(1)),
                "Both known battery sources can retain a recent case percentage.");
            state.BatteryLive = false;
            check(!IslandBatteryPresentation.IsCurrentForDisplay(state, BatteryPart.Case, At(1)),
                "Display grace cannot revive a source marked non-live.");
        }
        foreach (string source in new[] { "", "unknown" })
        {
            state = Case(); state.Connected = true; state.BatterySource = source;
            check(!IslandBatteryPresentation.IsCurrentForDisplay(state, BatteryPart.Case, At(1)),
                "Unknown and legacy source metadata cannot authorize absent-case grace.");
        }
        foreach (ulong? stamp in new ulong?[] { null, 0, seen + 2, ulong.MaxValue, 253_402_300_800_000 })
        {
            state = Case(); state.BatteryFreshness!.Case.TimestampMs = stamp;
            check(!IslandBatteryPresentation.IsCurrentForDisplay(state, BatteryPart.Case, At(1)) &&
                IslandBatteryPresentation.CaseGraceExpiresAt(state, At(1)) is null,
                "Missing, zero, future and out-of-range case times never gain display freshness.");
        }
        state = Case(); state.Battery.Case = 0;
        check(IslandBatteryPresentation.IsCurrentForDisplay(state, BatteryPart.Case, At(1)),
            "A reported zero percent is a valid case reading.");
        foreach (byte? level in new byte?[] { null, 101, 255 })
        {
            state.Battery.Case = level;
            check(!IslandBatteryPresentation.IsCurrentForDisplay(state, BatteryPart.Case, At(1)),
                "Missing or invalid case percentages never gain display freshness.");
        }
        foreach (bool? present in new bool?[] { null, true })
        {
            state = Case(); state.BatteryFreshness!.Case.Present = present;
            check(!IslandBatteryPresentation.IsCurrentForDisplay(state, BatteryPart.Case, At(1)),
                "Grace covers explicit case absence, not an old or unknown presence report.");
        }
        state = Case(); state.BatteryFreshness!.Case.Live = true;
        check(IslandBatteryPresentation.IsCurrentForDisplay(state, BatteryPart.Case, At(1)) &&
            !BatteryPresentation.IsCharging(state, BatteryPart.Case),
            "A contradictory live flag cannot turn an absent case into a charging case.");
        state.BatteryFreshness.Case.Present = true;
        check(IslandBatteryPresentation.IsCurrentForDisplay(state, BatteryPart.Case, At(1)) &&
            BatteryPresentation.IsCharging(state, BatteryPart.Case) &&
            IslandBatteryPresentation.CaseGraceExpiresAt(state, At(1)) is null,
            "An actual live case keeps the existing charging behavior without a grace deadline.");

        state = Case(); state.DeviceId = "";
        check(!IslandBatteryPresentation.IsCurrentForDisplay(state, BatteryPart.Case, At(1)),
            "A snapshot without a selected device cannot retain an absent case as current.");
        state = new Snapshot { DeviceId = "aabbccddeeff", BatterySource = "aap", BatteryLive = true };
        check(!IslandBatteryPresentation.IsCurrentForDisplay(state, BatteryPart.Case, At(1)),
            "A new pair cannot inherit a case value or observation from another snapshot.");
        state = Case(); state.BatteryFreshness = null;
        check(IslandBatteryPresentation.IsCurrentForDisplay(state, BatteryPart.Case, At(1)) ==
            BatteryPresentation.IsLive(state, BatteryPart.Case) &&
            IslandBatteryPresentation.CaseGraceExpiresAt(state, At(1)) is null,
            "Legacy snapshots keep their existing live behavior without adding grace.");
        foreach (var part in new[] { BatteryPart.Left, BatteryPart.Right, BatteryPart.Headphone })
        {
            state = Case();
            state.Battery.Left = state.Battery.Right = state.Battery.Headphone = 90;
            state.BatteryFreshness!.Left = state.BatteryFreshness.Right = state.BatteryFreshness.Headphone =
                new BatteryObservation { TimestampMs = seen, Live = false, Present = false };
            check(!IslandBatteryPresentation.IsCurrentForDisplay(state, part, At(1)) &&
                IslandBatteryPresentation.FreshnessText(state, part, At(1)) == BatteryPresentation.FreshnessText(state, part),
                "Bud and headphone readings remain strict even while the case has display grace.");
        }
        var report = new Snapshot();
        var d = report.Dongle;
        d.Selected = d.Present = d.Connected = d.ControlsReady = true;
        d.PairedDeviceId = "001122334455";
        d.Session = 1; d.Generation = 5; d.Capabilities = 4095;
        d.BatteryPresent = 3; d.Battery.Left = 63; d.Battery.Right = 61;
        d.Battery.LeftCharging = true;
        TrayPresentation Read(uint elapsed) {
            d.BatteryAgeMs = [elapsed, elapsed, elapsed];
            return new TrayPresentation(report, seen + elapsed);
        }
        foreach (uint elapsed in new uint[] { 30_001, 90_000, 181_007, 3_600_000 }) {
            var tray = Read(elapsed);
            var s = tray.Device;
            check(tray.Badge == 61 && !tray.Tooltip().Contains("Battery.LastKnown") &&
                IslandBatteryPresentation.IsCurrentForDisplay(s, BatteryPart.Left, At(elapsed)) &&
                IslandBatteryPresentation.IsCurrentForDisplay(s, BatteryPart.Right, At(elapsed)) &&
                IslandBatteryPresentation.AgeText(s, BatteryPart.Right, At(elapsed)) == "" &&
                IslandBatteryPresentation.AgeText(s, BatteryPart.Case, At(elapsed)) == "" &&
                BatteryPresentation.FreshnessText(s) == "" && s.Battery.Case is null,
                "Unchanged AACP levels stay current across the page, island and tray while the case is unknown.");
            check(!BatteryPresentation.IsLive(s) && !BatteryPresentation.IsCharging(s, BatteryPart.Left) &&
                s.BatteryFreshness!.Left.TimestampMs == seen,
                "The display exception never renews transport age, charging or nearby presence.");
        }
        d.BatteryPresent = 1;
        var oneBud = Read(181_007);
        check(oneBud.Badge == 63 && IslandBatteryPresentation.AgeText(oneBud.Device, BatteryPart.Right, At(181_007)) ==
            "Battery.AgeMinutes 3", "An absent bud keeps its own old level and age, outside the badge.");
        d.BatteryPresent = 3; d.BatteryCaseSource = 3;
        check(Read(90_000).Badge is null, "BLE cannot inherit the connected display exception.");
        d.BatteryCaseSource = 0; d.ControlsReady = false;
        check(Read(181_007).Badge is null, "A retired control channel cannot keep old readings current.");
        d.ControlsReady = true; d.Connected = false;
        var disconnected = Read(181_007);
        check(disconnected.Badge is null && !new IslandPresence().Update(disconnected.Device),
            "A disconnected pair with old readings cannot trigger a nearby island.");
        d.Connected = true; d.Capabilities = 1;
        check(Read(181_007).Badge is null, "Older boards without presence evidence stay age limited.");
        Console.WriteLine("Island case grace, connected battery display and cached ages passed.");
    }

    private static void CheckObservationTime(Action<bool, string> check)
    {
        const ulong observed = 1_800_000_000_000;
        var changes = new SnapshotChanges();
        Snapshot Report(ulong asOf, int volume)
        {
            string line = $$"""
                {"event":"state","dongle":{"serial":"TEST","selected":true,"session":3,"present":true,
                "connected":true,"controls_ready":true,"usb_audio_available":true,"generation":1,"pair_token":4,
                "capabilities":64,"battery_present":3,"battery_case_source":2,
                "battery":{"left":52,"left_charging":true,"right":63,"right_charging":true,"case":72},
                "battery_age_ms":[29901,89900,89900],"battery_age_as_of_ms":{{asOf}},
                "output_volume":{"percent":{{volume}},"muted":false} } }
                """;
            return ((DaemonEvent.State)Wire.ParseEvent(line, changes)!).Snapshot;
        }
        var first = Report(observed, 40);
        var repeat = Report(observed, 40);
        var before = new TrayPresentation(first, observed + 99).Device;
        var after = new TrayPresentation(repeat, observed + 100).Device;
        check(before.BatteryFreshness!.Case.TimestampMs == observed - 89_900 &&
            after.BatteryFreshness!.Case.TimestampMs == before.BatteryFreshness.Case.TimestampMs &&
            IslandBatteryPresentation.CaseGraceExpiresAt(before, DateTimeOffset.FromUnixTimeMilliseconds((long)observed + 99))
                == DateTimeOffset.FromUnixTimeMilliseconds((long)observed + 100) &&
            !IslandBatteryPresentation.IsCurrentForDisplay(after, BatteryPart.Case, DateTimeOffset.FromUnixTimeMilliseconds((long)observed + 100)),
            "Replaying an identical HID observation cannot extend the absent case's display deadline.");
        check(BatteryPresentation.IsCharging(before, BatteryPart.Left) && BatteryPresentation.IsCharging(before, BatteryPart.Right) &&
            !after.BatteryLive && !BatteryPresentation.IsCharging(after) &&
            BatteryPresentation.CurrentForDisplay(after, BatteryPart.Left) && !BatteryPresentation.CurrentForDisplay(after, BatteryPart.Right),
            "Elapsed time expires AACP after 30,000 ms and case reports at 90,000 ms while preserving the connected bud level.");
        check(Report(observed, 41).VolumeOnly && !Report(observed + 1, 42).VolumeOnly,
            "A slider update skips the full refresh only while the HID observation time remains unchanged.");
        foreach (ulong invalid in new[] { 0UL, 100UL, observed + 1, ulong.MaxValue })
        {
            var stale = new TrayPresentation(Report(invalid, 42), observed).Device;
            check(!stale.BatteryLive && stale.BatteryFreshness!.Left.TimestampMs is null &&
                stale.BatteryFreshness.Case.TimestampMs is null && stale.Battery.Case == 72,
                "An impossible timestamp retains cached percentages without granting freshness.");
        }
        first.Dongle.BatteryAgeAsOfMs = null;
        var legacy = new TrayPresentation(first, observed + 100).Device;
        check(legacy.BatteryLive && legacy.BatteryFreshness!.Case.TimestampMs == observed + 100 - 89_900,
            "Older daemons without a measurement time still use receipt-relative ages.");
    }
}
