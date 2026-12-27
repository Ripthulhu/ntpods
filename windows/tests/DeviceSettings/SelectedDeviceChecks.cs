using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Popup;
using NTPods.WinUI.Services;
using NTPods.WinUI.Tray;

internal static class SelectedDeviceChecks
{
    public static void Run(Action<bool, string> check)
    {
        const ulong now = 1_800_000_000_000;
        var native = new Snapshot { Connected = true, AudioOutputReady = true, DeviceId = "112233445566", DevName = "Native pair",
            Serial = "NATIVE-SERIAL", Firmware = "8A100" };
        check(ReferenceEquals(native, SelectedDevicePresentation.Project(native, now)), "A native connection keeps its own presentation and actions.");
        var dongle = new DongleState {
            Serial = "BOARD-A", Session = 8, Generation = 3, PairToken = 44, PairedDeviceId = "AABBCCDDEEFF",
            Present = true, Selected = true, Connected = true, ControlsReady = true, Capabilities = 65,
            AvailableDevices = [new() { Serial = "BOARD-A" }],
            Battery = new() { Left = 100, Right = 98, Case = 61, LeftCharging = true, CaseCharging = true },
            BatteryAgeMs = [500, 45_000, 100_000], BatteryPresent = 3,
            Health = new() { Available = true, Model = "A3063", Firmware = "9B47" },
        };
        native.Dongle = dongle;
        check(SelectedDevicePresentation.HasNativeTarget(native.DeviceId) &&
            !new[] { "", "000000000000", "ffFFffFFffFF", "11:22:33:44:55:66", "123456789xyz" }
                .Any(SelectedDevicePresentation.HasNativeTarget),
            "Do not offer Connect before pairing or for an address the daemon will reject.");
        check(RenameRequest.Available(native), "A live native link can rename its pair even with an attached board.");
        native.LinkStale = true;
        check(!RenameRequest.Available(native), "A stale control link must disable rename from both the row and menu.");
        native.LinkStale = false;
        CheckObservationTime(check, now);
        CheckTrayAndIsland(check, dongle, now);
        check(ReferenceEquals(native, SelectedDevicePresentation.Project(native, now)) && SelectedDevicePresentation.ConnectCommand(native) is null,
            "An attached dongle does not impersonate the active native pair.");
        native.Connected = false;
        var selected = SelectedDevicePresentation.Project(native, now);
        check(!RenameRequest.Available(native), "A connected dongle does not enable native rename.");
        check(selected.PreferenceDeviceId == dongle.PairedDeviceId && selected.DeviceId != selected.PreferenceDeviceId &&
            native.PreferenceDeviceId == native.DeviceId,
            "The USB battery cache uses the paired device's preference without replacing the native pair's settings.");
        check(selected.Connected && selected.AudioOutputReady && BatteryPresentation.StatusKey(selected) == "Status_Connected",
            "The header uses the selected dongle's actual AirPods connection.");
        check(selected.DevName == "" && selected.Model == "A3063" && selected.Battery.Left == 100 && selected.Battery.Right == 98 && selected.Battery.Case == 61,
            "The hero uses dongle artwork and independent readings without the other native pair's name or batteries.");
        check(selected.Firmware == "9B47" && string.IsNullOrEmpty(selected.Serial),
            "Dongle device information cannot expose the inactive native pair's serial or firmware.");
        native.Connected = true;
        var restored = SelectedDevicePresentation.Project(native, now);
        check(restored.DeviceId != selected.DeviceId && restored.Serial == "NATIVE-SERIAL" && restored.Firmware == "8A100",
            "Returning to the connected native route restores its identity and metadata.");
        native.Connected = false;
        check(BatteryPresentation.IsLive(selected, BatteryPart.Left) && !BatteryPresentation.IsLive(selected, BatteryPart.Right) &&
            !BatteryPresentation.IsLive(selected, BatteryPart.Case), "Each dongle reading retains its own freshness.");
        check(BatteryPresentation.IsCharging(selected, BatteryPart.Left) && !BatteryPresentation.IsCharging(selected, BatteryPart.Case),
            "A stale or absent case keeps its percentage without a charging bolt.");
        check(selected.BatteryFreshness?.Case.TimestampMs == now - 100_000 && selected.BatteryFreshness.Right.TimestampMs == now - 45_000,
            "Projection preserves original observation ages rather than refreshing cached readings.");
        check(selected.BatteryFreshness?.Case.Present == false && selected.BatteryFreshness.Left.Present == true,
            "Explicit component availability survives the shared hero projection.");
        dongle.Generation++; dongle.Session++;
        check(SelectedDevicePresentation.Project(native, now).DeviceId == selected.DeviceId,
            "Control reconnects retain artwork for the same selected board and AirPods pair.");
        dongle.Serial = "BOARD-B";
        check(SelectedDevicePresentation.Project(native, now).DeviceId != selected.DeviceId, "A replacement board cannot inherit the selected pair's cached presentation.");
        dongle.Serial = "BOARD-A"; dongle.PairedDeviceId = "001122334455";
        check(SelectedDevicePresentation.Project(native, now).DeviceId != selected.DeviceId, "Changing the paired AirPods invalidates the presentation identity.");
        dongle.PairedDeviceId = "112233445566";
        check(SelectedDevicePresentation.Project(native, now).DevName == "Native pair", "A saved native name is reused only for the exact dongle pair.");
        check(SelectedDevicePresentation.ConnectCommand(native) is { Session: 9, Generation: 4, Opcode: 1 },
            "An explicit header Connect carries the current selected dongle session and generation.");
        dongle.Pending = true;
        check(SelectedDevicePresentation.SupportsDongleConnect(dongle), "Keep a supported Connect action visible while busy.");
        check(SelectedDevicePresentation.ConnectCommand(native) is null, "Pending dongle work cannot be superseded by header Connect.");
        dongle.Pending = false; dongle.Health.TransparencyPending = true;
        check(SelectedDevicePresentation.ConnectCommand(native) is null, "Connect respects the existing settings workflow guard.");
        dongle.Health.TransparencyPending = false; dongle.Ambiguous = true;
        check(!SelectedDevicePresentation.SupportsDongleConnect(dongle), "Hide Connect until a single board is selected.");
        var ambiguous = SelectedDevicePresentation.Project(native, now);
        check(!ambiguous.Connected && !ambiguous.AudioOutputReady && ambiguous.Battery.Left is null && ambiguous.Model == "" && ambiguous.DevName == "" &&
            SelectedDevicePresentation.ConnectCommand(native) is null, "An ambiguous board selection exposes neither another pair nor a Connect action.");
        dongle.Ambiguous = false; dongle.Connected = false;
        selected = SelectedDevicePresentation.Project(native, now);
        check(!selected.AudioOutputReady && selected.Battery.Case == 61 && selected.BatteryFreshness?.Case.TimestampMs == now - 100_000,
            "Disconnecting preserves the known case reading and its age without claiming an audio route.");
        var nearby = new TrayPresentation(native, now);
        check(nearby.Native is null && !nearby.Device.AudioOutputReady && BatteryPresentation.IsLive(nearby.Device),
            "A nearby dongle report cannot offer a native Island Connect target.");
        dongle.Present = false;
        selected = SelectedDevicePresentation.Project(native, now);
        check(!selected.AudioOutputReady && !BatteryPresentation.IsLive(selected) && SelectedDevicePresentation.ConnectCommand(native) is null,
            "USB removal makes every cached observation stale and blocks commands.");
    }

