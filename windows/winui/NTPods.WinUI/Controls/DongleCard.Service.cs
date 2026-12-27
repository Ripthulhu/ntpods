using System.IO;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using NTPods.WinUI.Services;
using Windows.Storage.Pickers;

namespace NTPods.WinUI.Controls;

public sealed partial class DongleCard
{
    private bool _servicing, _updating;
    private ServiceTarget? _checkedTarget, _toolTarget;
    private ServiceReply? _offer;
    private string? _stage;
    private bool CaseSelected => FirmwarePart.SelectedIndex == 1;
    private ServiceTarget? CurrentTarget => Client is { IsReady: true } c ? ServiceTarget.From(_state, c.SessionEpoch) : null;
    private static string S(string key, params object[] values) => Localize.Get("Service_" + key, values);

    private void RenderService(bool ready)
    {
        var current = CurrentTarget;
        bool connected = current != null && _state.Connected && _state.ControlsReady;
        bool supported = (_state.Capabilities & 1024) != 0;
        bool idle = DongleService.Idle(_state);
        ServicePanel.Visibility = connected || _updating ? Visibility.Visible : Visibility.Collapsed;
        if (!_servicing && _toolTarget != current) ServiceStatus.Visibility = Visibility.Collapsed;
        if (!_updating && _checkedTarget != current && (_offer?.CanVerify != true || current != null && !_checkedTarget!.SamePair(current)))
            _offer = null;
        var reply = _offer;
        var versions = _checkedTarget == current ? reply?.Versions : null;
        FirmwareVersions.Visibility = versions is { Length: > 0 } ? Visibility.Visible : Visibility.Collapsed;
        if (versions is { Length: > 0 })
            FirmwareVersions.Text = string.Join("\n", versions.Select(v => v.Staged is null ?
                S("Version", v.Model, v.Active ?? S("Unknown")) : S("StagedVersion", v.Model, v.Active ?? S("Unknown"), v.Staged)));
        FirmwarePart.IsEnabled = !_servicing && supported;
        FirmwareProgress.Visibility = _updating ? Visibility.Visible : Visibility.Collapsed;
        FirmwareProgress.IsIndeterminate = _updating;
        FirmwareStatus.Text = _stage != null ? S(_stage) :
            !supported ? S("FirmwareRequired") :
            reply == null ? S(idle ? "Ready" : "Idle") :
            S(reply.Status, reply.Build ?? "") + (reply.CanInstall && !idle ? "\n" + S("Idle") : "");
        bool action = !_updating && reply is { CanInstall: true } or { CanVerify: true };
        CheckFirmware.IsEnabled = ready && supported && connected && idle;
        InstallFirmware.Visibility = FirmwareDivider.Visibility = action ? Visibility.Visible : Visibility.Collapsed;
        InstallFirmware.IsEnabled = action && CheckFirmware.IsEnabled;
        if (action) InstallFirmware.Content = S(reply!.CanVerify ? "Verify" : reply.Retry ? "Retry" : "Install", reply.Build!);
        bool pro3 = _state.Health is { Model: "A3063" or "A3064" or "A3065", Firmware: "9B47" };
        FullCharge.Visibility = ProfileFiles.Visibility = pro3 ? Visibility.Visible : Visibility.Collapsed;
        SaveProfile.IsEnabled = CompareProfile.IsEnabled = ready && connected && idle;
        RenderTool(GameBuffer);
        RenderTool(MicTiming);
        RenderTool(RestartStream);
        RenderTool(FullCharge);

        void RenderTool(Button button)
        {
            var reason = DongleService.ToolBlockReason(_state, (string)button.Tag);
            button.IsEnabled = ready && connected && reason == null;
            string? help = reason == null ? null : S(reason);
            ToolTipService.SetToolTip(button, help);
            AutomationProperties.SetHelpText(button, help ?? "");
        }
    }

    private void FirmwarePart_Changed(object sender, SelectionChangedEventArgs args)
    {
        _offer = null;
        if (IsLoaded) Render();
    }

    private async void CheckFirmware_Click(object sender, RoutedEventArgs args)
    {
        if (CheckFirmware.IsEnabled) await RunFirmware("check");
    }

    private async void InstallFirmware_Click(object sender, RoutedEventArgs args)
    {
        if (InstallFirmware.IsEnabled) await RunFirmware(_offer?.CanVerify == true ? "verify" : "install");
    }

    private async Task<bool> ConfirmService(string title, object body, string action)
    {
        var dialog = new ContentDialog
        {
            XamlRoot = XamlRoot, RequestedTheme = ActualTheme, Title = S(title), Content = body,
            PrimaryButtonText = S(action), CloseButtonText = Localize.Get("Dongle_Cancel"),
            DefaultButton = ContentDialogButton.Close
        };
        return await dialog.ShowAsync() == ContentDialogResult.Primary;
    }

