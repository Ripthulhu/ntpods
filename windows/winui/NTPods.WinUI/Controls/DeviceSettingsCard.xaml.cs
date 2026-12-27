using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Data;
using static NTPods.WinUI.Controls.PlaybackReport;

namespace NTPods.WinUI.Controls;

public sealed partial class DeviceSettingsCard : UserControl
{
    public DaemonClient? Client { get; set; }
    public Func<object, bool>? SendCommand { get; set; }
    private readonly List<Action<Snapshot>> _updates = new();
    private Snapshot _snapshot = new();
    private string _snapshotDeviceId = "";
    private bool _applying = true;
    private bool _deviceChanged;
    private bool _loudSoundReductionRead;
    private readonly PlaybackModeRequest _playbackMode = new();
    private SetPlaybackBitrateCmd? _bitrateRequested;
    private PlaybackLinkSettings? _linkRequested;
    private SetPlaybackGameModeCmd? _gameModeRequested;
    private byte? _dongleProfileRequested;
    private bool _retryRequested;
    private string _dongleBitrateMode = "";
    private string? _playbackErrorAtRequest;
    private string? _bitrateShownMode;
    private NumberBox? _focusedPlaybackInput;
    public event Action? PlaybackPendingChanged;
    public bool ChargeLimitChanging => ControlEdit(0x3B).Busy || ControlEdit(0x3B).Desired is not null;
    public bool PlaybackPending => _retryRequested || _dongleProfileRequested is not null || _playbackMode.Requested is not null ||
        _bitrateRequested is not null || _linkRequested is not null || _gameModeRequested is not null;
    private readonly List<(StackPanel Panel, FrameworkElement Row, Border? Divider, byte Id)> _rows = new();
    private readonly Dictionary<byte, LiveSettingEdit<LiveControlValue>> _liveControls = new();
    private readonly LiveSettingEdit<LiveBitrateValue> _bitrateEdit = new();
    private readonly LiveSettingEdit<PlaybackLinkSettings> _linkEdit = new();
    private readonly DispatcherTimer _liveDebounce = new() { Interval = TimeSpan.FromMilliseconds(150) };
    private readonly DispatcherTimer _controlTimeout = new() { Interval = TimeSpan.FromMilliseconds(250) };
    private string _liveOwner = "";
    private bool _liveReady;
    private readonly DispatcherTimer _playbackTimeout = new() { Interval = TimeSpan.FromSeconds(5) };
    private StackPanel? _leftHoldGroup, _rightHoldGroup;
    private bool _incompleteHold;
    private bool _protectionDetached;

    // The main page owns the layout. Keep these controls with the same pending edits and handlers.
    public void PlaceQuickControls(ContentControl gameMode, ContentControl autoPause)
    {
        SettingsRows.Children.Remove(PlaybackGameModeRow);
        SettingsRows.Children.Remove(AutoPauseRow);
        gameMode.Content = PlaybackGameModeRow;
        autoPause.Content = AutoPauseRow;
    }

    public Visibility GameModeVisibility => PlaybackGameModeRow.Visibility;

    public bool HasAdvancedSettings => PlaybackGroup.Visibility == Visibility.Visible ||
        StemExpander.Visibility == Visibility.Visible || ComfortExpander.Visibility == Visibility.Visible || ErrorBar.IsOpen;

    public void MoveRows(StackPanel destination, params byte[] ids)
    {
        foreach (byte id in ids)
        for (int i = 0; i < _rows.Count; i++)
        {
            var row = _rows[i];
            if (id != row.Id || row.Panel == destination) continue;
            row.Panel.Children.Remove(row.Row);
            if (row.Divider is not null) { row.Panel.Children.Remove(row.Divider); destination.Children.Add(row.Divider); }
            destination.Children.Add(row.Row);
            _rows[i] = (destination, row.Row, row.Divider, row.Id);
        }
    }

    public FrameworkElement TakeHearingProtection()
    {
        // The collapsed Expander has no visual parent for this row during construction.
        LoudSoundReductionPanel.Children.Remove(LoudSoundReductionRow);
        _protectionDetached = true;
        return LoudSoundReductionRow;
    }
    public void ReadHearingProtection()
    {
        if (SendCommand is null) ReadLoudSoundReduction();
        else if (DongleHealthPresentation.CanReadDongleReduction(_snapshot))
            Send(new DongleLoudSoundReductionCmd { PairToken = _snapshot.Dongle.PairToken });
    }

    private void LoudSoundReductionRead_Click(object sender, RoutedEventArgs e) => ReadHearingProtection();
    public void PlaceNoiseCycle(StackPanel destination, bool headphone) => MoveRows(headphone ? StemPanel : destination, 0x1A);

    public void ShowHoldSide(bool right)
    {
        var sides = LiveDeviceChoices.HoldSides(DisplayControl(0x16), right);
        if (_leftHoldGroup is not null) _leftHoldGroup.Visibility = sides.Left ? Visibility.Visible : Visibility.Collapsed;
        if (_rightHoldGroup is not null) _rightHoldGroup.Visibility = sides.Right ? Visibility.Visible : Visibility.Collapsed;
    }

