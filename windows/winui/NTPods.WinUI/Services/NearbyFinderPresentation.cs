using NTPods.WinUI.Ipc;

namespace NTPods.WinUI.Services;

// Each radio report has its own identity, revision and clock. A fresh earbud report
// must never refresh an old case reading, even when both arrive in one snapshot.
internal sealed class NearbySignal(ulong maxAgeMs)
{
    private NearbyFinderState? _sample;
    private long _receivedAt;

    public bool Available => _sample?.AvailableIdentity == true;
    public bool Active => _sample is { AvailableIdentity: true, Active: true };
    public bool Paused => _sample is { AvailableIdentity: true, Paused: true };
    public ulong Revision => _sample?.Revision ?? 0;

    public void Update(NearbyFinderState? sample, long now)
    {
        if (_sample != null && sample != null && (sample.Revision < _sample.Revision ||
            sample.Revision == _sample.Revision && (sample.Revision > 0 || sample == _sample))) return;
        _sample = sample;
        _receivedAt = now;
    }

    public ulong? Age(long now)
    {
        if (!Available || _sample?.LastHeardAgeMs is not { } age) return null;
        ulong elapsed = (ulong)Math.Max(0, now - _receivedAt);
        return ulong.MaxValue - age < elapsed ? ulong.MaxValue : age + elapsed;
    }

    public short? Reading(long now) => Active && !Paused && Age(now) <= maxAgeMs &&
        _sample?.Rssi is >= -126 and <= 20 ? _sample.Rssi : null;

    public double Strength(long now) => Reading(now) is { } rssi ? Math.Clamp((rssi + 100) / 60.0, 0, 1) * 100 : 0;

    public string Guidance(long now) => Reading(now) switch
    {
        null => Age(now).HasValue ? "NearbyFinder.NoRecentSignal" : "NearbyFinder.Waiting",
        >= -60 => "NearbyFinder.Strong",
        >= -80 => "NearbyFinder.Moderate",
        _ => "NearbyFinder.Weak",
    };

    public string TrendKey(long now) => Reading(now) != null ? _sample?.Trend switch
    {
        "stronger" => "NearbyFinder.Stronger",
        "weaker" => "NearbyFinder.Weaker",
        "steady" => "NearbyFinder.Steady",
        _ => "",
    } : "";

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
    private Snapshot _snapshot = new();
    private long _retryAt;
    private long _awakenedAt;
    private ulong? _remaining;
    private bool? _requested;
    private ulong? _pending;
    private long _saveDeadline;
    public NearbySignal Buds { get; } = new(10_000);
    public NearbySignal Case { get; } = new(14_999); // Firmware marks the case stale at 15 seconds.
    public string? Target { get; private set; }
    public bool Starting { get; private set; }
    public string DeviceId => _snapshot.DeviceId;
    private DongleHealthState Health { get; set; } = new();
    public bool Supported => Health.CaseKeepAwakeSupported;
    public bool ForegroundAwake => Case.Active && !Case.Paused && Health.CaseKeepAwakeActive;
    public bool KeepAwake => _requested ?? Health.CaseKeepAwakeEnabled;
    public bool CanEdit => _pending is null && _snapshot.Dongle.PreferencePair != null && (Supported || KeepAwake);
    public bool SaveFailed { get; private set; }
    private bool Acknowledged => Buds.Active || Buds.Paused || Case.Active || Case.Paused;

    public bool CanStart(bool daemonReady) => daemonReady && Target is null && !string.IsNullOrEmpty(DeviceId) &&
        !Acknowledged && (Buds.Available || Case.Available || Supported);

    public bool StartDue(bool ready, long now) => ready && now >= _retryAt &&
        (CanStart(ready) || Starting && !Acknowledged && Target == DeviceId);

    public void Started(long now, bool sent = true)
    {
        _retryAt = now + 2_000;
        if (!sent) return;
        Target = DeviceId;
        Starting = true;
    }

