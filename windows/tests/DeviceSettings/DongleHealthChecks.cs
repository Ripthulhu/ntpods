using NTPods.WinUI.Controls;
using NTPods.WinUI.Services;
using NTPods.WinUI.Ipc;

internal static class DongleHealthChecks
{
    public static void Run(Action<bool, string> check)
    {
        var pairing = new DongleState { Present = true, Serial = "BOARD-A", Session = 4, Generation = 3, Capabilities = 1 };
        var unchanged = new DongleState { Present = true, Serial = "BOARD-A", Session = 4, Generation = 3, Capabilities = 1 };
        check(DongleHealthPresentation.CanPair(pairing) && DongleHealthPresentation.SamePairingTarget(pairing, 6, unchanged, 6),
            "An unchanged idle board can finish the open pairing dialog.");
        check(!DongleHealthPresentation.SamePairingTarget(pairing, 6, unchanged, 7),
            "Restarting the daemon while the dialog is open invalidates the consent.");
        unchanged.PairToken = 7;
        check(!DongleHealthPresentation.SamePairingTarget(pairing, 6, unchanged, 6),
            "A different pair on the same board needs its own confirmation.");
        unchanged.PairToken = 0;
        unchanged.Serial = "BOARD-B";
        check(!DongleHealthPresentation.SamePairingTarget(pairing, 6, unchanged, 6),
            "Confirmation cannot follow the picker to a different board.");
        pairing.UsbPlayback = true;
        check(!DongleHealthPresentation.CanPair(pairing), "Playback starting while pairing is open must block replacement.");
        var pause = new Snapshot { Dongle = pairing };
        check(DongleHealthPresentation.HostAutoPause(pause), "Legacy dongles keep their host pause preference.");
        pairing.Health.FirmwareAutoPause = true;
        check(!DongleHealthPresentation.HostAutoPause(pause), "Firmware ear detection must not expose a competing host pause switch.");
        var controlOnly = new DongleState { Present = true, Serial = "BOARD-A", AvailableDevices = [new() { Serial = "BOARD-A" }] };
        check(DongleHealthPresentation.Attached(controlOnly) && !controlOnly.UsbAudioAvailable &&
            DongleHealthPresentation.ConnectionKey(controlOnly) == "Dongle_NotConnected",
            "A control-only dongle is attached even while USB headphones and AirPods are absent.");
        controlOnly.Connected = true;
        check(DongleHealthPresentation.ConnectionKey(controlOnly) == "Dongle_Connected" && !controlOnly.UsbAudioAvailable,
            "AirPods connection does not imply USB audio availability or host output selection.");
        controlOnly.Present = false; controlOnly.Connected = false; controlOnly.Error = "selected_missing";
        check(DongleHealthPresentation.Attached(controlOnly) && DongleHealthPresentation.ConnectionKey(controlOnly) == "Dongle_SelectedMissing",
            "Another attached board keeps the picker visible without impersonating the missing selected board.");
        var idle = new DongleState { Health = new() { Audio = new() } };
        check(DongleHealthPresentation.ProfileIdle(idle), "An idle reported profile permits an explicit profile edit.");
        idle.Streaming = true;
        check(!DongleHealthPresentation.ProfileIdle(idle), "A live stream blocks codec renegotiation independently of Game Mode.");
        idle.Streaming = false; idle.UsbPlayback = true;
        check(!DongleHealthPresentation.ProfileIdle(idle), "USB input blocks a profile change before streaming reports catch up.");
        idle.UsbPlayback = false; idle.Health.Audio = new() { GameModeState = "restoring" };
        check(!DongleHealthPresentation.ProfileIdle(idle), "An unresolved Game Mode restoration blocks profile renegotiation.");
        var observation = new DongleState { Present = true, Capabilities = 64, BatteryPresent = 5, BatteryCaseSource = 7,
            Battery = new Battery { Left = 94, Right = 93, Case = 61 },
            BatteryAgeMs = [89_999, 1000, 90_000] };
        check(DongleHealthPresentation.BatteryIsCurrent(observation, 0) &&
            !DongleHealthPresentation.BatteryIsCurrent(observation, 1) &&
            !DongleHealthPresentation.BatteryIsCurrent(observation, 2),
            "Case readings expire at 90 seconds; an absent bud stays dim even with a recently retained percentage.");
        check(observation.Battery.Right == 93 && observation.BatteryAgeMs[1] == 1000,
            "Presentation retains the original absent-bud percentage and age.");
        observation.Present = false;
        check(!DongleHealthPresentation.BatteryIsCurrent(observation, 0) && observation.Battery.Left == 94,
            "Unplugged boards retain known percentages without presenting their cached observations as live.");
        observation.Present = true;
        observation.Capabilities = observation.BatteryCaseSource = 0;
        observation.BatteryAgeMs = [30_000, 30_001, null];
        check(DongleHealthPresentation.BatteryIsCurrent(observation, 0) &&
            !DongleHealthPresentation.BatteryIsCurrent(observation, 1) &&
            !DongleHealthPresentation.BatteryIsCurrent(observation, 2),
            "Legacy firmware keeps its existing age behavior without assuming new presence flags.");
        var native = new Snapshot { DeviceId = "native", DevName = "Native pair", Serial = "NATIVE-SERIAL", Model = "A2084", Connected = true, HearingAidError = "native error" };
        var board = new DongleState { UsbAudioAvailable = false };
        check(DongleHealthPresentation.ReconnectPolicyIdle(board), "The control-only dongle can change its reconnect preference.");
        board.Health.Audio = new() { Streaming = true };
        check(!DongleHealthPresentation.ReconnectPolicyIdle(board), "Fresh audio activity blocks policy writes even if the status page still shows idle.");
        board.Health.Audio = new() { MicrophoneActive = true };
        check(!DongleHealthPresentation.ReconnectPolicyIdle(board), "A live microphone blocks policy writes before its status flag catches up.");
        board.Health.Audio = null;
        board.UsbPlayback = true;
        check(!DongleHealthPresentation.ReconnectPolicyIdle(board), "A silent open USB output also blocks the flash write.");
        board.UsbPlayback = false;
        board.PhoneConnected = true;
        check(!DongleHealthPresentation.ReconnectPolicyIdle(board), "Phone relay use blocks policy changes.");
        var dongle = native.Dongle;
        dongle.Present = dongle.Selected = dongle.Connected = dongle.ControlsReady = true;
        dongle.Session = ulong.MaxValue;
        dongle.Generation = uint.MaxValue;
        dongle.Health = new DongleHealthState { Available = true, Model = "A3063", Firmware = "9A348", EarbudsInCase = true,
            HearingAidEnabled = true, HearingAidRevision = ulong.MaxValue, HearingAidEnrolled = true,
            HearingAidEditable = true, HearingAidError = "USB error", MediaAssistEnabled = false, MediaAssistRevision = 12 };
        var read = new GetHearingAidCmd();
        check(!DongleHealthPresentation.Busy(dongle.Health), "Idle health controls do not block dongle actions.");
        dongle.Health.TransparencyPending = true;
        check(DongleHealthPresentation.Busy(dongle.Health), "A Custom Transparency transaction blocks competing dongle operations.");
        dongle.Health.TransparencyPending = false;
        dongle.Health.Transparency = new() { LeftEq = new float[8], RightEq = new float[8], LeftAmplification = 0.25f };
        dongle.Health.HearingAidPending = true;
        check(DongleHealthPresentation.Busy(dongle.Health), "A profile transaction blocks competing dongle actions.");
        dongle.Health.HearingAidPending = false;
        dongle.Health.HeadphoneAccommodations = new() { Session = 17, Pending = true };
        check(DongleHealthPresentation.Busy(dongle.Health), "Pending accommodations must block competing dongle operations.");
        dongle.Health.HeadphoneAccommodations = new() { Session = 17, Revision = 4, Phone = true, Media = false, Editable = true };
        dongle.Health.HardwareDiagnosticsPending = true;
        check(DongleHealthPresentation.Busy(dongle.Health), "Reading saved checks blocks competing dongle actions.");
        dongle.Health.HardwareDiagnosticsPending = false;
        dongle.Health.HearingMetadataPending = true;
        check(DongleHealthPresentation.Busy(dongle.Health), "Reading hearing metadata blocks competing dongle actions.");
        dongle.Health.HearingMetadataPending = false;
        dongle.Health.HardwareCheck = new HardwareCheckState { Phase = "waiting_result" };
        check(DongleHealthPresentation.Busy(dongle.Health), "Waiting for fresh self-check results blocks dongle actions.");
        dongle.Health.HardwareCheck = new HardwareCheckState { Phase = "completed" };
        check(!DongleHealthPresentation.Busy(dongle.Health), "A finished self-check releases dongle actions.");
        dongle.Health.HardwareCheck = null;
        check(ReferenceEquals(DongleHealthPresentation.Project(native), native), "A connected native session must not be replaced by USB data.");
        check(ReferenceEquals(DongleHealthPresentation.Route(native, "native", read), read), "Native commands retain their existing path.");
        native.Connected = false;
        var projected = DongleHealthPresentation.Project(native);
        check(projected.DevName == "" && projected.Serial == "" && native.DevName == "Native pair" && native.Serial == "NATIVE-SERIAL",
            "Dongle settings must not inherit another native pair's name or serial when firmware has not reported them.");
        check(projected.Transparency?.LeftAmplification == 0.25f && native.Transparency is null &&
            DongleHealthPresentation.Route(native, projected.DeviceId, new SetTransparencyCmd { Settings = dongle.Health.Transparency }) is
                DongleHealthCmd { Command: SetTransparencyCmd },
            "Custom Transparency uses the selected dongle's confirmed profile and guarded transport without changing native state.");
        check(!DongleHealthPresentation.ShowHearingProtection(projected, true) && DeviceModels.Find(projected.Model).LoudSoundReduction,
            "A model alone cannot expose Hearing Protection over USB.");
        var reductionState = new Snapshot { Dongle = new DongleState {
            Session = ulong.MaxValue, Generation = uint.MaxValue, PairToken = 7,
            Present = true, Selected = true, Connected = true, ControlsReady = true, Capabilities = 0x38,
            Health = new DongleHealthState { Available = true, Model = "A3047", LoudSoundReductionAvailable = true }
        } };
        var usb = reductionState.Dongle;
        string reductionTarget = DongleHealthPresentation.Project(reductionState).DeviceId;
        object? Reduction(bool? on, ulong pair = 7) => DongleHealthPresentation.Route(reductionState, reductionTarget,
            new DongleLoudSoundReductionCmd { PairToken = pair, On = on });
        check(Reduction(null) is DongleHealthCmd { Command: DongleLoudSoundReductionCmd { On: null } } &&
            Reduction(true) is null, "A supported USB pair allows reading before it allows changes.");
        usb.Health.LoudSoundReduction = false;
        check(Reduction(true) is null, "A read-only characteristic cannot authorize a USB change.");
        usb.Health.LoudSoundReductionWritable = true;
        check(Reduction(true) is DongleHealthCmd { Command: DongleLoudSoundReductionCmd { PairToken: 7, On: true } } &&
            Reduction(false) is null && Reduction(true, 8) is null &&
            DongleHealthPresentation.Project(reductionState).LoudSoundReduction == false,
            "An explicit change uses its original pair and leaves the reported value untouched.");
        usb.Health.LoudSoundReductionPending = true;
        check(Reduction(null) is null && Reduction(true) is null, "A pending USB change blocks competing requests.");
        usb.Health.LoudSoundReductionPending = false;
        usb.MicrophoneActive = true;
        check(Reduction(true) is null, "Microphone use blocks USB protection writes.");
        usb.MicrophoneActive = false;
        usb.Capabilities = 0x18;
        check(Reduction(null) is null, "The USB workflow requires lease support.");
        usb.Capabilities = 0x38;
        usb.Health.Model = "A3454";
        check(Reduction(null) is null, "A native-only model must not inherit USB protection.");
        usb.Health.Model = "A3047";
        usb.Generation--;
        check(Reduction(true) is null, "A new generation invalidates a delayed protection gesture.");
        check(DongleHealthPresentation.ShowHearingProtection(new Snapshot { Connected = true, Model = "A3063" }, false),
            "Supported native models keep Hearing Protection reachable.");
        object? Protection(string? target, uint value = 2) => DongleHealthPresentation.Route(native, projected.DeviceId,
            new SetDeviceControlCmd { Id = ControlId.En352Protection, Value = value, DeviceId = target });
        dongle.Health.DeviceControls[ControlId.En352Protection] = 1;
        check(DongleHealthPresentation.ShowHearingProtection(DongleHealthPresentation.Project(native), true) &&
            Protection(projected.DeviceId) is DongleHealthCmd { Command: SetDeviceControlCmd { Id: 0x37, Value: 2 } } &&
            Protection(null) is null && Protection("dongle:1:2") is null && Protection(projected.DeviceId, 3) is null,
            "A live EN 352 report permits a valid change only on its own USB target.");
        dongle.Health.DeviceControls[ControlId.En352Protection] = 0x101;
        check(!DongleHealthPresentation.ShowHearingProtection(DongleHealthPresentation.Project(native), true) &&
            Protection(projected.DeviceId) is null,
            "An unfamiliar EN 352 report cannot enable the USB control.");
        dongle.Health.DeviceControls.Remove(ControlId.En352Protection);
        check(projected.HeadphoneAccommodations == dongle.Health.HeadphoneAccommodations &&
            DongleHealthPresentation.Route(native, projected.DeviceId, new GetHeadphoneAccommodationsCmd { DeviceId = projected.DeviceId }) is
                DongleHealthCmd { Command: GetHeadphoneAccommodationsCmd },
            "Accommodations must use the selected dongle's state and exact guarded transport.");
        check(projected.Connected && projected.DeviceId == $"dongle:{ulong.MaxValue}:{uint.MaxValue}" && projected.Model == "A3063",
            "The USB projection has its own complete target identity and reported model.");
        check(native.DeviceId == "native" && native.HearingAidError == "native error" && projected.HearingAidError == "USB error",
            "USB state and errors never overwrite the native snapshot.");
        check(projected.HearingAidRevision == ulong.MaxValue && projected.MediaAssistRevision == 12 && projected.MediaAssistEnabled == false,
            "Health projection retains independent exact readback revisions.");
        check(projected.DeviceControls.Count == 0 && !projected.PlaybackAvailable && !projected.MicAvailable,
            "USB health must not invent support for other native features.");
        dongle.Health.DeviceControls[0x0d] = 0x0104;
        dongle.Health.DeviceControls[0x24] = 0x00022301;
        dongle.Health.DeviceControls[0x16] = 0x01050501;
        var rawProjected = DongleHealthPresentation.Project(native);
        check(rawProjected.Anc == 0 && rawProjected.DeviceControls[0x0d] == 0x0104 &&
            rawProjected.DeviceControls[0x24] == 0x00022301 && !DeviceSettingStatus.CanEdit(rawProjected, 0x24) &&
            DeviceSettingStatus.DisplayValue(rawProjected, 0x16) == 0x0501,
            "USB projection preserves raw settings without truncating an unfamiliar mode or enabling a legacy call write.");
        dongle.Health.DeviceControls.Clear();
        check(HardwareDiagnosticsPresentation.CanRead(projected, true) && HardwareDiagnosticsPresentation.CanRun(projected, true),
            "Known metadata and case state preserve the existing diagnostic gates.");
        check(DongleHealthPresentation.Route(native, projected.DeviceId, read) is DongleHealthCmd { Session: ulong.MaxValue, Generation: uint.MaxValue, Command: GetHearingAidCmd },
            "USB health commands carry their exact target and typed operation.");
        dongle.Pending = true;
        check(!DongleHealthPresentation.Project(native).Connected && DongleHealthPresentation.Route(native, projected.DeviceId, read) is null,
            "A pending dongle control excludes hearing and diagnostic operations.");
        dongle.Pending = false;
        check(DongleHealthPresentation.Route(native, "native", read) is null &&
            DongleHealthPresentation.Route(native, projected.DeviceId, new ConnectCmd()) is null,
            "A stale target or unrelated command cannot enter the health transport.");
        dongle.MicrophoneActive = true;
        check(!HardwareDiagnosticsPresentation.CanRead(DongleHealthPresentation.Project(native), true), "USB microphone activity blocks diagnostics.");
        dongle.MicrophoneActive = false;
        dongle.Health.HearingMetadataPending = true;
        check(!HardwareDiagnosticsPresentation.CanRead(DongleHealthPresentation.Project(native), true), "USB metadata reads block competing diagnostics.");
        dongle.Health.HearingMetadataPending = false;
        dongle.Health.Model = "unknown";
        check(!HardwareDiagnosticsPresentation.CanRead(DongleHealthPresentation.Project(native), true), "Unknown USB models never inherit Pro diagnostics.");
        dongle.Health.Model = "A3063"; dongle.Health.Firmware = "";
        check(!HardwareDiagnosticsPresentation.CanRun(DongleHealthPresentation.Project(native), true), "Unknown firmware cannot run a sound-producing check.");
        dongle.Health.Firmware = "9A348";
        dongle.Generation = 1;
        check(DongleHealthPresentation.Route(native, projected.DeviceId, read) is null, "A changed Bluetooth generation invalidates queued UI commands.");
        projected = DongleHealthPresentation.Project(native);
        dongle.Session = 1;
        check(DongleHealthPresentation.Route(native, projected.DeviceId, read) is null, "USB replacement invalidates queued UI commands.");
        projected = DongleHealthPresentation.Project(native);
        dongle.Connected = false;
        check(DongleHealthPresentation.Route(native, projected.DeviceId, read) is null &&
            DongleHealthPresentation.Route(native, projected.DeviceId, new CancelHardwareCheckCmd()) is DongleHealthCmd,
            "A closed case blocks new reads but keeps host-wait cancellation available.");
        dongle.Health.Model = "";
        dongle.Health.HardwareCheck = new HardwareCheckState { RequestId = 25, Phase = "waiting_result" };
        projected = DongleHealthPresentation.Project(native);
        check(DongleHealthPresentation.ShowDiagnostics(projected, true) && !DongleHealthPresentation.ShowDiagnostics(projected, false) &&
            !HardwareDiagnosticsPresentation.CanRead(projected, true) && !HardwareDiagnosticsPresentation.CanRun(projected, true),
            "An active check keeps progress visible while identity is refreshed, without enabling a new check or bypassing opt-in.");
        check(DongleHealthPresentation.Route(native, projected.DeviceId,
            new CancelHardwareCheckCmd { DeviceId = projected.DeviceId, RequestId = 25 }) is DongleHealthCmd {
                Session: 1, Generation: 1, Command: CancelHardwareCheckCmd { RequestId: 25, DeviceId: "dongle:1:1" } },
            "Stopping the preserved check uses its original request and current connection target.");
        dongle.Health.HardwareCheck = null;
        check(!DongleHealthPresentation.ShowDiagnostics(DongleHealthPresentation.Project(native), true),
            "An unidentified pair without an active check does not expose diagnostics.");
        dongle.Ambiguous = true;
        check(!DongleHealthPresentation.Project(native).Connected && DongleHealthPresentation.Route(native, projected.DeviceId, new CancelHardwareCheckCmd()) is null,
            "Multiple dongles never authorize a guessed target.");
        dongle.Ambiguous = false; dongle.Present = false;
        check(ReferenceEquals(DongleHealthPresentation.Project(native), native), "USB removal restores the independent native view.");
        dongle.Present = dongle.Selected = dongle.Connected = dongle.ControlsReady = true;
        dongle.Capabilities = 31; dongle.PairToken = ulong.MaxValue;
        dongle.Health.Model = "A3063"; dongle.Health.Available = true;
        dongle.Health.DeviceControls[0x16] = 0x0501;
        dongle.Health.DeviceControlsRequested[0x23] = 2;
        dongle.Health.DeviceControlsPending[0x0d] = 3;
        dongle.Health.Audio = new() { RequestedCodec = 3, Codec = 2, Variable = true, RequestedBitrate = 174000,
            Bitrate = 173600, GameModeRequested = true, GameModeState = "unconfirmed", GameModeSupported = true, PrimingMs = 100 };
        projected = DongleHealthPresentation.Project(native);
        check(projected.DeviceControls[0x16] == 0x0501 && projected.DeviceControlsRequested[0x23] == 2 &&
            projected.DeviceControlsPending[0x0d] == 3 && native.DeviceControls.Count == 0,
            "Dongle reported, chosen and pending controls remain separate from native state.");
        check(projected.PlaybackAvailable && !projected.PlaybackNativeDriver && projected.PlaybackMode == "aac" &&
            projected.PlaybackPreferredMode == "aac_eld" && projected.PlaybackBitrateKbps == 173 && projected.PlaybackGameMode == true,
            "Dongle policy remains distinct from actual codec, peak limit and native driver availability.");
        check(DongleHealthPresentation.Route(native, projected.DeviceId, new SetDongleAudioProfileCmd { Codec = 1 }) is DongleHealthCmd &&
            DongleHealthPresentation.Route(native, projected.DeviceId, new SetDeviceControlCmd { Id = 0x16, Value = 0x0501 }) is DongleHealthCmd,
            "Codec and device controls share the bounded dongle transport.");
        var off = new SetPlaybackGameModeCmd { Enabled = false };
        var on = new SetPlaybackGameModeCmd { Enabled = true };
        dongle.Health.TransparencyPending = true;
        check(!DongleHealthPresentation.CanSetGameMode(dongle, false),
            "Starting a Game Mode request must wait for active settings transactions.");
        dongle.Health.TransparencyPending = false;
        dongle.Health.Available = false;
        var missedMetadata = DongleHealthPresentation.Project(native);
        check(!missedMetadata.Connected && missedMetadata.PlaybackAvailable && missedMetadata.PlaybackGameMode == true &&
            DongleHealthPresentation.Route(native, projected.DeviceId, off) is DongleHealthCmd &&
            DongleHealthPresentation.Route(native, projected.DeviceId, read) is null,
            "A missed metadata read keeps a fresh audio request usable without enabling stale hearing controls.");
        dongle.Health.Audio = null;
        var expiredAudio = DongleHealthPresentation.Project(native);
        check(!expiredAudio.PlaybackAvailable && expiredAudio.PlaybackGameMode is null && expiredAudio.PlaybackState == "waiting_audio" &&
            DongleHealthPresentation.GameModeHelpKey(dongle.Health.Audio, null) == "Playback_WaitingForAudio" &&
            DongleHealthPresentation.Route(native, projected.DeviceId, off) is null,
            "Expired audio cannot leave an old switch active or authorize a write.");
        foreach (bool requested in new[] { true, false })
        {
            dongle.Health.Audio = new() { GameModeRequested = requested, GameModeSupported = true, GameModeState = "failed" };
            var failure = DongleHealthPresentation.Project(native);
            check(failure.PlaybackGameMode == requested &&
                DongleHealthPresentation.GameModeHelpKey(dongle.Health.Audio, null) ==
                    (requested ? "Playback_GameModeOnFailed" : "Playback_GameModeOffFailed") &&
                DongleHealthPresentation.Route(native, projected.DeviceId, requested ? on : off) is DongleHealthCmd,
                "A matching request echo retains the failure direction, and Try again can resend the same setting.");
            dongle.Health.DeviceSettingsPending = true;
            check(DongleHealthPresentation.Route(native, projected.DeviceId, requested ? on : off) is null &&
                DongleHealthPresentation.GameModeHelpKey(dongle.Health.Audio, requested) == "DeviceSetting.Pending",
                "The old failure is superseded while a new attempt is pending and cannot trigger another request.");
            dongle.Health.DeviceSettingsPending = false;
        }
        dongle.Health.Audio = new() { GameModeState = "unsupported", GameModeRequested = true };
        check(DongleHealthPresentation.GameModeHelpKey(dongle.Health.Audio, null) == "Playback_GameModeUnsupported" &&
            DongleHealthPresentation.Route(native, projected.DeviceId, on) is null &&
            DongleHealthPresentation.Route(native, projected.DeviceId, off) is DongleHealthCmd,
            "The unsupported route still allows clearing the requested setting.");
        dongle.Health.Available = true;
        dongle.Health.Audio = new() { GameModeSupported = true, GameModeRequested = true, GameModeState = "confirmed" };
        check(DongleHealthPresentation.GameModeHelpKey(dongle.Health.Audio, null) == "Playback_GameModeActive",
            "Confirmed Game Mode has a distinct active status.");
        dongle.Pending = true;
        check(DongleHealthPresentation.Project(native).PlaybackGameMode is null &&
            DongleHealthPresentation.Route(native, projected.DeviceId, off) is null,
            "A connection change invalidates the last Game Mode report and action.");
        dongle.Pending = false;
        string finderId = DongleHealthPresentation.FinderProject(native).DeviceId;
        dongle.Generation++;
        dongle.Connected = false;
        check(DongleHealthPresentation.FinderProject(native).DeviceId == finderId,
            "An AACP-only reconnect must not cancel the selected pair's finder view.");
        dongle.PairToken--;
        check(DongleHealthPresentation.FinderProject(native).DeviceId != finderId,
            "Changing the selected pair cancels the previous finder identity.");
        RequestedHearingMode(check);
        FittingEdits(check);
        GainSwipe(check);
        StemShortcuts(check);
        Console.WriteLine("Dongle health target and presentation checks passed.");
    }