    public DeviceSettingsCard()
    {
        InitializeComponent();
        PlaybackGameTargetPicker.ItemsSource = SetPlaybackGameModeCmd.TargetsMs.ToArray();
        _playbackTimeout.Tick += (_, _) =>
        {
            CancelPlaybackEdits();
            Update(_snapshot);
            Client?.RequestState();
        };
        ComfortExpander.Expanding += (_, _) => ReadLoudSoundReduction();
        _liveDebounce.Tick += (_, _) => { _liveDebounce.Stop(); _liveReady = true; FlushLive(); };
        _controlTimeout.Tick += (_, _) =>
        {
            bool expired = false;
            long now = Environment.TickCount64;
            foreach (var edit in _liveControls.Values) expired |= edit.Expire(now, 11_000);
            if (_liveControls.Values.All(edit => edit.Requested is null)) _controlTimeout.Stop();
            if (expired) { Client?.RequestState(); Update(_snapshot); }
        };
        Unloaded += (_, _) =>
        {
            _liveDebounce.Stop(); _controlTimeout.Stop(); _liveReady = false;
            foreach (var edit in _liveControls.Values) edit.Cancel();
            _incompleteHold = false;
            CancelPlaybackEdits();
        };
        AddToggle(PlaybackPanel, 0x0A, "EarDetection");
        AddToggle(PlaybackPanel, ControlId.SmartRoutingMode, "AutomaticallyConnect");
        AddHint(PlaybackPanel, "AutomaticallyConnectHint", ControlId.SmartRoutingMode);
        AddToggle(PlaybackPanel, 0x35, "SleepDetection");
        AddChoice(PlaybackPanel, 0x01, "MicrophoneSide", [0, 1, 2], ["Automatic", "Right", "Left"]);
        AddHint(PlaybackPanel, "MicrophoneHint", 0x01);

        AddNoiseCycle();
        AddHoldActions();
        AddHint(StemPanel, "AssistantHint", 0x16);
        AddToggle(StemPanel, 0x25, "VolumeSwipe");
        AddChoice(StemPanel, 0x17, "PressSpeed", [0, 1, 2], ["Default", "Slower", "Slowest"]);
        AddChoice(StemPanel, 0x18, "HoldDuration", [0, 1, 2], ["Default", "Slower", "Slowest"]);
        AddChoice(StemPanel, 0x23, "SwipeDuration", [0, 1, 2], ["Default", "Longer", "Longest"]);
        AddChoice(StemPanel, 0x24, "CallControls", [0x0300, 0x0200], ["CallDefault", "CallSwapped"]);
        AddHint(StemPanel, "CallHint", 0x24);
        AddChoice(StemPanel, 0x1C, "CrownDirection", [2, 1], ["Default", "Reversed"]);

        AddToggle(ComfortPanel, 0x1B, "OneBudAnc");
        AddVolume(0x1F, "ToneVolume", 0x5000);
        AddToggle(ComfortPanel, 0x31, "CaseSounds");
        AddVolume(0x40, "CaseVolume", 0);
        AddToggle(ComfortPanel, 0x3B, "OptimizedCharging");
        AddToggle(ComfortPanel, ControlId.En352Protection, "En352Protection");
        _applying = false;
        Update(_snapshot);
    }

    private static void Bind(FrameworkElement element, DependencyProperty property, string key) =>
        element.SetBinding(property, new Binding { Source = Loc.Instance, Path = new PropertyPath($"[DeviceControls_{key}]") });

    private TextBlock Label(string key, bool helper = false)
    {
        var text = new TextBlock
        {
            Style = (Style)Resources[helper ? "DeviceStatus" : "DeviceLabel"],
            Margin = helper ? new Thickness(0, 0, 0, 12) : new Thickness(0)
        };
        Bind(text, TextBlock.TextProperty, key);
        return text;
    }

    private TextBlock Status() => new() { Style = (Style)Resources["DeviceStatus"] };

    private static void SetStatus(FrameworkElement control, FrameworkElement row, Snapshot snapshot, byte id, bool dirty = false)
    {
        string status = dirty ? Localize.Get("DeviceSetting.Unsent") :
            !DeviceSettingStatus.Available(snapshot, id) || snapshot.DeviceControlsPending.ContainsKey(id) ||
                id == ControlId.En352Protection && snapshot.DeviceControlsRequested.ContainsKey(id)
                ? DeviceSettingStatus.Text(snapshot, id) : "";
        AutomationProperties.SetHelpText(control, status);
        ToolTipService.SetToolTip(row, string.IsNullOrEmpty(status) ? null : status);
    }

    private void AddHint(StackPanel panel, string key, byte id)
    {
        var hint = Label(key, helper: true);
        panel.Children.Add(hint);
        _rows.Add((panel, hint, null, id));
    }

    private void AddRow(StackPanel panel, FrameworkElement content, byte id)
    {
        ControlEdit(id);
        var divider = new Border { Style = (Style)Application.Current.Resources["InsetDivider"], Margin = new Thickness(0) };
        panel.Children.Add(divider);
        content.Margin = new Thickness(0, 15, 0, 15);
        panel.Children.Add(content);
        _rows.Add((panel, content, divider, id));
    }

    private void AddToggle(StackPanel panel, byte id, string label)
    {
        var toggle = new ToggleSwitch { Style = (Style)Application.Current.Resources["SettingToggle"], VerticalAlignment = VerticalAlignment.Center };
        Bind(toggle, AutomationProperties.NameProperty, label);
        var text = Label(label);
        text.VerticalAlignment = VerticalAlignment.Center;
        var row = new Grid { ColumnSpacing = 12, MinHeight = 34 };
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.Children.Add(text);
        Grid.SetColumn(toggle, 1);
        row.Children.Add(toggle);
        AddRow(panel, row, id);
        row.Margin = new Thickness(0, 12, 0, 12);
        toggle.Toggled += (_, _) =>
        {
            if (!_applying && CanEditControl(_snapshot, id))
                QueueControl(id, DeviceSettingStatus.ToggleValue(id, toggle.IsOn));
        };
        _updates.Add(s =>
        {
            if (id == 0x0A)
            {
                text.Text = Localize.Get(DeviceModels.Headphone(s) ? "DeviceControls.HeadDetection" : "DeviceControls.EarDetection");
                AutomationProperties.SetName(toggle, text.Text);
            }
            var value = DisplayControl(id);
            toggle.IsEnabled = CanEditControl(s, id);
            toggle.IsOn = value == DeviceSettingStatus.ToggleValue(id, true);
            SetStatus(toggle, row, s, id);
        });
    }

