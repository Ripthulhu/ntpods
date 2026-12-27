using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;
using NTPods.WinUI.Controls;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.System;

namespace NTPods.WinUI.Pages;

/// Fans each snapshot out to the device controls.
public sealed partial class DevicePage : UserControl
{
    public event Action? SettingsRequested;
    public event Action? PairingRequested;
    private DaemonClient? _client;
    private readonly AutoHideScrollbars _scrollbars;
    private readonly DeviceViewIdentity _identity = new();
    private readonly ChargeToFullStatus _chargeToFull = new();
    private readonly SectionTransitions _sections;
    private Snapshot _snapshot = new();
    private string _displayedDeviceId = "";
    private CompanionPreferences _preferences = new();
    private string? _caseInformationTarget;
    private string? _caseInformationPreviousDevice;
    private long _caseInformationDeadline;
    private bool _finderWindowActive;
    private bool _finderReady;
    private string _page = "main";
    private readonly Dictionary<string, (double Offset, Button? Origin)> _returnPoints = new();
    private readonly Dictionary<string, (StackPanel Panel, string Title)> _pages;

    /// The daemon client, propagated to the header + every command-sending card.
    public DaemonClient? Client
    {
        get => _client;
        set
        {
            _client = value;
            Header.Client = value;
            DongleCard.Client = value;
            VolumeCard.Client = value;
            EqualizerCard.Client = value;
            DeviceSettingsCard.Client = value;
            StemShortcuts.Client = value;
            CompanionCard.Client = value;
            NoiseControlCard.Client = value;
            FeaturesCard.Client = value;
            MicCard.Client = value;
            HeartRateCard.Client = value;
            HeadTrackingCard.Client = value;
            HearingAidCard.Client = value;
            TransparencyCard.Client = value;
            AccommodationsCard.Client = value;
            HardwareDiagnosticsCard.Client = value;
            BatteryHealthCard.Client = value;
            NearbyFinderCard.Client = value;
            NearbyCaseCard.Client = value;
        }
    }

