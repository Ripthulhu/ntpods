using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;
using NTPods.WinUI.Controls;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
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
    private readonly SectionTransitions _sections;
    private Snapshot _snapshot = new();
    private CompanionPreferences _preferences = new();
    private readonly StemShortcutEdit _stems = new();
    private string? _caseInformationTarget;
    private string? _caseInformationPreviousDevice;
    private long _caseInformationDeadline;
    private string _page = "main";
    private bool _daemonReady;
    private bool _visible;
    private bool _windowActive;
    private readonly VolumeFrame _volumeFrame = new();
    private readonly Stack<(string Route, double Offset, Button? Origin)> _history = new();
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
            NoiseControlCard.Client = value;
            FeaturesCard.Client = value;
            MicCard.Client = value;
            HeartRateCard.Client = value;
            HearingAidCard.Client = value;
            TransparencyCard.Client = value;
            AccommodationsCard.Client = value;
            HardwareDiagnosticsCard.Client = value;
            NearbyFinderCard.Client = value;
            NearbyCaseCard.Client = value;
        }
    }

    public DevicePage()
    {
        InitializeComponent();
        _pages = new()
        {
            ["recorder"] = (RecorderPage, "MicTitle.Text"), ["heart"] = (HeartRatePage, "HeartRateTitle.Text"),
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
        DeviceSettingsCard.MoveRows(EarDetectionRows, 0x0A);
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
        HeadTrackingCard.MotionRate += DongleCard.ShowMotionRate;
        HeadTrackingCard.TrackingChanged += RefreshForeground;
        Header.SettingsRequested += () => SettingsRequested?.Invoke();
        Header.PairingRequested += () => PairingRequested?.Invoke();
        _scrollbars = new AutoHideScrollbars(PageScrollViewer);
        _sections = new SectionTransitions(this, DeviceRoot, DeviceSections, ExtraSections, HealthSections, StemRows);
        // Hearing assistance remains an opt-in for supported models.
        ApplyExperimentalVisibility();
        Unloaded += async (_, _) => await StopNearbyCaseInformationAsync();
    }

    /// Apply the experimental preference and animate any resulting layout change.
    public void RefreshExperimentalVisibility()
    {
        _sections.Capture();
        DongleCard.RefreshDiagnostics();
        ApplyExperimentalVisibility();
        if (!AppSettings.EnableExperimental)
        {
            StopEditing();
            if (_page is "hearing" or "transparency" or "accommodations" or "hardware") ShowPage("main");
        }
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
        RenderStemShortcuts();
        HardwareButton.Visibility = HardwareDiagnosticsCard.Visibility;
        bool dongle = DongleHealthPresentation.UsesDongle(_snapshot);
        HearingProtectionButton.Visibility = DongleHealthPresentation.ShowHearingProtection(health, dongle)
            ? Visibility.Visible : Visibility.Collapsed;
        LoudSoundReductionGroup.Visibility = DongleHealthPresentation.ShowLoudSoundReduction(health, dongle)
            ? Visibility.Visible : Visibility.Collapsed;
        En352Group.Visibility = dongle && DeviceSettingStatus.Available(health, ControlId.En352Protection)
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
        var finder = DongleHealthPresentation.FinderProject(s);
        bool hasTarget = s.Dongle.Selected && !s.Dongle.Ambiguous;
        if (_identity.SwitchedDevice || !hasTarget && DeviceBody.Visibility == Visibility.Visible) StopEditing();
        if (_page != "main" && (!hasTarget || _identity.SwitchedDevice ||
            _page == "finder" && finder.DeviceId != NearbyFinderCard.DeviceId))
            ShowPage("main");
        _snapshot = s;
        var health = DongleHealthPresentation.Project(s);
        string healthTarget = health.DeviceId;
        Func<object, bool>? route = DongleHealthPresentation.UsesDongle(s)
            ? command => DongleHealthPresentation.Route(_snapshot, healthTarget, command) is { } routed && _client?.Send(routed) == true
            : null;
        HearingAidCard.SendCommand = HardwareDiagnosticsCard.SendCommand = route;
        AccommodationsCard.SendCommand = route;
        TransparencyCard.SendCommand = route;
        EqualizerCard.SendCommand = route;
        DeviceSettingsCard.SendCommand = FeaturesCard.SendCommand = NoiseControlCard.SendCommand = route;
        bool dongle = DongleHealthPresentation.UsesDongle(s);
        DeviceSettingsCard.PlaceNoiseCycle(HoldRows, DeviceModels.Headphone(health));
        DongleCard.Update(s.Dongle);
        DeviceBody.Visibility = hasTarget ? Visibility.Visible : Visibility.Collapsed;
        NearbyFinderCard.Visibility = string.IsNullOrEmpty(finder.DeviceId) ? Visibility.Collapsed : Visibility.Visible;
        NearbyCaseCard.Visibility = !string.IsNullOrEmpty(s.DeviceId) && CaseInformationPresentation.CasePnpProduct(s.Model).HasValue
            ? Visibility.Visible : Visibility.Collapsed;
        NoiseControlCard.Visibility = DeviceModels.Listening(health) ? Visibility.Visible : Visibility.Collapsed;
        EqualizerCard.Visibility = dongle && DongleHealthPresentation.ShowDongleEq(health)
            ? Visibility.Visible : Visibility.Collapsed;
        MicCard.Visibility = DeviceModels.HighQualityMic(s) || s.AutoMode || s.MicManualActive || s.MicCaptureActive
            ? Visibility.Visible : Visibility.Collapsed;
        ApplyExperimentalVisibility();
        Header.Update(s);
        BatteryCard.Update(s);
        UpdateVolume(s);
        EqualizerCard.Update(health);
        DeviceSettingsCard.Update(health);
        NoiseControlCard.Update(health);
        bool featuresChanged = FeaturesCard.Update(health);
        MicCard.Update(s);
        MultipointCard.Update(s);
        HeadTrackingCard.Update(s.Dongle);
        RefreshSpatialStop();
        HearingAidCard.Update(health);
        TransparencyCard.Update(health);
        AccommodationsCard.Update(health, dongle ? s.Dongle.PairedDeviceId : s.DeviceId);
        HardwareDiagnosticsCard.Update(health);
        NearbyFinderCard.Update(finder);
        RefreshForeground();
        NearbyCaseCard.Update(s);
        ReadCaseAfterPairing();

        if (dongle)
        {
            MicCard.Visibility = Visibility.Collapsed;
            MultipointCard.Visibility = NearbyCaseCard.Visibility = Visibility.Collapsed;
        }
        bool on = health.Connected;
        NoiseControlCard.IsEnabled = on;
        // The microphone permission is local; it must remain possible to turn
        // it off after the AirPods disconnect or the capture driver disappears.
        MicCard.IsEnabled = true;
        HearingAidCard.IsEnabled = health.Connected;
        MicrophoneControlsButton.Visibility = MicCard.Visibility;
        HeartRateButton.Visibility = HeartRateCard.Visibility;
        PlaybackSummary.Text = SelectedDevicePresentation.PlaybackSummary(health);
        PlaybackSummary.Visibility = PlaybackSummary.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        AutomationProperties.SetHelpText(PlaybackButton, PlaybackSummary.Text);
        SpatialDivider.Visibility = HeadTrackingButton.Visibility = Controls.HeadTrackingCard.Supports(s.Dongle) || HeadTrackingCard.WaitingForRoute
            ? Visibility.Visible : Visibility.Collapsed;
        EqualizerButton.Visibility = EqualizerCard.Visibility;
        FinderButton.Visibility = NearbyFinderCard.Visibility;
        CaseButton.Visibility = NearbyCaseCard.Visibility;
        MultipointButton.Visibility = MultipointCard.Visibility;
        PressHoldGroup.Visibility = DeviceModels.SupportsControl(health, 0x16) ? Visibility.Visible : Visibility.Collapsed;
        CallControlsButton.Visibility = DeviceModels.SupportsControl(health, 0x24) ? Visibility.Visible : Visibility.Collapsed;
        MicrophoneButton.Visibility = DeviceModels.SupportsControl(health, 0x01) ? Visibility.Visible : Visibility.Collapsed;
        MicrophoneSummary.Text = SelectedDevicePresentation.MicrophoneSummary(health);
        MicrophoneSummary.Visibility = MicrophoneSummary.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        AutomationProperties.SetHelpText(MicrophoneButton, MicrophoneSummary.Text);
        EarDetectionGroup.Visibility = DeviceModels.SupportsControl(health, 0x0A) ? Visibility.Visible : Visibility.Collapsed;
        SleepGroup.Visibility = DeviceModels.SupportsControl(health, 0x35) ? Visibility.Visible : Visibility.Collapsed;
        OptimizedGroup.Visibility = DeviceModels.SupportsControl(health, 0x3B) ? Visibility.Visible : Visibility.Collapsed;
        OffListeningGroup.Visibility = DeviceModels.SupportsControl(health, 0x34) ? Visibility.Visible : Visibility.Collapsed;
        AccessibilityButton.Visibility = new byte[] { 0x17, 0x18, 0x1B, 0x1F, 0x25, 0x23 }.Any(id => DeviceModels.SupportsControl(health, id)) ||
            AccommodationsButton.Visibility == Visibility.Visible ? Visibility.Visible : Visibility.Collapsed;
        foreach (var (group, id) in new (FrameworkElement, byte)[] { (PressSpeedGroup, 0x17), (HoldDurationGroup, 0x18),
            (OneBudGroup, 0x1B), (ToneVolumeGroup, 0x1F), (VolumeControlGroup, 0x25), (SwipeSpeedGroup, 0x23) })
            group.Visibility = DeviceModels.SupportsControl(health, id) ? Visibility.Visible : Visibility.Collapsed;
        NameButton.Visibility = dongle ? Visibility.Collapsed : Visibility.Visible;
        NameButton.IsEnabled = !dongle && s.Connected && !s.LinkStale;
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
        if (_identity.SwitchedDevice || AboutSerial.Text != presentation.Serial) RevealSerialButton.IsChecked = false;
        AboutSerial.Text = presentation.Serial;
        AboutSerialGroup.Visibility = string.IsNullOrWhiteSpace(presentation.Serial) ? Visibility.Collapsed : Visibility.Visible;
        if (_pages.TryGetValue(_page, out var current))
        {
            var origin = _history.TryPeek(out var previous) ? previous.Origin : null;
            if (!SelectedDevicePresentation.DetailAvailable(_page, origin?.Visibility != Visibility.Collapsed,
                PressHoldGroup.Visibility == Visibility.Visible, AccommodationsButton.Visibility == Visibility.Visible))
            {
                StopEditing();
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

    private void Navigate_Click(object sender, RoutedEventArgs e)
    {
        if (sender is not Button { Tag: string route } button) return;
        if (route == "rename") { Header.BeginRename(); return; }
        OpenPage(route, button);
    }

    private void OpenPage(string route, Button? origin)
    {
        _history.Push((_page, PageScrollViewer.VerticalOffset, origin));
        ShowPage(route, true);
    }

    internal void SetWindowVisible(bool visible)
    {
        _visible = visible;
        RefreshForeground();
        HeadTrackingCard.SetRoomWindowVisible(visible);
        ScheduleVolumeFrame();
    }

    internal void SetWindowActive(bool active)
    {
        _windowActive = active;
        RefreshForeground();
    }

    private void RefreshForeground()
    {
        bool active = _windowActive && _visible && _daemonReady;
        NearbyFinderCard.SetForeground(active && _page == "finder" && NearbyFinderCard.Visibility == Visibility.Visible);
        HeartRateCard.Update(_snapshot, active && _page == "heart", HeadTrackingCard.Tracking);
    }

    internal void UpdateVolume(Snapshot s)
    {
        // Every acknowledgement matters to the edit state. Paint only the latest value.
        _snapshot = s;
        VolumeCard.Update(s, render: false);
        ScheduleVolumeFrame(changed: true);
    }

    private void ScheduleVolumeFrame(bool changed = false)
    {
        bool visible = _visible && _page == "main" && DeviceBody.Visibility == Visibility.Visible;
        if (!_volumeFrame.Update(visible, changed)) return;
        if (_volumeFrame.Scheduled) CompositionTarget.Rendering += RenderVolume;
        else CompositionTarget.Rendering -= RenderVolume;
    }

    private void RenderVolume(object? sender, object args)
    {
        if (!_volumeFrame.Take()) return;
        CompositionTarget.Rendering -= RenderVolume;
        VolumeCard.Render();
    }
    internal void StopHeadTracking() => HeadTrackingCard.Stop();

    private void OfflineSpatialStop_Click(object sender, RoutedEventArgs args)
    {
        HeadTrackingCard.Stop();
        RefreshSpatialStop();
    }

    private void RefreshSpatialStop()
    {
        bool waiting = HeadTrackingCard.WaitingForRoute;
        OfflineSpatialStop.Visibility = waiting && (!_daemonReady || DeviceBody.Visibility != Visibility.Visible)
            ? Visibility.Visible : Visibility.Collapsed;
        DetailSections.IsEnabled = _daemonReady || waiting && _page == "headtracking";
    }

    private void ShowPage(string route, bool focus = false, double offset = 0, Button? origin = null)
    {
        if (_page == "about") RevealSerialButton.IsChecked = false;
        if (_page == "hearing") HearingAidCard.StopBackup();
        if (route == "main") _history.Clear();
        if (_pages.TryGetValue(_page, out var previous)) previous.Panel.Visibility = Visibility.Collapsed;
        _page = route;
        RefreshForeground();
        ScheduleVolumeFrame();
        bool main = route == "main";
        Header.Visibility = main ? Visibility.Visible : Visibility.Collapsed;
        MainSections.Visibility = main ? Visibility.Visible : Visibility.Collapsed;
        SubpageNavigation.Visibility = DetailSections.Visibility = main ? Visibility.Collapsed : Visibility.Visible;
        if (_pages.TryGetValue(route, out var page))
        {
            page.Panel.Visibility = Visibility.Visible;
            SubpageTitle.Text = Localize.Get(page.Title);
        }
        if (route is "left" or "right") DeviceSettingsCard.ShowHoldSide(route == "right");
        HeadTrackingCard.ShowRoom(route == "headtracking");
        RefreshSpatialStop();
        if (route == "protection") DeviceSettingsCard.ReadHearingProtection();
        // The shared viewer still has the outgoing page's extent until layout runs.
        if (offset > 0) PageScrollViewer.UpdateLayout();
        PageScrollViewer.ChangeView(null, offset, null, true);
        if (!focus || origin?.Focus(FocusState.Programmatic) == true) return;
        if (main) Header.FocusActions();
        else SubpageBackButton.Focus(FocusState.Programmatic);
    }

    private void SubpageBack_Click(object sender, RoutedEventArgs e)
    {
        if (_history.TryPop(out var previous))
            ShowPage(previous.Route, true, previous.Offset, previous.Origin);
    }

    private static string HoldActionText(uint? pair, bool right) => LiveDeviceChoices.HoldIndex(pair, right) switch
    {
        0 => Localize.Get("DeviceControls.NoiseControl"), 1 => Localize.Get("DeviceControls.Assistant"), _ => "—"
    };

    private void RenderStemShortcuts()
    {
        _stems.Update(_snapshot, _preferences, AppSettings.EnableExperimental);
        TriplePressGroup.Visibility = _stems.Visible ? Visibility.Visible : Visibility.Collapsed;
        if (!_stems.Visible)
        {
            LeftStemAction.IsDropDownOpen = RightStemAction.IsDropDownOpen = false;
            return;
        }
        StemSwitch.IsOn = _stems.Enabled;
        StemSwitch.IsEnabled = _stems.CanChoose(_stems.Toggle);
        string help = Localize.Get(_stems.CurrentHelpKey);
        RenderStemPicker(LeftStemAction, true, help);
        RenderStemPicker(RightStemAction, false, help);
        StemSaveError.Visibility = _stems.Failed ? Visibility.Visible : Visibility.Collapsed;
        AutomationProperties.SetHelpText(StemSwitch, help);
        ToolTipService.SetToolTip(StemSwitchRow, help);
    }

    private void RenderStemPicker(ComboBox picker, bool left, string currentHelp)
    {
        var current = _stems.Assignment;
        bool canEdit = false;
        for (int i = 0; i < picker.Items.Count; i++)
        {
            var item = (ComboBoxItem)picker.Items[i];
            var next = current.WithSide(left, (StemAction)i);
            bool available = _stems.CanChoose(next);
            canEdit |= available;
            item.Visibility = (StemAction)i == StemAction.Hearing && !_stems.SupportsHearing && next != current
                ? Visibility.Collapsed : Visibility.Visible;
            item.IsEnabled = next == current || available;
            string? help = _stems.HelpKey(next) is string key ? Localize.Get(key) : null;
            AutomationProperties.SetHelpText(item, help ?? "");
            ToolTipService.SetToolTip(item, help);
        }
        picker.IsEnabled = canEdit;
        picker.SelectedIndex = (int)(left ? current.Left : current.Right);
        AutomationProperties.SetHelpText(picker, currentHelp);
        ToolTipService.SetToolTip(picker, currentHelp);
    }

    private void RefreshStemShortcuts()
    {
        _sections.Capture();
        RenderStemShortcuts();
        _sections.AnimateChanges();
    }

    private void StemSwitch_Toggled(object sender, RoutedEventArgs e)
    {
        if (StemSwitch.IsOn != _stems.Enabled) SaveStemShortcuts(_stems.Toggle);
    }

    private void StemAction_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (sender is not ComboBox { IsEnabled: true, SelectedIndex: >= 0 } picker) return;
        var next = _stems.Assignment.WithSide(picker == LeftStemAction, (StemAction)picker.SelectedIndex);
        if (next != _stems.Assignment) SaveStemShortcuts(next);
    }

    private async void SaveStemShortcuts(StemAssignment next)
    {
        if (_stems.Begin(next) is not { } edit) return;
        RefreshStemShortcuts();
        if (_client?.SetCompanionPreference(StemShortcutEdit.Key, edit.Value, edit.DeviceId, edit.RequestId) == true)
            await Task.Delay(TimeSpan.FromSeconds(3));
        if (!_stems.Fail(edit.RequestId)) return;
        RefreshStemShortcuts();
        _client?.RequestPreferences();
    }

    private void RevealSerial_Toggled(object sender, RoutedEventArgs e) =>
        AboutSerial.Visibility = RevealSerialButton.IsChecked == true ? Visibility.Visible : Visibility.Collapsed;

    private void StopEditing()
    {
        HearingAidCard.StopEditing();
        TransparencyCard.StopEditing();
        AccommodationsCard.StopEditing();
    }

    /// The events pipe dropped — surface it in the header.
    public void ShowWaitingForDaemon()
    {
        // Retire pending gestures before the next daemon can accept commands.
        _preferences = new();
        RefreshStemShortcuts();
        StopEditing();
        VolumeCard.Update(new Snapshot());
        DeviceSettingsCard.Update(new Snapshot());
        NoiseControlCard.Update(new Snapshot());
        DongleCard.Disconnected();
        HeadTrackingCard.Update(new DongleState());
        RefreshSpatialStop();
        NearbyFinderCard.ResetSession();
        _ = StopNearbyCaseInformationAsync();
        Header.ShowWaitingForDaemon();
        if (DongleHealthPresentation.UsesDongle(_snapshot))
        {
            HearingProtectionButton.Visibility = HealthDivider.Visibility = En352Group.Visibility = Visibility.Collapsed;
            HealthSections.Visibility = HearingAidButton.Visibility;
            if (_page == "protection") ShowPage("main");
        }
    }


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
        _daemonReady = ready;
        RefreshForeground();
        if (!ready) _caseInformationTarget = null;
        NearbyCaseCard.SetDaemonReady(ready);
        DeviceBody.IsEnabled = ready;
        RefreshSpatialStop();
        Header.SetDaemonReady(ready);
    }

    public void CompletePreference(DaemonEvent.CommandResult result)
    {
        NearbyFinderCard.CompletePreference(result);
        if (!result.Ok && result.Command == "companion_set_preference" && _stems.Fail(result.RequestId))
            RefreshStemShortcuts();
    }

    public void UpdatePreferences(CompanionPreferences preferences)
    {
        _preferences = preferences;
        RefreshStemShortcuts();
        BatteryCard.Update(_snapshot);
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
