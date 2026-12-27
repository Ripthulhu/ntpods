using NTPods.WinUI.Ipc;

namespace NTPods.WinUI.Controls;

internal sealed class HearingAidEditState
{
    private string _deviceId = "";
    private HearingAidSettings? _baseline;
    // Boost may be accepted without a new fitting report. Keep both inputs to the next write.
    public bool? ExpectedBoostRequest { get; private set; }
    private HearingAidSettings? DisplayBaseline => ExpectedBoostRequest is bool boost && _baseline is { } reported
        ? WithBoost(reported, boost) : _baseline;
    private HearingAidSettings? _written;
    private bool _pending;
    private ulong? _session;
    public bool Sending => _written is not null;
    public HearingAidSettings? Baseline => _baseline is { } value ? Copy(value) : null;
    public HearingAidSettings? Draft { get; private set; }
    public string? SplitBoostLabel => Draft is { } d && d.LeftConversationBoost != d.RightConversationBoost
        ? (d.LeftConversationBoost ? "HearingAid.LeftOnly" : "HearingAid.RightOnly") : null;
    public bool Dirty => Draft?.SameValues(_written ?? DisplayBaseline) == false;
    public bool TuningDirty => Draft is { } draft && (_written ?? DisplayBaseline) is { } basis &&
        draft with { LeftEq = basis.LeftEq, RightEq = basis.RightEq } != basis;
    public bool InvalidCurve { get; private set; }
    public bool Editable { get; private set; }
    public bool CanApply => Editable && Draft is { IsValid: true } && !InvalidCurve;
    public bool CanApplyTo(string deviceId, bool applyCurve = false) => !string.IsNullOrWhiteSpace(deviceId) &&
        _deviceId == deviceId && CanApply && !Sending && (applyCurve ? Dirty && !TuningDirty : TuningDirty);
    public float Amplification { get; private set; } = 0.5f;
    public float Balance { get; private set; }

    public bool Update(Snapshot snapshot, bool available, bool routed = false)
    {
        bool validRead = snapshot.HearingAidError is null && snapshot.HearingAidSettings is { IsValid: true };
        if (_deviceId != snapshot.DeviceId || _session != snapshot.HeadphoneAccommodations?.Session || !available || !validRead ||
            snapshot.HearingAidRequested is not null && (Editable || Sending))
        {
            Reset();
            _deviceId = snapshot.DeviceId;
            _session = snapshot.HeadphoneAccommodations?.Session;
        }
        if (!available || !validRead || snapshot.HearingAidSettings is not { } settings) return true;
        bool editable = snapshot.HearingAidEditable && snapshot.HearingAidRequested is null &&
            (routed || snapshot.MediaAssistEnabled.HasValue);
        bool? boost = editable && snapshot.HearingAidEnabled == true ? snapshot.HearingAidBoostRequested : null;
        bool editabilityChanged = Editable != editable;
        if (_written is null && !editabilityChanged && ExpectedBoostRequest == boost && settings.SameValues(_baseline))
            return false;
        var displayed = boost is bool on ? WithBoost(settings, on) : settings;
        if (_written is not null)
        {
            if (!snapshot.HearingAidPending && displayed.SameValues(_written))
            {
                _baseline = Copy(settings);
                ExpectedBoostRequest = boost;
                _written = null;
                _pending = false;
                Editable = editable;
                return !Dirty && !InvalidCurve;
            }
            if (_pending && !snapshot.HearingAidPending ||
                !displayed.SameValues(DisplayBaseline) && !displayed.SameValues(_written))
            {
                _written = null;
                _pending = false;
                _baseline = null;
            }
            else
            {
                _pending = snapshot.HearingAidPending;
                return false;
            }
        }
        Editable = editable;
        // A matching report can arrive while a different slider is being dragged.
        bool sameDisplay = !editabilityChanged && displayed.SameValues(DisplayBaseline);
        _baseline = Copy(settings);
        ExpectedBoostRequest = boost;
        if (sameDisplay) return false;
        Draft = Copy(displayed);
        // Keep stored gains exact until a gain slider is edited, even outside its combined range.
        Amplification = Math.Clamp((settings.LeftAmplification + settings.RightAmplification + 2) / 4, 0, 1);
        Balance = Math.Clamp(settings.RightAmplification - settings.LeftAmplification, -1, 1);
        InvalidCurve = false;
        return true;
    }