    public DevicePage()
    {
        InitializeComponent();
        _pages = new()
        {
            ["heart"] = (HeartRatePage, "HeartRateTitle.Text"),
            ["left"] = (HoldPage, "Apple.PressHold"), ["right"] = (HoldPage, "Apple.PressHold"),
            ["calls"] = (CallPage, "Apple.CallControls"), ["microphone"] = (MicrophonePage, "Apple.MicrophoneMode"),
            ["equalizer"] = (EqualizerPage, "Apple.Equalizer"), ["hearing"] = (HearingPage, "Apple.HearingAid"),
            ["protection"] = (ProtectionPage, "Apple.HearingProtection"), ["accessibility"] = (AccessibilityPage, "Apple.Accessibility"),
            ["accommodations"] = (AccommodationsPage, "Accommodations.Title"), ["transparency"] = (TransparencyPage, "Apple.Transparency"),
            ["playback"] = (PlaybackPage, "DeviceControls.Playback"), ["headtracking"] = (HeadTrackingPage, "Spatial_Title"),
            ["finder"] = (FinderPage, "NearbyFinder.Title"), ["case"] = (CasePage, "NearbyCase.Title"),
            ["multipoint"] = (MultipointPage, "MultipointTitle.Text"), ["hardware"] = (HardwarePage, "HardwareChecks.Title"),
            ["about"] = (AboutPage, "SettingsAbout.Text")
        };
        DeviceSettingsCard.PlaceQuickControls(GameModeHost, AutoPauseHost);
        DeviceSettingsCard.MoveRows(EarDetectionRows, 0x0A, ControlId.SmartRoutingMode);
        DeviceSettingsCard.MoveRows(SleepRows, 0x35);
        DeviceSettingsCard.MoveRows(OptimizedRows, 0x3B);
        DeviceSettingsCard.MoveRows(MicrophoneRows, 0x01);
        DeviceSettingsCard.MoveRows(HoldRows, 0x16, 0x1A);
        DeviceSettingsCard.MoveRows(CallRows, 0x24);
        DeviceSettingsCard.MoveRows(PressSpeedRows, 0x17);
        DeviceSettingsCard.MoveRows(HoldDurationRows, 0x18);
        DeviceSettingsCard.MoveRows(OneBudRows, 0x1B);
        DeviceSettingsCard.MoveRows(ToneVolumeRows, 0x1F);
        DeviceSettingsCard.MoveRows(VolumeControlRows, 0x25);
        DeviceSettingsCard.MoveRows(SwipeSpeedRows, 0x23);
        ProtectionHost.Content = DeviceSettingsCard.TakeHearingProtection();
        DeviceSettingsCard.MoveRows(En352Rows, ControlId.En352Protection);
        OffListeningHost.Content = FeaturesCard.TakeOffListeningMode();
        AccommodationsCard.TransparencyRequested += () =>
            OpenPage("transparency", AccommodationsCard.FindName("TransparencyButton") as Button);
        SubpageBackButton.KeyboardAccelerators.Add(new KeyboardAccelerator
        {
            Key = VirtualKey.Left, Modifiers = VirtualKeyModifiers.Menu, ScopeOwner = this
        });
        SubpageBackButton.KeyboardAccelerators.Add(new KeyboardAccelerator { Key = VirtualKey.GoBack, ScopeOwner = this });
        CompanionCard.LocalBusy = () => DeviceSettingsCard.PlaybackPending;
        DeviceSettingsCard.PlaybackPendingChanged += CompanionCard.RefreshLocalBusy;
        Header.SettingsRequested += () => SettingsRequested?.Invoke();
        Header.PairingRequested += () => PairingRequested?.Invoke();
        _scrollbars = new AutoHideScrollbars(PageScrollViewer);
        _sections = new SectionTransitions(this, MainSections, DeviceSections, HealthSections,
            AudioRows, ConnectionRows, FindRows, AboutRows)
        {
            FadeOnly = [MainSections, .. _pages.Values.Select(page => page.Panel).Distinct()]
        };
        // Hearing assistance remains an opt-in for supported models.
        ApplyExperimentalVisibility();
        Unloaded += async (_, _) =>
        {
            StopEditing();
            await StopNearbyCaseInformationAsync();
        };
    }

    /// Apply the experimental preference and animate any resulting layout change.
    public void RefreshExperimentalVisibility()
    {
        _sections.Capture();
        ApplyExperimentalVisibility();
        if (!AppSettings.EnableExperimental && _page is "hearing" or "transparency" or "accommodations" or "hardware")
            ShowPage("main");
        _sections.AnimateChanges();
    }

    internal void CancelShortcutCapture() => MicCard.CancelShortcutCapture();

    /// Show/hide every experimental card from the single experimental opt-in.
    private void ApplyExperimentalVisibility()
    {
        var health = DongleHealthPresentation.Project(_snapshot);
        var vis = AppSettings.EnableExperimental && DeviceModels.Find(health.Model).HearingAid ? Visibility.Visible : Visibility.Collapsed;
        HearingAidCard.Visibility = vis;
        HardwareDiagnosticsCard.Visibility = DongleHealthPresentation.ShowDiagnostics(health, AppSettings.EnableExperimental)
            ? Visibility.Visible : Visibility.Collapsed;
        HearingAidButton.Visibility = vis;
        HardwareButton.Visibility = HardwareDiagnosticsCard.Visibility;
        UpdateDividers(AboutRows);
        bool dongle = DongleHealthPresentation.UsesDongle(_snapshot);
        HearingProtectionButton.Visibility = DongleHealthPresentation.ShowHearingProtection(health, dongle)
            ? Visibility.Visible : Visibility.Collapsed;
        LoudSoundReductionGroup.Visibility = DongleHealthPresentation.ShowLoudSoundReduction(health, dongle)
            ? Visibility.Visible : Visibility.Collapsed;
        if (_page == "protection" && HearingProtectionButton.Visibility == Visibility.Collapsed) ShowPage("main");
        HealthSections.Visibility = vis == Visibility.Visible || HearingProtectionButton.Visibility == Visibility.Visible
            ? Visibility.Visible : Visibility.Collapsed;
        HealthDivider.Visibility = vis == Visibility.Visible && HearingProtectionButton.Visibility == Visibility.Visible
            ? Visibility.Visible : Visibility.Collapsed;
        TransparencyCard.Visibility = AppSettings.EnableExperimental && DeviceModels.Find(health.Model).CustomTransparency
            ? Visibility.Visible : Visibility.Collapsed;
        AccommodationsButton.Visibility = AppSettings.EnableExperimental && DeviceModels.Find(health.Model).CustomTransparency
            ? Visibility.Visible : Visibility.Collapsed;
    }