    public string? Update(Snapshot snapshot, long now)
    {
        string? stop = null;
        if (!string.Equals(DeviceId, snapshot.DeviceId, StringComparison.OrdinalIgnoreCase))
        {
            stop = Stop();
            Reset();
        }
        if (_snapshot.Dongle.PreferencePair != snapshot.Dongle.PreferencePair) FinishEdit(false);
        _snapshot = snapshot;
        Buds.Update(snapshot.NearbyFinder, now);
        var health = snapshot.Dongle.Health;
        if (health.CaseFinder.Revision >= Case.Revision)
        {
            Health = health;
            // The daemon can shorten a countdown between polls. Renewing it requires a new case report.
            var left = health.CaseKeepAwakeRemainingMs;
            var current = RemainingMs(now);
            var renewed = health.CaseFinder.Revision > Case.Revision && (left != _remaining || current == 0);
            if (left is null || current is null || left < current || renewed)
            {
                _remaining = left;
                _awakenedAt = now;
            }
            Case.Update(health.CaseFinder, now);
        }
        if (_requested == Health.CaseKeepAwakeEnabled) FinishEdit(false);
        if (Acknowledged) Starting = false;
        else if (!Starting && Target != null) stop = Stop();
        return stop;
    }

    public void Reset()
    {
        Stop();
        _snapshot = new();
        Health = new();
        Buds.Update(null, 0);
        Case.Update(null, 0);
        FinishEdit(false);
        _remaining = null;
    }

    public string? Stop()
    {
        string? target = Target;
        Target = null;
        Starting = false;
        _retryAt = 0;
        return target;
    }

    public string StatusKey(bool daemonReady, long now, bool chargingCase = false)
    {
        var signal = chargingCase ? Case : Buds;
        if (!daemonReady || !chargingCase && _snapshot.NearbyFinder is null) return "NearbyFinder.Unavailable";
        if (!signal.Available)
        {
            if (!chargingCase) return "NearbyFinder.NoIdentity";
            return _snapshot.Dongle.Connected && !Supported ? "NearbyFinder.Unavailable" : "NearbyFinder.CaseUnknown";
        }
        if (Starting) return "NearbyFinder.Starting";
        if (Target is null) return Acknowledged ? "NearbyFinder.Busy" : "NearbyFinder.Ready";
        if (signal.Paused) return "NearbyFinder.Paused";
        return signal.Guidance(now);
    }

    public ulong? RemainingMs(long now) => _remaining is { } left
        ? left - Math.Min(left, (ulong)Math.Max(0, now - _awakenedAt)) : null;

    public string AwakeText(long now)
    {
        if (_pending != null) return Localize.Get("DeviceSetting.Pending");
        if (!Health.CaseKeepAwakeEnabled) return Localize.Get("NearbyFinder.AwakeHint");
        return RemainingMs(now) switch
        {
            0 => Localize.Get("NearbyFinder.NextOpening"),
            null => Localize.Get("NearbyFinder.AwaitCase"),
            ulong ms => Localize.Get("NearbyFinder.TimeLeft", (ms + 59_999) / 60_000 / 60, (ms + 59_999) / 60_000 % 60),
        };
    }

    public (string DeviceId, ulong RequestId)? BeginEdit(bool value, long now)
    {
        if (!CanEdit || KeepAwake == value || _snapshot.Dongle.PreferencePair is not { } id) return null;
        SaveFailed = false;
        _requested = value;
        _pending = (ulong)Random.Shared.NextInt64(1, long.MaxValue);
        _saveDeadline = now + 3_000;
        return (id, _pending.Value);
    }

    public void FailEdit(ulong id)
    {
        if (id == _pending) FinishEdit(true);
    }

    public bool ExpireEdit(long now)
    {
        if (_pending == null || now < _saveDeadline) return false;
        FinishEdit(true);
        return true;
    }

    private void FinishEdit(bool failed)
    {
        SaveFailed = failed;
        _pending = null;
        _requested = null;
    }
}
