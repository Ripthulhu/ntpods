using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

internal static class ListeningModePolicy
{
    private static bool Dongle(Snapshot state) => state.DeviceId.StartsWith("dongle:", StringComparison.Ordinal);

    public static bool CanChangeFeature(Snapshot state, byte id) =>
        DeviceSettingStatus.CanChange(state, id) &&
        (!Dongle(state) || !state.Dongle.MicrophoneActive && !DongleHealthPresentation.Busy(state.Dongle.Health));

    public static bool CanContinueGesture(Snapshot state) =>
        state.Connected && !state.LinkStale && (!Dongle(state) || !state.Dongle.MicrophoneActive) &&
        DeviceModels.Listening(state) &&
        state.DeviceControls.TryGetValue(0x0D, out var mode) && ModeSupported(state, mode);

    public static bool ModeSupported(Snapshot state, uint mode) => DeviceModels.Listening(state) &&
        (mode is >= 1 and <= 3 || mode == 4 && DeviceModels.Adaptive(state));

    public static bool CanShowSelection(uint mode, bool allowOff) =>
        mode is >= 1 and <= 4 && (mode != 1 || allowOff);

    public static bool CanTarget(Snapshot state, uint mode) => ModeSupported(state, mode) &&
        (mode != 1 || DeviceSettingStatus.AllowOffEnabled(state) && !state.DeviceControlsPending.ContainsKey(Feature.AllowOff));

    public static bool CanChooseMode(Snapshot state, bool requestOutstanding) =>
        CanContinueGesture(state) && (!Dongle(state) || !DongleHealthPresentation.Busy(state.Dongle.Health)) &&
        !state.DeviceControlsPending.ContainsKey(0x0D) &&
        !state.DeviceControlsPending.ContainsKey(ControlId.AdaptiveNoiseStrength) && !requestOutstanding;

    public static bool StrengthAvailable(Snapshot state) =>
        CanContinueGesture(state) && !state.AncUnconfirmed && state.DeviceControls[0x0D] == 4 &&
        DeviceSettingStatus.Available(state, ControlId.AdaptiveNoiseStrength);

    public static bool CanSetStrength(Snapshot state, bool requestOutstanding) =>
        CanChooseMode(state, requestOutstanding) && StrengthAvailable(state);

    public static bool CanSend(Snapshot state, bool requestOutstanding, byte id, uint value) => id switch
    {
        0x0D => CanChooseMode(state, requestOutstanding) && CanTarget(state, value),
        ControlId.AdaptiveNoiseStrength => CanSetStrength(state, requestOutstanding) && value <= 100,
        _ => false
    };
}
