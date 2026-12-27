using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Popup;

// Observe the selected device even while popups are disabled. Re-enabling them
// must never replay a previous change or mistake a first reading for an event.
internal sealed class IslandActivity
{
    private string _deviceId = "";
    private ulong _sessionEpoch;
    private byte _mode, _restore;
    private uint _requested;
    private bool _speaking, _ownedHere, _away;
    private long _restoreUntil;

    // Returning audio can also make the output ready. It is still a handoff
    // when the user has turned off handoff notices.
    public bool HandoffObserved { get; private set; }

    public void Reset()
    {
        HandoffObserved = false;
        _deviceId = "";
        _mode = _restore = 0;
        _requested = 0;
        _speaking = _ownedHere = _away = false;
        _restoreUntil = 0;
    }

    public IslandMessage? Update(Snapshot snapshot, long now, ulong sessionEpoch = 0, IslandPreferences? preferences = null)
    {
        HandoffObserved = false;
        if (!snapshot.Connected || snapshot.LinkStale || string.IsNullOrEmpty(snapshot.DeviceId))
        {
            Reset();
            return null;
        }
        if (_sessionEpoch != sessionEpoch || !string.Equals(_deviceId, snapshot.DeviceId, StringComparison.OrdinalIgnoreCase))
        {
            Reset();
            _sessionEpoch = sessionEpoch;
            _deviceId = snapshot.DeviceId;
        }
        var mode = ObserveMode(snapshot, now);
        // Only a confirmed ownership change can move audio away. A paused
        // stream, another paired device or an unknown owner tells us nothing.
        if (snapshot.AudioOwned == true && snapshot.AudioOutputReady)
        {
            _ownedHere = true;
            if (_away)
            {
                _away = false;
                HandoffObserved = true;
                if (preferences?.Handoffs != false)
                    return new(Localize.Get("Island_Returned"), IslandMessageIcon.Returned);
            }
        }
        else if (_ownedHere && snapshot.AudioOwned == false)
        {
            _ownedHere = false;
            _away = true;
            HandoffObserved = true;
            if (preferences?.Handoffs != false)
                return new(Localize.Get("Island_Moved"), IslandMessageIcon.Moved);
        }
        return preferences?.ListeningModes == false ? null : mode;
    }

    private IslandMessage? ObserveMode(Snapshot d, long now)
    {
        if (d.ConversationDucking)
        {
            if (!_speaking && _restore == 0) _restore = _mode;
        }
        else if (_speaking) _restoreUntil = now + 2_000;
        else if (now >= _restoreUntil) _restore = 0;
        _speaking = d.ConversationDucking;

        // The daemon reports the actual mode. A pending setting can identify
        // a manual change during speech, but cannot supply the actual value.
        if (d.DeviceControlsPending.TryGetValue(0x0d, out uint request))
        {
            _requested = request;
            return null;
        }
        if (d.AncUnconfirmed) { _requested = 0; return null; }
        byte mode = d.Anc;
        if (mode is < 1 or > 4) return null;
        bool manual = mode == _requested;
        _requested = 0;
        // A session can start mid-conversation, before the original mode is known.
        if (_mode == 0 && !manual && mode == 3 && (_speaking || now < _restoreUntil)) return null;
        byte previous = _mode;
        _mode = mode;
        if (!manual && mode == _restore)
        {
            // The mode can return between phrases while volume is still reduced.
            if (!_speaking) _restore = 0;
            return null;
        }
        if (previous == 0 || previous == mode) return null;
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
