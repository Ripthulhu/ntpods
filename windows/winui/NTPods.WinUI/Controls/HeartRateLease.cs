using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

internal sealed class HeartRateLease(Func<HeartRateCmd, ulong, CancellationToken, bool> send)
{
    private const int LeaseMs = 2500;
    private const int RenewMs = 800;
    private ServiceTarget? _target;
    private CancellationTokenSource? _pending;
    private ulong _requestId, _asOf;
    private long _deadline, _renewAt, _staleAt;
    public bool Supported => _target != null;
    public bool Busy { get; private set; }
    public bool Tracking { get; private set; }
    public bool CanStart { get; private set; }
    public bool Running => _pending != null;
    public bool Failed { get; private set; }
    public byte? Bpm { get; private set; }
    public long NextTick => Math.Min(Math.Min(_renewAt, _deadline), Bpm.HasValue ? _staleAt : long.MaxValue);

    public void Update(Snapshot snapshot, bool foreground, bool tracking = false)
    {
        var d = snapshot.Dongle;
        var target = !snapshot.Connected && snapshot.SessionEpoch != 0 && d.Connected && d.ControlsReady &&
            d.Health.HeartRateSupported && DeviceModels.Find(d.Health.Model).HeartRate &&
            DeviceModels.FirmwareMajor(d.Health.Firmware) == 9 ? ServiceTarget.From(d, snapshot.SessionEpoch) : null;
        Tracking = tracking;
        Busy = tracking || d.Pending || d.PhonePairing || d.MicrophoneActive || d.Health.AudioOwned == false ||
            d.Health.EarbudsInCase == true || d.Health.Audio is { MicrophoneActive: true } or { Input: 2 };
        CanStart = foreground && target != null && !Busy;
        if (!CanStart || target != _target) Stop();
        _target = target;
    }

    public void Start(long now)
    {
        if (!CanStart || Running) return;
        Failed = false;
        _pending = new();
        _requestId = (ulong)Random.Shared.NextInt64(1, long.MaxValue);
        _asOf = 0;
        _deadline = now + LeaseMs;
        _renewAt = long.MaxValue;
        if (!Send("start", _pending.Token)) Stop(failed: true);
    }

    public void Stop(bool failed = false)
    {
        Failed = failed;
        Bpm = null;
        if (_pending is null) return;
        _pending.Cancel();
        _pending.Dispose();
        _pending = null;
        Send("stop", default);
    }

    private bool Send(string action, CancellationToken queued) => _target is { } t &&
        send(new HeartRateCmd { Action = action, Session = t.Session, Generation = t.Generation,
            PairToken = t.Pair, RequestId = _requestId }, t.Epoch, queued);

    public void Receive(DaemonEvent.HeartRate reply, long now, ulong utcMs)
    {
        if (!Running || _target is not { } t || t.Session != reply.Session || t.Generation != reply.Generation ||
            t.Pair != reply.PairToken || reply.RequestId != _requestId) return;
        if (!reply.Active || now >= _deadline || reply.AsOfMs > utcMs || utcMs - reply.AsOfMs >= LeaseMs)
        {
            Stop(failed: true);
            return;
        }
        if (reply.AsOfMs <= _asOf) return;
        _asOf = reply.AsOfMs;
        // Include time on the pipe and UI queue, then expire against the monotonic clock.
        long received = now - (long)(utcMs - _asOf);
        _deadline = received + LeaseMs;
        _renewAt = received + RenewMs;
        _staleAt = _deadline - reply.AgeMs;
        Bpm = now < _staleAt ? reply.Bpm : null;
    }

    public void Tick(long now)
    {
        if (_pending is null) return;
        if (now >= _staleAt) Bpm = null;
        if (now >= _deadline) { Stop(failed: true); return; }
        if (now < _renewAt) return;
        _renewAt = long.MaxValue;
        if (!Send("renew", _pending.Token)) Stop(failed: true);
    }
}
