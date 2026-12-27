using System;
using System.Linq;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;

namespace NTPods.WinUI.Controls;

public sealed partial class HearingAidCard : UserControl
{
    public Func<object, bool>? SendCommand { get; set; }
    private bool Send(object command) => SendCommand?.Invoke(command) ?? Client?.Send(command) == true;
    private DaemonClient? _client;
    public DaemonClient? Client
    {
        get => _client;
        set
        {
            if (_client is not null)
            {
                _client.CommandResultReceived -= ApplyResult;
                _client.ConnectionChanged -= ConnectionChanged;
            }
            _client = value;
            ResetSession();
            if (_client is not null)
            {
                _client.CommandResultReceived += ApplyResult;
                _client.ConnectionChanged += ConnectionChanged;
            }
        }
    }
    private readonly HearingAidRequest _request = new("set_hearing_aid_mode");
    private readonly HearingAidRequest _media = new("set_media_assist");
    private readonly HearingAidEditState _edit = new();
    private Snapshot _snapshot = new();
    private string? _errorMessage;
    private readonly DispatcherTimer _timeout = new() { Interval = TimeSpan.FromSeconds(20) };

    private static readonly string[] Freqs =
        { "250 Hz", "500 Hz", "1 kHz", "2 kHz", "3 kHz", "4 kHz", "6 kHz", "8 kHz" };

    private readonly NumberBox[] _leftEq = new NumberBox[8];
    private readonly NumberBox[] _rightEq = new NumberBox[8];
    private readonly TextBlock _leftHeader = Header("");
    private readonly TextBlock _rightHeader = Header("");
    private string _deviceId = "";
    private ulong _clientEpoch;
    private bool _supported;
    private bool _applying = true;
    private readonly DispatcherTimer _debounce = new() { Interval = TimeSpan.FromMilliseconds(150) };

    public HearingAidCard()
    {
        InitializeComponent();
        BuildAudiogramGrid();
        _debounce.Tick += (_, _) => { _debounce.Stop(); if (CanSend && _request.TakeEdit(FittingOnly)) Apply(); };
        _timeout.Tick += (_, _) =>
        {
            _timeout.Stop(); _request.Cancel(); _media.Cancel();
            _edit.Reset();
            RenderValues();
            ShowError(Localize.Get("HearingAid.Unconfirmed"));
            RenderRequest();
        };
        Loc.Instance.PropertyChanged += (_, _) => { UpdateAudiogramNames(); RenderRequest(); };
        Unloaded += (_, _) => StopEditing();
        _applying = false;
        RenderRequest();
    }

    private void BuildAudiogramGrid()
    {
        AudiogramGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        AudiogramGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        AudiogramGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        AudiogramGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        AddCell(Header("Hz"), 0, 0);
        AddCell(_leftHeader, 0, 1);
        AddCell(_rightHeader, 0, 2);

        for (int i = 0; i < 8; i++)
        {
            int row = i + 1;
            AudiogramGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            AddCell(new TextBlock { Text = Freqs[i], VerticalAlignment = VerticalAlignment.Center }, row, 0);
            _leftEq[i] = MakeEqBox();
            _rightEq[i] = MakeEqBox();
            AddCell(_leftEq[i], row, 1);
            AddCell(_rightEq[i], row, 2);
        }
        UpdateAudiogramNames();
    }

    private void UpdateAudiogramNames()
    {
        _leftHeader.Text = Localize.Get("BatteryLeftLabel.Text");
        _rightHeader.Text = Localize.Get("BatteryRightLabel.Text");
        for (int i = 0; i < Freqs.Length; i++)
        {
            AutomationProperties.SetName(_leftEq[i], Localize.Get("HearingAid.LeftThreshold", Freqs[i]));
            AutomationProperties.SetName(_rightEq[i], Localize.Get("HearingAid.RightThreshold", Freqs[i]));
        }
    }

    private static TextBlock Header(string t) => new() { Text = t, Opacity = 0.6 };

    private NumberBox MakeEqBox()
    {
        var nb = new NumberBox
        {
            // Validate both ears together. NumberBox bounds would silently clamp a typing error.
            Value = double.NaN,
            SmallChange = 5,
            LargeChange = 10,
            SpinButtonPlacementMode = NumberBoxSpinButtonPlacementMode.Hidden,
            IsEnabled = false,
        };
        nb.ValueChanged += (_, _) => CurveChanged();
        return nb;
    }

    private void AddCell(FrameworkElement el, int row, int col)
    {
        Grid.SetRow(el, row);
        Grid.SetColumn(el, col);
        AudiogramGrid.Children.Add(el);
    }

