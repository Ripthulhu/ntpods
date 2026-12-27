using System;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace NTPods.WinUI.Pages;

/// App preferences and device metadata; the host applies theme and feature-visibility changes.
public sealed partial class SettingsPage : UserControl
{
    private DaemonClient? _client;
    private string _displayedDeviceId = "";
    public DaemonClient? Client
    {
        get => _client;
        set
        {
            if (_client is not null) _client.ConnectionChanged -= OnBackendConnectionChanged;
            _client = value;
            PhoneConnection.Client = value;
            if (_client is not null) _client.ConnectionChanged += OnBackendConnectionChanged;
            _nearbyHasSnapshot = false;
            ClearNearbyRequest();
            RenderNearbyBatterySetting();
        }
    }

    /// Raised when the user picks a theme. The host applies it to the window root.
    public event Action<ElementTheme>? ThemeChanged;

    /// Notifies the host to refresh the device page's experimental controls.
    public event Action? ExperimentalVisibilityChanged;

    public void SetCompanionSession(ulong epoch, bool ready) => PhoneConnection.SetSession(epoch, ready);
    public void UpdateCompanionStatus(CompanionStatus status) => PhoneConnection.Apply(status);
    public void CompleteCompanion(DaemonEvent.CommandResult result, ulong epoch) => PhoneConnection.Complete(result, epoch);

    private bool _applyingLang;
    private bool _applyingPreferences = true;
    private bool _applyingStartup;
    private bool _applyingNearbyBattery;
    private bool _nearbyHasSnapshot;
    private bool _nearbyReported;
    private bool? _nearbyRequested;
    private readonly DispatcherTimer _nearbyTimeout = new() { Interval = TimeSpan.FromSeconds(5) };
    private readonly AutoHideScrollbars _scrollbars;

    public SettingsPage()
    {
        InitializeComponent();
        _scrollbars = new AutoHideScrollbars(PageScrollViewer);
        _nearbyTimeout.Tick += (_, _) =>
        {
            ClearNearbyRequest();
            RenderNearbyBatterySetting();
            ShowNearbyBatteryFailure();
            Client?.RequestState();
        };

        RefreshStartupSetting();

        try
        {
            VersionText.Text = AppVersion.Read(System.Reflection.Assembly.GetExecutingAssembly());
        }
        catch { }

        InitLanguageCombo();
        var island = AppSettings.Island;
        IslandConnections.IsOn = island.Connections;
        IslandHandoffs.IsOn = island.Handoffs;
        IslandModes.IsOn = island.ListeningModes;
        _applyingPreferences = false;
    }

    /// Select the saved language without writing it back during initialization.
    private void InitLanguageCombo()
    {
        _applyingLang = true;
        try
        {
            var tag = AppSettings.LanguageTag;
            foreach (var obj in LanguageCombo.Items)
                if (obj is ComboBoxItem item && (string)(item.Tag ?? "") == tag)
                {
                    LanguageCombo.SelectedItem = item;
                    break;
                }
            if (LanguageCombo.SelectedItem is null) LanguageCombo.SelectedIndex = 0; // System
        }
        finally { _applyingLang = false; }
    }