    /// Fan a fresh Snapshot out to the header and every card that renders state.
    public void Update(Snapshot s)
    {
        _sections.Capture();
        var presentation = SelectedDevicePresentation.Project(s, (ulong)DateTimeOffset.UtcNow.ToUnixTimeMilliseconds());
        bool changed = _identity.Update(presentation);
        bool dongle = DongleHealthPresentation.UsesDongle(s);
        bool hasTarget = dongle ? s.Dongle.Selected && !s.Dongle.Ambiguous :
            !string.IsNullOrEmpty(s.DeviceId) || s.Connected || s.AutoMode || s.MicManualActive || s.MicCaptureActive || s.HeartRateEnabled;
        // The native bond may stay unchanged while the displayed route switches.
        bool displayChanged = !string.Equals(_displayedDeviceId, presentation.DeviceId, StringComparison.OrdinalIgnoreCase);
        _displayedDeviceId = presentation.DeviceId;
        var finder = DongleHealthPresentation.FinderProject(s);
        bool newTarget = _page == "finder"
            ? !string.Equals(finder.DeviceId, NearbyFinderCard.DeviceId, StringComparison.OrdinalIgnoreCase)
            : displayChanged;
        var profile = DeviceModels.Find(s.Model);
        if (displayChanged || s.DeviceId != _snapshot.DeviceId) HeadTrackingCard.ResetSession();
        else if (!DeviceModels.HeadTracking(s)) HeadTrackingCard.Stop();
        if (newTarget || !hasTarget && _page != "main") ShowPage("main");
        _snapshot = s;
        var health = DongleHealthPresentation.Project(s);
        string healthTarget = health.DeviceId;
        Func<object, bool>? route = dongle
            ? command => DongleHealthPresentation.Route(_snapshot, healthTarget, command) is { } routed && _client?.Send(routed) == true
            : null;
        HearingAidCard.SendCommand = HardwareDiagnosticsCard.SendCommand = route;
        AccommodationsCard.SendCommand = route;
        TransparencyCard.SendCommand = route;
        EqualizerCard.SendCommand = route;
        DeviceSettingsCard.SendCommand = FeaturesCard.SendCommand = NoiseControlCard.SendCommand = route;
        DeviceSettingsCard.PlaceNoiseCycle(HoldRows, DeviceModels.Headphone(health));
        DongleCard.Update(s.Dongle);
        DeviceBody.Visibility = hasTarget ? Visibility.Visible : Visibility.Collapsed;
        PairFirstButton.Visibility = string.IsNullOrEmpty(s.DeviceId) ? Visibility.Visible : Visibility.Collapsed;
        PairFirstButton.Content = Localize.Get(s.Dongle.Attached ? "Dongle_PairNative" : "Pairing_Title");
        NearbyFinderCard.Visibility = string.IsNullOrEmpty(finder.DeviceId) ? Visibility.Collapsed : Visibility.Visible;
        NearbyCaseCard.Visibility = !string.IsNullOrEmpty(s.DeviceId) && CaseInformationPresentation.CasePnpProduct(s.Model).HasValue
            ? Visibility.Visible : Visibility.Collapsed;
        NoiseControlCard.Visibility = DeviceModels.Listening(health) ? Visibility.Visible : Visibility.Collapsed;
        EqualizerCard.Visibility = (dongle ? DongleHealthPresentation.ShowDongleEq(health) : DeviceModels.CustomEq(health))
            ? Visibility.Visible : Visibility.Collapsed;
        HeartRateCard.Visibility = profile.HeartRate || s.HeartRateEnabled ? Visibility.Visible : Visibility.Collapsed;
        bool spatial = SpatialEditState.Supports(s);
        HeadTrackingCard.Visibility = spatial || DeviceModels.HeadTracking(s) ? Visibility.Visible : Visibility.Collapsed;
        _pages["headtracking"] = (HeadTrackingPage, spatial ? "Spatial_Title" : "HeadTracking.Title");
        HeadTrackingLabel.Text = Localize.Get(_pages["headtracking"].Title);
        SpatialSummary.Text = spatial && SpatialEditState.SummaryKey(s) is string key ? Localize.Get(key) : "";
        SpatialSummary.Visibility = SpatialSummary.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        AutomationProperties.SetHelpText(HeadTrackingButton, SpatialSummary.Text);
        MicCard.Visibility = DeviceModels.HighQualityMic(s) || s.AutoMode || s.MicManualActive || s.MicCaptureActive
            ? Visibility.Visible : Visibility.Collapsed;
        ApplyExperimentalVisibility();
        StemShortcuts.Update(s, _preferences);
        Header.Update(s);
        FirmwareCard.Update(s);
        BatteryHealthCard.Update(s);
        BatteryCard.Update(s);
        CompanionCard.Update(s);
        VolumeCard.Update(s);
        EqualizerCard.Update(health);
        DeviceSettingsCard.Update(health);
        NoiseControlCard.Update(health);
        bool featuresChanged = FeaturesCard.Update(health);
        MicCard.Update(s);
        MultipointCard.Update(s);
        HeartRateCard.Update(s);
        HeadTrackingCard.Update(health);
        HearingAidCard.Update(health);
        TransparencyCard.Update(health);
        AccommodationsCard.Update(health, dongle ? s.Dongle.PairedDeviceId : s.DeviceId);
        HardwareDiagnosticsCard.Update(health);
        NearbyFinderCard.Update(finder, health.Model, !dongle);
        RefreshFinder();
        NearbyCaseCard.Update(s);
        ReadCaseAfterPairing();

        if (dongle)
        {
            MicCard.Visibility = Visibility.Collapsed;
            HeartRateCard.Visibility = HeadTrackingCard.Visibility = MultipointCard.Visibility = NearbyCaseCard.Visibility = Visibility.Collapsed;
        }
        bool on = health.Connected;
        VolumeCard.Visibility = dongle ? Visibility.Collapsed : Visibility.Visible;
        VolumeCard.IsEnabled = !dongle && on;
        NoiseControlCard.IsEnabled = on;
        // The microphone permission is local; it must remain possible to turn
        // it off after the AirPods disconnect or the capture driver disappears.
        MicCard.IsEnabled = true;
        HeartRateCard.IsEnabled = _client?.IsReady == true && (profile.HeartRate || s.HeartRateEnabled);
        HearingAidCard.IsEnabled = health.Connected;
        HeartRateButton.Visibility = HeartRateCard.Visibility;
        HeadTrackingButton.Visibility = HeadTrackingCard.Visibility;
        PlaybackSummary.Text = PlaybackReport.From(health).Codec ?? "";
        PlaybackSummary.Visibility = PlaybackSummary.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        AutomationProperties.SetHelpText(PlaybackButton, PlaybackSummary.Text);
        GameModeHost.Visibility = DeviceSettingsCard.GameModeVisibility;
        PlaybackButton.Visibility = DeviceSettingsCard.HasAdvancedSettings ? Visibility.Visible : Visibility.Collapsed;
        EqualizerButton.Visibility = EqualizerCard.Visibility;
        FinderButton.Visibility = NearbyFinderCard.Visibility;
        CaseButton.Visibility = NearbyCaseCard.Visibility;
        MultipointButton.Visibility = MultipointCard.Visibility;
        PressHoldGroup.Visibility = DeviceModels.SupportsControl(health, 0x16) ? Visibility.Visible : Visibility.Collapsed;
        CallControlsButton.Visibility = DeviceModels.SupportsControl(health, 0x24) ? Visibility.Visible : Visibility.Collapsed;
        MicrophoneButton.Visibility = DeviceModels.SupportsControl(health, 0x01) ? Visibility.Visible : Visibility.Collapsed;
        MicrophoneSummary.Text = DeviceSettingStatus.DisplayValue(health, 0x01) switch
        {
            0 => Localize.Get("DeviceControls.Automatic"),
            1 => Localize.Get("DeviceControls.Right"),
            2 => Localize.Get("DeviceControls.Left"),
            _ => ""
        };
        MicrophoneSummary.Visibility = MicrophoneSummary.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        AutomationProperties.SetHelpText(MicrophoneButton, MicrophoneSummary.Text);
        EarDetectionRows.Visibility = DeviceSettingStatus.ShowRow(health, 0x0A) ||
            DeviceSettingStatus.ShowRow(health, ControlId.SmartRoutingMode) ? Visibility.Visible : Visibility.Collapsed;
        AutoPauseHost.Visibility = dongle ? Visibility.Collapsed : Visibility.Visible;
        AudioSection.Visibility = UpdateDividers(AudioRows);
        ConnectionSection.Visibility = UpdateDividers(ConnectionRows);
        FindSection.Visibility = UpdateDividers(FindRows);
        SleepGroup.Visibility = DeviceModels.SupportsControl(health, 0x35) ? Visibility.Visible : Visibility.Collapsed;
        OptimizedGroup.Visibility = DeviceModels.SupportsControl(health, 0x3B) ? Visibility.Visible : Visibility.Collapsed;
        ChargeToFullRow.Visibility = !dongle && DeviceSettingStatus.CanChargeToFull(s)
            ? Visibility.Visible : Visibility.Collapsed;
        if (ChargeToFullRow.Visibility == Visibility.Visible)
        {
            ChargeToFullButton.IsEnabled = _client?.IsReady == true && !DeviceSettingsCard.ChargeLimitChanging;
            ShowChargeToFullStatus();
        }
        En352Group.Visibility = DeviceSettingStatus.Available(health, ControlId.En352Protection)
            ? Visibility.Visible : Visibility.Collapsed;
        OffListeningGroup.Visibility = DeviceModels.SupportsControl(health, 0x34) ? Visibility.Visible : Visibility.Collapsed;
        AccessibilityButton.Visibility = new byte[] { 0x17, 0x18, 0x1B, 0x1F, 0x25, 0x23 }.Any(id => DeviceModels.SupportsControl(health, id)) ||
            AccommodationsButton.Visibility == Visibility.Visible ? Visibility.Visible : Visibility.Collapsed;
        foreach (var (group, id) in new (FrameworkElement, byte)[] { (PressSpeedGroup, 0x17), (HoldDurationGroup, 0x18),
            (OneBudGroup, 0x1B), (ToneVolumeGroup, 0x1F), (VolumeControlGroup, 0x25), (SwipeSpeedGroup, 0x23) })
            group.Visibility = DeviceModels.SupportsControl(health, id) ? Visibility.Visible : Visibility.Collapsed;
        NameButton.Visibility = dongle ? Visibility.Collapsed : Visibility.Visible;
        NameButton.IsEnabled = RenameRequest.Available(s);
        NameValue.Text = string.IsNullOrWhiteSpace(presentation.DevName) ? DeviceModels.DisplayName(presentation, Localize.Get("Device_DefaultName")) : presentation.DevName;
        AutomationProperties.SetHelpText(NameButton, NameValue.Text);
        var hold = DeviceSettingStatus.DisplayValue(health, 0x16);
        LeftHoldValue.Text = HoldActionText(hold, right: false);
        RightHoldValue.Text = HoldActionText(hold, right: true);
        AutomationProperties.SetHelpText(LeftHoldButton, LeftHoldValue.Text);
        AutomationProperties.SetHelpText(RightHoldButton, RightHoldValue.Text);
        AboutModel.Text = DeviceModels.Find(presentation.Model) is { Known: true } model ? model.Name :
            string.IsNullOrWhiteSpace(presentation.Model) ? "—" : presentation.Model;
        AboutFirmware.Text = string.IsNullOrWhiteSpace(presentation.Firmware) ? "—" : presentation.Firmware;
        if (displayChanged || AboutSerial.Text != presentation.Serial) RevealSerialButton.IsChecked = false;
        AboutSerial.Text = presentation.Serial;
        AboutSerialGroup.Visibility = string.IsNullOrWhiteSpace(presentation.Serial) ? Visibility.Collapsed : Visibility.Visible;
        if (_pages.TryGetValue(_page, out var current))
        {
            var origin = _returnPoints.GetValueOrDefault(_page).Origin;
            if (!SelectedDevicePresentation.DetailAvailable(_page, origin?.Visibility != Visibility.Collapsed,
                PressHoldGroup.Visibility == Visibility.Visible, AccommodationsButton.Visibility == Visibility.Visible))
            {
                ShowPage("main", true);
            }
            else
            {
                if (_page is "left" or "right") DeviceSettingsCard.ShowHoldSide(_page == "right");
                SubpageTitle.Text = Localize.Get(current.Title);
            }
        }
        _sections.AnimateChanges(changed || featuresChanged);
    }