    private void AddHoldActions()
    {
        const byte id = 0x16;
        var panel = new StackPanel { Spacing = 8 };
        ComboBox Picker(string label)
        {
            var choice = new ComboBox { HorizontalAlignment = HorizontalAlignment.Stretch, PlaceholderText = "—" };
            Bind(choice, AutomationProperties.NameProperty, label);
            foreach (var key in new[] { "NoiseControl", "Assistant" })
            {
                var text = new TextBlock { TextWrapping = TextWrapping.Wrap };
                Bind(text, TextBlock.TextProperty, key);
                choice.Items.Add(new ComboBoxItem { Content = text });
            }
            var group = new StackPanel { Spacing = 8, Children = { Label(label), choice } };
            panel.Children.Add(group);
            if (label == "LeftHold") _leftHoldGroup = group; else _rightHoldGroup = group;
            return choice;
        }
        var left = Picker("LeftHold");
        var right = Picker("RightHold");
        AddRow(StemPanel, panel, id);
        void Changed(object sender, SelectionChangedEventArgs e)
        {
            if (_applying || !CanEditControl(_snapshot, id)) return;
            var actions = LiveDeviceChoices.Hold(left.SelectedIndex, right.SelectedIndex);
            _incompleteHold = actions is null;
            if (actions is uint pair) QueueControl(id, pair);
            else ControlEdit(id).Edit(null);
        }
        left.SelectionChanged += Changed;
        right.SelectionChanged += Changed;
        _updates.Add(s =>
        {
            var value = DisplayControl(id);
            bool enabled = CanEditControl(s, id);
            left.IsEnabled = right.IsEnabled = enabled;
            ((ComboBoxItem)left.Items[0]).Visibility = DeviceModels.Listening(s) ? Visibility.Visible : Visibility.Collapsed;
            ((ComboBoxItem)right.Items[0]).Visibility = DeviceModels.Listening(s) ? Visibility.Visible : Visibility.Collapsed;
            if (_deviceChanged || !enabled || value.HasValue) _incompleteHold = false;
            if (!_incompleteHold)
            {
                left.SelectedIndex = LiveDeviceChoices.HoldIndex(value, right: false);
                right.SelectedIndex = LiveDeviceChoices.HoldIndex(value, right: true);
            }
            SetStatus(left, panel, s, id, ControlEdit(id).Desired is not null);
            SetStatus(right, panel, s, id, ControlEdit(id).Desired is not null);
        });
    }

    private void AddChoice(StackPanel panel, byte id, string label, uint[] values, string[] names)
    {
        var choice = new ComboBox { HorizontalAlignment = HorizontalAlignment.Stretch };
        Bind(choice, AutomationProperties.NameProperty, label);
        choice.PlaceholderText = "—";
        foreach (var name in names)
        {
            var itemText = new TextBlock { TextWrapping = TextWrapping.Wrap };
            Bind(itemText, TextBlock.TextProperty, name);
            var item = new ComboBoxItem { Content = itemText };
            choice.Items.Add(item);
        }
        var row = new StackPanel { Spacing = 8, Children = { Label(label), choice } };
        AddRow(panel, row, id);
        choice.SelectionChanged += (_, _) =>
        {
            if (!_applying && choice.SelectedIndex >= 0 && CanEditControl(_snapshot, id))
                QueueControl(id, values[choice.SelectedIndex]);
        };
        _updates.Add(s =>
        {
            choice.IsEnabled = CanEditControl(s, id);
            var value = DisplayControl(id);
            choice.SelectedIndex = value.HasValue ? Array.IndexOf(values, value.Value) : -1;
            SetStatus(choice, row, s, id);
        });
    }

    private void AddNoiseCycle()
    {
        const byte id = 0x1A;
        var panel = new StackPanel { Spacing = 8 };
        var title = Label("NoiseCycle");
        panel.Children.Add(title);
        var options = new[] { "Off", "NoiseCancellation", "Transparency", "Adaptive" }
            .Select(name => { var box = new CheckBox(); Bind(box, ContentControl.ContentProperty, name); return box; }).ToArray();
        foreach (var box in options) panel.Children.Add(box);
        var hint = Label("CycleHint", helper: true);
        panel.Children.Add(hint);
        AddRow(StemPanel, panel, id);
        uint? previousModes = null;
        uint? firstChoice = null;
        Unloaded += (_, _) => firstChoice = null;
        foreach (var box in options)
        {
            box.Checked += Changed;
            box.Unchecked += Changed;
        }
        void Changed(object sender, RoutedEventArgs e)
        {
            if (_applying || !CanEditControl(_snapshot, id)) return;
            uint mask = 0;
            for (int i = 0; i < options.Length; i++)
                if (options[i].Visibility == Visibility.Visible && options[i].IsChecked == true) mask |= 1u << i;
            if (LiveDeviceChoices.NoiseCycle(mask, LiveDeviceChoices.SupportedNoiseCycle(_snapshot)) is uint valid)
            {
                firstChoice = null;
                QueueControl(id, valid);
            }
            else if (DisplayControl(id) is null) firstChoice = mask;
            EnableChoices(true, mask);
        }
        void EnableChoices(bool enabled, uint mask)
        {
            for (int i = 0; i < options.Length; i++)
                options[i].IsEnabled = enabled && (firstChoice.HasValue || LiveDeviceChoices.CanToggleNoiseMode(mask, i));
        }
        _updates.Add(s =>
        {
            bool enabled = CanEditControl(s, id);
            title.Text = Localize.Get(DeviceModels.Headphone(s) ? "DeviceControls.ButtonNoiseCycle" : "DeviceControls.NoiseCycle");
            hint.Text = Localize.Get(DeviceModels.AllowOffOption(s) ? "DeviceControls.CycleHint" : "DeviceControls.LegacyCycleHint");
            uint visible = LiveDeviceChoices.SupportedNoiseCycle(s);
            if (previousModes.HasValue && previousModes != visible) { ControlEdit(id).Cancel(); firstChoice = null; }
            previousModes = visible;
            options[0].Visibility = (visible & 1) != 0 ? Visibility.Visible : Visibility.Collapsed;
            options[3].Visibility = (visible & 8) != 0 ? Visibility.Visible : Visibility.Collapsed;
            var value = DisplayControl(id);
            // Only keep an incomplete choice while building a previously unreported cycle.
            if (_deviceChanged || !enabled || value.HasValue) firstChoice = null;
            value ??= firstChoice;
            EnableChoices(enabled, value.GetValueOrDefault() & visible);
            for (int i = 0; i < options.Length; i++)
            {
                SetStatus(options[i], panel, s, id, ControlEdit(id).Desired is not null);
                options[i].IsChecked = value.HasValue ? (value & (1u << i)) != 0 : null;
            }
        });
    }

