using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

internal static class DongleHealthPresentation
{
    public static bool Attached(DongleState state) => state.Present || state.Ambiguous || state.AvailableDevices.Length > 0;

    public static string ConnectionKey(DongleState state) => state.Error == "selected_missing" ? "Dongle_SelectedMissing" :
        state.PhonePairing ? "Dongle_PhoneWaiting" : state.Connected ? "Dongle_Connected" : "Dongle_NotConnected";

    public static bool HostAutoPause(Snapshot projected) => !projected.Dongle.Health.FirmwareAutoPause;

    public static bool CanPair(DongleState state) => state.Present && !state.Ambiguous &&
        state.Session != 0 && state.Generation != 0 && (state.Capabilities & 1) != 0 &&
        !state.Pending && !Busy(state.Health) && !state.UsbPlayback && !state.MicrophoneActive && !state.PhoneConnected;

    public static bool SamePairingTarget(DongleState previous, ulong? previousEpoch, DongleState current, ulong? epoch) =>
        previousEpoch == epoch && previous.Serial == current.Serial && previous.Session == current.Session &&
        previous.Generation == current.Generation && previous.Selected == current.Selected &&
        previous.PairToken == current.PairToken && previous.PairedDeviceId == current.PairedDeviceId;

    public static bool ProfileIdle(DongleState state) => !state.Streaming && !state.UsbPlayback && !state.MicrophoneActive &&
        state.Health.Audio is { Pending: false, Streaming: false, MicrophoneActive: false, GameModeState: not ("pending" or "restoring") };

    public static bool ReconnectPolicyIdle(DongleState state) => !state.Streaming && !state.UsbPlayback && !state.MicrophoneActive &&
        !state.PhoneConnected && state.Health.Audio is not { Pending: true } and not { Streaming: true }
            and not { MicrophoneActive: true } and not { GameModeState: "pending" or "restoring" };

    public static bool BatteryIsCurrent(DongleState state, int component, ulong elapsedMs = 0) => state.Present && component is >= 0 and < 3 &&
        BatteryPresentation.Present(component switch { 0 => state.Battery.Left, 1 => state.Battery.Right, _ => state.Battery.Case }) is not null &&
        ((state.Capabilities & 64) == 0 || (state.BatteryPresent & (1 << component)) != 0) &&
        state.BatteryAgeMs is { Length: 3 } && state.BatteryAgeMs[component] is uint age &&
        age + elapsedMs < ((state.BatteryCaseSource & (1 << component)) != 0 ? 90_000u : 30_001u);

    public static bool Busy(DongleHealthState health) => health.HearingAidPending || health.TransparencyPending ||
        health.HeadphoneAccommodations?.Pending == true ||
        health.DeviceSettingsPending ||
        health.HardwareDiagnosticsPending || health.HearingMetadataPending || health.LoudSoundReductionPending ||
        HardwareDiagnosticsPresentation.IsRunning(health.HardwareCheck);

    public static bool ShowDongleEq(Snapshot selected) =>
        selected.Connected && !selected.LinkStale && selected.Dongle is { Generation: > 0, PairToken: > 0 } &&
        selected.Eq is { IsValid: true } && DeviceModels.CustomEq(selected);

    public static bool ShowDiagnostics(Snapshot health, bool experimental) => experimental &&
        (DeviceModels.Find(health.Model).HearingAid || HardwareDiagnosticsPresentation.IsRunning(health.HardwareCheck));
    public static bool ShowLoudSoundReduction(Snapshot health, bool dongle) =>
        DeviceModels.Find(health.Model).LoudSoundReduction && (!dongle ||
            health.Connected && !health.LinkStale && health.Dongle is { PairToken: > 0, Generation: > 0 } &&
            (health.Dongle.Capabilities & 0x38) == 0x38 && health.Dongle.Health.LoudSoundReductionAvailable &&
            DeviceModels.Find(health.Model).HearingAid);

    public static bool CanReadDongleReduction(Snapshot health) =>
        ShowLoudSoundReduction(health, true) && !health.Dongle.MicrophoneActive &&
        health.Dongle.Health.Audio?.MicrophoneActive != true && !Busy(health.Dongle.Health);

