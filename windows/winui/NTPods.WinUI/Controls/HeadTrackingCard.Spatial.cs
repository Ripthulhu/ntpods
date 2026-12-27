using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

public sealed partial class HeadTrackingCard
{
    private readonly SpatialEditState _spatial = new();
    private readonly DispatcherTimer _spatialTimer = new() { Interval = TimeSpan.FromMilliseconds(100) };
    private bool _applyingSpatial, _roomPage, _windowVisible = true, _waitingForHold, _spatialFailed;
    private volatile bool _acceptPose;
    private DaemonEvent.SpatialPose? _latestPose;
    private long _poseUntil;

    internal void ShowRoom(bool visible)
    {
        if (_roomPage == visible) return;
        _roomPage = visible;
        if (!visible) LeaveRoom();
        UpdateScene();
    }

    internal void SetRoomWindowVisible(bool visible)
    {
        if (_windowVisible == visible) return;
        _windowVisible = visible;
        if (!visible) LeaveRoom();
        Room.SetWindowVisible(visible);
        UpdateScene();
    }

    private void LeaveRoom()
    {
        // The daemon owns spatial playback. Only the graph and an unfinished
        // calibration belong to this page.
        AdvanceCalibration(cancel: true);
        Stop();
    }

    internal void ResetSession()
    {
        Stop(notifyDevice: false);
        _live.Update(new());
        _spatial.Update(new(), false, 0, Environment.TickCount64);
        _spatialFailed = false;
        _spatialTimer.Stop();
        Room.SetFormat(0, null);
        UpdateScene();
    }

    private void UpdateScene()
    {
        bool show = _roomPage && _windowVisible && _spatial.Ready;
        _acceptPose = show && _spatial.State is { Active: true, ChannelMask: > 0 };
        if (!_acceptPose) ClearPose();
        Room.SetSceneVisible(show);
    }

    // The event reader must never wait for the UI thread, even while the room opens.
    private void OnSpatialPose(DaemonEvent.SpatialPose pose)
    {
        if (!_acceptPose || Interlocked.Exchange(ref _latestPose, pose) is not null) return;
        if (!DispatcherQueue.TryEnqueue(PresentPose)) Interlocked.Exchange(ref _latestPose, null);
    }

    private void PresentPose()
    {
        var pose = Interlocked.Exchange(ref _latestPose, null);
        if (!_acceptPose || pose is null || _client is not { IsReady: true } client || !_spatial.Current(client.SessionEpoch) ||
            _spatial.ReadPose(pose.Pose) is not { } frame) return;
        Room.ShowFrame(frame);
        _poseUntil = Environment.TickCount64 + 1_500;
        if (!_spatialTimer.IsEnabled) _spatialTimer.Start();
    }

    private void ClearPose()
    {
        _poseUntil = 0;
        Interlocked.Exchange(ref _latestPose, null);
        Room.ShowFrame(null);
    }

    private void UpdateSpatial(Snapshot snapshot)
    {
        ulong epoch = _client?.SessionEpoch ?? 0;
        if (_spatial.Ready && !_spatial.Current(epoch)) ResetSession();
        uint previousMask = _spatial.Mask;
        bool wasTracking = _spatial.LiveTracking;
        _spatial.Update(snapshot, _client?.IsReady == true, epoch, Environment.TickCount64);
        var state = _spatial.State;
        if (previousMask != _spatial.Mask || wasTracking != _spatial.LiveTracking) ClearPose();
        Room.SetFormat((int)_spatial.Mask, state?.Room, _spatial.EditingRoom);
        if (_spatial.RoomRejected) Room.RejectEdit();
        UpdateScene();
        FlushSpatial();
    }

    private void SpatialMode_Changed(object sender, RoutedEventArgs args)
    {
        if (_applyingSpatial || sender is not RadioButton { IsChecked: true, Tag: string mode }) return;
        _spatial.Choose(mode: mode);
        FlushSpatial();
    }

    private void SpatialProfile_Changed(object sender, SelectionChangedEventArgs args)
    {
        if (_applyingSpatial || SpatialProfile.SelectedItem is not ComboBoxItem { Tag: string profile }) return;
        _spatial.Choose(profile: profile);
        FlushSpatial();
    }

    private void Room_LayoutChanged(string layout)
    {
        if (!_spatial.EditRoom(Room.Mask, layout)) { Room.RejectEdit(); return; }
        FlushSpatial();
    }

    private void SendSpatial(object command)
    {
        if (_client is { IsReady: true } client && _spatial.Current(client.SessionEpoch) && client.Send(command))
        {
            _spatialFailed = false;
            return;
        }
        _spatialFailed = true;
        _spatial.Reject(command);
        if (command is SetSpatialRoomCmd) Room.RejectEdit();
    }

    private void FlushSpatial()
    {
        long now = Environment.TickCount64;
        if (_spatial.TakeChoice(now) is { } choice) SendSpatial(choice);
        if (_spatial.TakeRoom(now) is { } room) SendSpatial(room);
        RenderSpatial(now);
    }

