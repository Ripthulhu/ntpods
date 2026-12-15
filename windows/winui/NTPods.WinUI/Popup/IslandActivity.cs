using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Popup;

// Observe the selected transport even while popups are disabled. Re-enabling them
// must never replay a previous change or mistake a first reading for an event.
internal sealed class IslandActivity
{
    private (string Device, ulong Session, uint Generation) _source;
    private byte _mode, _restore;
    private uint _requested;
    private bool _speaking, _playedHere, _away;
    private long _restoreUntil;

    public void Reset()
    {
        _source = default;
        _mode = _restore = 0;
        _requested = 0;
        _speaking = _playedHere = _away = false;
        _restoreUntil = 0;
    }

    public IslandMessage? Update(Snapshot snapshot, long now, IslandPreferences prefs)
    {
        var d = snapshot.Dongle;
        if (d is not { Present: true, Selected: true, Ambiguous: false, Connected: true, ControlsReady: true,
                Session: not 0, Generation: not 0 } || snapshot.DeviceId.Length == 0)
        {
            Reset();
            return null;
        }
        var source = (snapshot.DeviceId, d.Session, d.Generation);
        if (_source != source)
        {
            Reset();
            _source = source;
        }
        var mode = ObserveMode(d, now);
        // A pause, the relay phone connecting, and an unanswered ownership read
        // all leave the last confirmed route alone.
        if (d.Health.AudioOwned == true && d.Streaming && d.UsbPlayback)
        {
            _playedHere = true;
            if (_away)
            {
                _away = false;
                if (prefs.Handoffs) return new(Localize.Get("Island_Returned"), IslandMessageIcon.Returned);
            }
        }
        else if (_playedHere && (d.Health.AudioOwned == false ||
            d is { Streaming: true, UsbPlayback: false, PhoneConnected: true, MicrophoneActive: false, Health.AudioOwned: true,
                Health.Audio: { Input: 2, Streaming: true, MicrophoneActive: false } }))
        {
            _playedHere = false;
            _away = true;
            if (prefs.Handoffs) return new(Localize.Get("Island_Moved"), IslandMessageIcon.Moved);
        }
        return prefs.ListeningModes ? mode : null;
    }

    private IslandMessage? ObserveMode(DongleState d, long now)
    {
        if (d.ConversationDucking)
        {
            if (!_speaking && _restore == 0) _restore = _mode;
        }
        else if (_speaking) _restoreUntil = now + 2_000;
        else if (now >= _restoreUntil) _restore = 0;
        _speaking = d.ConversationDucking;

        // USB status carries the reported mode. A pending setting can identify
        // a manual change during speech, but cannot supply the actual value.
        if (d.Health.DeviceControlsPending.TryGetValue(0x0d, out uint request))
        {
            _requested = request;
            return null;
        }
        if (d.Health.AncUnconfirmed) { _requested = 0; return null; }
        byte mode = d.Anc;
        if ((d.Capabilities & 2) == 0 || mode is < 1 or > 4) return null;
        bool manual = mode == _requested;
        _requested = 0;
        byte previous = _mode;
        _mode = mode;
        if (previous == 0 || previous == mode) return null;
        if (!manual && mode == _restore) { _restore = 0; return null; }
        if (!manual && mode == 3 && (_speaking || _restore != 0)) return null;
        _restore = 0;
        return mode switch
        {
            1 => new(Localize.Get("Anc_Off"), IslandMessageIcon.Off),
            2 => new(Localize.Get("Anc_NoiseCancellation"), IslandMessageIcon.NoiseCancellation),
            3 => new(Localize.Get("Anc_Transparency"), IslandMessageIcon.Transparency),
            _ => new(Localize.Get("Anc_Adaptive"), IslandMessageIcon.Adaptive),
        };
    }
}
