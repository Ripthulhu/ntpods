namespace NTPods.WinUI.Popup;

internal enum IslandMessageIcon { None, Transparency, Adaptive, NoiseCancellation, Off, Moved, Returned, Microphone, MicrophoneOff }
internal readonly record struct IslandMessage(string Text, IslandMessageIcon Icon = IslandMessageIcon.None);

internal sealed class IslandMessageMotion
{
    private const double Duration = 200;
    private double _started;
    private IslandMessage? _pending;
    public IslandMessage Current { get; private set; } = new("");
    public IslandMessage Previous { get; private set; } = new("");
    public IslandMessage Latest => _pending ?? Current;
    public double Progress { get; private set; } = 1;
    public bool Animating { get; private set; }

    public void Set(IslandMessage message, double now, bool animate)
    {
        Advance(now);
        if (!animate)
        {
            Current = message;
            _pending = null;
            Finish();
        }
        else if (Animating)
        {
            // Keep both visible rows until the push finishes, then show the latest event.
            _pending = message == Current ? null : message;
        }
        else Begin(message, now);
    }

    private void Begin(IslandMessage message, double now)
    {
        if (Current == message) return;
        Previous = Current;
        Current = message;
        _started = now;
        Animating = Previous.Text.Length > 0;
        Progress = Animating ? 0 : 1;
    }

    public void Advance(double now)
    {
        if (!Animating) return;
        double t = Math.Clamp((now - _started) / Duration, 0, 1);
        Progress = IslandMotion.Ease(t);
        if (t < 1) return;
        Animating = false;
        Previous = new("");
        if (_pending is not { } next) return;
        _pending = null;
        Begin(next, _started + Duration);
        Advance(now);
    }

    public void Finish()
    {
        Current = _pending ?? Current;
        _pending = null;
        Previous = new("");
        Progress = 1;
        Animating = false;
    }
}
