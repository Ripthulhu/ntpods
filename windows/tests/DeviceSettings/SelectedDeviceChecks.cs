using NTPods.WinUI.Controls;
using NTPods.WinUI.Tray;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

internal static class SelectedDeviceChecks
{
    public static void Run(Action<bool, string> check)
    {
        const ulong now = 1_800_000_000_000;
        var native = new Snapshot { Connected = true, AudioOutputReady = true, DeviceId = "112233445566", DevName = "Native pair" };
        check(ReferenceEquals(native, SelectedDevicePresentation.Project(native, now)), "A native connection keeps its own presentation and actions.");
        var dongle = new DongleState {
            Serial = "BOARD-A", Session = 8, Generation = 3, PairToken = 44, PairedDeviceId = "AABBCCDDEEFF",
            Present = true, Selected = true, Connected = true, ControlsReady = true, Capabilities = 65,
            AvailableDevices = [new() { Serial = "BOARD-A" }],
            Battery = new() { Left = 100, Right = 98, Case = 61, LeftCharging = true, CaseCharging = true },
            BatteryAgeMs = [500, 45_000, 100_000], BatteryPresent = 3,
            Health = new() { Available = true, Model = "A3063" },
        };
        native.Dongle = dongle;
        check(ReferenceEquals(native, SelectedDevicePresentation.Project(native, now)) && SelectedDevicePresentation.ConnectCommand(native) is null,
            "An attached dongle does not impersonate the active native pair.");
        native.Connected = false;
        var selected = SelectedDevicePresentation.Project(native, now);
        check(selected.Connected && selected.AudioOutputReady && BatteryPresentation.StatusKey(selected) == "Status_Connected",
            "The header uses the selected dongle's actual AirPods connection.");
        check(selected.DevName == "" && selected.Model == "A3063" && selected.Battery.Left == 100 && selected.Battery.Right == 98 && selected.Battery.Case == 61,
            "The hero uses dongle artwork and independent readings without the other native pair's name or batteries.");
        check(BatteryPresentation.IsLive(selected, BatteryPart.Left) && !BatteryPresentation.IsLive(selected, BatteryPart.Right) &&
            !BatteryPresentation.IsLive(selected, BatteryPart.Case), "Each dongle reading retains its own freshness.");
        check(BatteryPresentation.IsCharging(selected, BatteryPart.Left) && !BatteryPresentation.IsCharging(selected, BatteryPart.Case),
            "A stale or absent case keeps its percentage without a charging bolt.");
        check(selected.BatteryFreshness?.Case.TimestampMs == now - 100_000 && selected.BatteryFreshness.Right.TimestampMs == now - 45_000,
            "Projection preserves original observation ages rather than refreshing cached readings.");
        check(selected.BatteryFreshness?.Case.Present == false && selected.BatteryFreshness.Left.Present == true,
            "Explicit component availability survives the shared hero projection.");
        dongle.Health.DeviceControls[0x0D] = 2;
        var tray = new TrayPresentation(native, now);
        check(tray.Tooltip().StartsWith("Status_Connected · Battery_Charging\n") && tray.Controls.Anc == 2 && tray.Tooltip().Length <= 127 &&
            !tray.Tooltip().Contains("Native pair") && tray.Badge == 98 && tray.Device.DeviceId == selected.DeviceId,
            "The tooltip, badge and battery popup use the selected dongle, even when native Bluetooth is disconnected.");
        check(tray.Device.PreferenceDeviceId == "AABBCCDDEEFF" && tray.Device.PreferenceDeviceId != tray.Device.DeviceId,
            "The popup and cache honor the pair's settings without sharing artwork between boards.");
        check(tray.AncCommand(3) is DongleHealthCmd { Session: 8, Generation: 3, Command: SetAncCmd { Mode: 3 } },
            "Tray noise controls target the current dongle session.");
        dongle.Health.AncUnconfirmed = true;
        var unconfirmed = new TrayPresentation(native, now);
        check(tray.NoiseMode == 2 && unconfirmed.NoiseMode is null && !unconfirmed.Tooltip().Contains("Anc_NoiseCancellation") &&
            unconfirmed.AncCommand(3) is DongleHealthCmd,
            "After a timeout the tray hides the last mode until confirmed and still allows a retry.");
        dongle.Health.AncUnconfirmed = false;
        dongle.OutputVolume = new() { Percent = 40, Muted = false };
        var drag = new Snapshot { VolumeOnly = true };
        drag.Dongle.OutputVolume = new() { Percent = 50, Muted = false };
        check(!tray.NeedsRefresh(drag) && tray.NeedsRefresh(native),
            "A slider-only report can skip island and tray updates. Normal snapshots still refresh.");
        drag.Dongle.OutputVolume = new() { Percent = 50, Muted = true };
        check(tray.NeedsRefresh(drag), "A mute-only change refreshes the tray action.");
        dongle.ControlsReady = false;
        var waiting = new TrayPresentation(native, now);
        check(waiting.Tooltip().StartsWith("Status_Connected · Battery_Charging\n") && waiting.NoiseMode is null &&
            waiting.AncCommand(3) is null, "Pending controls cannot hide live audio or advertise stale modes.");
        dongle.ControlsReady = true;
        dongle.Generation++; dongle.Session++;
        check(tray.AncCommand(3) is null, "A menu from the old control generation cannot change the new one.");
        var shortTip = new TrayPresentation(new Snapshot { Connected = true, AudioOutputReady = true, Anc = 2 }, now);
        check(shortTip.Tooltip().EndsWith("Anc_NoiseCancellation"), "A live control mode is appended when it fits.");
        var lost = new TrayPresentation(new Snapshot(), now);
        var boardOnly = new TrayPresentation(new Snapshot { Dongle = new() { Present = true } }, now);
        check(boardOnly.Tooltip() == "Status_Disconnected\nDongle_Title", "A board with no known model uses the localized dongle name.");
        check(lost.Tooltip() == "Status_Disconnected" && lost.Badge is null && lost.AncCommand(3) is null,
            "A lost daemon session clears the tray status, badge and actions.");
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
        dongle.Present = false;
        selected = SelectedDevicePresentation.Project(native, now);
        check(!selected.AudioOutputReady && !BatteryPresentation.IsLive(selected) && SelectedDevicePresentation.ConnectCommand(native) is null,
            "USB removal makes every cached observation stale and blocks commands.");

        var usb = new Snapshot { Dongle = new() {
            Selected = true, Present = true, Connected = true, ControlsReady = true, Capabilities = 16,
            Session = 1, Generation = 1, Serial = "BOARD-A", PairedDeviceId = "AABBCCDDEEFF", Codec = 3,
            Health = new() { Available = true, Audio = new() { GameModeRequested = true, GameModeState = "confirmed" } }
        } };
        var identity = new DeviceViewIdentity();
        void Present() => identity.Update(SelectedDevicePresentation.Project(usb, now));
        Present();
        usb.Dongle.Generation++;
        usb.Dongle.Health.Model = "A3063";
        Present();
        check(!identity.SwitchedDevice, "Model discovery and control recovery keep the same USB subpage open.");
        usb.Dongle.Serial = "BOARD-B";
        Present();
        check(identity.SwitchedDevice, "A new board retires the old subpage even when the native device ID stays empty.");
        usb.Dongle.PairedDeviceId = "001122334455";
        Present();
        check(identity.SwitchedDevice, "New AirPods on the same board retire the previous pair's navigation.");
        Present();
        check(!identity.SwitchedDevice, "Only the first snapshot of a new pair resets the page.");

        string Playback() => SelectedDevicePresentation.PlaybackSummary(DongleHealthPresentation.Project(usb));
        check(Playback() == "AAC-ELD · Playback_GameMode", "Confirmed Game Mode must keep the active codec visible.");
        usb.Dongle.Health.Audio = new() { GameModeRequested = true, GameModeState = "pending" };
        check(Playback() == "AAC-ELD", "A pending request does not advertise Game Mode as active.");
        usb.Dongle.Connected = false;
        check(Playback() == "", "Disconnect clears the playback summary.");
        usb.Dongle.Connected = true;
        var controls = DongleHealthPresentation.Project(usb);
        check(SelectedDevicePresentation.MicrophoneSummary(controls) == "", "An unreported microphone side is not Automatic.");
        controls.DeviceControls[1] = 1;
        check(SelectedDevicePresentation.MicrophoneSummary(controls) == "DeviceControls.Right", "Microphone Mode shows the reported side.");
        controls.DeviceControlsPending[1] = 2;
        check(SelectedDevicePresentation.MicrophoneSummary(controls) == "DeviceControls.Left", "The row follows the pending microphone selection.");
        controls.DeviceControls[1] = 99;
        check(SelectedDevicePresentation.MicrophoneSummary(controls) == "", "Unknown microphone reports are never guessed.");
    }
}
