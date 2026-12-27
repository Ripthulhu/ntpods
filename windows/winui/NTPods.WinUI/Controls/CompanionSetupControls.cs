using NTPods.WinUI.Ipc;

namespace NTPods.WinUI.Controls;

// The Windows app can remove a saved approval even without an audio route.
// There is no provisioning client in the current LibrePods build.
internal sealed class CompanionSetupControls
{
    private bool _ready;
    private string _deviceId = "";
    private ulong? _pending;
    private bool _awaitingStatus;

    public ulong Epoch { get; private set; }
    public bool Visible { get; private set; }
    public bool Failed { get; private set; }
    public bool Busy => _pending.HasValue || _awaitingStatus;
    public bool CanForget => _ready && Visible && !Busy;

    public void SetSession(ulong epoch, bool ready)
    {
        if (epoch != Epoch || !ready)
        {
            Reset();
            Visible = false;
        }
        Epoch = epoch;
        _ready = ready;
    }

    public void Update(Snapshot snapshot)
    {
        string device = CompanionControls.SelectedDeviceId(snapshot);
        if (!string.Equals(_deviceId, device, StringComparison.OrdinalIgnoreCase))
        {
            // The saved approval belongs to the PC, independently of the selected route.
            _pending = null;
            _awaitingStatus = false;
        }
        _deviceId = device;
    }

    public void Apply(CompanionStatus status)
    {
        if (!_ready) return;
        Visible = status.Linked;
        _awaitingStatus = false;
        if (!Visible) Reset();
        else if (!_pending.HasValue && status.Phase == "forget_failed") Failed = true;
    }

    public CompanionForgetCmd? BeginForget(ulong requestId)
    {
        if (!CanForget || requestId == 0) return null;
        _pending = requestId;
        Failed = false;
        return new() { RequestId = requestId };
    }

    public bool Complete(DaemonEvent.CommandResult result, ulong epoch)
    {
        if (!_ready || epoch != Epoch || !_pending.HasValue ||
            _pending != result.RequestId || result.Command != "companion_forget") return false;
        _pending = null;
        Failed = !result.Ok;
        _awaitingStatus = result.Ok;
        return true;
    }

    public void SendFailed()
    {
        Reset();
        Failed = true;
    }

    private void Reset()
    {
        _pending = null;
        _awaitingStatus = false;
        Failed = false;
    }
}