    private void Enable_Toggled(object sender, RoutedEventArgs e)
    {
        if (_applying) return;
        _debounce.Stop();
        ApplyMode(_request, EnableSwitch.IsOn);
    }

    private void Media_Toggled(object sender, RoutedEventArgs e)
    {
        if (_applying) return;
        _debounce.Stop();
        _request.CancelEdit();
        ApplyMode(_media, MediaSwitch.IsOn);
    }

    private bool CurrentTarget => _supported && _snapshot.DeviceId == _deviceId &&
        Client?.IsReady == true && _clientEpoch == Client.SessionEpoch;

    private bool CanSetGainSwipe => CurrentTarget && _request.SwitchOn && !Busy && !_request.EditQueued &&
        !_edit.Sending && !_edit.InvalidCurve &&
        DongleHealthPresentation.CanSetGainSwipe(_snapshot);

    private void GainSwipe_Toggled(object sender, RoutedEventArgs e)
    {
        if (_applying) return;
        if (CanSetGainSwipe && Send(new SetDeviceControlCmd
        {
            Id = ControlId.GainSwipe,
            Value = DeviceSettingStatus.ToggleValue(ControlId.GainSwipe, GainSwipeSwitch.IsOn),
            DeviceId = _snapshot.DeviceId,
        }))
            GainSwipeSwitch.IsEnabled = false;
        else
            RenderRequest();
    }

    private bool Busy => _snapshot.HearingAidPending || _request.Pending is not null || _media.Pending is not null;