    private static void RequestedHearingMode(Action<bool, string> check)
    {
        var source = new Snapshot { DeviceId = "native" };
        var d = source.Dongle;
        d.Present = d.Selected = d.Connected = d.ControlsReady = true;
        d.Session = 7;
        d.Generation = 2;
        d.Health = new() { Model = "A3063", Available = true, HearingAidEnrolled = true,
            HearingAidEditable = true, MediaAssistAvailable = true, HearingAidRevision = 8 };
        var mode = new HearingAidRequest("set_hearing_aid_mode");
        mode.Update(false, 7);
        d.Health.HeadphoneAccommodations = new() { Session = 1, Phone = true, Media = false, Editable = true };
        var accommodations = new AccommodationsEditState();
        accommodations.Update(DongleHealthPresentation.Project(source), true);
        accommodations.Enable(false);
        var change = accommodations.Command(1);
        check(change is { Phone: false }, "The current accommodations settings permit a queued change.");
        ulong id = mode.Begin(true);
        check(mode.Complete(new("set_hearing_aid_mode", id, true, "")), "Consume the matching command result.");
        foreach (bool on in new[] { true, false, true })
        {
            d.Health.HearingAidRequested = on;
            var view = DongleHealthPresentation.Project(source);
            mode.Update(view.HearingAidEnabled, view.HearingAidRevision,
                sentMode: DongleHealthPresentation.RequestedHearingMode(view));
            accommodations.Update(view, true);
            check(!accommodations.CanEdit && !accommodations.Dirty && accommodations.Enabled &&
                DongleHealthPresentation.Route(source, view.DeviceId, change!) is null,
                "A silent hearing switch retires queued accommodations edits and blocks stale sends.");
            check(mode.SwitchOn == on && mode.Enabled is null && view.HearingAidEnabled is null &&
                !mode.EnableUnconfirmed && mode.CanDisable == on && mode.CanEnable(true) == !on && !mode.CanEnable(false),
                "A successful switch or shortcut can be reversed without manufacturing a mode report.");
            check(!view.HearingAidEditable && !view.MediaAssistAvailable && !mode.QueueEdit() &&
                DongleHealthPresentation.Route(source, view.DeviceId, new SetHearingAidCmd()) is null &&
                DongleHealthPresentation.Route(source, view.DeviceId, new SetMediaAssistCmd()) is null &&
                DongleHealthPresentation.Route(source, view.DeviceId, new SetTransparencyCmd { Settings = new() }) is null,
                "The last mode request cannot authorize fitting, Media Assist or Custom Transparency edits.");
            check(!DongleHealthPresentation.Busy(d.Health) &&
                DongleHealthPresentation.Route(source, view.DeviceId, new SetHearingAidModeCmd { On = !on }) is
                    DongleHealthCmd { Command: SetHearingAidModeCmd toggle } && toggle.On == !on &&
                DongleHealthPresentation.Route(source, view.DeviceId,
                    new SetFeatureCmd { Feature = Feature.ConversationalAwareness }) is DongleHealthCmd,
                "Hearing Aid and independent controls remain usable after the request finishes.");
        }
        id = mode.Begin(false);
        check(!mode.SwitchOn && mode.Complete(new("set_hearing_aid_mode", id, false, "Lost connection")) &&
            mode.SwitchOn, "A rejected Off returns to the preceding successful On.");
        d.Health.HearingAidEnabled = true;
        mode.Update(true, 9, sentMode: true);
        check(mode.Enabled == true && !mode.QueueEdit(), "A mode report alone cannot authorize an edit while the gate is missing.");
        d.Health.HearingAidRequested = null;
        mode.Update(true, 9);
        accommodations.Update(DongleHealthPresentation.Project(source), true);
        check(accommodations.CanEdit && accommodations.Command(2) is null,
            "A hearing report releases the editor without replaying the old change.");
        check(mode.SentMode is null && mode.SwitchOn && mode.QueueEdit(),
            "The gate can arrive without a second mode revision.");
        d.Health.HearingAidRequested = true;
        var old = DongleHealthPresentation.Project(source);
        d.Generation++;
        source.Connected = true;
        check(DongleHealthPresentation.RequestedHearingMode(old) is null &&
            DongleHealthPresentation.RequestedHearingMode(source) is null,
            "A shortcut cannot leak to a replacement connection or a native session.");
        mode.Reset();
        check(!mode.SwitchOn && mode.SentMode is null, "A session reset clears the requested mode.");
    }

