using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

internal sealed record SpatialChoice(string Mode, string Profile);

internal sealed class SpatialEditState
{
    private readonly LiveSettingEdit<SpatialChoice> _choice = new();
    private readonly LiveSettingEdit<string> _layout = new();
    private string? _stageRequest;
    private long _stageStarted, _requestedAt;
    private string _device = "";
    private ulong _epoch;

    internal SpatialState? State { get; private set; }
    internal SpatialChoice? Choice => _choice.Displayed;
    internal bool SupportedTracking { get; private set; }
    internal bool LiveTracking { get; private set; }
    internal bool Ready => State is not null;
    internal bool Configuring => _choice.Busy || _choice.Desired is not null;
    internal bool EditingRoom => _layout.Busy || _layout.Desired is not null;
    internal bool RoomRejected { get; private set; }
    internal bool Waiting => Configuring || _layout.Busy || _stageRequest is not null;
    internal bool Calibrating => State?.Calibration is "neutral" or "up" or "return" || _stageRequest is not null;
    internal bool OwnsCalibration { get; private set; }
    internal bool CanRecenter => LiveTracking && !Configuring && !Calibrating;
    internal uint Mask => State is null ? 0u : State.ChannelMask == 0 ? 3u : State.ChannelMask;
    internal bool Current(ulong epoch) => Ready && epoch == _epoch;

    internal static bool Supports(Snapshot s) => s.Spatial is not null && !s.LinkStale && s.DeviceId.Length != 0 &&
        !s.DeviceId.StartsWith("dongle:", StringComparison.Ordinal) && !DongleHealthPresentation.UsesDongle(s);

    internal static string? SummaryKey(Snapshot s) => s.Spatial switch
    {
        { Mode: "off" } => "Spatial_Off",
        { Mode: "fixed", Active: true } when s.Connected && !s.LinkStale => "Spatial_Fixed",
        { Mode: "tracked", Active: true, Tracking: true } when s.Connected && !s.LinkStale && DeviceModels.HeadTracking(s) => "Spatial_Tracked",
        _ => null
    };

    internal void Update(Snapshot s, bool ready, ulong epoch, long now)
    {
        bool changed = _device != s.DeviceId || _epoch != epoch;
        var previous = State;
        _device = s.DeviceId;
        _epoch = epoch;
        State = ready && Supports(s) ? s.Spatial : null;
        SupportedTracking = DeviceModels.HeadTracking(s);
        LiveTracking = SupportedTracking && s.Connected && State is { Mode: "tracked", Active: true, Tracking: true };
        string owner = $"{_epoch}/{_device}";
        RoomRejected = _layout.Busy && State?.EditError is not null && previous?.EditError != State.EditError;
        _choice.Update(owner, Ready, State is { } p ? new(p.Mode, p.Profile) : null, null, State?.EditError);
        if (!SupportedTracking && _choice.Desired?.Mode == "tracked") _choice.Edit(null);
        _layout.Update($"{owner}/{Mask}", Ready, State?.Room, null, State?.EditError);
        if (changed || !Ready || previous?.Calibration != State?.Calibration ||
            previous?.CalibrationError != State?.CalibrationError)
        {
            if (changed || _stageRequest != "cancel" || State?.Calibration is not ("neutral" or "up" or "return"))
                _stageRequest = null;
            _stageStarted = now;
        }
        if (changed || !Calibrating) OwnsCalibration = false;
    }

    internal void Choose(string? mode = null, string? profile = null)
    {
        if (!Ready || Calibrating || Choice is not { } current) return;
        mode ??= current.Mode;
        profile ??= current.Profile;
        if (mode is not ("off" or "fixed" or "tracked") || mode == "tracked" && !SupportedTracking ||
            profile is not ("default" or "h3" or "h20")) return;
        _choice.Edit(new(mode, profile));
    }

    internal SetSpatialCmd? TakeChoice(long now) => _choice.Take(now) is { } value
        ? new() { DeviceId = _device, Mode = value.Mode, Profile = value.Profile } : null;

    internal bool EditRoom(int mask, string room)
    {
        if (!Ready || mask != Mask || !SpatialState.TryRoom(Mask, room, out _)) return false;
        _layout.Edit(room == "ROOM 100" ? "" : room);
        return true;
    }

    internal SetSpatialRoomCmd? TakeRoom(long now) => _layout.Take(now) is string room
        ? new() { DeviceId = _device, ChannelMask = Mask, Room = room } : null;

    internal RoomFrame? ReadPose(string pose)
    {
        if (State is not { Active: true, ChannelMask: > 0 } state || RoomFrame.Parse(pose) is not { } frame ||
            frame.Mask != state.ChannelMask) return null;
        // A queued meter report can outlive tracking while audio keeps playing.
        return LiveTracking || frame.Yaw is null ? frame : frame with { Yaw = null, Pitch = null, Roll = null };
    }

    internal RecenterSpatialCmd? Recenter() => CanRecenter ? new() { DeviceId = _device } : null;

    internal string? NextStage(long now)
    {
        if (!LiveTracking || Configuring || _stageRequest is not null) return null;
        // Start each hold on backend confirmation, not on the preceding click.
        if (Calibrating && (!OwnsCalibration || now - _stageStarted < 1_200)) return null;
        return State?.Calibration switch
        {
            "ready" or "failed" or "calibrated" => "neutral",
            "neutral" => "up",
            "up" => "return",
            "return" => "finish",
            _ => null
        };
    }

    internal CalibrateSpatialCmd? BeginStage(long now, bool cancel = false)
    {
        string? command = cancel ? OwnsCalibration && _stageRequest != "cancel" ? "cancel" : null : NextStage(now);
        if (command is null) return null;
        if (command == "neutral") OwnsCalibration = true;
        _stageRequest = command;
        _requestedAt = now;
        return new() { DeviceId = _device, Stage = command };
    }

    internal void Reject(object command)
    {
        if (command is SetSpatialCmd) _choice.Cancel();
        if (command is SetSpatialRoomCmd) _layout.Cancel();
        if (command is CalibrateSpatialCmd) ClearStageRequest();
    }

    private void ClearStageRequest()
    {
        _stageRequest = null;
        if (!Calibrating) OwnsCalibration = false;
    }

    internal bool Expire(long now, out bool room)
    {
        room = _layout.Expire(now, 5_000);
        bool stage = _stageRequest is not null && now - _requestedAt >= 5_000;
        if (stage) ClearStageRequest();
        return _choice.Expire(now, 5_000) || stage || room;
    }
}
