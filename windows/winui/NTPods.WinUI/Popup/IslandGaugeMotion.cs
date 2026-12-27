namespace NTPods.WinUI.Popup;

internal sealed class IslandGaugeMotion
{
    private double _from;
    private double _started;
    private byte? _target;
    private string? _deviceId;
    private bool _headphone;
    public double Value { get; private set; }
    public bool Animating { get; private set; }

    public void Set(byte? target, double now, bool animate, string deviceId, bool headphone = false)
    {
        Advance(now);
        target = target is <= 100 ? target : null;
        // The left ring doubles as the single headphone readout.
        bool sameSource = _headphone == headphone && string.Equals(_deviceId, deviceId, StringComparison.OrdinalIgnoreCase);
        if (animate && sameSource && Animating && _target == target) return;
        Animating = animate && sameSource && _target.HasValue && target.HasValue && Value != target.Value;
        _deviceId = deviceId;
        _headphone = headphone;
        _target = target;
        _from = Value;
        _started = now;
        if (!Animating) Finish();
    }

    public void Freeze() => Animating = false;

    public void Advance(double now)
    {
        if (!Animating) return;
        double t = Math.Clamp((now - _started) / 280, 0, 1);
        Value = _from + ((_target ?? 0) - _from) * (1 - Math.Pow(1 - t, 3));
        if (t == 1) Finish();
    }

    public void Finish()
    {
        Value = _target ?? 0;
        Animating = false;
    }
}