    private async Task RunFirmware(string action)
    {
        if (_servicing || _reading || CurrentTarget is not { } target || !DongleService.Idle(_state)) return;
        var checkedOffer = _offer;
        bool chargingCase = CaseSelected;
        bool started = false;
        _servicing = true;
        Render();
        try
        {
            if (action == "install")
            {
                if (checkedOffer?.CanInstall != true || target != _checkedTarget) return;
                var text = S(chargingCase ? "ConfirmCase" : "ConfirmBuds", checkedOffer.Build!);
                if (checkedOffer.Signing) text += "\n\n" + S("Signing");
                if (checkedOffer.Experimental) text += "\n\n" + S("Testing");
                if (checkedOffer.Retry) text += "\n\n" + S("RetryHelp");
                if (!await ConfirmService("Title", text, "ApplyButton")) return;
            }
            if (target != CurrentTarget || !DongleService.Idle(_state) || chargingCase != CaseSelected ||
                DongleHealthPresentation.Busy(_state.Health))
            {
                _offer = new("Changed");
                return;
            }
            _checkedTarget = target;
            _offer = null;
            _updating = started = true;
            _stage = action == "verify" ? "Readback" : "Checking";
            Render();
            var response = await DongleService.RunAsync(target, action, chargingCase, checkedOffer,
                stage => { _stage = stage; Render(); });
            // A successful installation can move to a new USB generation. Only a
            // status read may span that boundary, never the consent to install.
            if (target == CurrentTarget || action == "install" && target.SamePair(CurrentTarget))
            {
                _checkedTarget = CurrentTarget;
                _offer = response;
            }
            else if (action == "install" && CurrentTarget == null)
                _offer = checkedOffer! with { Status = "Unconfirmed", Versions = null };
        }
        catch (Exception)
        {
            _offer = started && action is "install" or "verify" && checkedOffer != null
                ? checkedOffer with { Status = "Unconfirmed", Versions = null } : new("Failed");
        }
        finally
        {
            _updating = _servicing = false;
            _stage = null;
            Render();
        }
    }

    private async Task<string?> ProfilePath(bool save)
    {
        var hwnd = Microsoft.UI.Win32Interop.GetWindowFromWindowId(XamlRoot.ContentIslandEnvironment.AppWindowId);
        if (save)
        {
            var folder = new FolderPicker();
            folder.FileTypeFilter.Add("*");
            WinRT.Interop.InitializeWithWindow.Initialize(folder, hwnd);
            var chosen = await folder.PickSingleFolderAsync();
            return string.IsNullOrEmpty(chosen?.Path) ? null :
                Path.Combine(chosen.Path, $"AirPods-{DateTime.Now:yyyyMMdd-HHmmss}.bin");
        }
        var picker = new FileOpenPicker();
        picker.FileTypeFilter.Add(".bin");
        WinRT.Interop.InitializeWithWindow.Initialize(picker, hwnd);
        return (await picker.PickSingleFileAsync())?.Path;
    }

    private async void Tool_Click(object sender, RoutedEventArgs args)
    {
        if (sender is not Button { IsEnabled: true, Tag: string action } || _servicing || _reading ||
            CurrentTarget is not { } target) return;
        _toolTarget = target;
        _servicing = true;
        ServiceStatus.Text = S("Wait");
        ServiceStatus.Visibility = Visibility.Visible;
        Render();
        try
        {
            int? buffer = null;
            string? path = null;
            if (action == "buffer")
            {
                var current = await DongleService.RunAsync(target, action, false, null, _ => { });
                if (target != CurrentTarget) return;
                if (current.Buffer == null) { ServiceStatus.Text = S(current.Status); return; }
                int[] values = [15, 30, 60];
                var picker = new ComboBox
                {
                    ItemsSource = values.Select(ms => $"{ms} ms").ToArray(),
                    SelectedIndex = Array.IndexOf(values, current.Buffer.Value),
                    HorizontalAlignment = HorizontalAlignment.Stretch, Header = S("Buffer"),
                };
                var panel = new StackPanel { Spacing = 12 };
                panel.Children.Add(picker);
                panel.Children.Add(new TextBlock { Text = S("BufferHelp"), TextWrapping = TextWrapping.Wrap });
                ServiceStatus.Text = S(current.Status, current.Buffer.Value);
                if (!await ConfirmService("Buffer", panel, "Save") || picker.SelectedIndex < 0) return;
                buffer = values[picker.SelectedIndex];
                if (buffer == current.Buffer) return;
            }
            else if (action == "charge")
            {
                if (!await ConfirmService("Charge", S("ChargeHelp"), "Charge")) return;
            }
            else if (action is "backup" or "compare")
            {
                path = await ProfilePath(action == "backup");
                if (string.IsNullOrEmpty(path)) return;
            }
            if (target != CurrentTarget || _state.Pending || DongleHealthPresentation.Busy(_state.Health) ||
                action is "backup" or "compare" && !DongleService.Idle(_state))
            {
                ServiceStatus.Text = S("Changed");
                return;
            }
            if (action is "buffer" or "restart" or "mic" or "charge" &&
                DongleService.ToolBlockReason(_state, action, buffer.HasValue) is { } reason)
            {
                ServiceStatus.Text = S(reason);
                return;
            }
            var response = await DongleService.RunAsync(target, action, false, null, _ => { }, buffer, path);
            ServiceStatus.Text = action == "restart" && response.Status == "Busy" ? S("RestartHelp") :
                response.Counts is { } counts ? S(response.Status, counts.Cast<object>().ToArray()) :
                response.Buffer is int ms ? S(response.Status, ms) : S(response.Status);
        }
        catch (Exception) { ServiceStatus.Text = S("Failed"); }
        finally
        {
            _servicing = false;
            if (ServiceStatus.Text == S("Wait")) ServiceStatus.Visibility = Visibility.Collapsed;
            Render();
        }
    }
}