    private void Recenter_Click(object sender, RoutedEventArgs args)
    {
        if (_spatial.Recenter() is { } command) SendSpatial(command);
        RenderSpatial(Environment.TickCount64);
    }

    private void Calibrate_Click(object sender, RoutedEventArgs args) => AdvanceCalibration(cancel: false);
    private void CancelCalibration_Click(object sender, RoutedEventArgs args) => AdvanceCalibration(cancel: true);

    private void AdvanceCalibration(bool cancel)
    {
        long now = Environment.TickCount64;
        if (_spatial.BeginStage(now, cancel) is not { } command) return;
        SendSpatial(command);
        RenderSpatial(now);
    }

    private void SpatialTimer_Tick(object? sender, object args)
    {
        long now = Environment.TickCount64;
        if (_poseUntil != 0 && now >= _poseUntil) ClearPose();
        if (_spatial.Expire(now, out bool room))
        {
            if (room) Room.RejectEdit();
            _spatialFailed = true;
            _client?.RequestState();
            RenderSpatial(now);
        }
        else if (_waitingForHold && _spatial.NextStage(now) is not null) RenderSpatial(now);
        if (!_spatial.Waiting && !_waitingForHold && _poseUntil == 0) _spatialTimer.Stop();
    }

    private void RenderSpatial(long now)
    {
        SpatialControls.Visibility = _spatial.Ready ? Visibility.Visible : Visibility.Collapsed;
        _waitingForHold = false;
        if (_spatial.State is not { } state || _spatial.Choice is not { } choice) return;
        _applyingSpatial = true;
        try
        {
            SpatialOff.IsChecked = choice.Mode == "off";
            SpatialFixed.IsChecked = choice.Mode == "fixed";
            SpatialTracked.IsChecked = choice.Mode == "tracked";
            SpatialTracked.Visibility = TrackedDivider.Visibility = _supported ? Visibility.Visible : Visibility.Collapsed;
            SpatialProfile.SelectedIndex = choice.Profile switch { "default" => 0, "h3" => 1, "h20" => 2, _ => -1 };
        }
        finally { _applyingSpatial = false; }
        SpatialOff.IsEnabled = SpatialFixed.IsEnabled = SpatialTracked.IsEnabled = SpatialProfile.IsEnabled = !_spatial.Calibrating;
        ModeHelp.Text = Localize.Get(choice.Mode switch
        {
            "tracked" when !_spatial.LiveTracking => "Spatial_Waiting",
            "tracked" => "Spatial_TrackedHelp",
            "fixed" => "Spatial_FixedHelp",
            _ => "Spatial_OffHelp"
        });
        SoundSettings.Visibility = _spatial.Mask == 3 ? Visibility.Visible : Visibility.Collapsed;
        TrackingActions.Visibility = _supported && choice.Mode == "tracked" ? Visibility.Visible : Visibility.Collapsed;
        RecenterButton.IsEnabled = _spatial.CanRecenter;
        CalibrationPanel.Visibility = state.Calibration is not null && choice.Mode == "tracked" ? Visibility.Visible : Visibility.Collapsed;
        CalibrationPrompt.Text = Localize.Get(state.Calibration switch
        {
            "neutral" => "Spatial_Face",
            "up" => "Spatial_LookUp",
            "return" => "Spatial_FaceAgain",
            "calibrated" => "Spatial_Calibrated",
            _ => "Spatial_CalibrationHelp"
        });
        CalibrateLabel.Text = Localize.Get(state.Calibration switch
        {
            "neutral" or "up" => "Spatial_Next",
            "return" => "Spatial_Finish",
            _ => "Spatial_Calibrate"
        });
        CalibrateButton.IsEnabled = _spatial.NextStage(now) is not null;
        CancelCalibration.Visibility = _spatial.OwnsCalibration ? Visibility.Visible : Visibility.Collapsed;
        _waitingForHold = _spatial.OwnsCalibration && _spatial.LiveTracking && !_spatial.Waiting && !CalibrateButton.IsEnabled;
        if ((_spatial.Waiting || _waitingForHold) && !_spatialTimer.IsEnabled) _spatialTimer.Start();
        SpatialError.Text = state.Error switch
        {
            _ when state.CalibrationError is not null || state.Calibration == "failed" => Localize.Get("Spatial_CalibrationFailed"),
            _ when _spatialFailed || state.EditError is not null => Localize.Get("Spatial_Failed"),
            "Requested HRTF unavailable. Using the default HRTF." => Localize.Get("Spatial_DefaultInUse"),
            "Spatial audio requires the Float32 audio driver." => Localize.Get("Spatial_Driver"),
            null or "" => "",
            _ => Localize.Get("Spatial_Failed")
        };
        ToolTipService.SetToolTip(SpatialError, state.CalibrationError ?? state.EditError ?? state.Error);
        SpatialError.Visibility = string.IsNullOrWhiteSpace(SpatialError.Text) ? Visibility.Collapsed : Visibility.Visible;
    }
}
