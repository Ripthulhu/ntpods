using NTPods.WinUI.Ipc;

namespace NTPods.WinUI.Services;

// A fresh report for one radio must not reset the other radio's age.
internal sealed class NearbySignal
{
    private long _receivedAt;
    public NearbyFinderState? Sample { get; private set; }

    public void Update(NearbyFinderState? sample, long now)
    {
        if (sample is not null && Sample is { } current &&
            (sample.Revision < current.Revision ||
             sample.Revision == current.Revision && (current.Revision != 0 || current == sample))) return;
        Sample = sample;
        _receivedAt = now;
    }

    public ulong? Age(long now)
    {
        if (Sample is not { AvailableIdentity: true, LastHeardAgeMs: { } age }) return null;
        ulong elapsed = (ulong)Math.Max(0, now - _receivedAt);
        return ulong.MaxValue - age < elapsed ? ulong.MaxValue : age + elapsed;
    }

    public short? Rssi => Sample is { AvailableIdentity: true, Rssi: >= -126 and <= 20 } ? Sample.Rssi : null;
    public double Signal => Rssi is { } rssi ? Math.Clamp((rssi + 100) / 60.0, 0, 1) * 100 : 0;

    public string LastHeardText(long now) => Age(now) switch
    {
        null => "",
        < 1_000 => Localize.Get("NearbyFinder.JustHeard"),
        < 60_000 and { } age => Localize.Get("NearbyFinder.SecondsAgo", age / 1_000),
        < 3_600_000 and { } age => Localize.Get("NearbyFinder.MinutesAgo", age / 60_000),
        { } age => Localize.Get("NearbyFinder.HoursAgo", age / 3_600_000),
    };
}

internal sealed class NearbyFinderPresentation
{
    private long _startDeadline;
    private long _retryAfter;
    private bool _stoppedByUser;
    private bool _caseEligible;
    private CaseKeepAwakeState? _awake;
    private long _awakeObservedAt;
    private SetCaseKeepAwakeCmd? _edit;
    private long _editDeadline;
    public string DeviceId { get; private set; } = "";
    public NearbySignal Buds { get; } = new();
    public NearbySignal Case { get; } = new();
    public string? Target { get; private set; }
    public bool Starting { get; private set; }
    private bool Matched => _caseEligible && Case.Sample?.AvailableIdentity == true && _awake?.Supported == true;
    public bool ShowAwake => Matched || _awake?.Enabled == true;
    public bool CanEdit => DeviceId.Length > 0 && ShowAwake && _edit is null;
    public bool KeepAwake => _edit?.Enabled ?? (_awake?.Enabled == true);
    public bool SaveFailed { get; private set; }
    public bool ForegroundAwake => Target != null && !Starting && Matched && _awake?.Active == true &&
        Buds.Sample is { Active: true, Paused: false } && Case.Sample is { Active: true, Paused: false };

    // A disconnected pair can still have a validated match without live model metadata.
    public static bool ShowCase(Snapshot snapshot) =>
        snapshot.CaseFinder is { } signal &&
        (string.IsNullOrWhiteSpace(snapshot.Firmware) || snapshot.Firmware == "9B47") &&
        (string.IsNullOrWhiteSpace(snapshot.Model)
            ? signal.AvailableIdentity
            : DeviceModels.Find(snapshot.Model).Family == "airpods_pro_3");

    public bool CanStart(bool daemonReady) => daemonReady && Target is null &&
        !string.IsNullOrEmpty(DeviceId) && Buds.Sample is { AvailableIdentity: true, Active: false };

    // The verified earbud scan is also how the daemon obtains a first case match.
    public bool StartDue(bool foregroundReady, long now) => _caseEligible && _awake != null &&
        !_stoppedByUser && now >= _retryAfter && CanStart(foregroundReady);

    public void Opened() => _stoppedByUser = false;

    public void StartFailed(long now) => _retryAfter = now + 2_000;

    public void Started(long now)
    {
        _stoppedByUser = false;
        _retryAfter = now + 2_000;
        Target = DeviceId;
        Starting = true;
        _startDeadline = now + 5_000;
    }

    public string? Update(Snapshot snapshot, long now)
    {
        string? stop = null;
        if (!string.Equals(DeviceId, snapshot.DeviceId, StringComparison.OrdinalIgnoreCase))
        {
            stop = Stop();
            Reset();
            DeviceId = snapshot.DeviceId;
        }
        Buds.Update(snapshot.NearbyFinder, now);
        Case.Update(snapshot.CaseFinder, now);
        _caseEligible = ShowCase(snapshot);
        UpdateAwake(snapshot.CaseKeepAwake, now);
        // Only the selected pair can acknowledge Start. Case reports are optional.
        if (Buds.Sample?.Active == true) Starting = false;
        else if (!Starting) Stop();
        return stop;
    }

