using System;
using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;
using NTPods.WinUI.Tray;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;

namespace NTPods.WinUI.Popup;

/// Tray menu content; the host window handles positioning, dismissal and action callbacks.
public sealed partial class TrayMenuView : UserControl
{
    public Action<byte, string>? OnAnc;
    public Action<string, ulong>? OnMute;
    public Action? OnOpen;
    public Action? OnBatteries;
    public Action? OnQuit;
    public Action? OnDismiss;
    private string? _imageUri;
    private Snapshot? _native;
    private readonly DeviceArtworkState _artwork = new();

    public TrayMenuView()
    {
        InitializeComponent();
    }

    /// Fill the menu from the latest snapshot.
    internal void Apply(TrayPresentation tray)
    {
        var s = tray.Device;
        _native = tray.Native;
        HeaderName.Text = tray.Name;

        var model = _artwork.Update(s, AppSettings.LastModel, AppSettings.LastDeviceId);
        string imageUri = DeviceArt.MainImage(model, DeviceModels.Headphone(s));
        try
        {
            if (_imageUri != imageUri)
            {
                HeaderImage.Source = new BitmapImage(new Uri(imageUri));
                _imageUri = imageUri;
            }
        }
        catch { }

        var (status, readings) = tray.BatteryText("  ·  ");
        BatteryText.Text = status + "\n" + (readings.Length > 0 ? readings : Localize.Get("Tray_NoBatteryData"));
        string freshness = BatteryPresentation.FreshnessText(s);
        AutomationProperties.SetHelpText(BatteryText, freshness);
        ToolTipService.SetToolTip(BatteryText, string.IsNullOrEmpty(freshness) ? null : freshness);

        AncLabel.Text = Localize.Get("NoiseControlTitle_Text");
        AncOffText.Text = Localize.Get("Anc_Off");
        AncNcText.Text = Localize.Get("Anc_NoiseCancellation");
        AncTransText.Text = Localize.Get("Anc_Transparency");
        AncAdaptiveText.Text = Localize.Get("Anc_Adaptive");
        AutomationProperties.SetName(AncOffRow, AncOffText.Text);
        AutomationProperties.SetName(AncNcRow, AncNcText.Text);
        AutomationProperties.SetName(AncTransRow, AncTransText.Text);
        AutomationProperties.SetName(AncAdaptiveRow, AncAdaptiveText.Text);

        AncLabel.Visibility = AncNcRow.Visibility = AncTransRow.Visibility = DeviceModels.Listening(s) ? Visibility.Visible : Visibility.Collapsed;
        AncOffRow.Visibility = DeviceModels.OffAvailable(s) ? Visibility.Visible : Visibility.Collapsed;
        AncAdaptiveRow.Visibility = DeviceModels.Adaptive(s) ? Visibility.Visible : Visibility.Collapsed;

        AncOffRow.IsEnabled = CanSetMode(1);
        AncNcRow.IsEnabled = CanSetMode(2);
        AncTransRow.IsEnabled = CanSetMode(3);
        AncAdaptiveRow.IsEnabled = CanSetMode(4);
        MuteRow.IsEnabled = _native?.Connected == true;
        AncOffRow.IsChecked = tray.NoiseMode == 1;
        AncNcRow.IsChecked = tray.NoiseMode == 2;
        AncTransRow.IsChecked = tray.NoiseMode == 3;
        AncAdaptiveRow.IsChecked = tray.NoiseMode == 4;
        AncOffCheck.Visibility = Check(tray.NoiseMode == 1);
        AncNcCheck.Visibility = Check(tray.NoiseMode == 2);
        AncTransCheck.Visibility = Check(tray.NoiseMode == 3);
        AncAdaptiveCheck.Visibility = Check(tray.NoiseMode == 4);

        MuteText.Text = Localize.Get(s.Muted ? "Action_Unmute" : "Action_Mute");
        OpenText.Text = Localize.Get("Action_Open");
        BatteriesText.Text = Localize.Get("Tray.ShowBatteries");
        BatteriesRow.Visibility = OnBatteries is null ? Visibility.Collapsed : Visibility.Visible;
        AutomationProperties.SetName(BatteriesRow, BatteriesText.Text);
        QuitText.Text = Localize.Get("Action_Quit");
    }

    private static Visibility Check(bool on) => on ? Visibility.Visible : Visibility.Collapsed;

    private void Fire(Action? a)
    {
        try { a?.Invoke(); } finally { OnDismiss?.Invoke(); }
    }

    private bool CanSetMode(byte mode) => _native is { } native && ListeningModePolicy.CanSend(native, false, 0x0D, mode);

    private void SetMode(byte mode)
    {
        if (_native is { } native && CanSetMode(mode)) Fire(() => OnAnc?.Invoke(mode, native.DeviceId));
    }

    private void AncOff_Click(object s, RoutedEventArgs e) => SetMode(1);
    private void AncNc_Click(object s, RoutedEventArgs e) => SetMode(2);
    private void AncTrans_Click(object s, RoutedEventArgs e) => SetMode(3);
    private void AncAdaptive_Click(object s, RoutedEventArgs e) => SetMode(4);
    private void Mute_Click(object s, RoutedEventArgs e)
    {
        if (_native is { Connected: true } native) Fire(() => OnMute?.Invoke(native.DeviceId, native.SessionEpoch));
    }
    private void Open_Click(object s, RoutedEventArgs e) => Fire(() => OnOpen?.Invoke());
    private void Batteries_Click(object s, RoutedEventArgs e) => Fire(OnBatteries);
    private void Quit_Click(object s, RoutedEventArgs e) => Fire(() => OnQuit?.Invoke());
}
