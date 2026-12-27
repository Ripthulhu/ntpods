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
    public bool SwitchOn => Pending is not null && !_fittingOnly ? Requested : SentMode ?? Enabled == true;
    private bool _fittingOnly;
    public bool EditQueued { get; private set; }
    public bool ProfilePending => Pending is not null && _pendingCommand == "set_hearing_aid";
    public bool EnableMayHaveApplied { get; private set; }
    public bool EnableUnconfirmed => SentMode is null && EnableMayHaveApplied && Enabled != true;
    public bool CanDisable => Pending is null && SentMode is bool sent ? sent : Enabled == true || EnableMayHaveApplied;
    public bool CanEnable(bool? enrolled) => enrolled == true &&
        (SentMode is bool sent ? !sent && Pending is null : Enabled is not null && !EnableUnconfirmed);

    public bool Update(bool? enabled, ulong revision, bool verifying = false, bool? sentMode = null)
    {
        // A second successful shortcut can change only the requested value.
        if (_reportedRevision is ulong previous && (revision < previous || revision == previous && sentMode == SentMode))
            return false;
        _reportedRevision = revision;
        SentMode = sentMode;
        Enabled = enabled;
        if (enabled == false && !verifying) EnableMayHaveApplied = false;
        if (enabled != true || sentMode is not null)
        {
            CancelEdit();
            if (enabled == false && Requested && !verifying && !_fittingOnly) Pending = null;
        }
        return (enabled != true || sentMode is not null) && !verifying;
    }

    public static bool RetainWhileRefreshing(Snapshot snapshot, string deviceId,
        HearingAidRequest mode, HearingAidRequest media) =>
        deviceId.Length > 0 && snapshot.DeviceId == deviceId && snapshot.HearingAidPending &&
        (mode.Pending is not null || media.Pending is not null);

    public bool QueueEdit(bool fittingOnly = false, bool dirty = true)
    {
        EditQueued = dirty && (fittingOnly ? Enabled.HasValue || SentMode.HasValue : Enabled == true && SentMode is null) &&
            (Pending is null || ProfilePending);
        return EditQueued;
    }
    public void CancelEdit() => EditQueued = false;

    public bool TakeEdit(bool fittingOnly = false)
    {
        if (Pending is not null) return false;
        bool apply = EditQueued && (fittingOnly ? Enabled.HasValue || SentMode.HasValue : Enabled == true && SentMode is null);
        CancelEdit();
        return apply;
    }

    public ulong BeginFitting()
    {
        CancelEdit();
        _pendingCommand = "set_hearing_aid";
        _fittingOnly = true;
        return (Pending = ++_next).Value;
    }

    public ulong Begin(bool on, string? requestCommand = null)
    {
        CancelEdit();
        _fittingOnly = false;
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
