using NTPods.WinUI.Ipc;

namespace NTPods.WinUI.Controls;

internal sealed class PlaybackModeRequest
{
    public string? Requested { get; private set; }
    public static string PreferredMode(Snapshot s) => s.PlaybackPreferredMode ?? s.PlaybackMode;
    public string DisplayedMode(Snapshot s) => Requested ?? PreferredMode(s);

    // Keep the active codec's controls in place until the backend switches.
    public string BitrateMode(Snapshot s) => s.PlaybackMode;

    public int PickerIndex(Snapshot s, byte? requestedProfile)
    {
        if (PlaybackReport.DonglePlayback(s) && Requested is null)
            return (requestedProfile ?? s.Dongle.Health.Audio!.RequestedCodec) switch
            {
                0 => 2, 1 => 3, 2 => 0, 3 => 1, _ => -1
            };
        return DisplayedMode(s) switch { "aac" => 0, "aac_eld" => 1, _ => -1 };
    }

    public static bool ProfileIdle(Snapshot s) => !PlaybackReport.DonglePlayback(s) ||
        !s.Dongle.PhoneConnected && DongleHealthPresentation.ProfileIdle(s.Dongle);

    public static bool ShowGameMode(Snapshot s) => s.PlaybackGameMode.HasValue &&
        (!PlaybackReport.DonglePlayback(s) || s.PlaybackGameMode.Value || s.Dongle.Health.Audio?.GameModeSupported == true);

    public static bool GameModeFailed(Snapshot s) => s.Connected && !s.LinkStale && s.PlaybackAvailable && ShowGameMode(s) &&
        (PlaybackReport.DonglePlayback(s) ? s.Dongle.Health.Audio?.GameModeState == "failed" :
            s.PlaybackNativeDriver && s.PlaybackState == "ready" && s.PlaybackGameMode == true &&
            !PlaybackReport.MicrophoneBusy(s) && !string.IsNullOrWhiteSpace(s.PlaybackBufferError));

    public static object? Retry(Snapshot s)
    {
        if (!s.Connected || s.LinkStale || !s.PlaybackAvailable || PlaybackReport.MicrophoneBusy(s)) return null;
        if (!PlaybackReport.DonglePlayback(s))
            return s.PlaybackNativeDriver && s.PlaybackState == "error" ? new RetryPlaybackCmd() : null;
        if (!GameModeFailed(s) || s.Dongle.Health.Audio is not { } audio ||
            !DongleHealthPresentation.CanSetGameMode(s.Dongle, audio.GameModeRequested)) return null;
        return new SetPlaybackGameModeCmd { Enabled = audio.GameModeRequested };
    }

    public SetPlaybackModeCmd? Begin(Snapshot s, string mode)
    {
        if (mode == DisplayedMode(s)) return null;
        Requested = mode;
        return new SetPlaybackModeCmd { Mode = mode };
    }

    public void Update(Snapshot s)
    {
        if (PreferredMode(s) == Requested) Requested = null;
    }

    public void Cancel() => Requested = null;
    public static PlaybackBitrate BitrateFor(Snapshot s, string mode) =>
        mode == "aac_eld" ? s.PlaybackAacEldBitrate : s.PlaybackAacBitrate;
}
