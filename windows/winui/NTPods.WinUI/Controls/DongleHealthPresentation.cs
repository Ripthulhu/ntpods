using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

internal static class DongleHealthPresentation
{
    public static string ConnectionKey(DongleState state) => state.Error == "selected_missing" ? "Dongle_SelectedMissing" :
        state.PhonePairing ? "Dongle_PhoneWaiting" : state.Connected ? "Dongle_Connected" : "Dongle_NotConnected";

    public static bool ProfileIdle(DongleState state) => !state.Streaming && !state.UsbPlayback && !state.MicrophoneActive &&
        state.Health.Audio is { Pending: false, Streaming: false, MicrophoneActive: false, GameModeState: not ("pending" or "restoring") };

    public static bool CanSetGameMode(DongleState state, bool enabled) =>
        (state.Capabilities & 16) != 0 && !state.MicrophoneActive && !Busy(state.Health) &&
        state.Health.Audio is { Pending: false, MicrophoneActive: false } audio &&
        (audio.GameModeSupported || !enabled && audio.GameModeRequested);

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
        state.Dongle.Attached;

    public static Snapshot Project(Snapshot state)
    {
        if (!UsesDongle(state)) return state;
        var dongle = state.Dongle;
        var health = dongle.Health;
        bool connected = dongle.Present && !dongle.Ambiguous && !dongle.Pending && dongle.Session != 0 &&
            dongle.Selected && dongle.Connected && dongle.ControlsReady && health.Available;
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
            PlaybackAvailable = (dongle.Capabilities & 16) != 0 && health.Audio is not null,
            PlaybackState = health.Audio?.Pending == true ? "starting" : connected ? "ready" : "disconnected",
            PlaybackMode = health.Audio?.Codec == 3 ? "aac_eld" : health.Audio?.Codec == 2 ? "aac" : "windows",
            PlaybackPreferredMode = health.Audio?.RequestedCodec == 3 ? "aac_eld" : health.Audio?.RequestedCodec == 2 ? "aac" : "windows",
            PlaybackBitrateKbps = health.Audio is { Bitrate: > 0 } audio ? audio.Bitrate / 1000 : null,
            PlaybackAacBitrate = new PlaybackBitrate { BestEffort = false, Kbps = health.Audio?.RequestedCodec == 2 ? health.Audio.RequestedBitrate / 1000 : 220 },
            PlaybackAacEldBitrate = new PlaybackBitrate { BestEffort = false, Kbps = health.Audio?.RequestedCodec == 3 ? health.Audio.RequestedBitrate / 1000 : 256, Variable = health.Audio?.Variable == true },
            // A retained request can still be cleared, and its Off receipt must finish the edit.
            PlaybackGameMode = health.Audio?.GameModeRequested,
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
            MediaAssistAvailable = health.MediaAssistAvailable,
            HearingAidSettings = health.HearingAidSettings,
            HearingAidEditable = health.HearingAidEditable,
            HearingAidPending = health.HearingAidPending,
            HearingAidError = health.HearingAidError,
            HardwareDiagnostics = health.HardwareDiagnostics,
            HardwareDiagnosticsPending = health.HardwareDiagnosticsPending,
            HardwareDiagnosticsError = health.HardwareDiagnosticsError,
            LoudSoundReduction = health.LoudSoundReduction,
            LoudSoundReductionWritable = health.LoudSoundReductionWritable,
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
        if (!UsesDongle(state)) return command is SetDongleEqCmd or DongleLoudSoundReductionCmd ? null : command;
        if (command is SetDongleEqCmd eq &&
            (eq.DeviceId != target || eq.PairToken != state.Dongle.PairToken || !ShowDongleEq(selected) ||
             eq.Expected != selected.Eq || !eq.Requested.IsValid ||
             selected.EqPending is not null || state.Dongle.MicrophoneActive || Busy(state.Dongle.Health))) return null;
        if (command is SetDeviceControlCmd { Id: ControlId.GainSwipe }) return null;
        if (command is DongleLoudSoundReductionCmd reduction &&
            (reduction.PairToken != state.Dongle.PairToken || !CanReadDongleReduction(selected) ||
             reduction.On is bool on && (!state.Dongle.Health.LoudSoundReductionWritable ||
                selected.LoudSoundReduction != !on))) return null;
        if (command is SetDeviceControlCmd { Id: ControlId.En352Protection } protection &&
            (protection.DeviceId != target || protection.Value is not (1 or 2) ||
             !DeviceSettingStatus.CanChange(selected, protection.Id) || state.Dongle.MicrophoneActive ||
             Busy(state.Dongle.Health))) return null;
        if (command is SetPlaybackGameModeCmd game && !CanSetGameMode(state.Dongle, game.Enabled)) return null;
        if (!state.Dongle.Present || state.Dongle.Ambiguous || state.Dongle.Session == 0 ||
            !state.Dongle.Selected || (!selected.Connected && command is not (CancelHardwareCheckCmd or GetDonglePerformanceCmd)) || command is not (
            GetHearingAidCmd or SetHearingAidModeCmd or SetMediaAssistCmd or SetHearingAidCmd or
            GetHeadphoneAccommodationsCmd or SetHeadphoneAccommodationsCmd or
            DongleLoudSoundReductionCmd or GetTransparencyCmd or SetTransparencyCmd or
            GetHardwareDiagnosticsCmd or GetHearingMetadataCmd or StartHardwareCheckCmd or CancelHardwareCheckCmd or
            SetDeviceControlCmd or SetAncCmd or SetFeatureCmd or SetControlCmd or RefreshDeviceSettingsCmd or SetDongleEqCmd or
            SetPlaybackModeCmd or SetPlaybackBitrateCmd or SetPlaybackGameModeCmd { TargetMs: null, Adaptive: null } or
            SetDongleAudioProfileCmd or GetDonglePerformanceCmd)) return null;
        return new DongleHealthCmd { Session = state.Dongle.Session, Generation = state.Dongle.Generation, Command = command };
    }

    public static Snapshot FinderProject(Snapshot state) => !UsesDongle(state) ? state : new Snapshot {
        DeviceId = state.Dongle.PairToken == 0 ? "" : $"dongle-finder:{state.Dongle.Session}:{state.Dongle.PairToken}",
        NearbyFinder = state.Dongle.Health.NearbyFinder,
    };
}