    private static void FittingEdits(Action<bool, string> check)
    {
        var source = new Snapshot();
        var d = source.Dongle;
        d.Selected = d.Present = d.Connected = d.ControlsReady = true;
        d.Session = 7;
        d.Generation = 2;
        var h = d.Health;
        h.Available = h.HearingAidEditable = true;
        h.HearingAidEnrolled = true;
        h.Model = "A3063";
        h.HearingAidSettings = new() { LeftEq = new float[8], RightEq = new float[8] };
        Snapshot View() => DongleHealthPresentation.Project(source);
        var request = new HearingAidRequest("set_hearing_aid_mode");
        var edit = new HearingAidEditState();
        foreach (var (reported, sent) in new (bool?, bool?)[] {
            (false, null), (true, null), (false, true), (true, false), (null, true), (null, false) })
        {
            h.HearingAidEnabled = reported;
            h.HearingAidRequested = sent;
            request.Update(reported, ++h.HearingAidRevision, sentMode: sent);
            var view = View();
            bool editable = DongleHealthPresentation.CanEditFitting(view);
            check(editable && request.QueueEdit(editable) && request.TakeEdit(editable),
                "A verified fitting remains editable when the mode switch is silent.");
            ulong id = request.BeginFitting();
            check(request.SwitchOn == (sent ?? reported) && !request.EnableUnconfirmed &&
                request.Complete(new("set_hearing_aid", id, true, "")) && request.SwitchOn == (sent ?? reported),
                "Fitting writes must leave the mode alone, including a silent Off.");
            check(!view.MediaAssistAvailable, "A fitting cannot authorize Media Assist.");
        }
        edit.Update(View(), true);
        check(edit.EditConversationBoost(true) && edit.Dirty, "Turn Boost on.");
        edit.Begin();
        h.HearingBoostRequested = true;
        edit.Update(View(), true);
        check(edit.Draft?.LeftConversationBoost == true && edit.Draft.RightConversationBoost &&
            edit.Baseline?.LeftConversationBoost == false && !edit.Sending && !edit.Dirty,
            "The completed choice is visible without changing the reported baseline.");
        check(edit.EditTone(0.25f) && edit.Draft!.LeftConversationBoost,
            "Another adjustment must preserve the sent choice.");
        edit.CancelWrite();
        check(edit.Draft!.RightConversationBoost && edit.EditConversationBoost(false) && edit.Dirty &&
            edit.Draft.SameValues(edit.Baseline), "Reversing a silent On must send an explicit Off.");
        var reverse = new EditDongleFittingCmd { RequestId = 8, Expected = edit.Baseline!,
            ExpectedBoostRequest = edit.ExpectedBoostRequest, Settings = edit.Draft! };
        string target = View().DeviceId;
        object? Route() => DongleHealthPresentation.Route(source, target, reverse);
        check(Route() is DongleHealthCmd { Command: EditDongleFittingCmd { ExpectedBoostRequest: true } },
            "A reversal must be sent as a fitting-only command.");
        edit.Begin();
        h.HearingBoostRequested = null;
        edit.Update(View(), true);
        check(!edit.Sending && !edit.Dirty && !edit.Draft!.LeftConversationBoost && Route() is null,
            "Resolved Boost clears the choice and rejects a stale reversal.");
        var savedFitting = h.HearingAidSettings!;
        edit.EditTone(0.25f);
        edit.EditConversationBoost(true);
        var on = edit.Begin()!;
        check(on.SameValues(savedFitting with { LeftConversationBoost = true, RightConversationBoost = true }) &&
            edit.Dirty && edit.Begin() is null, "Send Boost alone and keep the unsent tone behind it.");
        edit.EditConversationBoost(false);
        h.HearingBoostRequested = true;
        edit.Update(View(), true);
        check(edit.ExpectedBoostRequest == true && edit.Begin()!.SameValues(savedFitting) && edit.Dirty,
            "Reverse an unreported Boost without combining it with a tone edit.");
        h.HearingBoostRequested = null;
        edit.Update(View(), true);
        check(edit.Begin()!.SameValues(savedFitting with { LeftTone = 0.25f, RightTone = 0.25f }),
            "Send the retained tone after the reversal.");
        edit.CancelWrite();
        h.HearingBoostRequested = true;
        edit.Update(View(), true);
        edit.EditBalance(0.5f);
        h.HearingBoostRequested = null;
        h.HearingAidSettings = on;
        check(!edit.Update(View(), true) && edit.Dirty && edit.Draft!.RightAmplification == 0.25f &&
            edit.ExpectedBoostRequest is null, "A matching late Boost echo keeps the latest balance edit.");
        h.HearingAidSettings = savedFitting;
        h.HearingBoostRequested = true;
        h.HearingAidSettings = h.HearingAidSettings with { LeftAmplification = 0.5f };
        check(Route() is null, "A stem gain change must invalidate the old fitting.");
        h.HearingAidEnabled = h.HearingAidRequested = null;
        check(!DongleHealthPresentation.CanEditFitting(View()), "A request alone cannot unlock an unknown mode.");
        h.HearingAidEnabled = true;
        h.HearingAidEnrolled = false;
        check(!DongleHealthPresentation.CanEditFitting(View()), "A fitting requires enrollment.");
        h.HearingAidEnrolled = true;
        d.Generation++;
        h.HearingBoostRequested = null;
        edit.Update(View(), true);
        check(edit.ExpectedBoostRequest is null && !edit.Draft!.LeftConversationBoost && Route() is null,
            "No request or draft may survive a connection change.");
    }