    public void Reset()
    {
        Stop();
        DeviceId = "";
        Buds.Update(null, 0);
        Case.Update(null, 0);
        _retryAfter = 0;
        _stoppedByUser = _caseEligible = false;
        _awake = null;
        _edit = null;
        SaveFailed = false;
    }

    public string? Stop(bool byUser = false)
    {
        if (byUser) _stoppedByUser = true;
        string? target = Target;
        Target = null;
        Starting = false;
        return target;
    }

    public string? ExpireStart(long now) => Starting && now >= _startDeadline ? Stop() : null;

    private void UpdateAwake(CaseKeepAwakeState? state, long now)
    {
        if (state is null)
        {
            _awake = null;
            _edit = null;
            SaveFailed = false;
            return;
        }
        if (_awake is { } previous && state.Revision < previous.Revision) return;
        // A replay can shorten the timer, but only a newer daemon revision can renew it.
        if (_awake is { } current && current.Revision == state.Revision && !(state.RemainingMs < RemainingMs(now)))
        {
            if (current.Active != state.Active) _awake = current with { Active = state.Active };
            return;
        }
        bool newResult = _awake?.RequestId != state.RequestId;
        _awake = state;
        _awakeObservedAt = now;
        if (_edit is { } edit && state.RequestId == edit.RequestId)
        {
            _edit = null;
            SaveFailed = state.SaveFailed || state.Enabled != edit.Enabled;
        }
        else if (_edit is null && (newResult || state.SaveFailed)) SaveFailed = state.SaveFailed;
    }

    public ulong? RemainingMs(long now) => _awake?.RemainingMs is { } left
        ? left - Math.Min(left, (ulong)Math.Max(0, now - _awakeObservedAt)) : null;

    public string AwakeText(long now)
    {
        if (_edit != null) return Localize.Get("DeviceSetting.Pending");
        if (!KeepAwake) return Localize.Get("NearbyFinder.AwakeHint");
        if (RemainingMs(now) is not { } left) return Localize.Get("NearbyFinder.AwaitCase");
        if (left == 0) return Localize.Get("NearbyFinder.NextOpening");
        ulong minutes = (left + 59_999) / 60_000;
        return Localize.Get("NearbyFinder.TimeLeft", minutes / 60, minutes % 60);
    }

    public SetCaseKeepAwakeCmd? BeginEdit(bool enabled, long now)
    {
        if (!CanEdit || KeepAwake == enabled || enabled && !Matched) return null;
        SaveFailed = false;
        _editDeadline = now + 5_000;
        return _edit = new SetCaseKeepAwakeCmd
        {
            DeviceId = DeviceId, Enabled = enabled, RequestId = (ulong)Random.Shared.NextInt64(1, long.MaxValue),
        };
    }

    public void FailEdit()
    {
        _edit = null;
        SaveFailed = true;
    }

    public bool ExpireEdit(long now)
    {
        if (_edit is null || now < _editDeadline) return false;
        FailEdit();
        return true;
    }

    private NearbySignal SignalFor(bool chargingCase) => chargingCase ? Case : Buds;

    public bool Fresh(long now, bool chargingCase = false)
    {
        var signal = SignalFor(chargingCase);
        return Target is not null && !Starting &&
            Buds.Sample is { Active: true, AvailableIdentity: true, Paused: false } &&
            signal.Sample is { Active: true, Paused: false } && signal.Rssi is not null && signal.Age(now) is <= 10_000;
    }

    public string StatusKey(bool daemonReady, long now, bool chargingCase = false)
    {
        if (!daemonReady || Buds.Sample is null) return "NearbyFinder.Unavailable";
        if (!Buds.Sample.AvailableIdentity) return "NearbyFinder.NoIdentity";
        var signal = SignalFor(chargingCase);
        if (chargingCase && signal.Sample?.AvailableIdentity != true) return "NearbyFinder.CaseUnknown";
        if (Starting) return "NearbyFinder.Starting";
        if (Target is null) return Buds.Sample.Active ? "NearbyFinder.Busy" : "NearbyFinder.Ready";
        if (Buds.Sample.Paused || signal.Sample?.Paused == true) return "NearbyFinder.Paused";
        if (!Fresh(now, chargingCase)) return signal.Age(now).HasValue ? "NearbyFinder.NoRecentSignal" : "NearbyFinder.Waiting";
        return signal.Rssi switch
        {
            >= -60 => "NearbyFinder.Strong",
            >= -80 => "NearbyFinder.Moderate",
            _ => "NearbyFinder.Weak",
        };
    }

    public string TrendKey(long now, bool chargingCase = false) => Fresh(now, chargingCase) ? SignalFor(chargingCase).Sample?.Trend switch
    {
        "stronger" => "NearbyFinder.Stronger",
        "weaker" => "NearbyFinder.Weaker",
        "steady" => "NearbyFinder.Steady",
        _ => "",
    } : "";
}