    // Each optional row after the first owns the divider immediately before it.
    private static Visibility UpdateDividers(StackPanel rows)
    {
        bool any = false;
        for (int i = 0; i < rows.Children.Count; i += 2)
        {
            bool visible = rows.Children[i].Visibility == Visibility.Visible;
            if (i > 0) rows.Children[i - 1].Visibility = visible && any ? Visibility.Visible : Visibility.Collapsed;
            any |= visible;
        }
        return any ? Visibility.Visible : Visibility.Collapsed;
    }

    private void ChargeToFull_Click(object sender, RoutedEventArgs e)
    {
        if (ChargeToFullRow.Visibility != Visibility.Visible || DeviceSettingsCard.ChargeLimitChanging) return;
        _chargeToFull.Request(_snapshot, command => _client?.Send(command) == true);
        ShowChargeToFullStatus();
    }

    private void ShowChargeToFullStatus()
    {
        var (text, failed) = _chargeToFull.Describe(_snapshot);
        ChargeToFullHint.Visibility = failed ? Visibility.Collapsed : Visibility.Visible;
        ChargeToFullError.Visibility = failed ? Visibility.Visible : Visibility.Collapsed;
        (failed ? ChargeToFullError : ChargeToFullHint).Text = text;
        AutomationProperties.SetHelpText(ChargeToFullButton, text);
    }