    private static void CheckObservationTime(Action<bool, string> check, ulong now)
    {
        var source = new Snapshot { Dongle = new() {
            Present = true, Selected = true, Connected = true, ControlsReady = true, Session = 1, Generation = 1,
            Capabilities = 64, BatteryPresent = 3, BatteryCaseSource = 2,
            Battery = new() { Left = 52, Right = 63, Case = 72, LeftCharging = true, RightCharging = true },
            BatteryAgeMs = [29_901, 89_900, 89_900], BatteryAgeAsOfMs = now,
        }};
        var before = new TrayPresentation(source, now + 99).Device;
        var after = new TrayPresentation(source, now + 100).Device;
        check(before.BatteryFreshness!.Case.TimestampMs == now - 89_900 &&
            after.BatteryFreshness!.Case.TimestampMs == before.BatteryFreshness.Case.TimestampMs &&
            !IslandBatteryPresentation.IsCurrentForDisplay(after, BatteryPart.Case, DateTimeOffset.FromUnixTimeMilliseconds((long)now + 100)),
            "Replaying an identical USB report cannot extend the missing case's display deadline.");
        check(BatteryPresentation.IsCharging(before, BatteryPart.Left) && BatteryPresentation.IsCharging(before, BatteryPart.Right) &&
            !after.BatteryLive && !BatteryPresentation.IsCharging(after) &&
            BatteryPresentation.CurrentForDisplay(after, BatteryPart.Left) && !BatteryPresentation.CurrentForDisplay(after, BatteryPart.Right),
            "Only the present, connected bud keeps its percentage current after charging and proximity expire.");
        source.Dongle.ControlsReady = false;
        check(new TrayPresentation(source, now + 100).Badge is null, "A retired control channel cannot keep old readings current.");
        source.Dongle.ControlsReady = true;
        foreach (ulong invalid in new[] { 0UL, 100UL, now + 1, ulong.MaxValue })
        {
            source.Dongle.BatteryAgeAsOfMs = invalid;
            var stale = new TrayPresentation(source, now).Device;
            check(!BatteryPresentation.HasCurrentReading(stale) && stale.BatteryFreshness!.Left.TimestampMs is null &&
                stale.BatteryFreshness.Case.TimestampMs is null && stale.Battery.Case == 72,
                "An impossible timestamp retains cached percentages without granting freshness.");
        }
    }