    public static bool ShowHearingProtection(Snapshot health, bool dongle) =>
        ShowLoudSoundReduction(health, dongle) || dongle && DeviceSettingStatus.Available(health, ControlId.En352Protection);

    public static bool UsesDongle(Snapshot state) => !state.Connected &&
        Attached(state.Dongle);

    private static bool Ready(DongleState d) => d.Present && !d.Ambiguous && !d.Pending && d.Session != 0 &&
        d.Selected && d.Connected && d.ControlsReady;

    // Both native and projected snapshots can contain an attached board.
    // Only the projection for this exact connection can use its last request.
    private static bool CurrentConnection(Snapshot projected) =>
        projected.Connected && !projected.LinkStale && Ready(projected.Dongle) &&
        projected.DeviceId == $"dongle:{projected.Dongle.Session}:{projected.Dongle.Generation}";

    public static bool? RequestedHearingMode(Snapshot projected) =>
        CurrentConnection(projected) ? projected.Dongle.Health.HearingAidRequested : null;

    public static bool CanEditFitting(Snapshot projected) =>
        CurrentConnection(projected) && projected.HearingAidEditable &&
        (projected.HearingAidEnabled.HasValue || RequestedHearingMode(projected).HasValue) &&
        projected.HearingAidEnrolled == true &&
        projected.HearingAidError is null && projected.HearingAidSettings is { IsValid: true };

    public static bool CanSetGainSwipe(Snapshot projected) =>
        CurrentConnection(projected) && projected.HearingAidEnrolled == true &&
        (projected.Dongle.Health.HearingAidRequested ?? projected.HearingAidEnabled) == true &&
        !projected.Dongle.MicrophoneActive && !Busy(projected.Dongle.Health) &&
        DeviceSettingStatus.CanChange(projected, ControlId.GainSwipe);

    public static bool CanSetGameMode(DongleState d, bool enabled) =>
        Ready(d) && (d.Capabilities & 16) != 0 && !d.MicrophoneActive && !Busy(d.Health) &&
        d.Health.Audio is { Pending: false, MicrophoneActive: false } audio && (!enabled || audio.GameModeSupported);

    public static string GameModeHelpKey(DongleAudioState? audio, bool? sending) => audio switch
    {
        null => "Playback_WaitingForAudio",
        _ when sending.HasValue => "DeviceSetting.Pending",
        { GameModeState: "failed" } => audio.GameModeRequested ? "Playback_GameModeOnFailed" : "Playback_GameModeOffFailed",
        { GameModeState: "restoring" } => "Playback_GameModeRestoring",
        { GameModeState: "unsupported" } or { GameModeSupported: false } => "Playback_GameModeUnsupported",
        { GameModeState: "pending" } => "Playback_GameModePending",
        { GameModeState: "unconfirmed" } => "DeviceSetting.Sent",
        { GameModeState: "confirmed" } => "Playback_GameModeActive",
        _ => "Playback_GameModeHelp"
    };