    private void Navigate_Click(object sender, RoutedEventArgs e)
    {
        if (sender is not Button { Tag: string route } button) return;
        if (route == "rename") { Header.BeginRename(); return; }
        OpenPage(route, button);
    }

    private void OpenPage(string route, Button? origin)
    {
        _returnPoints[route] = (PageScrollViewer.VerticalOffset, origin);
        ShowPage(route, true);
    }

    private void ShowPage(string route, bool focus = false)
    {
        bool main = route == "main";
        if (route == _page)
        {
            if (main) PageScrollViewer.ChangeView(null, 0, null, true);
            return;
        }
        var (offset, origin) = focus && route == ParentPage(_page) ? _returnPoints.GetValueOrDefault(_page) : default;
        if (_page == "about") RevealSerialButton.IsChecked = false;
        if (main) _returnPoints.Clear();
        StopEditing();
        if (_page == "case") NearbyCaseCard.StopActiveRead();
        if (_pages.TryGetValue(_page, out var previous)) previous.Panel.Visibility = Visibility.Collapsed;
        HeadTrackingCard.ShowRoom(route == "headtracking");
        _page = route;
        Header.Visibility = main ? Visibility.Visible : Visibility.Collapsed;
        MainSections.Visibility = main ? Visibility.Visible : Visibility.Collapsed;
        SubpageNavigation.Visibility = DetailSections.Visibility = main ? Visibility.Collapsed : Visibility.Visible;
        if (_pages.TryGetValue(route, out var page))
        {
            page.Panel.Visibility = Visibility.Visible;
            SubpageTitle.Text = Localize.Get(page.Title);
        }
        HeartRateCard.SetPageVisible(route == "heart");
        RefreshFinder(opened: route == "finder");
        if (route is "left" or "right") DeviceSettingsCard.ShowHoldSide(route == "right");
        if (route == "protection") DeviceSettingsCard.ReadHearingProtection();
        // The shared viewer still has the outgoing page's extent until the new content is arranged.
        if (offset > 0) PageScrollViewer.UpdateLayout();
        PageScrollViewer.ChangeView(null, offset, null, true);
        if (!focus || origin?.Focus(FocusState.Programmatic) == true) return;
        if (main) Header.FocusActions();
        else SubpageBackButton.Focus(FocusState.Programmatic);
    }