    private void RenderRequest()
    {
        _applying = true;
        EnableSwitch.IsOn = _request.SwitchOn;
        MediaSwitch.IsOn = _media.SwitchOn;
        var split = _edit.SplitBoostLabel;
        SplitBoost.Visibility = split is null ? Visibility.Collapsed : Visibility.Visible;
        SplitBoost.PlaceholderText = split is null ? "" : Localize.Get(split);
        SplitBoost.SelectedIndex = -1;
        ConvBoostSwitch.Visibility = split is null ? Visibility.Visible : Visibility.Collapsed;
        ConvBoostSwitch.IsOn = _edit.Draft?.LeftConversationBoost == true && split is null;
        // The dongle first publishes a busy snapshot with the old gesture value.
        if (!_supported || !_snapshot.Dongle.Health.DeviceSettingsPending ||
            _snapshot.DeviceControlsPending.ContainsKey(ControlId.GainSwipe))
            GainSwipeSwitch.IsOn = _supported && DeviceSettingStatus.DisplayValue(_snapshot, ControlId.GainSwipe) == 1;
        _applying = false;
        bool busy = Busy;
        bool canDisable = _request.CanDisable && (_request.Pending is null || _request.Requested);
        EnableSwitch.IsEnabled = _supported && (canDisable && EnableSwitch.IsOn ||
            !busy && !OtherBusy && _request.CanEnable(_snapshot.HearingAidEnrolled));
        GainSwipeRow.Visibility = SendCommand is not null && DeviceModels.SupportsControl(_snapshot, ControlId.GainSwipe)
            ? Visibility.Visible : Visibility.Collapsed;
        GainSwipeSwitch.IsEnabled = CanSetGainSwipe;
        string swipeHelp = !_request.SwitchOn ? Localize.Get("HearingAidGainSwipe.RequiresMode") :
            !_snapshot.DeviceControlsRequested.ContainsKey(ControlId.GainSwipe) && GainSwipeSwitch.IsEnabled ? "" :
            DeviceSettingStatus.Text(_snapshot, ControlId.GainSwipe);
        AutomationProperties.SetHelpText(GainSwipeSwitch, swipeHelp);
        ToolTipService.SetToolTip(GainSwipeRow, string.IsNullOrEmpty(swipeHelp) ? null : swipeHelp);
        bool canDisableMedia = _request.SentMode is null && _media.CanDisable && (_media.Pending is null || _media.Requested);
        MediaSwitch.IsEnabled = _supported && _request.SentMode is null && (canDisableMedia && MediaSwitch.IsOn ||
            !busy && !OtherBusy && _snapshot.MediaAssistAvailable && _media.CanEnable(_snapshot.HearingAidEnrolled));
        DisableButton.Visibility = !_snapshot.HearingAidPending && _request.EnableUnconfirmed && (_request.Pending is null || !_request.Requested)
            ? Visibility.Visible : Visibility.Collapsed;
        DisableButton.IsEnabled = _supported && canDisable;
        MediaDisableButton.Visibility = _request.SentMode is null && _media.EnableUnconfirmed && (_media.Pending is null || !_media.Requested)
            ? Visibility.Visible : Visibility.Collapsed;
        MediaDisableButton.IsEnabled = _supported && canDisableMedia;
        bool on = CanEdit;
        AmpSlider.IsEnabled = on && !_edit.InvalidCurve;
        BalanceSlider.IsEnabled = on && !_edit.InvalidCurve;
        ToneSlider.IsEnabled = on && !_edit.InvalidCurve;
        ConvBoostSwitch.IsEnabled = SplitBoost.IsEnabled = on && !_edit.InvalidCurve;
        string boostHelp = _edit.ExpectedBoostRequest.HasValue ? Localize.Get("DeviceSetting.Sent") : "";
        AutomationProperties.SetHelpText(ConvBoostSwitch, boostHelp);
        ToolTipService.SetToolTip(ConvBoostSwitch, string.IsNullOrEmpty(boostHelp) ? null : boostHelp);
        AutoSaveHelp.Visibility = _edit.Editable ? Visibility.Visible : Visibility.Collapsed;
        foreach (var b in _leftEq) b.IsEnabled = on;
        foreach (var b in _rightEq) b.IsEnabled = on;
        string help = busy ? Localize.Get("DeviceSetting.Pending") :
            _request.SentMode is not null ? Localize.Get("DeviceSetting.Sent") :
            _request.EnableUnconfirmed ? Localize.Get("HearingAid.EnableUnconfirmed") :
            _snapshot.HearingAidEnrolled == false ? Localize.Get("HearingAid.SetupRequired") :
            _snapshot.HearingAidEnrolled is null ? Localize.Get("DeviceSetting.Unknown") :
            _request.Enabled is null ? Localize.Get("DeviceSetting.Unknown") : "";
        ToolTipService.SetToolTip(EnableSwitch, string.IsNullOrEmpty(help) ? null : help);
        AutomationProperties.SetHelpText(EnableSwitch, help);
        ToolTipService.SetToolTip(this, string.IsNullOrEmpty(help) ? null : help);
        AutomationProperties.SetHelpText(this, help);
        AutomationProperties.SetHelpText(DisableButton, Localize.Get("HearingAid.EnableUnconfirmed"));
        string mediaHelp = busy ? Localize.Get("DeviceSetting.Pending") :
            _request.SentMode is not null ? Localize.Get("MediaAssist.Help") :
            _media.EnableUnconfirmed ? Localize.Get("MediaAssist.EnableUnconfirmed") :
            _snapshot.HearingAidEnrolled == false ? Localize.Get("HearingAid.SetupRequired") :
            _snapshot.HearingAidEnrolled is null ? Localize.Get("DeviceSetting.Unknown") :
            !_snapshot.MediaAssistAvailable || _media.Enabled is null ? Localize.Get("DeviceSetting.Unknown") :
            Localize.Get("MediaAssist.Help");
        ToolTipService.SetToolTip(MediaSwitch, mediaHelp);
        AutomationProperties.SetHelpText(MediaSwitch, mediaHelp);
        AutomationProperties.SetHelpText(MediaDisableButton, Localize.Get("MediaAssist.EnableUnconfirmed"));
        string editHelp = _edit.Draft is null ? Localize.Get("HearingAid.ReadFirst") :
            !_edit.Editable ? Localize.Get("HearingAid.ReadOnly") : "";
        ToolTipService.SetToolTip(AudiogramGrid, string.IsNullOrEmpty(editHelp) ? null : editHelp);
        AutomationProperties.SetHelpText(AudiogramGrid, editHelp);
        RenderBackup();
        RenderError();
    }

    private void RenderValues()
    {
        _applying = true;
        var value = _edit.Draft;
        for (int i = 0; i < 8; i++)
        {
            _leftEq[i].Value = value is null ? double.NaN : value.LeftEq[i];
            _rightEq[i].Value = value is null ? double.NaN : value.RightEq[i];
        }
        AmpSlider.Value = 100 * _edit.Amplification;
        BalanceSlider.Value = 100 * _edit.Balance;
        ToneSlider.Value = value is null ? 0 : 50 * (value.LeftTone + value.RightTone);
        _applying = false;
    }

    private void ResetSession()
    {
        ClearBackup();
        _supported = false;
        _debounce.Stop();
        _timeout.Stop();
        _request.Reset();
        _media.Reset();
        _edit.Reset();
        ShowError(null);
        RenderValues();
        RenderRequest();
    }

    private void ConnectionChanged(bool ready)
    {
        if (!ready) DispatcherQueue.TryEnqueue(ResetSession);
    }