    public static Snapshot Project(Snapshot state)
    {
        if (!UsesDongle(state)) return state;
        var dongle = state.Dongle;
        var health = dongle.Health;
        bool ready = Ready(dongle);
        bool connected = ready && health.Available;
        // Audio has its own freshness deadline, independent of the hearing and settings reads.
        bool audioCapable = ready && (dongle.Capabilities & 16) != 0;
        var playback = audioCapable ? health.Audio : null;
        return new Snapshot {
            Dongle = state.Dongle,
            DeviceId = $"dongle:{dongle.Session}:{dongle.Generation}",
            Connected = connected,
            LinkStale = !connected,
            Model = health.Model,
            Firmware = health.Firmware,
            EarbudsInCase = health.EarbudsInCase,
            DeviceControls = new(health.DeviceControls),
            DeviceControlsRequested = new(health.DeviceControlsRequested),
            DeviceControlsPending = new(health.DeviceControlsPending),
            DeviceSettingsError = health.DeviceSettingsError,
            Eq = connected ? health.Eq : null,
            EqPending = connected ? health.EqPending : null,
            Anc = (byte)(DeviceSettingStatus.CurrentValue(0x0d, health.DeviceControls.GetValueOrDefault((byte)0x0d)) ?? 0),
            AncUnconfirmed = health.AncUnconfirmed,
            ConversationalAwareness = health.DeviceControls.GetValueOrDefault((byte)0x28) == 1,
            ConversationalAwarenessPending = health.DeviceControlsPending.TryGetValue(0x28, out uint ca) ? ca == 1 : null,
            AdaptiveVolume = health.DeviceControls.GetValueOrDefault((byte)0x26) == 1,
            AllowOff = health.DeviceControls.GetValueOrDefault((byte)0x34) == 1,
            AllowOffRequested = health.AllowOffRequested,
            AdaptiveStrengthRequested = health.AdaptiveStrengthRequested,
            AutoPause = state.AutoPause,
            ConversationVolume = state.ConversationVolume,
            PlaybackAvailable = playback is not null,
            PlaybackState = playback?.Pending == true ? "starting" : playback is not null ? "ready" : audioCapable ? "waiting_audio" : "disconnected",
            PlaybackMode = playback?.Codec == 3 ? "aac_eld" : playback?.Codec == 2 ? "aac" : "windows",
            PlaybackPreferredMode = playback?.RequestedCodec == 3 ? "aac_eld" : playback?.RequestedCodec == 2 ? "aac" : "windows",
            PlaybackBitrateKbps = playback is { Bitrate: > 0 } audio ? audio.Bitrate / 1000 : null,
            PlaybackAacBitrate = new PlaybackBitrate { BestEffort = false, Kbps = playback?.RequestedCodec == 2 ? playback.RequestedBitrate / 1000 : 220 },
            PlaybackAacEldBitrate = new PlaybackBitrate { BestEffort = false, Kbps = playback?.RequestedCodec == 3 ? playback.RequestedBitrate / 1000 : 256, Variable = playback?.Variable == true },
            PlaybackGameMode = playback?.GameModeRequested,
            PlaybackError = health.DeviceSettingsError,
            NearbyFinder = health.NearbyFinder,
            MicCaptureActive = dongle.MicrophoneActive,
            MicUplinkActive = dongle.MicrophoneActive,
            MicState = dongle.MicrophoneActive ? "capturing" : "idle",
            HearingAidEnabled = health.HearingAidEnabled,
            Transparency = health.Transparency,
            TransparencyPending = health.TransparencyPending,
            TransparencyError = health.TransparencyError,
            HeadphoneAccommodations = health.HeadphoneAccommodations,
            HearingAidRevision = health.HearingAidRevision,
            HearingAidEnrolled = health.HearingAidEnrolled,
            MediaAssistEnabled = health.MediaAssistEnabled,
            MediaAssistRevision = health.MediaAssistRevision,
            MediaAssistAvailable = health.MediaAssistAvailable && health.HearingAidRequested is null,
            HearingAidSettings = health.HearingAidSettings,
            HearingAidEditable = connected && health.HearingAidEditable && health.HearingAidEnrolled == true &&
                (health.HearingAidEnabled.HasValue || health.HearingAidRequested.HasValue) &&
                health.HearingAidSettings is { IsValid: true },
            HearingAidPending = health.HearingAidPending,
            HearingAidError = health.HearingAidError,
            HardwareDiagnostics = health.HardwareDiagnostics,
            HardwareDiagnosticsPending = health.HardwareDiagnosticsPending,
            HardwareDiagnosticsError = health.HardwareDiagnosticsError,
            LoudSoundReduction = health.LoudSoundReduction,
            LoudSoundReductionPending = health.LoudSoundReductionPending,
            LoudSoundReductionError = health.LoudSoundReductionError,
            HearingMetadata = health.HearingMetadata,
            HearingMetadataPending = health.HearingMetadataPending,
            HearingMetadataError = health.HearingMetadataError,
            HardwareCheck = health.HardwareCheck,
        };
    }