    private static string ParentPage(string route) => route switch
    {
        "transparency" => "accommodations", "accommodations" => "accessibility", _ => "main"
    };

    private void SubpageBack_Click(object sender, RoutedEventArgs e) => ShowPage(ParentPage(_page), true);

    private static string HoldActionText(uint? pair, bool right) => LiveDeviceChoices.HoldIndex(pair, right) switch
    {
        0 => Localize.Get("DeviceControls.NoiseControl"), 1 => Localize.Get("DeviceControls.Assistant"), _ => "—"
    };

    private void RevealSerial_Toggled(object sender, RoutedEventArgs e) =>
        AboutSerial.Visibility = RevealSerialButton.IsChecked == true ? Visibility.Visible : Visibility.Collapsed;

    /// The events pipe dropped — surface it in the header.
    public void ShowWaitingForDaemon()
    {
        StopEditing();
        HeadTrackingCard.ResetSession();
        _preferences = new();
        StemShortcuts.Update(_snapshot, _preferences);
        DongleCard.Disconnected();
        NearbyFinderCard.ResetSession();
        _ = StopNearbyCaseInformationAsync();
        Header.ShowWaitingForDaemon();
        ChargeToFullRow.Visibility = En352Group.Visibility = Visibility.Collapsed;
        if (DongleHealthPresentation.UsesDongle(_snapshot))
        {
            HearingProtectionButton.Visibility = HealthDivider.Visibility = Visibility.Collapsed;
            HealthSections.Visibility = HearingAidButton.Visibility;
            if (_page == "protection") ShowPage("main");
        }
        FirmwareCard.Update(new Snapshot());
        BatteryHealthCard.Update(new Snapshot());
    }

