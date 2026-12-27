using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Dispatching;

namespace NTPods.WinUI.Controls;

/// Device toggles and the saved Windows volume limit during conversations.
public sealed partial class FeaturesCard : UserControl
{
    private bool _offDetached;
    public FrameworkElement TakeOffListeningMode()
    {
        FeatureRows.Children.Remove(AllowOffRow);
        FeatureRows.Children.Remove(AllowOffDivider);
        _offDetached = true;
        return AllowOffRow;
    }
    public DaemonClient? Client { get; set; }
    public Func<object, bool>? SendCommand { get; set; }

    private bool _applying;
    private readonly SectionTransitions _sections;
    private readonly DispatcherQueueTimer _volumeDebounce;
    private readonly DispatcherQueueTimer _volumeTimeout;
    private readonly LiveSettingEdit<ConversationPolicy> _policy = new();
    private string _deviceId = "";
    private CompanionPreferences _preferences = new();
    private ulong _preferencesEpoch;
    private ulong _policyRequest;

    public FeaturesCard()
    {
        InitializeComponent();
        _sections = new SectionTransitions(this, FeatureRoot, FeatureRows);
        _volumeDebounce = DispatcherQueue.CreateTimer();
        _volumeDebounce.Interval = System.TimeSpan.FromMilliseconds(200);
        _volumeDebounce.IsRepeating = false;
        _volumeDebounce.Tick += (_, _) => SendConversationVolume();
        _volumeTimeout = DispatcherQueue.CreateTimer();
        _volumeTimeout.Interval = System.TimeSpan.FromSeconds(3);
        _volumeTimeout.IsRepeating = false;
        _volumeTimeout.Tick += (_, _) => PolicyFailed();
        Unloaded += (_, _) =>
        {
            if (_volumeDebounce.IsRunning) SendConversationVolume();
            _volumeDebounce.Stop();
            _volumeTimeout.Stop();
            _policy.Cancel();
            _policyRequest = 0;
            ConversationVolumeError.Visibility = Visibility.Collapsed;
        };
    }

    public bool Update(Snapshot s)
    {
        _sections.Capture();
        if (_deviceId != s.DeviceId || _preferencesEpoch != Client?.SessionEpoch)
        {
            _deviceId = s.DeviceId;
            RefreshPolicy();
        }
        _applying = true;
        try
        {
            Set(ConvAwarenessSwitch, ConvAwarenessRow, Feature.ConversationalAwareness);
            Set(AdaptiveVolumeSwitch, AdaptiveVolumeRow, Feature.AdaptiveVolume);
            Set(AllowOffSwitch, AllowOffRow, Feature.AllowOff);
            AdaptiveVolumeDivider.Visibility = ConvAwarenessRow.Visibility == Visibility.Visible && AdaptiveVolumeRow.Visibility == Visibility.Visible
                ? Visibility.Visible : Visibility.Collapsed;
            AllowOffDivider.Visibility = AllowOffRow.Visibility == Visibility.Visible &&
                (ConvAwarenessRow.Visibility == Visibility.Visible || AdaptiveVolumeRow.Visibility == Visibility.Visible)
                ? Visibility.Visible : Visibility.Collapsed;
            Visibility = (_offDetached ? new[] { ConvAwarenessRow, AdaptiveVolumeRow } : new[] { ConvAwarenessRow, AdaptiveVolumeRow, AllowOffRow }).Any(row => row.Visibility == Visibility.Visible)
                ? Visibility.Visible : Visibility.Collapsed;
            ConversationVolumeDivider.Visibility = ConversationVolumeExpander.Visibility =
                SendCommand is null && ConvAwarenessRow.Visibility == Visibility.Visible && ConvAwarenessSwitch.IsOn
                    ? Visibility.Visible : Visibility.Collapsed;
            RenderPolicy();

            void Set(ToggleSwitch toggle, Grid row, byte id)
            {
                row.Visibility = DeviceModels.SupportsControl(s, id) ? Visibility.Visible : Visibility.Collapsed;
                toggle.IsOn = DeviceSettingStatus.DisplayValue(s, id) == 1;
                toggle.IsEnabled = ListeningModePolicy.CanChangeFeature(s, id);
                bool retainedChoice = id == Feature.ConversationalAwareness && s.DeviceControlsRequested.ContainsKey(id);
                string status = toggle.IsEnabled && DeviceSettingStatus.DisplayValue(s, id).HasValue && !retainedChoice ? "" : DeviceSettingStatus.Text(s, id);
                AutomationProperties.SetHelpText(toggle, status);
                ToolTipService.SetToolTip(row, string.IsNullOrEmpty(status) ? null : status);
            }
        }
        finally
        {
            _applying = false;
        }
        return _sections.AnimateChanges();
    }

    private bool Send(object command) => SendCommand?.Invoke(command) ?? Client?.Send(command) == true;

    private void ConvAwareness_Toggled(object sender, RoutedEventArgs e)
    {
        if (_applying) return;
        Send(new SetDeviceControlCmd { Id = Feature.ConversationalAwareness, Value = ConvAwarenessSwitch.IsOn ? 1u : 2u, DeviceId = _deviceId });
    }