    public void Update(Snapshot snapshot)
    {
        if (_clientEpoch != (Client?.SessionEpoch ?? 0))
        {
            _clientEpoch = Client?.SessionEpoch ?? 0;
            ResetSession();
        }
        bool supported = Client?.IsReady == true && snapshot.Connected && !snapshot.LinkStale &&
            !string.IsNullOrWhiteSpace(snapshot.DeviceId) && DeviceModels.Find(snapshot.Model).HearingAid;
        bool refreshing = Client?.IsReady == true &&
            HearingAidRequest.RetainWhileRefreshing(snapshot, _deviceId, _request, _media);
        if (_deviceId != snapshot.DeviceId || !supported && !refreshing)
        {
            _deviceId = snapshot.DeviceId;
            ResetSession();
        }
        string? previousError = _snapshot.HearingAidError;
        bool? previousMode = _request.SentMode;
        _snapshot = snapshot;
        _supported = supported;
        if (_supported)
        {
            if (_request.Update(snapshot.HearingAidEnabled, snapshot.HearingAidRevision, refreshing,
                DongleHealthPresentation.RequestedHearingMode(snapshot)))
                _edit.Reset();
            _media.Update(snapshot.MediaAssistEnabled, snapshot.MediaAssistRevision, refreshing);
        }
        if (!refreshing && _edit.Update(snapshot, _supported))
        {
            if (!_edit.Dirty) _request.CancelEdit();
            RenderValues();
        }
        if (_edit.Draft is null) _request.CancelEdit();
        if (!_request.EditQueued) _debounce.Stop();
        if (_request.Pending is null && _media.Pending is null && !_edit.Sending) _timeout.Stop();
        if (snapshot.HearingAidError != previousError || previousMode != _request.SentMode)
            ShowError(snapshot.HearingAidError);
        RenderRequest();
        if (_edit.Dirty && CanSend) QueueEdit();
    }

    private void Settings_Changed(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (_applying || !CanEdit) return;
        bool changed = ReferenceEquals(sender, AmpSlider) ? _edit.EditAmplification((float)(e.NewValue / 100)) :
            ReferenceEquals(sender, BalanceSlider) ? _edit.EditBalance((float)(e.NewValue / 100)) :
            ReferenceEquals(sender, ToneSlider) && _edit.EditTone((float)(e.NewValue / 100));
        if (changed) QueueEdit();
    }

    private void ConvBoost_Toggled(object sender, RoutedEventArgs e)
    {
        if (!_applying && CanEdit && _edit.EditConversationBoost(ConvBoostSwitch.IsOn)) QueueEdit();
    }