    public void StopEditing()
    {
        if (_page == "hearing") HearingAidCard.StopEditing();
        if (_page == "transparency") TransparencyCard.StopEditing();
        if (_page == "accommodations") AccommodationsCard.StopEditing();
    }

    public void StopHeadTracking() => HeadTrackingCard.Stop();
    internal void SetRoomWindowVisible(bool visible) => HeadTrackingCard.SetRoomWindowVisible(visible);

    internal void SetFinderWindowActive(bool active)
    {
        _finderWindowActive = active;
        RefreshFinder();
    }

    private void RefreshFinder(bool opened = false) => NearbyFinderCard.SetForeground(
        _finderWindowActive && _finderReady && _page == "finder" && NearbyFinderCard.Visibility == Visibility.Visible, opened);

    public void StopNearbyFinder()
    {
        NearbyFinderCard.Stop();
        _ = StopNearbyCaseInformationAsync();
    }

    public Task<bool> StopNearbyCaseInformationAsync()
    {
        _caseInformationTarget = null;
        return NearbyCaseCard.StopAsync();
    }

    internal void QueueNearbyCaseInformation(string deviceId, ushort? advertisedModel)
    {
        if (string.IsNullOrEmpty(deviceId) || advertisedModel.HasValue &&
            !CaseInformationPresentation.AdvertisedCasePnpProduct(advertisedModel).HasValue) return;
        // Wait for the daemon to select and identify the paired buds before reading a nearby case.
        _caseInformationTarget = deviceId;
        _caseInformationPreviousDevice = _snapshot.DeviceId;
        _caseInformationDeadline = Environment.TickCount64 + 35_000;
        ReadCaseAfterPairing();
    }