    private void AddVolume(byte id, string label, uint prefix)
    {
        var slider = new Slider { Minimum = 0, Maximum = 100, StepFrequency = 1,
            Style = (Style)Application.Current.Resources["AppleSlider"] };
        Bind(slider, AutomationProperties.NameProperty, label);
        var valueText = Status();
        var row = new StackPanel { Spacing = 8, Children = { Label(label), slider, valueText } };
        AddRow(ComfortPanel, row, id);
        slider.ValueChanged += (_, _) =>
        {
            valueText.Text = $"{slider.Value:0} / 100";
            if (!_applying && CanEditControl(_snapshot, id)) QueueControl(id, prefix | (uint)slider.Value);
        };
        _updates.Add(s =>
        {
            var value = DisplayControl(id);
            slider.IsEnabled = CanEditControl(s, id);
            if (value is uint current) slider.Value = current & 0xFF;
            else if (_deviceChanged) slider.Value = 0;
            valueText.Text = value.HasValue ? $"{slider.Value:0} / 100" : "—";
            SetStatus(slider, row, s, id, ControlEdit(id).Desired is not null);
        });
    }

    public void Update(Snapshot s)
    {
        string owner = LiveSettingScope.For(s, Client?.SessionEpoch ?? 0);
        _deviceChanged = s.DeviceId != _snapshotDeviceId || owner != _liveOwner;
        _snapshotDeviceId = s.DeviceId;
        _liveOwner = owner;
        foreach (var (id, edit) in _liveControls)
        {
            uint? reportedValue = id == ControlId.En352Protection ? DeviceSettingStatus.DisplayValue(s, id) :
                s.DeviceControls.TryGetValue(id, out uint actual) ? DeviceSettingStatus.CurrentValue(id, actual) :
                s.DeviceControlsRequested.TryGetValue(id, out uint sent) ? DeviceSettingStatus.CurrentValue(id, sent) : null;
            edit.Update(owner, CanEditControl(s, id), reportedValue is uint value ? new(value) : null,
                s.DeviceControlsPending.TryGetValue(id, out uint pending) ? new(pending) : null, s.DeviceSettingsError);
        }
        if (_liveControls.Values.All(edit => edit.Requested is null)) _controlTimeout.Stop();
        bool playbackAvailable = s.Connected && !s.LinkStale && Client?.IsReady == true &&
            (s.PlaybackNativeDriver || DonglePlayback(s)) && s.PlaybackAvailable && !MicrophoneBusy(s);
        if (_deviceChanged || !playbackAvailable ||
            PlaybackPending && s.PlaybackError != _playbackErrorAtRequest && !string.IsNullOrEmpty(s.PlaybackError))
            CancelPlaybackEdits();
        _playbackMode.Update(s);
        string mode = _playbackMode.BitrateMode(s);
        var bitrate = PlaybackModeRequest.BitrateFor(s, mode);
        _bitrateEdit.Update(owner + "/" + mode, playbackAvailable && PlaybackModeRequest.ProfileIdle(s),
            new(mode, DonglePlayback(s) ? bitrate.Variable : bitrate.BestEffort, bitrate.Kbps, bitrate.Variable), null, s.PlaybackError);
        _linkEdit.Update(owner + "/" + mode, playbackAvailable && mode == "aac_eld", s.PlaybackLink, null, s.PlaybackError);
        if (_bitrateEdit.Requested is null) _bitrateRequested = null;
        if (_linkEdit.Requested is null) _linkRequested = null;
        if (_linkRequested == s.PlaybackLink) _linkRequested = null;
        if (_gameModeRequested?.Matches(s) == true) _gameModeRequested = null;
        if (_bitrateRequested is { } requested && PlaybackModeRequest.BitrateFor(s, requested.Mode) is { } reported &&
            reported.Kbps == requested.Kbps && reported.Variable == requested.Variable &&
            (DonglePlayback(s) || reported.BestEffort == requested.BestEffort))
            _bitrateRequested = null;
        if (_dongleProfileRequested == s.Dongle.Health.Audio?.RequestedCodec) _dongleProfileRequested = null;
        if (_retryRequested && s.PlaybackState != "error" && !PlaybackModeRequest.GameModeFailed(s)) _retryRequested = false;
        if (!PlaybackPending) _playbackTimeout.Stop();
        if (_deviceChanged || !s.Connected || s.LinkStale) _loudSoundReductionRead = false;
        _snapshot = s;
        _applying = true;
        try
        {
            AutoPauseSwitch.IsOn = s.AutoPause;
            bool headphone = DeviceModels.Headphone(s);
            AutoPauseLabel.Text = Localize.Get("DeviceControls.AutoPause");
            string pauseHelp = Localize.Get(headphone ? "DeviceControls.HeadphoneAutoPauseHint" : "DeviceControls.AutoPauseHint");
            ToolTipService.SetToolTip(AutoPauseRow, pauseHelp);
            AutomationProperties.SetHelpText(AutoPauseSwitch, pauseHelp);
            AutomationProperties.SetName(AutoPauseSwitch, AutoPauseLabel.Text);
            ErrorBar.IsOpen = !string.IsNullOrWhiteSpace(s.DeviceSettingsError);
            ErrorBar.Visibility = ErrorBar.IsOpen ? Visibility.Visible : Visibility.Collapsed;
            ErrorBar.Message = s.DeviceSettingsError ?? "";
            UpdatePlayback(s);
            StemExpander.Header = Localize.Get(headphone ? "DeviceControls.Buttons" : "DeviceControls.Stem");
            bool usbReduction = SendCommand is not null;
            bool reduction = DongleHealthPresentation.ShowLoudSoundReduction(s, usbReduction);
            bool readReduction = usbReduction && !s.LoudSoundReduction.HasValue;
            LoudSoundReductionRead.Visibility = readReduction ? Visibility.Visible : Visibility.Collapsed;
            LoudSoundReductionRead.IsEnabled = readReduction && DongleHealthPresentation.CanReadDongleReduction(s);
            LoudSoundReductionSwitch.Visibility = readReduction ? Visibility.Collapsed : Visibility.Visible;
            LoudSoundReductionRow.Visibility = reduction ? Visibility.Visible : Visibility.Collapsed;
            LoudSoundReductionSwitch.IsOn = s.LoudSoundReduction == true;
            LoudSoundReductionSwitch.IsEnabled = DeviceModels.CanChangeLoudSoundReduction(s) &&
                (!usbReduction || s.Dongle.Health.LoudSoundReductionWritable && DongleHealthPresentation.CanReadDongleReduction(s));
            string reductionHelp = !s.Connected ? Localize.Get("DeviceSetting.Disconnected") :
                s.LinkStale ? Localize.Get("DeviceSetting.Stale") :
                s.LoudSoundReductionPending ? Localize.Get("DeviceSetting.Pending") :
                s.LoudSoundReduction.HasValue && !s.LoudSoundReductionWritable ? Localize.Get("Accommodations.ReadOnly") :
                s.LoudSoundReduction.HasValue ? "" : Localize.Get("DeviceSetting.Unknown");
            AutomationProperties.SetHelpText(LoudSoundReductionRead, reductionHelp);
            AutomationProperties.SetHelpText(LoudSoundReductionSwitch, reductionHelp);
            ToolTipService.SetToolTip(LoudSoundReductionRow, string.IsNullOrEmpty(reductionHelp) ? null : reductionHelp);
            LoudSoundReductionError.Text = s.LoudSoundReductionError ?? "";
            LoudSoundReductionError.Visibility = reduction && !string.IsNullOrWhiteSpace(s.LoudSoundReductionError)
                ? Visibility.Visible : Visibility.Collapsed;
            foreach (var update in _updates) update(s);
            foreach (var panel in _rows.Select(row => row.Panel).Concat(new[] { PlaybackPanel, StemPanel, ComfortPanel }).Distinct())
            {
                bool any = panel == PlaybackPanel && PlaybackRouteRow.Visibility == Visibility.Visible;
                foreach (var row in _rows.Where(row => row.Panel == panel))
                {
                    bool visible = DeviceSettingStatus.ShowRow(s, row.Id);
                    row.Row.Visibility = visible ? Visibility.Visible : Visibility.Collapsed;
                    if (row.Divider is not null) row.Divider.Visibility = visible && any ? Visibility.Visible : Visibility.Collapsed;
                    any |= visible;
                }
                FrameworkElement? group = panel == PlaybackPanel ? PlaybackGroup : panel == StemPanel ? StemExpander : panel == ComfortPanel ? ComfortExpander : null;
                if (panel == ComfortPanel)
                    LoudSoundReductionDivider.Visibility = any && reduction && !_protectionDetached ? Visibility.Visible : Visibility.Collapsed;
                if (group is not null) group.Visibility = any || panel == ComfortPanel && reduction && !_protectionDetached ? Visibility.Visible : Visibility.Collapsed;
            }
        }
        finally { _applying = false; }
        if (ComfortExpander.IsExpanded) ReadLoudSoundReduction();
        if (_liveReady) FlushLive();
    }