    public bool EditCurve(double[] left, double[] right)
    {
        if (!Editable || Draft is null) return false;
        InvalidCurve = left.Length != 8 || right.Length != 8 ||
            left.Concat(right).Any(value => !double.IsFinite(value) || value is < 0 or > 90);
        if (InvalidCurve || Draft is not { } value) return false;
        return Edit(value with { LeftEq = left.Select(v => (float)v).ToArray(), RightEq = right.Select(v => (float)v).ToArray() });
    }

    public bool EditAmplification(float amplification) => float.IsFinite(amplification) && amplification is >= 0 and <= 1 &&
        EditAmplificationAndBalance(amplification, Balance);

    public bool EditBalance(float balance) => float.IsFinite(balance) && balance is >= -1 and <= 1 &&
        EditAmplificationAndBalance(Amplification, balance);

    private bool EditAmplificationAndBalance(float amplification, float balance)
    {
        if (Draft is not { } value || !Edit(value with {
            LeftAmplification = Math.Clamp(amplification * 2 - 1 - balance * 0.5f, -1.5f, 1.5f),
            RightAmplification = Math.Clamp(amplification * 2 - 1 + balance * 0.5f, -1.5f, 1.5f)
        })) return false;
        Amplification = amplification;
        Balance = balance;
        return true;
    }

    public bool EditTone(float tone) => Draft is { } value && Edit(value with { LeftTone = tone, RightTone = tone });
    private static HearingAidSettings WithBoost(HearingAidSettings value, bool on) =>
        value with { LeftConversationBoost = on, RightConversationBoost = on };

    public bool EditConversationBoost(bool on) => Draft is { } value && Edit(WithBoost(value, on));

    private bool Edit(HearingAidSettings value)
    {
        if (!CanApply || !value.IsValid) return false;
        Draft = value;
        return true;
    }

    public HearingAidSettings? BeginWrite(string deviceId, bool applyCurve = false)
    {
        if (!CanApplyTo(deviceId, applyCurve) || Draft is not { } draft || DisplayBaseline is not { } basis)
            return null;

        // ATT writes the entire fitting. Only Apply may replace the reported thresholds.
        var target = applyCurve ? draft : draft with { LeftEq = basis.LeftEq, RightEq = basis.RightEq };
        // A silent Boost reversal must reach the device alone even when it matches the raw report.
        // Leave the other gestures in Draft until this switch has its own readback.
        if (target.LeftConversationBoost != basis.LeftConversationBoost ||
            target.RightConversationBoost != basis.RightConversationBoost)
            target = WithBoost(basis, target.LeftConversationBoost);
        _written = Copy(target);
        _pending = false;
        return Copy(target);
    }

    public void CancelWrite()
    {
        _written = null;
        _pending = false;
        Draft = DisplayBaseline is { } value ? Copy(value) : null;
        if (Draft is { } restored)
        {
            Amplification = Math.Clamp((restored.LeftAmplification + restored.RightAmplification + 2) / 4, 0, 1);
            Balance = Math.Clamp(restored.RightAmplification - restored.LeftAmplification, -1, 1);
        }
        InvalidCurve = false;
    }

    public void Reset()
    {
        _baseline = Draft = _written = null;
        ExpectedBoostRequest = null;
        _pending = false;
        Amplification = 0.5f;
        Balance = 0;
        InvalidCurve = Editable = false;
    }

    private static HearingAidSettings Copy(HearingAidSettings value) =>
        value with { LeftEq = [.. value.LeftEq], RightEq = [.. value.RightEq] };
}