    private void AdaptiveVolume_Toggled(object sender, RoutedEventArgs e)
    {
        if (_applying) return;
        Send(new SetDeviceControlCmd { Id = Feature.AdaptiveVolume, Value = AdaptiveVolumeSwitch.IsOn ? 1u : 2u, DeviceId = _deviceId });
    }

    private void AllowOff_Toggled(object sender, RoutedEventArgs e)
    {
        if (_applying) return;
        Send(new SetDeviceControlCmd { Id = Feature.AllowOff, Value = AllowOffSwitch.IsOn ? 1u : 2u, DeviceId = _deviceId });
    }

    private void ConversationVolume_ValueChanged(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (!_applying && IsLoaded && _policy.Displayed is { } policy)
            EditPolicy(LiveDeviceChoices.WithSpeakingLevel(policy, e.NewValue, first: true));
    }

    private void SendConversationVolume()
    {
        if (_policy.Take() is not { } policy) return;
        _policyRequest = (ulong)Random.Shared.NextInt64(1, long.MaxValue);
        if (Client is { IsReady: true } client && client.SessionEpoch == _preferencesEpoch &&
            client.SetCompanionPreference("conversation_policy", policy, _deviceId, _policyRequest))
            _volumeTimeout.Start();
        else PolicyFailed();
    }

    public void UpdatePreferences(CompanionPreferences preferences)
    {
        _preferences = preferences;
        _preferencesEpoch = Client?.SessionEpoch ?? 0;
        RefreshPolicy();
        RenderPolicy();
    }

    private void RefreshPolicy()
    {
        var current = LiveDeviceChoices.Conversation(_preferences, _deviceId, _preferencesEpoch, Client?.SessionEpoch);
        bool submitted = _policy.Busy;
        _policy.Update($"{_deviceId}/{_preferencesEpoch}", current is not null, current, null);
        if (!_policy.Busy)
        {
            _policyRequest = 0;
            _volumeTimeout.Stop();
            if (submitted || current is null) ConversationVolumeError.Visibility = Visibility.Collapsed;
            if (_policy.Desired is not null && !_volumeDebounce.IsRunning) _volumeDebounce.Start();
        }
        if (_policy.Desired is null) _volumeDebounce.Stop();
    }

    public void CompletePreference(DaemonEvent.CommandResult result)
    {
        if (_policyRequest != 0 && result.Command == "companion_set_preference" &&
            result.RequestId == _policyRequest && !result.Ok) PolicyFailed();
    }

    private void RenderPolicy()
    {
        bool applying = _applying;
        _applying = true;
        try
        {
            ConversationVolumeExpander.IsEnabled = _policy.Displayed is not null;
            AutomationProperties.SetHelpText(ConversationVolumeExpander, _policy.Displayed is null
                ? Localize.Get("CompanionSettings.Unavailable") : "");
            if (_policy.Displayed is not { } policy)
            {
                ConversationVolumeExpander.IsExpanded = false;
                return;
            }
            ConversationMode.SelectedIndex = policy.Mode == "relative" ? 1 : 0;
            double first = double.Parse(policy.First, System.Globalization.CultureInfo.InvariantCulture);
            ConversationVolumeSlider.Value = first;
            ConversationVolumeText.Text = (first / 100).ToString("0.#########%");
            ConversationSecondSlider.IsEnabled = first > 0;
            ConversationSecondSlider.Value = double.Parse(policy.Second, System.Globalization.CultureInfo.InvariantCulture);
            ConversationSecondText.Text = (ConversationSecondSlider.Value / 100).ToString("0.#########%");
            ConversationPause.IsOn = policy.PauseMedia;
        }
        finally { _applying = applying; }
    }

    private void EditPolicy(ConversationPolicy policy)
    {
        if (!policy.IsValid || Client is not { IsReady: true } client || _preferencesEpoch != client.SessionEpoch || _policy.Displayed is null) return;
        _policy.Edit(policy);
        ConversationVolumeError.Visibility = Visibility.Collapsed;
        RenderPolicy();
        _volumeDebounce.Stop();
        _volumeDebounce.Start();
    }

    private void ConversationMode_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (!_applying && IsLoaded && _policy.Displayed is { } policy)
            EditPolicy(policy with { Mode = ConversationMode.SelectedIndex == 1 ? "relative" : "abs_cap" });
    }
    private void ConversationSecond_ValueChanged(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (!_applying && IsLoaded && _policy.Displayed is { } policy)
            EditPolicy(LiveDeviceChoices.WithSpeakingLevel(policy, e.NewValue, first: false));
    }
    private void ConversationPause_Toggled(object sender, RoutedEventArgs e)
    {
        if (!_applying && IsLoaded && _policy.Displayed is { } policy)
            EditPolicy(policy with { PauseMedia = ConversationPause.IsOn });
    }
    private void PolicyFailed()
    {
        _policy.Cancel();
        _policyRequest = 0;
        _volumeDebounce.Stop();
        _volumeTimeout.Stop();
        RenderPolicy();
        ConversationVolumeError.Visibility = Visibility.Visible;
        Client?.RequestCompanionStatus();
    }
}