    private void SplitBoost_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (!_applying && CanEdit && _edit.SplitBoostLabel is not null && SplitBoost.SelectedIndex is 0 or 1 &&
            _edit.EditConversationBoost(SplitBoost.SelectedIndex == 0)) QueueEdit();
    }

    private bool OtherBusy => _snapshot.HeadphoneAccommodations?.Pending == true || _snapshot.TransparencyPending ||
        _snapshot.HardwareDiagnosticsPending || _snapshot.HearingMetadataPending || _snapshot.LoudSoundReductionPending ||
        _snapshot.MicCaptureActive || _snapshot.MicUplinkActive ||
        _snapshot.MicState is not ("idle" or "unavailable") ||
        HardwareDiagnosticsPresentation.IsRunning(_snapshot.HardwareCheck);
    private bool FittingOnly => DongleHealthPresentation.CanEditFitting(_snapshot);
    private bool CanEdit => CurrentTarget && !OtherBusy && _edit.Editable &&
        (FittingOnly || SendCommand is null && _request.Enabled == true && _request.SentMode is null) &&
        (!Busy || _request.ProfilePending) && _edit.Draft is not null;
    private bool CanSend => CanEdit && !Busy && !_edit.Sending && _edit.Dirty;

    private void CurveChanged()
    {
        if (_applying || !CanEdit) return;
        if (_edit.EditCurve(CurveValues(_leftEq), CurveValues(_rightEq)))
        {
            ShowError(null);
            QueueEdit();
        }
        else
        {
            _debounce.Stop();
            _request.CancelEdit();
            ShowError(Localize.Get("HearingAid.InvalidAudiogram"));
        }
        RenderRequest();
    }

    private static double[] CurveValues(NumberBox[] boxes) => boxes
        .Select(box => string.IsNullOrWhiteSpace(box.Text) ? double.NaN : box.Value).ToArray();

    private void QueueEdit()
    {
        if (!_applying && CanEdit && _edit.CanApply && _request.QueueEdit(FittingOnly, _edit.Dirty))
        {
            if (!_debounce.IsEnabled) _debounce.Start();
        }
        RenderRequest();
    }

    public void StopEditing()
    {
        ClearBackup();
        _debounce.Stop();
        _request.CancelEdit();
        if (_edit.InvalidCurve) ShowError(_snapshot.HearingAidError);
        _edit.CancelWrite();
        RenderValues();
        RenderRequest();
    }

    private void Disable_Click(object sender, RoutedEventArgs e)
    {
        if (DisableButton.IsEnabled) ApplyMode(_request, false);
    }

    private void MediaDisable_Click(object sender, RoutedEventArgs e)
    {
        if (MediaDisableButton.IsEnabled) ApplyMode(_media, false);
    }

    private void ApplyMode(HearingAidRequest request, bool on)
    {
        bool allowed = on ? !Busy && !OtherBusy && request.CanEnable(_snapshot.HearingAidEnrolled) &&
            (request != _media || _snapshot.MediaAssistAvailable) : request.CanDisable;
        if (!CurrentTarget || !allowed || request == _media && _request.SentMode is not null)
        {
            RenderRequest();
            return;
        }
        _debounce.Stop();
        _request.CancelEdit();
        _edit.Reset();
        _edit.Update(_snapshot, _supported);
        RenderValues();
        ulong id = request.Begin(on);
        ShowError(null);
        bool sent = request == _media
            ? Send(new SetMediaAssistCmd { RequestId = id, On = on })
            : Send(new SetHearingAidModeCmd { RequestId = id, On = on });
        _timeout.Stop();
        if (sent) _timeout.Start();
        else { request.Cancel(); ShowError(Localize.Get("HearingAid.Unconfirmed")); }
        RenderRequest();
    }

    private void Apply()
    {
        if (_edit.Draft is not null && CurveValues(_leftEq).Concat(CurveValues(_rightEq))
            .Any(value => !double.IsFinite(value) || value is < 0 or > 90))
        {
            _edit.EditCurve(CurveValues(_leftEq), CurveValues(_rightEq));
            _request.CancelEdit();
            ShowError(Localize.Get("HearingAid.InvalidAudiogram"));
            RenderRequest();
            return;
        }
        if (!CanSend || _edit.Baseline is not { } expected || _edit.Begin() is not { } draft)
        {
            RenderRequest();
            return;
        }
        ShowError(null);
        bool sent = FittingOnly ? Send(new EditDongleFittingCmd
        {
            RequestId = _request.BeginFitting(),
            Expected = expected,
            ExpectedBoostRequest = _edit.ExpectedBoostRequest,
            Settings = draft,
        }) : Send(new SetHearingAidCmd
        {
            RequestId = _request.Begin(true, "set_hearing_aid"),
            On = true,
            Expected = expected,
            Settings = draft,
        });
        _timeout.Stop();
        if (sent) _timeout.Start();
        else { _request.Cancel(); _edit.CancelWrite(); RenderValues(); ShowError(Localize.Get("HearingAid.Unconfirmed")); }
        RenderRequest();
    }

    private void ApplyResult(DaemonEvent.CommandResult result) => DispatcherQueue.TryEnqueue(() =>
    {
        if (!_request.Complete(result) && !_media.Complete(result)) return;
        _timeout.Stop();
        // A superseded request only releases its pending state.
        if (result.Ok || !string.IsNullOrEmpty(result.Message))
            ShowError(result.Ok ? null : result.Message);
        if (!result.Ok && result.Command == "set_hearing_aid")
        {
            _edit.CancelWrite();
            _request.CancelEdit();
            RenderValues();
        }
        if (_request.Pending is not null || _media.Pending is not null || _edit.Sending) _timeout.Start();
        RenderRequest();
        if (_edit.Dirty && CanSend) QueueEdit();
    });

    private void ShowError(string? message)
    {
        _errorMessage = message;
        RenderError();
    }

    private void RenderError()
    {
        string message = _errorMessage ?? "";
        if (_request.EnableUnconfirmed && _request.Pending is null && !_snapshot.HearingAidPending)
        {
            string recovery = Localize.Get("HearingAid.EnableUnconfirmed");
            message = message.Length == 0 ? recovery : $"{message} {recovery}";
        }
        if (_request.SentMode is null && _media.EnableUnconfirmed && _media.Pending is null)
        {
            string recovery = Localize.Get("MediaAssist.EnableUnconfirmed");
            message = message.Length == 0 ? recovery : $"{message} {recovery}";
        }
        ErrorText.Text = message;
        ErrorText.Visibility = message.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
    }
}