    private static void GainSwipe(Action<bool, string> check)
    {
        const byte swipe = ControlId.GainSwipe;
        var source = new Snapshot();
        var d = source.Dongle;
        d.Selected = d.Present = d.Connected = d.ControlsReady = true;
        d.Session = 7;
        d.Generation = 2;
        d.Capabilities = 24;
        var h = d.Health;
        h.Available = true;
        h.HearingAidEnrolled = true;
        h.HearingAidEnabled = true;
        h.DeviceControls[0x25] = 1;
        h.DeviceControls[0x23] = 2;
        Snapshot View() => DongleHealthPresentation.Project(source);
        bool CanChange() => DongleHealthPresentation.CanSetGainSwipe(View());
        foreach (var model in new[] { "A2931", "A3047", "A3063" })
        {
            h.Model = model;
            h.DeviceControls.Remove(swipe);
            check(!CanChange(), "Volume swipe and speed cannot stand in for amplification swipe.");
            h.DeviceControls[swipe] = 0x101;
            check(!CanChange() && DeviceSettingStatus.DisplayValue(View(), swipe) is null,
                "An unfamiliar amplification swipe report stays read-only.");
            h.DeviceControls[swipe] = 2;
            check(CanChange(), "A fitted Pro 2 or Pro 3 can change swipes without editing its hearing profile.");
        }
        var target = View().DeviceId;
        var on = new SetDeviceControlCmd { Id = swipe, DeviceId = target, Value = DeviceSettingStatus.ToggleValue(swipe, true) };
        check(DongleHealthPresentation.Route(source, target, on) is DongleHealthCmd
            { Session: 7, Generation: 2, Command: SetDeviceControlCmd { Id: 0x2F, Value: 1, DeviceId: "dongle:7:2" } } &&
            DeviceSettingStatus.ToggleValue(swipe, false) == 2, "Gain swipe sends its own switch value to the selected pair.");
        check(DongleHealthPresentation.Route(source, target, new SetDeviceControlCmd { Id = swipe, Value = 1 }) is null,
            "An amplification swipe request must name its connection.");
        h.HearingAidEnabled = false;
        check(!CanChange() && DongleHealthPresentation.Route(source, target, on) is null, "Hearing Aid Off blocks swipe changes.");
        h.HearingAidRequested = true;
        h.DeviceControlsRequested[swipe] = 1;
        check(CanChange() && DeviceSettingStatus.DisplayValue(View(), swipe) == 1 &&
            DeviceSettingStatus.Text(View(), swipe) == Localize.Get("DeviceSetting.Sent") &&
            View().DeviceControls[swipe] == 2 && !View().HearingAidEditable,
            "Silent On replies leave swipes reversible without confirming a report or unlocking the fitting.");
        h.DeviceControlsPending[swipe] = 2;
        check(!CanChange() && DeviceSettingStatus.DisplayValue(View(), swipe) == 2,
            "A pending Off previews the choice and blocks another write.");
        h.DeviceControlsPending.Clear();
        check(DeviceSettingStatus.DisplayValue(View(), swipe) == 1, "A rejected Off restores the previous choice.");
        h.DeviceControls[swipe] = 1;
        h.DeviceControlsRequested[swipe] = 2;
        check(CanChange() && DeviceSettingStatus.DisplayValue(View(), swipe) == 2 && View().DeviceControls[0x25] == 1,
            "A silent Off is independent of playback volume swipes.");
        h.DeviceControlsRequested.Clear();
        check(DeviceSettingStatus.DisplayValue(View(), swipe) == 1, "A fresh report supersedes the sent choice.");
        h.HearingAidEnabled = true;
        h.HearingAidRequested = false;
        check(!CanChange(), "A silent Hearing Aid Off blocks amplification swipes despite an older On report.");
        h.HearingAidRequested = null;
        h.HearingAidEnrolled = false;
        check(!CanChange(), "The active pair must have a hearing profile.");
        h.HearingAidEnrolled = true;
        h.Model = "A3056";
        check(!CanChange(), "A stray report cannot enable amplification swipes on AirPods 4.");
        h.Model = "A3063";
        d.MicrophoneActive = true;
        check(!CanChange(), "Microphone use blocks amplification swipe writes.");
        d.MicrophoneActive = false;
        h.DeviceSettingsPending = true;
        check(!CanChange(), "Wait for the current settings request.");
        h.DeviceSettingsPending = false;
        var old = View();
        d.Generation++;
        check(!DongleHealthPresentation.CanSetGainSwipe(old) && DongleHealthPresentation.Route(source, target, on) is null &&
            DongleHealthPresentation.Route(source, View().DeviceId, on) is null,
            "A stale swipe request cannot move to another connection.");
    }