    private static void CheckTrayAndIsland(Action<bool, string> check, DongleState dongle, ulong now)
    {
        var source = new Snapshot {
            DeviceId = "112233445566", DevName = "Inactive pair", Model = "A2565", Anc = 2,
            Battery = new() { Left = 20 }, BatterySource = "aap", Dongle = dongle,
        };
        var tray = new TrayPresentation(source, now);
        var island = tray.Device;
        string tip = tray.Tooltip();
        check(tray.Name == DeviceModels.Find(dongle.Health.Model).Name && tray.Badge == 98 &&
            tip.Contains("100%") && !tip.Contains("20%") && !tip.Contains(source.DevName),
            "The tray badge, name and tooltip follow the connected dongle instead of a cached native pair.");
        check(island.DeviceId == SelectedDevicePresentation.Project(source, now).DeviceId &&
            BatteryPresentation.Reading(island, BatteryPart.Left) == 100 &&
            island.BatteryFreshness?.Right.TimestampMs == now - 45_000,
            "Show batteries reuses the selected pair and its original observation times.");
        var presence = new IslandPresence();
        check(presence.Update(island) && !presence.Update(island) && tray.PreferenceDeviceId == dongle.PairedDeviceId,
            "An automatic Island announces the selected dongle once and uses that pair's popup preference.");
        check(tray.Native is null && tray.NoiseMode is null && source.Battery.Left == 20,
            "The dongle display cannot supply a native command target or inherit the other pair's mode.");

        source.Connected = source.AudioOutputReady = source.BatteryLive = true;
        tray = new TrayPresentation(source, now);
        check(ReferenceEquals(tray.Native, source) && ReferenceEquals(tray.Device, source) &&
            tray.NoiseMode == 2 && tray.Badge == 20 && presence.Update(tray.Device),
            "Reconnecting the native pair restores its tray controls, readings and Island identity.");
    }
}
