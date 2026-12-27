namespace NTPods.WinUI.Controls;

internal enum SpatialActivity { Playback, Calibration, Comparison }

internal sealed class SpatialTrackingStatus(SpatialActivity activity = SpatialActivity.Playback)
{
    internal SpatialActivity Activity { get; } = activity;
    private bool _started, _waitingForMotion;
    private string? _missingProfile;
    internal string? PlaybackKey => _waitingForMotion ? "Room_Recovering" :
        _started ? _missingProfile ?? "Spatial_Playing" : null;
    internal string? SavedKey { get; private set; }
    internal bool CanCancelSetup => Activity != SpatialActivity.Playback && !Saving && SavedKey is null;

    // The renderer shuffles A/B/C for every comparison.
    private readonly HashSet<int> _previewed = [];
    private int? _preview;
    internal bool ProfileReady { get; private set; }
    private bool Saving { get; set; }
    internal bool CanSave(int index) => ProfileReady && _previewed.Contains(index);

    internal string? ChooseProfile(int index, bool save)
    {
        if (!ProfileReady || index is < 0 or > 2 || save && !CanSave(index)) return null;
        ProfileReady = false;
        Saving = save;
        if (!save) _preview = index;
        char option = (char)('a' + index);
        return save ? $"save {option}" : option.ToString();
    }

    internal string? ReadProfile(string line)
    {
        if (Activity != SpatialActivity.Comparison) return null;
        if (Saving)
        {
            if (line == "PROFILE_SAVED") SavedKey = "Spatial_ProfileSaved";
            return null;
        }
        if (line == "PROFILE_PLAYING" && _preview.HasValue) return "Spatial_ProfilePlaying";
        if (line != "PROFILE_READY") return null;
        if (_preview is int index) _previewed.Add(index);
        _preview = null;
        ProfileReady = true;
        return "Spatial_ProfileReady";
    }

    internal bool ReadPlayback(string line)
    {
        if (Activity != SpatialActivity.Playback) return false;
        switch (line)
        {
            case "SPATIAL_READY": _started = true; break;
            case "SPATIAL_MOTION_WAIT":
                _waitingForMotion = true;
                _missingProfile = null;
                break;
            case "SPATIAL_MOTION_READY": _waitingForMotion = false; break;
            case "CAL_STATUS_LEFT_MISSING": _missingProfile = "Spatial_CalibrateLeft"; break;
            case "CAL_STATUS_RIGHT_MISSING": _missingProfile = "Spatial_CalibrateRight"; break;
            case "CAL_STATUS_PENDING" or "CAL_STATUS_LEFT_READY" or "CAL_STATUS_RIGHT_READY":
                _missingProfile = null;
                break;
            default: return false;
        }
        return true;
    }

    internal void ReadSaved(string line)
    {
        if (Activity != SpatialActivity.Calibration) return;
        switch (line)
        {
            case "CAL_SAVED_LEFT": SavedKey = "Spatial_CalibratedLeft"; break;
            case "CAL_SAVED_RIGHT": SavedKey = "Spatial_CalibratedRight"; break;
            case "CAL_SAVED": SavedKey ??= "Spatial_Calibrated"; break;
        }
    }
}