    private void ReadCaseAfterPairing()
    {
        if (_caseInformationTarget is not { } target) return;
        bool selectedAnotherPair = !string.IsNullOrEmpty(_snapshot.DeviceId) &&
            !string.Equals(target, _snapshot.DeviceId, StringComparison.OrdinalIgnoreCase) &&
            !string.Equals(_caseInformationPreviousDevice, _snapshot.DeviceId, StringComparison.OrdinalIgnoreCase);
        if (Environment.TickCount64 >= _caseInformationDeadline || selectedAnotherPair)
        {
            _caseInformationTarget = null;
            return;
        }
        if (!string.Equals(target, _snapshot.DeviceId, StringComparison.OrdinalIgnoreCase) ||
            !_snapshot.Connected || _snapshot.LinkStale || _client?.IsReady != true ||
            !NearbyCaseCard.CanRead) return;
        _caseInformationTarget = null;
        _ = NearbyCaseCard.ReadInformationAsync();
    }

    public void SetDaemonReady(bool ready)
    {
        _finderReady = ready;
        RefreshFinder();
        if (!ready) _caseInformationTarget = null;
        NearbyCaseCard.SetDaemonReady(ready);
        DeviceBody.IsEnabled = DongleCard.IsEnabled = ready;
        DetailSections.IsEnabled = ready;
        Header.SetDaemonReady(ready);
    }

    public void SetCompanionSession(ulong epoch, bool ready) => CompanionCard.SetCompanionSession(epoch, ready);
    public void UpdateCompanionStatus(CompanionStatus status, long receivedAtMs)
    {
        _sections.Capture();
        CompanionCard.UpdateCompanionStatus(status, receivedAtMs);
        _sections.AnimateChanges();
    }
    public void CompleteCompanion(DaemonEvent.CommandResult result, ulong epoch)
    {
        CompanionCard.CompleteCompanion(result, epoch);
        FeaturesCard.CompletePreference(result);
        if (!result.Ok && result.Command == "companion_set_preference") StemShortcuts.Fail(result.RequestId);
    }
    public void UpdateCompanionPreferences(CompanionPreferences preferences)
    {
        _sections.Capture();
        _preferences = preferences;
        CompanionCard.UpdatePreferences(preferences);
        FeaturesCard.UpdatePreferences(preferences);
        StemShortcuts.Update(_snapshot, _preferences);
        BatteryCard.Update(_snapshot);
        _sections.AnimateChanges();
    }

    public void FocusActions() => Header.FocusActions();

    public void ShowPairingError(string key = "Pairing.OpenFailed")
    {
        _sections.Capture();
        PairingError.Message = Localize.Get(key);
        PairingError.Visibility = Visibility.Visible;
        PairingError.IsOpen = true;
        _sections.AnimateChanges();
    }

    private void Pair_Click(object sender, RoutedEventArgs args)
    {
        PairingError.IsOpen = false;
        PairingRequested?.Invoke();
    }

    private void PairingError_Closed(InfoBar sender, InfoBarClosedEventArgs args)
    {
        _sections.Capture();
        PairingError.Visibility = Visibility.Collapsed;
        _sections.AnimateChanges();
    }

}
