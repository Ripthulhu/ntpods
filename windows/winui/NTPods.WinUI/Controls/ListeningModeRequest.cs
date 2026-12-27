using NTPods.WinUI.Ipc;

namespace NTPods.WinUI.Controls;

internal sealed class ListeningModeRequest
{
    private const byte ModeId = 0x0D;
    private const byte StrengthId = ControlId.AdaptiveNoiseStrength;
    private bool _pendingSeen;
    private uint? _lastMode;
    private (string DeviceId, ulong Epoch, ulong? Session, string? Serial, ulong Pair) _owner;
    private (uint Mode, uint? Strength, bool SelectMode)? _target;

    public byte? Id { get; private set; }
    public uint Value { get; private set; }
    public bool IsPending => Id is not null;
    public bool HasTarget => _target is not null;
    public bool HasWork => IsPending || HasTarget;

    public bool Bind(Snapshot state, ulong clientEpoch)
    {
        bool dongle = state.DeviceId.StartsWith("dongle:", StringComparison.Ordinal);
        var owner = (state.DeviceId, clientEpoch, state.HeadphoneAccommodations?.Session,
            dongle ? state.Dongle.Serial : null, dongle ? state.Dongle.PairToken : 0);
        if (_owner == owner) return false;
        Cancel();
        _lastMode = null;
        _owner = owner;
        return true;
    }

    public bool TrySend(ulong clientEpoch, Func<object, bool> send)
    {
        if (Id is byte id && clientEpoch == _owner.Epoch &&
            send(new SetDeviceControlCmd { Id = id, Value = Value, DeviceId = _owner.DeviceId })) return true;
        Cancel();
        return false;
    }

    public uint DisplayMode(uint confirmed) => _target?.Mode ?? (Id == ModeId ? Value : confirmed);
    public uint DisplayStrength(uint confirmed) => _target is { Mode: 4, Strength: uint strength } ? strength :
        Id == StrengthId ? Value : confirmed;

    public void QueueGesture(uint mode, uint? strength, bool selectMode = false)
    {
        if (mode is < 1 or > 4 || strength > 100) return;
        // Continued movement within Adaptive may follow a crossing that has
        // not reached the device yet. Keep that explicit selection until its echo.
        bool enteringAdaptive = _target is { Mode: 4, SelectMode: true } || Id == ModeId && Value == 4;
        _target = (mode, strength, mode != 4 || selectMode || enteringAdaptive);
    }

    private bool LeftAdaptive(Snapshot state) => _target is { SelectMode: false } &&
        (state.AncUnconfirmed || !state.DeviceControls.TryGetValue(ModeId, out var mode) || mode != 4);

    public (byte Id, uint Value)? TakeNext(Snapshot state)
    {
        if (IsPending || _target is not { } target) return null;
        if (LeftAdaptive(state) || !ListeningModePolicy.CanContinueGesture(state) || !ListeningModePolicy.CanTarget(state, target.Mode))
        {
            Cancel();
            return null;
        }
        if (!ListeningModePolicy.CanChooseMode(state, false)) return null;
        if (state.DeviceControls[ModeId] != target.Mode || state.AncUnconfirmed)
        {
            if (Begin(state, ModeId, target.Mode)) return (ModeId, Value);
            return null;
        }
        if (target.Mode == 4 && target.Strength is uint strength && Begin(state, StrengthId, strength))
        {
            _target = (4, target.Strength, false);
            return (StrengthId, Value);
        }
        _target = null;
        return null;
    }

    public bool Begin(Snapshot state, byte id, uint value)
    {
        if (!ListeningModePolicy.CanSend(state, IsPending, id, value)) return false;
        uint? current = id == StrengthId && state.AdaptiveStrengthRequested is uint sent ? sent :
            state.DeviceControls.TryGetValue(id, out var confirmed) ? confirmed : null;
        if (current == value && !(id == ModeId && state.AncUnconfirmed)) return false;
        _lastMode = state.DeviceControls[ModeId];
        Id = id;
        Value = value;
        _pendingSeen = false;
        return true;
    }

    public void Update(Snapshot state, bool newError)
    {
        // A physical mode report can arrive before the first pending snapshot reaches WinUI.
        uint mode = state.DeviceControls.GetValueOrDefault(ModeId);
        // The daemon leaves both markers set only for a recognized earlier echo.
        bool olderEcho = state.AncUnconfirmed && state.DeviceControlsPending.GetValueOrDefault(ModeId) == Value;
        bool superseded = _lastMode.HasValue && mode != _lastMode && !(Id == ModeId && (Value == mode || olderEcho));
        _lastMode = mode;
        if (!ListeningModePolicy.CanContinueGesture(state) || newError || LeftAdaptive(state) || superseded ||
            Id == ModeId && !ListeningModePolicy.CanTarget(state, Value) ||
            Id == StrengthId && !ListeningModePolicy.StrengthAvailable(state) ||
            _target is { } queued && !ListeningModePolicy.CanTarget(state, queued.Mode))
        {
            Cancel();
            return;
        }
        if (Id is not byte id) return;
        if (!state.DeviceControls.ContainsKey(id))
        {
            Cancel();
            return;
        }
        if (id == StrengthId && state.AdaptiveStrengthRequested is uint sent)
        {
            if (sent == Value) Complete();
            return;
        }
        if (state.DeviceControlsPending.TryGetValue(id, out var pending))
        {
            if (pending != Value) Cancel();
            else _pendingSeen = true;
            return;
        }
        if (state.DeviceControls[id] != Value || id == ModeId && state.AncUnconfirmed)
        {
            if (_pendingSeen) Cancel();
            return;
        }
        if (id == ModeId && Value == 4 && _target is { Mode: 4 } target)
            _target = (4, target.Strength, false);
        Complete();
    }

    private void Complete()
    {
        Id = null;
        _pendingSeen = false;
    }

    public void Cancel()
    {
        Complete();
        _target = null;
    }
}
