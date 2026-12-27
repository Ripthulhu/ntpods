using System;
using NTPods.WinUI.Ipc;

namespace NTPods.WinUI.Controls;

internal readonly record struct PlaybackReport(string? Codec, decimal? Kbps, bool Variable, decimal? DelayMs)
{
    public static bool DonglePlayback(Snapshot s) => s.DeviceId.StartsWith("dongle:", StringComparison.Ordinal) &&
        s.PlaybackAvailable && s.Dongle.Health.Audio is not null;

    public static bool MicrophoneBusy(Snapshot s) => s.MicCaptureActive || s.MicUplinkActive ||
        s.MicState is "starting" or "capturing" or "stopping" or "recovering";

    public static PlaybackReport From(Snapshot s)
    {
        if (!s.Connected || s.LinkStale || !s.PlaybackAvailable || s.PlaybackState != "ready" || MicrophoneBusy(s))
            return default;

        // A native snapshot can include an attached dongle. Only its own projection
        // may use the board's rate and delay, and only while it is streaming.
        if (DonglePlayback(s))
        {
            if (s.Dongle.Health.Audio is not { Pending: false, Streaming: true, MicrophoneActive: false } audio)
                return default;
            string? codec = audio.Codec switch { 1 => "SBC", 2 => "AAC", 3 => "AAC-ELD", _ => null };
            decimal? kbps = audio.Bitrate > 0 ? audio.Bitrate / 1000m : null;
            return codec is null ? default : new(codec, kbps, audio.Codec == 3 && audio.Variable, Delay(audio.ReportedDelayTenthsMs));
        }

        if (!s.PlaybackNativeDriver || !s.AudioOutputReady || s.PlaybackMode is not ("aac" or "aac_eld"))
            return default;
        return new(s.PlaybackMode == "aac_eld" ? "AAC-ELD" : "AAC", s.PlaybackBitrateKbps,
            PlaybackModeRequest.BitrateFor(s, s.PlaybackMode).Variable,
            s.PlaybackDelayReporting ? Delay(s.PlaybackDelayTenthsMs) : null);
    }

    // Neither the saved Game Mode target nor the active buffer request is a delay report.
    private static decimal? Delay(ushort? tenths) => tenths is > 0 and < ushort.MaxValue ? tenths.Value / 10m : null;
}
