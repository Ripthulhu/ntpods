using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

internal sealed class StemShortcutEdit
{
    public const string Key = "stem_shortcuts";
    private static readonly StemAssignment ConversationOnly = StemAssignment.Default.WithSide(true, StemAction.Previous);
    private string? _deviceId;
    private bool _preferencesUnavailable;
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
    public string CurrentHelpKey => HelpKey(Enabled ? Assignment : Toggle) ??
        (Enabled && Assignment.Uses(StemAction.Previous) ? "Stem.MixedHelp" : "Stem.Help");
    public bool CanChoose(StemAssignment next) => Visible && next != Assignment && HelpKey(next) is null;

    public string? HelpKey(StemAssignment next)
    {
        if (Pending is not null) return "DeviceSetting.Pending";
        if (_preferencesUnavailable) return "CompanionSettings.Unavailable";
        // Restoring both native presses does not require a live AirPods report.
        if (next == StemAssignment.Native) return null;
        if (_unavailable is not null) return _unavailable;
        if (next.Uses(StemAction.Hearing) && _hearing is not null) return _hearing;
        return next.Uses(StemAction.Conversation) ? _conversation : null;
    }

    public void Update(Snapshot s, CompanionPreferences preferences)
    {
        var id = !s.Dongle.Selected && !s.Dongle.Attached &&
            s.DeviceId is { Length: 12 } pair && string.Equals(pair, preferences.DeviceId, StringComparison.OrdinalIgnoreCase) &&
            pair.All(Uri.IsHexDigit) && pair.Any(c => c != '0') && pair.Any(c => c is not ('f' or 'F'))
            ? pair.ToLowerInvariant() : null;
        _preferencesUnavailable = preferences.Error is not null;
        if (id != _deviceId || _preferencesUnavailable)
        {
            _deviceId = id;
            Finish(false);
        }
        var model = DeviceModels.Find(s.Model);
        bool conversation = DeviceModels.SupportsControl(s, Feature.ConversationalAwareness);
        bool supported = model.Controls.Contains(0x16) && conversation && DeviceModels.FirmwareMajor(s.Firmware) > 0;
        SupportsHearing = model.HearingAid;
        _default = id is null || !supported || _preferencesUnavailable ? StemAssignment.Native :
            model.HearingAid && s.HearingAidEnrolled == true ? StemAssignment.Default : ConversationOnly;
        var choice = id is null || _preferencesUnavailable ? null : preferences.Records.FirstOrDefault(r =>
            r.Key == Key && r.Origin == "pc" && r.IsValid)?.Value.GetString();
        var stored = StemAssignment.Parse(choice);
        // Enrollment can change the default while a save is in flight. Only the PC record confirms it.
        if (stored is not null && stored == _requested) Finish(false);
        if (stored is not null && _saved != stored) Failed = false;
        _saved = stored ?? _default;
        Visible = id is not null && (supported || _saved != StemAssignment.Native);
        _unavailable = !s.Connected || s.LinkStale ? "DeviceControls.Waiting" :
            !supported ? "Stem.Unsupported" :
            s.MicCaptureActive || s.MicUplinkActive || s.MicRecording ? "Mic.Active" :
            s.HearingAidPending || s.TransparencyPending || s.HeadphoneAccommodations?.Pending == true
                ? "DeviceSetting.Pending" : null;
        _hearing = !model.HearingAid ? "Stem.Unsupported" :
            s.HearingAidEnrolled == false ? "HearingAid.SetupRequired" :
            s.HearingAidEnrolled != true || (s.HearingAidRequested ?? s.HearingAidEnabled) is null || !s.MediaAssistAvailable
                ? "DeviceControls.Waiting" : null;
        _conversation = !conversation ? "Stem.Unsupported" :
            s.ConversationalAwarenessPending is not null || s.DeviceControlsPending.ContainsKey(Feature.ConversationalAwareness)
                ? "DeviceSetting.Pending" :
            s.DeviceControls.GetValueOrDefault(Feature.ConversationalAwareness) is not (1 or 2) ? "DeviceControls.Waiting" : null;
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
