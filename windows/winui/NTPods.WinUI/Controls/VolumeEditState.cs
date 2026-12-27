namespace NTPods.WinUI.Controls;

// Keep the latest volume while hidden and request only one rendering callback.
internal sealed class VolumeFrame
{
    private bool _dirty;
    internal bool Scheduled { get; private set; }

    internal bool Update(bool visible, bool changed = false)
    {
        _dirty |= changed;
        bool schedule = visible && _dirty;
        if (Scheduled == schedule) return false;
        Scheduled = schedule;
        return true;
    }

    internal bool Take()
    {
        if (!Scheduled) return false;
        Scheduled = _dirty = false;
        return true;
    }
}

internal sealed class VolumeEditState
{
    private byte _reported;
    private bool _waitForRelease;
    private bool? _owned;
    public byte? Requested { get; private set; }
    public bool Interacting { get; private set; }
    public byte Displayed => Requested ?? _reported;

    public void Update(byte reported, bool connected, bool? owned = null)
    {
        bool changed = reported != _reported;
        _reported = reported;
        // The same endpoint can survive a handoff. An unanswered ownership
        // read is neither a handoff nor evidence that an earlier one ended.
        if (!connected || (_owned.HasValue && owned.HasValue && _owned != owned)) RetireRoute();
        // Core Audio can quantize a requested percentage. A newer physical
        // level wins once the pointer is up, even without an exact echo.
        else if (!Interacting && (changed || MatchesReport)) Requested = null;
        if (connected && owned.HasValue) _owned = owned;
    }

    private bool MatchesReport => Requested is byte value && System.Math.Abs(value - _reported) <= 1;

    public void BeginInteraction() => Interacting = true;

    public bool Request(byte value)
    {
        if (_waitForRelease) return false;
        Requested = value;
        return true;
    }

    // Do not let the remainder of an interrupted drag adjust a different endpoint.
    public void RetireRoute()
    {
        _owned = null;
        _waitForRelease |= Interacting;
        Cancel();
    }

    public void EndInteraction()
    {
        _waitForRelease = false;
        Interacting = false;
        if (MatchesReport) Requested = null;
    }

    public void Cancel()
    {
        Interacting = false;
        Requested = null;
    }
}
