using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

internal sealed class StemShortcutEdit
{
    public const string Key = "stem_shortcuts";
    private static readonly StemAssignment ConversationOnly = StemAssignment.Default.WithSide(true, StemAction.Previous);
    private string? _deviceId;
    private StemAssignment _saved = StemAssignment.Native;
    private StemAssignment _default = StemAssignment.Default;
    private StemAssignment? _requested;
    private string? _unavailable, _hearing, _conversation;

    public ulong? Pending { get; private set; }
    public bool Failed { get; private set; }
    public bool Visible { get; private set; }
    public bool SupportsHearing { get; private set; }
    public StemAssignment Assignment => _requested ?? _saved;
    public bool Enabled => Assignment != StemAssignment.Native;
    public StemAssignment Toggle => Enabled ? StemAssignment.Native : _default;
    public string CurrentHelpKey => HelpKey(Enabled ? Assignment : Toggle) ?? "Stem.Help";
    public bool CanChoose(StemAssignment next) => Visible && next != Assignment && HelpKey(next) is null;

    public string? HelpKey(StemAssignment next)
    {
        if (Pending is not null) return "DeviceSetting.Pending";
        // A saved override can always be removed for its pair, even after a downgrade or disconnect.
        if (next == StemAssignment.Native) return null;
        if (_unavailable is not null) return _unavailable;
        if (next.Uses(StemAction.Hearing) && _hearing is not null) return _hearing;
        return next.Uses(StemAction.Conversation) ? _conversation : null;
    }

    public void Update(Snapshot snapshot, CompanionPreferences preferences, bool experimental)
    {
        var d = snapshot.Dongle;
        var id = DongleHealthPresentation.UsesDongle(snapshot) && d.PreferencePair is { } pair && preferences.Matches(pair)
            ? pair : null;
        if (id != _deviceId || preferences.Error is not null)
        {
            _deviceId = id;
            Finish(false);
        }
        string? choice = id is null || preferences.Error is not null ? null :
            preferences.Records.FirstOrDefault(r => r.Key == Key && r.Origin == "pc" && r.IsValid)?.Value.GetString();
        var saved = StemAssignment.Parse(choice) ?? StemAssignment.Native;
        if (_saved != saved) Failed = false;
        _saved = saved;
        if (_saved == _requested) Finish(false);

        var h = d.Health;
        var model = DeviceModels.Find(h.Model);
        bool conversation = model.Controls.Contains(Feature.ConversationalAwareness);
        bool supported = h.StemShortcutsAvailable && model.Controls.Contains(0x16) && (model.HearingAid || conversation);
        SupportsHearing = model.HearingAid;
        _default = model.HearingAid && h.HearingAidEnrolled == true ? StemAssignment.Default : ConversationOnly;
        Visible = id is not null && (experimental && supported || _saved != StemAssignment.Native);
        _unavailable = preferences.Error is not null ? "Stem.PreferencesUnavailable" :
            !d.Connected || !d.ControlsReady ? "Dongle_NotConnected" :
            !supported ? "Stem.Unsupported" :
            !experimental ? "Stem.Experimental" :
            d.MicrophoneActive ? "Mic.Active" :
            d.Pending || h.HearingAidPending || h.DeviceSettingsPending ? "DeviceSetting.Pending" :
            !h.Available ? "DeviceControls.Waiting" : null;
        _hearing = !model.HearingAid ? "Stem.Unsupported" :
            h.HearingAidEnrolled == false ? "HearingAid.SetupRequired" :
            h.HearingAidEnrolled != true || (h.HearingAidRequested is null &&
                (h.HearingAidEnabled is null || h.HearingAidEnabled == false && h.MediaAssistEnabled is null))
                ? "DeviceControls.Waiting" : null;
        _conversation = !conversation ? "Stem.Unsupported" :
            h.DeviceControlsPending.ContainsKey(Feature.ConversationalAwareness) ? "DeviceSetting.Pending" :
            h.DeviceControls.GetValueOrDefault(Feature.ConversationalAwareness) is not (1 or 2) ? "DeviceControls.Waiting" : null;
    }

    public (string DeviceId, string Value, ulong RequestId)? Begin(StemAssignment next)
    {
        if (_deviceId is null || !CanChoose(next)) return null;
        Failed = false;
        _requested = next;
        Pending = (ulong)Random.Shared.NextInt64(1, long.MaxValue);
        return (_deviceId, next.Value, Pending.Value);
    }

    public bool Fail(ulong requestId)
    {
        if (requestId != Pending) return false;
        Finish(true);
        return true;
    }

    private void Finish(bool failed)
    {
        Failed = failed;
        Pending = null;
        _requested = null;
    }
}