    private void CancelPlaybackEdits()
    {
        _playbackTimeout.Stop();
        _playbackMode.Cancel();
        _bitrateEdit.Cancel();
        _linkEdit.Cancel();
        _bitrateRequested = null;
        _linkRequested = null;
        _gameModeRequested = null;
        _dongleProfileRequested = null;
        _retryRequested = false;
        _bitrateShownMode = null;
    }

    private void RefreshPlayback()
    {
        _applying = true;
        try { UpdatePlayback(_snapshot); }
        finally { _applying = false; }
    }

    private void UpdatePlayback(Snapshot s)
    {
        string mode = _playbackMode.BitrateMode(s);
        bool dongle = DonglePlayback(s);
        bool native = s.PlaybackAvailable && (s.PlaybackNativeDriver || dongle);
        DongleAutomaticItem.Visibility = DongleSbcItem.Visibility = dongle ? Visibility.Visible : Visibility.Collapsed;
        BestEffortItem.Visibility = dongle ? Visibility.Collapsed : Visibility.Visible;
        PlaybackRouteRow.Visibility = native || s.PlaybackState == "unavailable" ? Visibility.Visible : Visibility.Collapsed;
        PlaybackPicker.SelectedIndex = native ? _playbackMode.PickerIndex(s, _dongleProfileRequested) : -1;
        bool available = native && s.Connected && !s.LinkStale && Client?.IsReady == true && !MicrophoneBusy(s);
        bool enabled = available && !PlaybackPending && (!dongle || s.Dongle.Health.Audio?.Pending != true);
        bool profileIdle = PlaybackModeRequest.ProfileIdle(s);
        PlaybackPicker.IsEnabled = enabled && profileIdle;
        string help = Localize.Get(!native ? "Playback.DriverUnavailable" : MicrophoneBusy(s) ? "Playback.StopRecording" :
            PlaybackPending ? "DeviceSetting.Pending" : s.PlaybackState switch
        {
            "starting" => "Playback.Starting",
            "stopping" => "Playback.Stopping",
            "disconnected" => "DeviceSetting.Disconnected",
            _ => "Playback.Help"
        });
        ReadingsDivider.Visibility = PlaybackReadings.Visibility = native ? Visibility.Visible : Visibility.Collapsed;
        var report = available ? PlaybackReport.From(s) : default;
        var culture = CultureInfo.GetCultureInfo(Loc.Instance?.CurrentCulture ?? Loc.Fallback);
        string current = report.Codec ?? "—";
        if (report.Codec is not null) help += " " + Localize.Get("Playback.CurrentCodec", report.Codec);
        if (report.Kbps is decimal actual)
        {
            string rate = actual.ToString("0.###", culture);
            current = Localize.Get(report.Variable ? "Playback_AudioLimit" : "Playback_AudioRate", current, rate);
            help += " " + Localize.Get(report.Variable ? "Playback.PeakBitrate" : "Playback.CurrentBitrate", rate);
        }
        CurrentAudioValue.Text = current;
        AirPodsDelayValue.Text = report.DelayMs is decimal delay
            ? Localize.Get("Playback_DelayValue", delay.ToString("0.0", culture)) : "—";
        if (!profileIdle) help += " " + Localize.Get("Dongle_Busy");
        AutomationProperties.SetHelpText(PlaybackPicker, help);
        ToolTipService.SetToolTip(PlaybackRouteRow, help);
        var bitrate = _bitrateEdit.Displayed is { } pending && pending.Mode == mode
            ? new PlaybackBitrate { BestEffort = pending.BestEffort, Kbps = pending.Kbps, Variable = pending.Variable } : PlaybackModeRequest.BitrateFor(s, mode);
        bool editEnabled = available && profileIdle && !_retryRequested &&
            _playbackMode.Requested is null && _dongleProfileRequested is null && _gameModeRequested is null;
        bool resetInput = _bitrateShownMode != mode;
        _bitrateShownMode = mode;
        PlaybackQualityRow.Visibility = native && (!dongle || s.Dongle.Health.Audio?.Codec is 2 or 3) ? Visibility.Visible : Visibility.Collapsed;
        VariableBitrateItem.Visibility = mode == "aac_eld" ? Visibility.Visible : Visibility.Collapsed;
        PlaybackQualityPicker.SelectedIndex = bitrate.Variable ? 2 : bitrate.BestEffort ? 0 : 1;
        PlaybackQualityPicker.IsEnabled = editEnabled;
        PlaybackBitrateRow.Visibility = bitrate.BestEffort ? Visibility.Collapsed : Visibility.Visible;
        DongleBitratePicker.Visibility = dongle ? Visibility.Visible : Visibility.Collapsed;
        PlaybackKbps.Visibility = dongle ? Visibility.Collapsed : Visibility.Visible;
        if (dongle)
        {
            if (_dongleBitrateMode != mode)
            {
                _dongleBitrateMode = mode;
                DongleBitratePicker.ItemsSource = mode == "aac_eld" ? new uint[] { 128, 174, 192, 220, 256 } : new uint[] { 96, 128, 174, 192, 220 };
            }
            DongleBitratePicker.SelectedItem = bitrate.Kbps == 0 ? (mode == "aac_eld" ? 256u : 220u) : bitrate.Kbps;
            DongleBitratePicker.IsEnabled = editEnabled;
        }
        PlaybackKbps.Minimum = mode == "aac_eld" ? 128 : 96;
        PlaybackKbps.Maximum = mode == "aac_eld" ? 256 : dongle ? 220 : 512;
        UpdatePlaybackNumber(PlaybackKbps, bitrate.Kbps, resetInput);
        PlaybackKbps.IsEnabled = editEnabled;
        string codecHelp = Localize.Get("Playback.BitrateCodec", mode == "aac_eld" ? "AAC-ELD" : "AAC");
        if (bitrate.Variable) codecHelp += " " + Localize.Get("Playback.VariableHelp");
        AutomationProperties.SetHelpText(PlaybackQualityPicker, codecHelp);
        ToolTipService.SetToolTip(PlaybackQualityPicker, codecHelp);
        string bitrateHelp = codecHelp + " " + Localize.Get("Playback.BitrateRange", PlaybackKbps.Minimum, PlaybackKbps.Maximum);
        AutomationProperties.SetHelpText(PlaybackKbps, bitrateHelp);
        ToolTipService.SetToolTip(PlaybackKbps, bitrateHelp);
        var link = _linkEdit.Displayed ?? s.PlaybackLink;
        PlaybackLinkRow.Visibility = native && mode == "aac_eld" && link is not null ? Visibility.Visible : Visibility.Collapsed;
        PlaybackLinkPicker.SelectedIndex = link?.Mode switch { "automatic" => 1, "manual" => 2, _ => 0 };
        PlaybackLinkPicker.IsEnabled = editEnabled && link is not null;
        PlaybackLinkCustomRow.Visibility = link?.Mode == "manual" ? Visibility.Visible : Visibility.Collapsed;
        UpdatePlaybackNumber(PlaybackLinkKbps, link?.Kbps ?? 174, resetInput);
        PlaybackLinkKbps.IsEnabled = PlaybackLinkPicker.IsEnabled;
        PlaybackLinkHelp.Text = Localize.Get(!bitrate.Variable ? "Playback_LinkRequiresVariable" :
            link?.Mode == "automatic" ? "Playback_LinkAutomaticHelp" :
            link?.Mode == "manual" ? "Playback_LinkCustomHelp" : "Playback_LinkHelp");
        PlaybackGameModeRow.Visibility = native && PlaybackModeRequest.ShowGameMode(s) ? Visibility.Visible : Visibility.Collapsed;
        PlaybackGameModeSwitch.IsOn = _gameModeRequested?.Enabled ?? s.PlaybackGameMode ?? false;
        PlaybackGameModeSwitch.IsEnabled = enabled && s.PlaybackGameMode is bool gameRequested &&
            (!dongle || DongleHealthPresentation.CanSetGameMode(s.Dongle, !gameRequested));
        bool showTarget = native && !dongle && s.PlaybackGameMode.HasValue && s.PlaybackGameTargetMs.HasValue;
        PlaybackGameTargetRow.Visibility = showTarget ? Visibility.Visible : Visibility.Collapsed;
        PlaybackGameTargetPicker.SelectedItem = _gameModeRequested?.TargetMs ?? s.PlaybackGameTargetMs;
        PlaybackGameTargetPicker.IsEnabled = showTarget && PlaybackGameModeSwitch.IsEnabled;
        bool showAdaptive = showTarget && SetPlaybackGameModeCmd.CanAdapt(s) && _gameModeRequested?.TargetMs != 60;
        PlaybackAdaptiveRow.Visibility = showAdaptive ? Visibility.Visible : Visibility.Collapsed;
        PlaybackAdaptiveSwitch.IsOn = showAdaptive && (_gameModeRequested?.Adaptive ?? s.PlaybackGameAdaptive ?? false);
        PlaybackAdaptiveSwitch.IsEnabled = showAdaptive && PlaybackGameTargetPicker.IsEnabled;
        bool gameFailed = PlaybackModeRequest.GameModeFailed(s);
        string gameHelp = Localize.Get(_gameModeRequested is not null ? "DeviceSetting.Pending" :
            !dongle ? (gameFailed ? "Playback_GameBufferFailed" : "Playback_GameModeHelp") : s.Dongle.Health.Audio?.GameModeState switch
            {
                "pending" or "restoring" => "DeviceSetting.Pending",
                "confirmed" => "DeviceSetting.Confirmed",
                "unconfirmed" => "DeviceSetting.Sent",
                "failed" => s.PlaybackGameMode == true ? "Playback_GameModeOnFailed" : "Playback_GameModeOffFailed",
                _ => "Playback_GameModeHelp"
            });
        GameModeSummary.Text = gameFailed ? gameHelp :
            showTarget && PlaybackGameModeSwitch.IsOn && PlaybackGameTargetPicker.SelectedItem is ushort target
                ? Localize.Get("Playback_TargetSummary", target) : "";
        GameModeSummary.Visibility = GameModeSummary.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        if (!gameFailed && GameModeSummary.Text.Length > 0) gameHelp = GameModeSummary.Text + ". " + gameHelp;
        ToolTipService.SetToolTip(PlaybackGameModeRow, gameHelp);
        AutomationProperties.SetHelpText(PlaybackGameModeSwitch, gameHelp);
        PlaybackPendingChanged?.Invoke();
        // The dongle's ordinary settings error already appears in ErrorBar.
        PlaybackError.Text = dongle ? (gameFailed ? gameHelp : "") :
            !string.IsNullOrWhiteSpace(s.PlaybackError) ? s.PlaybackError :
            gameFailed ? s.PlaybackBufferError ?? gameHelp : s.PlaybackState switch
            {
                "unavailable" => Localize.Get("Playback.DriverUnavailable"),
                "error" => Localize.Get("Playback_Failed"),
                _ => ""
            };
        bool failed = (!PlaybackPending || _retryRequested) && !string.IsNullOrWhiteSpace(PlaybackError.Text);
        PlaybackError.Visibility = failed ? Visibility.Visible : Visibility.Collapsed;
        PlaybackRetry.Visibility = native && failed && (dongle && gameFailed || s.PlaybackState == "error") ? Visibility.Visible : Visibility.Collapsed;
        PlaybackRetry.IsEnabled = enabled && failed && PlaybackModeRequest.Retry(s) is not null;
    }

