using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

public sealed partial class StemShortcutCard : UserControl
{
    public DaemonClient? Client { get; set; }
    private readonly StemShortcutEdit _edit = new();
    private bool _rendering;

    public StemShortcutCard() => InitializeComponent();

    public void Update(Snapshot snapshot, CompanionPreferences preferences)
    {
        _edit.Update(snapshot, preferences);
        Render();
    }

    public void Fail(ulong requestId)
    {
        if (_edit.Fail(requestId)) Render();
    }

    private void Render()
    {
        Visibility = _edit.Visible ? Visibility.Visible : Visibility.Collapsed;
        if (!_edit.Visible)
        {
            LeftStemAction.IsDropDownOpen = RightStemAction.IsDropDownOpen = false;
            return;
        }
        _rendering = true;
        try
        {
            StemSwitch.IsOn = _edit.Enabled;
            StemSwitch.IsEnabled = _edit.CanChoose(_edit.Toggle);
            var help = Localize.Get(_edit.CurrentHelpKey);
            RenderPicker(LeftStemAction, true, help);
            RenderPicker(RightStemAction, false, help);
            StemSaveError.Visibility = _edit.Failed ? Visibility.Visible : Visibility.Collapsed;
            AutomationProperties.SetHelpText(StemSwitch, help);
            ToolTipService.SetToolTip(StemSwitchRow, help);
        }
        finally { _rendering = false; }
    }

    private void RenderPicker(ComboBox picker, bool left, string currentHelp)
    {
        var current = _edit.Assignment;
        bool canEdit = false;
        for (int i = 0; i < picker.Items.Count; i++)
        {
            var item = (ComboBoxItem)picker.Items[i];
            var next = current.WithSide(left, (StemAction)i);
            bool available = _edit.CanChoose(next);
            canEdit |= available;
            item.Visibility = (StemAction)i == StemAction.Hearing && !_edit.SupportsHearing && next != current
                ? Visibility.Collapsed : Visibility.Visible;
            item.IsEnabled = next == current || available;
            string? help = _edit.HelpKey(next) is string key ? Localize.Get(key) : null;
            AutomationProperties.SetHelpText(item, help ?? "");
            ToolTipService.SetToolTip(item, help);
        }
        picker.IsEnabled = canEdit;
        picker.SelectedIndex = (int)(left ? current.Left : current.Right);
        AutomationProperties.SetHelpText(picker, currentHelp);
        ToolTipService.SetToolTip(picker, currentHelp);
    }

    private void StemSwitch_Toggled(object sender, RoutedEventArgs e)
    {
        if (!_rendering && StemSwitch.IsOn != _edit.Enabled) Save(_edit.Toggle);
    }

    private void StemAction_Changed(object sender, SelectionChangedEventArgs e)
    {
        if (_rendering || sender is not ComboBox { IsEnabled: true, SelectedIndex: >= 0 and <= 2 } picker) return;
        Save(_edit.Assignment.WithSide(picker == LeftStemAction, (StemAction)picker.SelectedIndex));
    }

    private async void Save(StemAssignment next)
    {
        if (_edit.Begin(next) is not { } edit) return;
        Render();
        if (Client?.SetCompanionPreference(StemShortcutEdit.Key, edit.Value, edit.DeviceId, edit.RequestId) == true)
            await Task.Delay(TimeSpan.FromSeconds(3));
        if (!_edit.Fail(edit.RequestId)) return;
        Render();
        Client?.RequestCompanionStatus();
    }
}