    public static object? Route(Snapshot state, string target, object command)
    {
        var selected = Project(state);
        if (selected.DeviceId != target) return null;
        if (command is SetDeviceControlCmd { Id: ControlId.GainSwipe } swipe &&
            (swipe.DeviceId != target || swipe.Value is not (1 or 2) || !CanSetGainSwipe(selected))) return null;
        if (!UsesDongle(state)) return command is EditDongleFittingCmd or SetDongleEqCmd or DongleLoudSoundReductionCmd ? null : command;
        if (command is SetDongleEqCmd eq &&
            (eq.DeviceId != target || eq.PairToken != state.Dongle.PairToken || !ShowDongleEq(selected) ||
             eq.Expected != selected.Eq || !eq.Requested.IsValid ||
             selected.EqPending is not null || state.Dongle.MicrophoneActive || Busy(state.Dongle.Health))) return null;
        if (command is DongleLoudSoundReductionCmd reduction &&
            (reduction.PairToken != state.Dongle.PairToken || !CanReadDongleReduction(selected) ||
             reduction.On is bool on && (!state.Dongle.Health.LoudSoundReductionWritable ||
                selected.LoudSoundReduction != !on))) return null;
        if (command is SetDeviceControlCmd { Id: ControlId.En352Protection } protection &&
            (protection.DeviceId != target || protection.Value is not (1 or 2) ||
             !DeviceSettingStatus.CanChange(selected, protection.Id) || state.Dongle.MicrophoneActive ||
             Busy(state.Dongle.Health))) return null;
        if (command is EditDongleFittingCmd edit &&
            (!CanEditFitting(selected) || selected.HearingAidPending || !edit.Settings.IsValid ||
             !edit.Expected.SameValues(selected.HearingAidSettings) ||
             edit.ExpectedBoostRequest != state.Dongle.Health.HearingBoostRequested)) return null;
        if (command is SetHearingAidCmd { On: true }) return null;
        if (state.Dongle.Health.HearingAidRequested is not null &&
            command is SetHearingAidCmd or SetMediaAssistCmd or SetTransparencyCmd or SetHeadphoneAccommodationsCmd) return null;
        if (command is SetPlaybackGameModeCmd game)
            return CanSetGameMode(state.Dongle, game.Enabled)
                ? new DongleHealthCmd { Session = state.Dongle.Session, Generation = state.Dongle.Generation, Command = command }
                : null;
        if (!state.Dongle.Present || state.Dongle.Ambiguous || state.Dongle.Session == 0 ||
            !state.Dongle.Selected || (!selected.Connected && command is not (CancelHardwareCheckCmd or GetDonglePerformanceCmd)) || command is not (
            GetHearingAidCmd or SetHearingAidModeCmd or SetMediaAssistCmd or SetHearingAidCmd or EditDongleFittingCmd or
            GetHeadphoneAccommodationsCmd or SetHeadphoneAccommodationsCmd or
            DongleLoudSoundReductionCmd or GetTransparencyCmd or SetTransparencyCmd or
            GetHardwareDiagnosticsCmd or GetHearingMetadataCmd or StartHardwareCheckCmd or CancelHardwareCheckCmd or
            SetDeviceControlCmd or SetAncCmd or SetFeatureCmd or SetControlCmd or RefreshDeviceSettingsCmd or SetDongleEqCmd or
            SetPlaybackModeCmd or SetPlaybackBitrateCmd or SetDongleAudioProfileCmd or GetDonglePerformanceCmd)) return null;
        return new DongleHealthCmd { Session = state.Dongle.Session, Generation = state.Dongle.Generation, Command = command };
    }

    public static Snapshot FinderProject(Snapshot state) => !UsesDongle(state) ? state : new Snapshot {
        DeviceId = state.Dongle is { Present: true, Selected: true, Ambiguous: false, Session: > 0, PairToken: > 0 }
            ? $"dongle-finder:{state.Dongle.Session}:{state.Dongle.PairToken}" : "",
        Dongle = state.Dongle,
        Model = state.Dongle.Health.Model,
        NearbyFinder = state.Dongle.Health.NearbyFinder,
    };
}