    private void Playback_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (_applying || !PlaybackPicker.IsEnabled || PlaybackPicker.SelectedItem is not ComboBoxItem { Tag: string mode }) return;
        if (DonglePlayback(_snapshot) && (mode is "automatic" or "sbc"))
        {
            byte codec = mode == "automatic" ? (byte)0 : (byte)1;
            _playbackErrorAtRequest = _snapshot.PlaybackError;
            if (Send(new SetDongleAudioProfileCmd { Codec = codec, Bitrate = 0 }))
            { _dongleProfileRequested = codec; StartPlaybackTimeout(); }
        }
        else if (_snapshot.PlaybackAvailable && (_snapshot.PlaybackNativeDriver || DonglePlayback(_snapshot)) && _playbackMode.Begin(_snapshot, mode) is { } command)
        {
            _playbackErrorAtRequest = _snapshot.PlaybackError;
            if (Send(command) == true) StartPlaybackTimeout();
            else _playbackMode.Cancel();
        }
        RefreshPlayback();
    }

    private void StartPlaybackTimeout(int seconds = 5)
    {
        _playbackTimeout.Stop();
        _playbackTimeout.Interval = TimeSpan.FromSeconds(seconds);
        _playbackTimeout.Start();
    }

    private bool ValidBitrate() => double.IsFinite(PlaybackKbps.Value) && PlaybackKbps.Value == Math.Truncate(PlaybackKbps.Value) &&
        PlaybackKbps.Value >= PlaybackKbps.Minimum && PlaybackKbps.Value <= PlaybackKbps.Maximum;

    private void PlaybackNumber_GotFocus(object sender, RoutedEventArgs e) => _focusedPlaybackInput = (NumberBox)sender;

    private void PlaybackNumber_LostFocus(object sender, RoutedEventArgs e)
    {
        if (!ReferenceEquals(sender, _focusedPlaybackInput)) return;
        _focusedPlaybackInput = null;
        if (!_applying && IsLoaded) RefreshPlayback();
    }

    private void UpdatePlaybackNumber(NumberBox input, uint value, bool reset)
    {
        // NumberBox commits on Enter or blur. Delay reports can arrive between keystrokes.
        if (input == _focusedPlaybackInput)
        {
            if (reset) input.Text = value.ToString(CultureInfo.CurrentCulture);
            return;
        }
        if (input.Value != value) input.Value = value;
    }

    private void DongleBitrate_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (!_applying && DongleBitratePicker.IsEnabled && DonglePlayback(_snapshot) && DongleBitratePicker.SelectedItem is uint kbps)
            SendBitrate(false, kbps, PlaybackQualityPicker.SelectedIndex == 2);
    }

    private void PlaybackQuality_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (_applying || !PlaybackQualityPicker.IsEnabled || PlaybackQualityPicker.SelectedIndex < 0) return;
        string mode = _playbackMode.BitrateMode(_snapshot);
        bool variable = PlaybackQualityPicker.SelectedIndex == 2;
        if (variable && mode != "aac_eld") return;
        uint kbps = _bitrateEdit.Displayed?.Kbps ?? PlaybackModeRequest.BitrateFor(_snapshot, mode).Kbps;
        SendBitrate(PlaybackQualityPicker.SelectedIndex != 1, variable ? 256 : kbps, variable);
    }

    private void PlaybackKbps_Changed(NumberBox sender, NumberBoxValueChangedEventArgs args)
    {
        if (_applying || !PlaybackKbps.IsEnabled) return;
        if (ValidBitrate()) SendBitrate(false, (uint)PlaybackKbps.Value, PlaybackQualityPicker.SelectedIndex == 2);
        else { _bitrateEdit.Edit(null); QueueLive(); }
    }

    private void SendBitrate(bool bestEffort, uint kbps, bool variable = false)
    {
        string mode = _playbackMode.BitrateMode(_snapshot);
        var value = new PlaybackBitrate { BestEffort = bestEffort, Kbps = kbps, Variable = variable };
        _bitrateEdit.Edit(value.IsValidFor(mode) ? new(mode, DonglePlayback(_snapshot) ? variable : bestEffort, kbps, variable) : null);
        QueueLive();
        RefreshPlayback();
    }

    private void PlaybackRetry_Click(object sender, RoutedEventArgs e)
    {
        if (!PlaybackRetry.IsEnabled || PlaybackPending || PlaybackModeRequest.Retry(_snapshot) is not { } command ||
            !Send(command)) return;
        _playbackErrorAtRequest = _snapshot.PlaybackError;
        _retryRequested = true;
        StartPlaybackTimeout();
        RefreshPlayback();
    }

    private void PlaybackLink_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (_applying || !PlaybackLinkPicker.IsEnabled ||
            PlaybackLinkPicker.SelectedItem is not ComboBoxItem { Tag: string mode } || _snapshot.PlaybackLink is not { } saved) return;
        SendLink(mode, _linkEdit.Displayed?.Kbps ?? saved.Kbps);
    }

    private void PlaybackLinkKbps_Changed(NumberBox sender, NumberBoxValueChangedEventArgs args)
    {
        if (_applying || !PlaybackLinkKbps.IsEnabled) return;
        SendLink("manual", args.NewValue);
    }

    private void SendLink(string mode, double kbps)
    {
        _linkEdit.Edit(PlaybackLinkSettings.FromInput(mode, kbps));
        QueueLive();
        RefreshPlayback();
    }

    private void FlushPlaybackEdits()
    {
        if (!_snapshot.Connected || _snapshot.LinkStale || Client?.IsReady != true || MicrophoneBusy(_snapshot) ||
            !_snapshot.PlaybackAvailable || PlaybackPending || !PlaybackModeRequest.ProfileIdle(_snapshot)) return;
        if (_bitrateEdit.Desired is null && _linkEdit.Desired is null) return;
        if (_bitrateEdit.Take() is { } bitrate)
        {
            _bitrateRequested = new() { Mode = bitrate.Mode, BestEffort = bitrate.BestEffort, Kbps = bitrate.Kbps, Variable = bitrate.Variable };
            _playbackErrorAtRequest = _snapshot.PlaybackError;
            if (Send(_bitrateRequested)) StartPlaybackTimeout();
            else { _bitrateRequested = null; _bitrateEdit.Cancel(); }
        }
        if (!PlaybackPending && _linkEdit.Take() is { } link)
        {
            _linkRequested = link;
            _playbackErrorAtRequest = _snapshot.PlaybackError;
            if (Send(new SetPlaybackLinkCmd { Settings = link })) StartPlaybackTimeout();
            else { _linkRequested = null; _linkEdit.Cancel(); }
        }
        RefreshPlayback();
    }

    private void PlaybackGameMode_Toggled(object sender, RoutedEventArgs e)
    {
        if (_applying || !PlaybackGameModeSwitch.IsEnabled || !_snapshot.PlaybackGameMode.HasValue ||
            PlaybackGameModeSwitch.IsOn == _snapshot.PlaybackGameMode) return;
        SendGameMode(new SetPlaybackGameModeCmd { Enabled = PlaybackGameModeSwitch.IsOn });
    }

    private void PlaybackGameTarget_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (_applying || !PlaybackGameTargetPicker.IsEnabled || PlaybackGameTargetPicker.SelectedItem is not ushort target ||
            SetPlaybackGameModeCmd.ForTarget(_snapshot, target) is not { } command) return;
        SendGameMode(command);
    }

    private void PlaybackAdaptive_Toggled(object sender, RoutedEventArgs e)
    {
        if (_applying || !PlaybackAdaptiveSwitch.IsEnabled ||
            SetPlaybackGameModeCmd.ForAdaptive(_snapshot, PlaybackAdaptiveSwitch.IsOn) is not { } command) return;
        SendGameMode(command);
    }

    private void SendGameMode(SetPlaybackGameModeCmd command)
    {
        _gameModeRequested = command;
        _playbackErrorAtRequest = _snapshot.PlaybackError;
        // The stream may need up to 20 seconds to restore its previous buffer safely.
        if (Send(command)) StartPlaybackTimeout(25);
        else _gameModeRequested = null;
        RefreshPlayback();
    }

    private void ReadLoudSoundReduction(bool force = false)
    {
        if (SendCommand is null && DeviceModels.ShouldReadLoudSoundReduction(_snapshot, _loudSoundReductionRead, force))
            _loudSoundReductionRead = Send(new GetLoudSoundReductionCmd()) == true;
    }

    private void LoudSoundReduction_Toggled(object sender, RoutedEventArgs e)
    {
        if (_applying) return;
        bool requested = LoudSoundReductionSwitch.IsOn;
        _applying = true;
        LoudSoundReductionSwitch.IsOn = _snapshot.LoudSoundReduction == true;
        _applying = false;
        if (DeviceModels.CanChangeLoudSoundReduction(_snapshot) &&
            Send(SendCommand is null
                ? new SetLoudSoundReductionCmd { DeviceId = _snapshot.DeviceId, On = requested }
                : new DongleLoudSoundReductionCmd { PairToken = _snapshot.Dongle.PairToken, On = requested }))
            LoudSoundReductionSwitch.IsEnabled = false;
    }

    private void AutoPause_Toggled(object sender, RoutedEventArgs e)
    {
        if (!_applying) Client?.SetAutoPause(AutoPauseSwitch.IsOn);
    }

    private bool Send(object command) => SendCommand?.Invoke(command) ?? Client?.Send(command) == true;

    private LiveSettingEdit<LiveControlValue> ControlEdit(byte id)
    {
        if (!_liveControls.TryGetValue(id, out var edit)) _liveControls[id] = edit = new();
        return edit;
    }

    private static bool CanEditControl(Snapshot s, byte id) => DeviceSettingStatus.CanEdit(s, id);

    private uint? DisplayControl(byte id) => ControlEdit(id).Displayed?.Value;

    private void QueueControl(byte id, uint value)
    {
        ControlEdit(id).Edit(new(value));
        QueueLive();
    }

    private void QueueLive()
    {
        _liveReady = false;
        if (!_liveDebounce.IsEnabled) _liveDebounce.Start();
    }

    private void FlushLive()
    {
        if (Client?.IsReady != true && SendCommand is null) return;
        if (_liveOwner != LiveSettingScope.For(_snapshot, Client?.SessionEpoch ?? 0)) return;
        bool rejected = false;
        foreach (var (id, edit) in _liveControls)
        {
            if (!CanEditControl(_snapshot, id) || edit.Take() is not { } value) continue;
            // Allow Off or the available modes may have changed during the debounce.
            bool supported = id != 0x1A ||
                LiveDeviceChoices.NoiseCycle(value.Value, LiveDeviceChoices.SupportedNoiseCycle(_snapshot)) is not null;
            if (supported && Send(new SetDeviceControlCmd { Id = id, Value = value.Value, DeviceId = _snapshot.DeviceId }))
            {
                if (!_controlTimeout.IsEnabled) _controlTimeout.Start();
            }
            else
            {
                edit.Cancel();
                rejected = true;
            }
        }
        // A refused local send produces no acknowledgement to restore the control.
        if (rejected)
        {
            _applying = true;
            try { foreach (var update in _updates) update(_snapshot); }
            finally { _applying = false; }
        }
        FlushPlaybackEdits();
    }
}