    private void Language_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_applyingLang) return;
        var tag = (LanguageCombo.SelectedItem as ComboBoxItem)?.Tag as string ?? "";
        bool saved = AppSettings.SetLanguageTag(tag);
        Loc.Instance.SetCulture(tag);
        ShowSaveResult(saved);
    }

    public void InitThemeSelector(int index)
    {
        _applyingPreferences = true;
        try { if (index >= 0 && index <= 2) ThemeButtons.SelectedIndex = index; }
        finally { _applyingPreferences = false; }
    }

    private void ThemeButtons_SizeChanged(object sender, SizeChangedEventArgs e) =>
        ThemeButtons.MaxColumns = e.NewSize.Width < 400 ? 1 : 3;

    public void InitExperimentalSetting()
    {
        _applyingPreferences = true;
        try { ExperimentalSetting.IsOn = AppSettings.EnableExperimental; }
        finally { _applyingPreferences = false; }
    }

    private void Island_Toggled(object sender, RoutedEventArgs e)
    {
        if (_applyingPreferences) return;
        ShowSaveResult(AppSettings.SetIsland(new(IslandConnections.IsOn, IslandHandoffs.IsOn, IslandModes.IsOn)));
    }

    private void ExperimentalSetting_Toggled(object sender, RoutedEventArgs e)
    {
        if (_applyingPreferences) return;
        ShowSaveResult(AppSettings.SetEnableExperimental(ExperimentalSetting.IsOn));
        ExperimentalVisibilityChanged?.Invoke();
    }

    private void StartupSetting_Toggled(object sender, RoutedEventArgs e)
    {
        if (_applyingStartup) return;
        SetStartupEnabled(StartupSetting.IsOn);
    }

    private void OnBackendConnectionChanged(bool connected) => DispatcherQueue.TryEnqueue(() =>
    {
        if (!connected)
        {
            _nearbyHasSnapshot = false;
            ClearNearbyRequest();
        }
        RenderNearbyBatterySetting();
    });

    private void NearbyBatterySetting_Toggled(object sender, RoutedEventArgs e)
    {
        if (_applyingNearbyBattery) return;
        if (!_nearbyHasSnapshot || Client?.IsReady != true || _nearbyRequested is not null)
        {
            RenderNearbyBatterySetting();
            return;
        }
        bool requested = NearbyBatterySetting.IsOn;
        if (requested == _nearbyReported) return;
        _nearbyRequested = requested;
        if (Client.Send(new SetBleScanWhileConnectedCmd { Enabled = requested }))
        {
            if (SettingsInfoBar.Message == Localize.Get("SettingsNearbyBattery.UpdateFailed")) SettingsInfoBar.IsOpen = false;
            _nearbyTimeout.Start();
        }
        else { ClearNearbyRequest(); ShowNearbyBatteryFailure(); }
        RenderNearbyBatterySetting();
    }

    private void ClearNearbyRequest()
    {
        _nearbyTimeout.Stop();
        _nearbyRequested = null;
    }

    private void RenderNearbyBatterySetting()
    {
        _applyingNearbyBattery = true;
        try
        {
            NearbyBatterySetting.IsOn = _nearbyRequested ?? _nearbyReported;
            NearbyBatterySetting.IsEnabled = _nearbyHasSnapshot && Client?.IsReady == true && _nearbyRequested is null;
        }
        finally { _applyingNearbyBattery = false; }
    }

    private void ShowNearbyBatteryFailure()
    {
        SettingsInfoBar.ActionButton = null;
        SettingsInfoBar.Severity = InfoBarSeverity.Error;
        SettingsInfoBar.Message = Localize.Get("SettingsNearbyBattery.UpdateFailed");
        SettingsInfoBar.IsOpen = true;
    }

    private void SetStartupEnabled(bool on)
    {
        try
        {
            StartupService.SetEnabled(on);
            SettingsInfoBar.IsOpen = false;
        }
        catch (Exception ex)
        {
            SettingsInfoBar.Severity = InfoBarSeverity.Error;
            SettingsInfoBar.Message = Localize.Get("SettingsStartup.WriteFailed", ex.Message);
            SettingsInfoBar.IsOpen = true;
        }
        RefreshStartupSetting();
    }

    private void RefreshStartupSetting()
    {
        _applyingStartup = true;
        SettingsInfoBar.ActionButton = null;
        try
        {
            var state = StartupService.ReadState();
            StartupSetting.IsOn = state.Enabled;
            StartupSetting.IsEnabled = true;
            if (!state.Enabled && state.HasEntries)
            {
                if (!SettingsInfoBar.IsOpen)
                {
                    SettingsInfoBar.Severity = InfoBarSeverity.Warning;
                    SettingsInfoBar.Message = Localize.Get("SettingsStartup.Incomplete");
                    SettingsInfoBar.IsOpen = true;
                }
                var remove = new Button { Content = Localize.Get("SettingsStartup.Remove") };
                remove.Click += (_, _) => SetStartupEnabled(false);
                SettingsInfoBar.ActionButton = remove;
            }
        }
        catch (Exception ex)
        {
            StartupSetting.IsOn = false;
            StartupSetting.IsEnabled = false;
            SettingsInfoBar.Severity = InfoBarSeverity.Error;
            SettingsInfoBar.Message = Localize.Get("SettingsStartup.ReadFailed", ex.Message);
            SettingsInfoBar.IsOpen = true;
        }
        finally { _applyingStartup = false; }
    }

    private void Theme_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_applyingPreferences) return;
        var index = ThemeButtons.SelectedIndex;
        bool saved = AppSettings.SetLocalThemeIndex(index);
        ShowSaveResult(saved);
        if (saved) Client?.SetCompanionPreference("theme", index switch { 1 => "light", 2 => "dark", _ => "system" });
        ThemeChanged?.Invoke(index switch
        {
            1 => ElementTheme.Light,
            2 => ElementTheme.Dark,
            _ => ElementTheme.Default,
        });
    }

    private void ShowSaveResult(bool saved)
    {
        if (saved)
        {
            if (SettingsInfoBar.Message == Localize.Get("Settings.SaveFailed")) SettingsInfoBar.IsOpen = false;
            return;
        }
        SettingsInfoBar.ActionButton = null;
        SettingsInfoBar.Severity = InfoBarSeverity.Error;
        SettingsInfoBar.Message = Localize.Get("Settings.SaveFailed");
        SettingsInfoBar.IsOpen = true;
    }

    /// Keep host preferences separate from the displayed AirPods metadata.
    public void UpdateDeviceInfo(Snapshot s)
    {
        PhoneConnection.Update(s);
        _nearbyReported = s.BleScanWhileConnected;
        _nearbyHasSnapshot = Client?.IsReady == true;
        if (!_nearbyHasSnapshot || _nearbyRequested == _nearbyReported) ClearNearbyRequest();
        RenderNearbyBatterySetting();
        var device = Controls.SelectedDevicePresentation.Project(s, (ulong)DateTimeOffset.UtcNow.ToUnixTimeMilliseconds());
        ModelText.Text = FriendlyModel(device.Model);
        FirmwareText.Text = string.IsNullOrWhiteSpace(device.Firmware) ? "—" : device.Firmware;
        if (_displayedDeviceId != device.DeviceId || SerialText.Text != device.Serial) RevealInfo.IsChecked = false;
        _displayedDeviceId = device.DeviceId;
        SerialText.Text = device.Serial;
        SerialRow.Visibility = SerialDivider.Visibility = string.IsNullOrWhiteSpace(device.Serial) ? Visibility.Collapsed : Visibility.Visible;
    }

    /// Map a known model number to a friendly name, else show the raw number.
    private static string FriendlyModel(string model) => string.IsNullOrWhiteSpace(model) ? "—" :
        DeviceModels.Find(model) is { Known: true } profile ? $"{profile.Name} ({model})" : model;

    // Covering the serial visually still leaves it available to screen readers.
    private void RevealInfo_Toggled(object sender, RoutedEventArgs e)
    {
        bool show = RevealInfo.IsChecked == true;
        SerialText.Visibility = show ? Visibility.Visible : Visibility.Collapsed;
        InfoBlur.Visibility = show ? Visibility.Collapsed : Visibility.Visible;
    }

}
