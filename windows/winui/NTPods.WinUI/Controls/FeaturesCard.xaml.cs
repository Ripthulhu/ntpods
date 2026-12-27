using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace NTPods.WinUI.Controls;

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
    private string _deviceId = "";

    public FeaturesCard()
    {
        InitializeComponent();
        _sections = new SectionTransitions(this, FeatureRoot, FeatureRows);
    }

    public bool Update(Snapshot s)
    {
        _sections.Capture();
        _deviceId = s.DeviceId;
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
}
