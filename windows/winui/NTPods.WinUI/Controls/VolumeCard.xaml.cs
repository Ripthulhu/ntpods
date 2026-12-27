using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Windows.System;

namespace NTPods.WinUI.Controls;

/// Keep the user's volume edit visible until the daemon confirms it.
public sealed partial class VolumeCard : UserControl
{
    public DaemonClient? Client { get; set; }

    private bool _applying;
    private bool _muted;
    private ulong _epoch;
    private DongleState? _dongle;
    private string _deviceId = "";
    private readonly VolumeEditState _edit = new();
    private readonly DispatcherTimer _timeout = new() { Interval = TimeSpan.FromMilliseconds(500) };

    public VolumeCard()
    {
        InitializeComponent();
        VolumeSlider.AddHandler(PointerPressedEvent, new PointerEventHandler((_, _) => BeginInteraction()), true);
        foreach (var routedEvent in new[] { PointerReleasedEvent, PointerCaptureLostEvent, PointerCanceledEvent })
            VolumeSlider.AddHandler(routedEvent, new PointerEventHandler((_, _) => EndInteraction()), true);
        VolumeSlider.AddHandler(KeyDownEvent, new KeyEventHandler((_, e) => { if (IsVolumeKey(e.Key)) BeginInteraction(); }), true);
        VolumeSlider.AddHandler(KeyUpEvent, new KeyEventHandler((_, e) => { if (IsVolumeKey(e.Key)) EndInteraction(); }), true);
        VolumeSlider.LostFocus += (_, _) => EndInteraction();
        _timeout.Tick += (_, _) =>
        {
            _timeout.Stop();
            _edit.Cancel();
            Render();
            Client?.RequestState();
        };
        Unloaded += (_, _) => { _timeout.Stop(); _edit.EndInteraction(); _edit.Cancel(); };
    }

    /// Render the slider / mute state from a daemon Snapshot.
    public void Update(Snapshot s, bool render = true)
    {
        _dongle = DongleHealthPresentation.UsesDongle(s) ? s.Dongle : null;
        string id = _dongle is { } d ? $"dongle:{d.Serial}:{d.Session}:{d.Generation}:{d.PairToken}" : s.DeviceId;
        bool enabled = Client?.IsReady == true && (_dongle?.HasOutputVolume ?? s.Connected);
        if (_deviceId != id || _epoch != s.SessionEpoch) _edit.RetireRoute();
        _deviceId = id;
        _epoch = s.SessionEpoch;
        IsEnabled = enabled;
        _muted = _dongle is null ? s.Muted : _dongle.OutputVolume?.Muted == true;
        _edit.Update(_dongle is null ? s.Volume : _dongle.OutputVolume?.Percent ?? 0, IsEnabled, _dongle?.PcPlaybackOwned);
        if (_edit.Requested is null) _timeout.Stop();
        if (render) Render();
    }

    internal void Render()
    {
        _applying = true;
        try
        {
            VolumeSlider.Value = _edit.Displayed;
            VolumeText.Text = !IsEnabled ? "—" : _muted ? Localize.Get("Volume_Muted") : $"{_edit.Displayed}%";
            MuteToggle.IsChecked = _muted;
        }
        finally
        {
            _applying = false;
        }
    }

    private void Volume_ValueChanged(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (_applying || !IsEnabled) return;
        byte value = (byte)Math.Clamp(Math.Round(e.NewValue), 0, 100);
        if (!_edit.Request(value)) { Render(); return; }
        object? command = _dongle is null ? new SetVolumeCmd { Percent = value } : SetDongleVolumeCmd.For(_dongle, percent: value);
        if (command is null || Client?.Send(command, _epoch) != true) _edit.RetireRoute();
        ArmTimeout();
        Render();
    }

    private void BeginInteraction() { _edit.BeginInteraction(); _timeout.Stop(); }

    private void EndInteraction()
    {
        _edit.EndInteraction();
        ArmTimeout();
        Render();
    }

    private void ArmTimeout()
    {
        _timeout.Stop();
        if (!_edit.Interacting && _edit.Requested is not null) _timeout.Start();
    }

    private static bool IsVolumeKey(VirtualKey key) => key is VirtualKey.Left or VirtualKey.Right or VirtualKey.Up or VirtualKey.Down
        or VirtualKey.Home or VirtualKey.End or VirtualKey.PageUp or VirtualKey.PageDown;

    private void Mute_Click(object sender, RoutedEventArgs e)
    {
        object? command = _dongle is null ? new ToggleMuteCmd() : SetDongleVolumeCmd.For(_dongle, muted: MuteToggle.IsChecked == true);
        if (IsEnabled && command is not null) Client?.Send(command, _epoch);
        // Enqueueing the request does not confirm that Windows muted this route.
        Render();
    }
}
