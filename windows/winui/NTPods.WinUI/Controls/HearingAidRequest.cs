using NTPods.WinUI.Ipc;

namespace NTPods.WinUI.Controls;

internal sealed class HearingAidRequest(string command = "set_hearing_aid")
{
    private ulong _next = (ulong)Random.Shared.NextInt64(1, long.MaxValue);
    private ulong? _reportedRevision;
    private string _pendingCommand = "";
    public ulong? Pending { get; private set; }
    public bool? Enabled { get; private set; }
    public bool? SentMode { get; private set; }
    public bool Requested { get; private set; }
    public bool SwitchOn => Pending is not null ? Requested : SentMode ?? Enabled == true;
    public bool ConfirmedOn => Enabled == true && SentMode is null;
    public bool EditQueued { get; private set; }
    public bool ProfilePending => Pending is not null && _pendingCommand == "set_hearing_aid";
    public bool EnableMayHaveApplied { get; private set; }
    public bool EnableUnconfirmed => SentMode is null && EnableMayHaveApplied && Enabled != true;
    public bool CanDisable => Pending is null && SentMode is bool sent ? sent : Enabled == true || EnableMayHaveApplied;
    public bool CanEnable(bool? enrolled) => enrolled == true &&
        (SentMode is bool sent ? !sent && Pending is null : Enabled is not null && !EnableUnconfirmed);

    public bool Update(bool? enabled, ulong revision, bool verifying = false, bool? sentMode = null)
    {
        if (_reportedRevision is ulong previous && (revision < previous || revision == previous && SentMode == sentMode))
            return false;
        _reportedRevision = revision;
        Enabled = enabled;
        SentMode = sentMode;
        // A silent switch can be reversed, but only a device report can release fitting edits.
        if (enabled == false && sentMode is null && !verifying)
        {
            EnableMayHaveApplied = false;
            if (Requested) Pending = null;
        }
        if (!ConfirmedOn) CancelEdit();
        return !ConfirmedOn && !verifying;
    }

    public static bool RetainWhileRefreshing(Snapshot snapshot, string deviceId,
        HearingAidRequest mode, HearingAidRequest media) =>
        deviceId.Length > 0 && snapshot.DeviceId == deviceId && snapshot.HearingAidPending &&
        (mode.Pending is not null || media.Pending is not null);

    public static bool OtherBusy(Snapshot s) =>
        s.HeadphoneAccommodations?.Pending == true || s.TransparencyPending ||
        s.HardwareDiagnosticsPending || s.HearingMetadataPending || s.LoudSoundReductionPending ||
        s.MicCaptureActive || s.MicUplinkActive || s.MicState is not ("idle" or "unavailable") ||
        HardwareDiagnosticsPresentation.IsRunning(s.HardwareCheck);

    public bool CanSetGainSwipe(Snapshot snapshot) =>
        ConfirmedOn && snapshot.HearingAidRequested is null && Pending is null && !EditQueued && snapshot.DeviceId.Length != 0 &&
        snapshot.HearingAidEnabled == true && snapshot.HearingAidEnrolled == true && !snapshot.HearingAidPending &&
        !snapshot.MicRecording && !snapshot.MicManualActive && !OtherBusy(snapshot) &&
        DeviceSettingStatus.CanChange(snapshot, ControlId.GainSwipe);

    public bool QueueEdit(bool dirty = true)
    {
        EditQueued = dirty && ConfirmedOn && (Pending is null || ProfilePending);
        return EditQueued;
    }
    public void CancelEdit() => EditQueued = false;

    public bool TakeEdit()
    {
        if (Pending is not null) return false;
        bool apply = EditQueued && ConfirmedOn;
        CancelEdit();
        return apply;
    }

    // The dongle envelope carries its own session and generation. Native writes
    // must keep the pair that was displayed when the user made the change.
    public object? BeginMode(string deviceId, bool on, bool routed)
    {
        if (string.IsNullOrWhiteSpace(deviceId)) return null;
        string? target = routed ? null : deviceId;
        return command switch
        {
            "set_hearing_aid_mode" => new SetHearingAidModeCmd { DeviceId = target, RequestId = Begin(on), On = on },
            "set_media_assist" => new SetMediaAssistCmd { DeviceId = target, RequestId = Begin(on), On = on },
            _ => null,
        };
    }

    public SetHearingAidCmd? BeginFitting(string deviceId, HearingAidEditState edit, bool routed, bool applyCurve = false)
    {
        if (!ConfirmedOn || Pending is not null || edit.BeginWrite(deviceId, applyCurve) is not { } settings) return null;
        return new SetHearingAidCmd
        {
            DeviceId = routed ? null : deviceId,
            RequestId = Begin(true, "set_hearing_aid"),
            On = true,
            Expected = edit.Baseline,
            ExpectedBoostRequest = edit.ExpectedBoostRequest,
            Settings = settings,
        };
    }

    public ulong Begin(bool on, string? requestCommand = null)
    {
        CancelEdit();
        _pendingCommand = requestCommand ?? command;
        Requested = on;
        if (on) EnableMayHaveApplied = true;
        return (Pending = ++_next).Value;
    }

    public bool Complete(DaemonEvent.CommandResult result)
    {
        if (result.Command != _pendingCommand || Pending != result.RequestId) return false;
        Pending = null;
        if (result.Ok && !Requested && _pendingCommand is ("set_hearing_aid_mode" or "set_media_assist"))
            EnableMayHaveApplied = false;
        return true;
    }

    public void Cancel() { Pending = null; CancelEdit(); }
    public void Reset() { Cancel(); Enabled = SentMode = null; Requested = EnableMayHaveApplied = false; _reportedRevision = null; }
}
