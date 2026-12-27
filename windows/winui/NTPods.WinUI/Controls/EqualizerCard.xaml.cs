using System;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;

namespace NTPods.WinUI.Controls;

public sealed partial class EqualizerCard : UserControl
{
    public DaemonClient? Client { get; set; }
    public Func<object, bool>? SendCommand { get; set; }
    private Snapshot _snapshot = new();
    private bool _applying = true;
    private readonly EqualizerEditState _edit = new();
    private readonly DispatcherTimer _debounce = new() { Interval = TimeSpan.FromMilliseconds(150) };
    private bool _ready;
    private string _owner = "";
    private readonly DispatcherTimer _requestTimeout = new() { Interval = TimeSpan.FromSeconds(10) };

    public EqualizerCard()
    {
        InitializeComponent();
        _debounce.Tick += (_, _) => { _debounce.Stop(); _ready = true; Flush(); };
        _requestTimeout.Tick += (_, _) =>
        {
            _requestTimeout.Stop();
            _edit.Cancel();
            Render();
        };
        Unloaded += (_, _) =>
        {
            _requestTimeout.Stop();
            _debounce.Stop();
            _ready = false;
            _edit.Cancel();
        };
        Loaded += (_, _) => Render();
        _applying = false;
        Update(_snapshot);
    }

    public void Update(Snapshot s)
    {
        _snapshot = s;
        _owner = LiveSettingScope.For(s, Client?.SessionEpoch ?? 0);
        _edit.Update(s, Available(s) && Client?.IsReady == true, Client?.SessionEpoch ?? 0);
        if (_edit.Requested is null) _requestTimeout.Stop();
        Render();
        if (_ready) Flush();
    }

    private bool Supported(Snapshot s) => SendCommand is null ? DeviceModels.CustomEq(s) : DongleHealthPresentation.ShowDongleEq(s);

    private bool Available(Snapshot s) => s.Connected && !s.LinkStale && s.DeviceId.Length > 0 && Supported(s) &&
        (SendCommand is null || !s.Dongle.MicrophoneActive &&
            (s.EqPending is not null || !DongleHealthPresentation.Busy(s.Dongle.Health)));

    private void Render()
    {
        var s = _snapshot;
        bool supported = Supported(s);
        bool available = Available(s) && Client?.IsReady == true;
        LowSlider.IsEnabled = MidSlider.IsEnabled = HighSlider.IsEnabled = available && _edit.CanEditBands;
        var eq = _edit.Bands;
        _applying = true;
        try
        {
            LowSlider.Value = eq.Low;
            MidSlider.Value = eq.Mid;
            HighSlider.Value = eq.High;
        }
        finally { _applying = false; }
        RecommendedButton.IsEnabled = available;
        string status = Localize.Get(!s.Connected ? "DeviceSetting.Disconnected" :
            s.LinkStale ? "DeviceSetting.Stale" :
            !supported ? "Equalizer.Unsupported" :
            !available && SendCommand is not null ? s.Dongle.MicrophoneActive ? "DeviceControls.RefreshHint" : "Dongle_Busy" :
            _edit.Dirty ? "DeviceSetting.Unsent" :
            s.EqPending is not null || _edit.Requested is not null ? "DeviceSetting.Pending" :
            s.Eq is null ? "Equalizer.Unknown" :
            s.Eq.Mode == 1 ? "Equalizer.RecommendedActive" : "Equalizer.CustomActive");
        var displayed = _edit.Displayed;
        bool showPreset = displayed is not null;
        StatusText.Text = showPreset
            ? Localize.Get(displayed!.Mode == 1 ? "Equalizer.RecommendedActive" : "Equalizer.CustomActive") : "";
        StatusText.Visibility = showPreset ? Visibility.Visible : Visibility.Collapsed;
        AutomationProperties.SetHelpText(this, status);
        AutomationProperties.SetHelpText(RecommendedButton, status);
        AutomationProperties.SetHelpText(LowSlider, status);
        AutomationProperties.SetHelpText(MidSlider, status);
        AutomationProperties.SetHelpText(HighSlider, status);
        ToolTipService.SetToolTip(this, available && !_edit.Dirty && s.EqPending is null && _edit.Requested is null && showPreset ? null : status);
        ValuesText.Text = Localize.Get("Equalizer.Values", (int)LowSlider.Value, (int)MidSlider.Value, (int)HighSlider.Value);
    }

    private void Band_Changed(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (_applying || !_edit.CanEditBands || !Available(_snapshot)) return;
        _edit.Edit(new Equalizer { Mode = 2, Low = (byte)LowSlider.Value, Mid = (byte)MidSlider.Value, High = (byte)HighSlider.Value });
        _ready = false;
        if (!_debounce.IsEnabled) _debounce.Start();
        Render();
    }

    private void Recommended_Click(object sender, RoutedEventArgs e)
    {
        if (!RecommendedButton.IsEnabled || Client is null) return;
        _edit.Edit(EqualizerEditState.Recommended);
        _debounce.Stop();
        _ready = true;
        Flush();
        Render();
    }

    private void Flush()
    {
        if (!Available(_snapshot) || Client?.IsReady != true ||
            _owner != LiveSettingScope.For(_snapshot, Client.SessionEpoch) || _edit.Take() is not { } requested) return;
        _requestTimeout.Stop();
        _requestTimeout.Start();
        bool sent = SendCommand is { } send
            ? _snapshot.Eq is { } expected && send(new SetDongleEqCmd {
                DeviceId = _snapshot.DeviceId, PairToken = _snapshot.Dongle.PairToken,
                Expected = expected, Requested = requested })
            : Client.Send(new SetEqCmd { DeviceId = _snapshot.DeviceId, Mode = requested.Mode,
                Low = requested.Low, Mid = requested.Mid, High = requested.High });
        if (!sent) _edit.Cancel();
        Render();
    }
}
