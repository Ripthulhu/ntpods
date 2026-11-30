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
    private bool _waitForRelease;
    private DongleState? _dongle;
    private string _deviceId = "";
    private readonly VolumeEditState _edit = new();
    private readonly DispatcherTimer _timeout = new() { Interval = TimeSpan.FromSeconds(5) };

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
        Unloaded += (_, _) => { _timeout.Stop(); _waitForRelease = false; _edit.Cancel(); };
    }

    /// Render the slider / mute state from a daemon Snapshot.
    public void Update(Snapshot s)
    {
        _dongle = DongleHealthPresentation.UsesDongle(s) ? s.Dongle : null;
        string id = _dongle is { } d ? $"dongle:{d.Session}:{d.Generation}:{d.PairToken}" : s.DeviceId;
        if (_deviceId != id)
        {
            _waitForRelease |= _edit.Interacting;
            _deviceId = id;
            _edit.Cancel();
        }
        IsEnabled = Client?.IsReady == true && (_dongle?.HasOutputVolume ?? s.Connected);
        _waitForRelease |= !IsEnabled && _edit.Interacting;
        _muted = _dongle is null ? s.Muted : _dongle.OutputVolume?.Muted == true;
        _edit.Update(_dongle is null ? s.Volume : _dongle.OutputVolume?.Percent ?? 0, IsEnabled);
        if (_edit.Requested is null) _timeout.Stop();
        Render();
    }

    private void Render()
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
        if (_waitForRelease) { Render(); return; }
        byte value = (byte)Math.Clamp(Math.Round(e.NewValue), 0, 100);
        _edit.Request(value);
        object? command = _dongle is null ? new SetVolumeCmd { Percent = value } : SetDongleVolumeCmd.For(_dongle, percent: value);
        if (command is null || Client?.Send(command) != true) _edit.Cancel();
        ArmTimeout();
        Render();
    }

    private void BeginInteraction() { _edit.BeginInteraction(); _timeout.Stop(); }

    private void EndInteraction()
    {
        _waitForRelease = false;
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
        if (command is null || Client?.Send(command) != true) Render();
    }
}
