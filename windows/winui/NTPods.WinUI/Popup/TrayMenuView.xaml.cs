using System;
using NTPods.WinUI.Tray;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Controls;
using NTPods.WinUI.Services;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace NTPods.WinUI.Popup;

/// Tray menu content; the host window handles positioning, dismissal and action callbacks.
public sealed partial class TrayMenuView : UserControl
{
    public Action<object, ulong>? OnCommand;
    public Action? OnOpen;
    public Action? OnBatteries;
    public Action? OnQuit;
    public Action? OnDismiss;
    private string? _imageUri;
    private TrayPresentation? _tray;
    private object? _muteCommand;
    private readonly DeviceArtworkState _artwork = new();

    public TrayMenuView()
    {
        InitializeComponent();
    }

    /// Fill the menu from the latest snapshot.
    internal void Apply(TrayPresentation tray)
    {
        _tray = tray;
        var s = tray.Device;
        HeaderName.Text = tray.Name;

        var model = _artwork.Update(s, AppSettings.LastModel, AppSettings.LastDeviceId);
        string imageUri = DeviceArt.MainImage(model, DeviceModels.Headphone(s));
        try
        {
            if (_imageUri != imageUri)
            {
                HeaderImage.Source = ArtworkTransitions.CreateBitmap(HeaderImage, imageUri);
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

        var controls = tray.Controls;
        AncLabel.Visibility = AncNcRow.Visibility = AncTransRow.Visibility = DeviceModels.Listening(controls) ? Visibility.Visible : Visibility.Collapsed;
        AncOffRow.Visibility = DeviceModels.OffAvailable(controls) ? Visibility.Visible : Visibility.Collapsed;
        AncAdaptiveRow.Visibility = DeviceModels.Adaptive(controls) ? Visibility.Visible : Visibility.Collapsed;

        AncOffRow.IsEnabled = ListeningModePolicy.CanSend(controls, false, 0x0D, 1);
        AncNcRow.IsEnabled = ListeningModePolicy.CanSend(controls, false, 0x0D, 2);
        AncTransRow.IsEnabled = ListeningModePolicy.CanSend(controls, false, 0x0D, 3);
        AncAdaptiveRow.IsEnabled = ListeningModePolicy.CanSend(controls, false, 0x0D, 4);
        bool dongle = DongleHealthPresentation.UsesDongle(tray.Source);
        bool muted = dongle ? s.Dongle.OutputVolume?.Muted == true : s.Muted;
        _muteCommand = dongle ? SetDongleVolumeCmd.For(s.Dongle, muted: !muted) : s.Connected ? new ToggleMuteCmd() : null;
        MuteRow.IsEnabled = _muteCommand is not null;
        AncOffRow.IsChecked = tray.NoiseMode == 1;
        AncNcRow.IsChecked = tray.NoiseMode == 2;
        AncTransRow.IsChecked = tray.NoiseMode == 3;
        AncAdaptiveRow.IsChecked = tray.NoiseMode == 4;
        AncOffCheck.Visibility = Check(tray.NoiseMode == 1);
        AncNcCheck.Visibility = Check(tray.NoiseMode == 2);
        AncTransCheck.Visibility = Check(tray.NoiseMode == 3);
        AncAdaptiveCheck.Visibility = Check(tray.NoiseMode == 4);

        MuteText.Text = Localize.Get(muted ? "Action_Unmute" : "Action_Mute");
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

    private void ChooseMode(byte mode)
    {
        if (_tray is { } tray && tray.AncCommand(mode) is { } command) Fire(() => OnCommand?.Invoke(command, tray.Source.SessionEpoch));
    }

    private void AncOff_Click(object s, RoutedEventArgs e) => ChooseMode(1);
    private void AncNc_Click(object s, RoutedEventArgs e) => ChooseMode(2);
    private void AncTrans_Click(object s, RoutedEventArgs e) => ChooseMode(3);
    private void AncAdaptive_Click(object s, RoutedEventArgs e) => ChooseMode(4);
    private void Mute_Click(object s, RoutedEventArgs e)
    {
        if (_tray is { } tray && _muteCommand is { } command) Fire(() => OnCommand?.Invoke(command, tray.Source.SessionEpoch));
    }
    private void Open_Click(object s, RoutedEventArgs e) => Fire(() => OnOpen?.Invoke());
    private void Batteries_Click(object s, RoutedEventArgs e) => Fire(OnBatteries);
    private void Quit_Click(object s, RoutedEventArgs e) => Fire(() => OnQuit?.Invoke());
}
