using System.ComponentModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

public sealed partial class BatteryHealthCard : UserControl
{
    public DaemonClient? Client { get; set; }
    private BatteryHealth? _health;
    private string? _device;
    private bool _failed;
    private bool _micActive;

    public BatteryHealthCard()
    {
        InitializeComponent();
        Loaded += (_, _) => { Loc.Instance.PropertyChanged += LanguageChanged; Render(); };
        Unloaded += (_, _) => Loc.Instance.PropertyChanged -= LanguageChanged;
    }

    private void LanguageChanged(object? sender, PropertyChangedEventArgs args) => Render();

    public void Update(Snapshot state)
    {
        var next = state.Connected && !state.LinkStale && !DongleHealthPresentation.UsesDongle(state)
            && state.DeviceId is { Length: 12 } && state.DeviceId.All(Uri.IsHexDigit)
            ? state.BatteryHealth : null;
        bool mic = state.MicCaptureActive || state.MicUplinkActive;
        if (_health == next && _device == state.DeviceId && _micActive == mic) return;
        if (_device != state.DeviceId || _health?.Session != next?.Session)
        {
            _failed = false;
            Health.IsExpanded = false;
        }
        _health = next;
        _device = state.DeviceId;
        _micActive = mic;
        Render();
    }

    private void Read_Click(object sender, RoutedEventArgs args)
    {
        if (_health is not { CanRead: true } health || _micActive || _device is null) return;
        _failed = Client?.Send(new ReadBatteryHealthCmd { DeviceId = _device, Session = health.Session }) != true;
        Render();
    }

    private void Render()
    {
        Visibility = _health == null ? Visibility.Collapsed : Visibility.Visible;
        if (_health is not { } health)
        {
            Results.Text = Status.Text = "";
            Progress.IsIndeterminate = false;
            return;
        }
        var lines = new List<string>();
        AddReport("BatteryLeftLabel.Text", health.Left);
        AddReport("BatteryRightLabel.Text", health.Right);
        AddReport("BatteryCaseLabel.Text", health.Case);
        Results.Text = string.Join(Environment.NewLine, lines);
        Results.Visibility = lines.Count == 0 ? Visibility.Collapsed : Visibility.Visible;
        Status.Text = health.ReconnectRequired ? Localize.Get("BatteryHealth.Reconnect")
            : _micActive ? Localize.Get("BatteryHealth.Microphone")
            : health.Unavailable || _failed ? Localize.Get("BatteryHealth.Unavailable") : "";
        Status.Visibility = Status.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        Read.IsEnabled = health.CanRead && !_micActive;
        Progress.Visibility = health.Pending ? Visibility.Visible : Visibility.Collapsed;
        Progress.IsIndeterminate = health.Pending;

        void AddReport(string label, BatteryHealthReport? report)
        {
            if (report is null) return;
            if (lines.Count > 0) lines.Add("");
            var when = DateTimeOffset.FromUnixTimeMilliseconds(report.ReceivedMs).ToLocalTime().ToString("g");
            lines.Add(Localize.Get(label) + " · " + Localize.Get("BatteryHealth.Received", when));
            if (report.Cycles is { } cycles) lines.Add(Localize.Get("BatteryHealth.Cycles", cycles));
            if (report.CapacityDeciMah is { } capacity)
                lines.Add(Localize.Get("BatteryHealth.Capacity", (capacity / 10.0).ToString("0.#")));
            if (report.TemperatureC is [var low, var average, var high])
                lines.Add(Localize.Get("BatteryHealth.Temperature", low, average, high));
            if (report.ChargingSeconds is { } total)
                lines.Add(Localize.Get("BatteryHealth.Charging", (total / 3600.0).ToString("0.##")));
            if (report.WirelessSeconds is { } wireless)
            {
                var line = Localize.Get("BatteryHealth.Wireless", (wireless / 3600.0).ToString("0.##"));
                if (report.ChargingSeconds is { } seconds && seconds > 0 && wireless <= seconds)
                    line += $" ({(double)wireless / seconds:P1})";
                lines.Add(line);
            }
        }
    }
}