    private static void StemShortcuts(Action<bool, string> check)
    {
        static CompanionPreferences Saved(string? assignment = null) => new()
        {
            DeviceId = "00112233abcd",
            Records = assignment is null ? [] : [new() { Key = "stem_shortcuts", Rev = "0000000000000001",
                Origin = "pc", Value = System.Text.Json.JsonSerializer.SerializeToElement(assignment) }]
        };
        var s = new Snapshot();
        var d = s.Dongle;
        d.Selected = d.Present = d.Connected = d.ControlsReady = true;
        d.PairedDeviceId = "00112233ABCD";
        d.Session = 7;
        d.Capabilities = 0x0200;
        check(d.PreferencePair == "00112233abcd", "Query the selected pair after attaching a dongle.");
        d.Ambiguous = true;
        check(d.PreferencePair is null, "A missing board selection clears the preference target.");
        d.Ambiguous = false;
        d.Health = new() { Model = "A3063", Available = true, HearingAidEnabled = false, HearingAidEnrolled = true };
        d.Health.DeviceControls[Feature.ConversationalAwareness] = 2;
        var edit = new StemShortcutEdit();
        edit.Update(s, Saved(), true);
        check(!edit.Visible && edit.Begin(edit.Toggle) is null, "Legacy firmware cannot assign stem shortcuts.");
        d.Health.StemShortcutsAvailable = true;
        edit.Update(s, Saved(), false);
        check(!edit.Visible && !edit.Enabled, "Stem shortcuts share the experimental opt-in.");
        d.Health.Model = "A2084";
        edit.Update(s, Saved(), true);
        check(!edit.Visible, "Hide shortcuts on models that support neither toggle.");
        d.Health.Model = "A3454";
        edit.Update(s, Saved(), true);
        check(!edit.Visible, "Conversation Awareness on headphones cannot authorize a stem shortcut.");
        d.Health.Model = "A3056";
        edit.Update(s, Saved(), true);
        var rightConversation = StemAssignment.Native.WithSide(false, StemAction.Conversation);
        var leftHearing = StemAssignment.Native.WithSide(true, StemAction.Hearing);
        check(edit.Visible && !edit.SupportsHearing && edit.Toggle == rightConversation &&
            edit.CanChoose(rightConversation) && !edit.CanChoose(leftHearing),
            "A stem-capable model reporting shortcut support can use Conversation Awareness alone.");
        d.Health.Model = "A3063";
        d.Health.HearingAidEnrolled = false;
        edit.Update(s, Saved(), true);
        check(edit.CanChoose(edit.Toggle) && edit.HelpKey(leftHearing) == "HearingAid.SetupRequired" &&
            edit.Begin(leftHearing) is null, "Only assignments using Hearing Aid require enrollment.");
        var shortcut = edit.Begin(edit.Toggle)!.Value;
        check(shortcut.Value == "previous_conversation", "Opting in without a fitting keeps Previous Track on the left.");
        edit.Update(s, new() { DeviceId = "00112233abcd", Error = "unavailable", Records = Saved(shortcut.Value).Records }, true);
        check(edit.Pending is null && !edit.Fail(shortcut.RequestId) && !edit.Enabled && !edit.CanChoose(rightConversation) &&
            edit.CurrentHelpKey == "Stem.PreferencesUnavailable", "Ignore stale assignments after a preference read error.");
        edit.Update(s, Saved(shortcut.Value), true);
        check(edit.Assignment == rightConversation, "Recover the saved shortcut when preferences return.");
        d.Health.HearingAidEnrolled = true;
        edit.Update(s, Saved(shortcut.Value), true);
        check(edit.Assignment == rightConversation, "A new fitting cannot rewrite a saved mapping.");
        edit.Update(s, Saved(), true);
        check(!edit.CanChoose(leftHearing), "Wait for the shared assistance state before assigning Hearing Aid On.");
        d.Health.HearingAidEnabled = true;
        edit.Update(s, Saved(), true);
        check(edit.CanChoose(leftHearing), "A known enabled Hearing Aid still offers its Off shortcut.");
        d.Health.HearingAidEnabled = null;
        foreach (bool on in new[] { true, false })
        {
            d.Health.HearingAidRequested = on;
            edit.Update(s, Saved(), true);
            check(edit.CanChoose(leftHearing) && edit.CanChoose(edit.Toggle),
                "A completed Hearing Aid request keeps both stem assignments available.");
        }
        d.Health.HearingAidRequested = null;
        edit.Update(s, Saved(), true);
        check(!edit.CanChoose(leftHearing) && edit.CanChoose(rightConversation),
            "An unknown hearing mode without a request still needs a report.");
        d.Health.HearingAidEnabled = false;
        d.Health.MediaAssistEnabled = false;
        d.Health.DeviceControls.Clear();
        d.Health.DeviceControlsRequested[Feature.ConversationalAwareness] = 1;
        edit.Update(s, Saved(), true);
        check(!edit.CanChoose(edit.Toggle) && edit.CanChoose(leftHearing),
            "Conversation Awareness requires a live report only when assigned.");
        d.Health.DeviceControls[Feature.ConversationalAwareness] = 2;
        d.Health.DeviceControlsPending[Feature.ConversationalAwareness] = 1;
        edit.Update(s, Saved(), true);
        check(!edit.CanChoose(rightConversation) && edit.CanChoose(leftHearing),
            "Pending Conversation Awareness does not block a Hearing Aid shortcut.");
        d.Health.DeviceControlsPending.Clear();
        d.MicrophoneActive = true;
        edit.Update(s, Saved(), true);
        check(!edit.CanChoose(leftHearing) && !edit.CanChoose(rightConversation), "Wait for microphone use to end.");
        d.MicrophoneActive = false;
        edit.Update(s, Saved(), true);
        check(!edit.Enabled && edit.Assignment == StemAssignment.Native && edit.Begin(StemAssignment.Native) is null,
            "Missing preferences use Previous Track on both sides without saving.");
        check(edit.Begin(edit.Toggle) is { DeviceId: "00112233abcd", Value: "hearing_aid_left" } &&
            edit.Assignment is { Left: StemAction.Hearing, Right: StemAction.Conversation },
            "Opting in assigns Hearing Aid left and Conversation Awareness right.");
        edit.Update(s, Saved(), true);
        check(edit.Enabled && !edit.CanChoose(leftHearing) && !edit.CanChoose(edit.Toggle) && !edit.Fail(0),
            "A stale update or unrelated reply cannot supersede a save.");
        edit.Update(s, Saved("hearing_aid_left"), true);
        var retry = edit.Begin(rightConversation);
        check(retry is { Value: "previous_conversation" } && edit.Fail(retry.Value.RequestId) && edit.Failed &&
            edit.Assignment == StemAssignment.Default, "Roll back a rejected side change.");
        edit.Update(s, Saved("hearing_aid_right"), true);
        check(!edit.Failed && edit.Assignment is { Left: StemAction.Conversation, Right: StemAction.Hearing },
            "A later save report clears the failure and updates both assignments.");

        foreach (var (left, action, value) in new[]
        {
            (false, StemAction.Conversation, "conversation_conversation"),
            (true, StemAction.Previous, "previous_conversation"),
            (true, StemAction.Hearing, "hearing_aid_left"),
            (false, StemAction.Hearing, "hearing_hearing"),
            (true, StemAction.Previous, "previous_hearing"),
            (true, StemAction.Conversation, "hearing_aid_right"),
            (false, StemAction.Previous, "conversation_previous"),
            (true, StemAction.Hearing, "hearing_previous"),
            (true, StemAction.Previous, "native"),
        })
        {
            var next = edit.Assignment.WithSide(left, action);
            check(edit.Begin(next)?.Value == value, $"Change just one side to save {value}.");
            edit.Update(s, Saved(value), true);
            check(edit.Assignment == next && edit.Pending is null && edit.Enabled == (value != "native"),
                $"Confirm {value} and turn off only for two Previous Track assignments.");
        }
        d.Connected = false;
        d.Health = new();
        edit.Update(s, Saved("hearing_aid_right"), false);
        check(edit.Visible && edit.CurrentHelpKey == "Dongle_NotConnected" &&
            !edit.CanChoose(leftHearing) && edit.Begin(edit.Toggle) is { Value: "native" },
            "Saved overrides can be cleared even after losing support.");
        ulong request = edit.Pending!.Value;
        d.PairedDeviceId = "001122334455";
        edit.Update(s, Saved("hearing_aid_right"), true);
        check(!edit.Visible && !edit.Enabled && !edit.Fail(request), "An old pair's assignments and pending reply cannot cross a selection change.");
    }
}
