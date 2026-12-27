using System.IO;
using System.Security.Cryptography;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using NTPods.WinUI.Services;
using Windows.Security.Cryptography;
using Windows.Security.Cryptography.DataProtection;
using Windows.Storage.Pickers;
using Difference = NTPods.WinUI.Controls.HearingProfileBackup.Difference;

namespace NTPods.WinUI.Controls;

public sealed partial class HearingAidCard
{
    private HearingProfileBackup? _backup;
    private CancellationTokenSource? _backupWork;
    private string? _backupMessage;
    private Difference _differences;

    private bool CanBackUp => CurrentTarget && !Busy && !_request.EditQueued &&
        !_edit.Dirty && !_edit.Sending && !_edit.InvalidCurve && string.IsNullOrEmpty(_errorMessage) &&
        HearingProfileBackup.Available(_snapshot) && _edit.Draft?.SameValues(_snapshot.HearingAidSettings) == true;

    public void StopBackup()
    {
        ClearBackup();
        RenderBackup();
    }

    private void ClearBackup()
    {
        _backupWork?.Cancel();
        _backup = null;
        _backupMessage = null;
        _differences = Difference.None;
    }

    private void RenderBackup()
    {
        bool available = CanBackUp;
        if (_backup is not null && (!available || !_backup.Current(_snapshot))) ClearBackup();
        BackupGroup.Visibility = _supported ? Visibility.Visible : Visibility.Collapsed;
        BackupScope.Text = Localize.Get("HearingBackup.UsbScope");
        SaveBackup.IsEnabled = CompareBackup.IsEnabled = available && _backupWork is null;
        string help = available ? "" : Localize.Get("HearingBackup.Unavailable");
        AutomationProperties.SetHelpText(SaveBackup, help);
        AutomationProperties.SetHelpText(CompareBackup, help);
        ToolTipService.SetToolTip(BackupGroup, available ? null : help);
        BackupResult.Visibility = _backupMessage is null ? Visibility.Collapsed : Visibility.Visible;
        BackupResult.Text = _backupMessage is null ? "" : Localize.Get(_backupMessage) + DifferenceText();
    }

    private string DifferenceText()
    {
        if (_differences == Difference.None) return "";
        var changed = new List<string>();
        void Add(Difference field, string key)
        {
            if ((_differences & field) != 0) changed.Add(Localize.Get(key));
        }
        Add(Difference.LeftThresholds, "HearingBackup.Left");
        Add(Difference.RightThresholds, "HearingBackup.Right");
        Add(Difference.Amplification, "HearingAidAmp.Header");
        Add(Difference.Tone, "HearingAidTone.Header");
        Add(Difference.Boost, "Transparency.Boost");
        Add(Difference.Ambient, "Transparency.Ambient");
        Add(Difference.OwnVoice, "Transparency.OwnVoice");
        return "\n• " + string.Join("\n• ", changed);
    }

    private static async Task<byte[]> ProtectAsync(HearingProfileBackup profile)
    {
        byte[] clear = profile.Encode();
        try
        {
            var provider = new DataProtectionProvider("LOCAL=user");
            var data = await provider.ProtectAsync(CryptographicBuffer.CreateFromByteArray(clear));
            CryptographicBuffer.CopyToByteArray(data, out byte[] bytes);
            return bytes;
        }
        finally { CryptographicOperations.ZeroMemory(clear); }
    }

    private static async Task<Difference?> CompareAsync(HearingProfileBackup profile, byte[] bytes)
    {
        var provider = new DataProtectionProvider();
        var data = await provider.UnprotectAsync(CryptographicBuffer.CreateFromByteArray(bytes));
        CryptographicBuffer.CopyToByteArray(data, out byte[] clear);
        try { return profile.Compare(clear); }
        finally { CryptographicOperations.ZeroMemory(clear); }
    }

    private async void Backup_Click(object sender, RoutedEventArgs args)
    {
        if (_backupWork is not null || !CanBackUp || !AppSettings.EnableExperimental ||
            HearingProfileBackup.Capture(_snapshot) is not { } profile) return;
        bool saving = ReferenceEquals(sender, SaveBackup);
        ClearBackup();
        _backup = profile;
        using var work = new CancellationTokenSource();
        _backupWork = work;
        RenderBackup();
        // A picker can outlive a page, pair, daemon connection or pending edit.
        bool Current() => ReferenceEquals(_backup, profile) && IsLoaded && AppSettings.EnableExperimental &&
            CanBackUp && profile.Current(_snapshot);
        try
        {
            var hwnd = Microsoft.UI.Win32Interop.GetWindowFromWindowId(XamlRoot.ContentIslandEnvironment.AppWindowId);
            if (saving)
            {
                var picker = new FolderPicker();
                picker.FileTypeFilter.Add("*");
                WinRT.Interop.InitializeWithWindow.Initialize(picker, hwnd);
                var folder = await picker.PickSingleFolderAsync();
                if (string.IsNullOrEmpty(folder?.Path) || !Current()) return;
                var path = Path.Combine(folder.Path, $"NTPods-{DateTime.Now:yyyyMMdd-HHmmssfff}.nthearing");
                byte[] bytes = await ProtectAsync(profile);
                if (await CompareAsync(profile, bytes) != Difference.None) throw new InvalidDataException();
                if (!Current()) return;
                await Task.Run(() => HearingProfileBackup.SaveNew(path, bytes, work.Token), work.Token);
                if (Current()) _backupMessage = "HearingBackup.Saved";
            }
            else
            {
                var picker = new FileOpenPicker();
                picker.FileTypeFilter.Add(".nthearing");
                WinRT.Interop.InitializeWithWindow.Initialize(picker, hwnd);
                string? path = (await picker.PickSingleFileAsync())?.Path;
                if (string.IsNullOrEmpty(path) || !Current()) return;
                byte[] bytes = await Task.Run(() =>
                {
                    using var file = File.OpenRead(path);
                    return HearingProfileBackup.ReadProtected(file);
                });
                if (!Current()) return;
                var comparison = await CompareAsync(profile, bytes);
                if (!Current()) return;
                _differences = comparison ?? Difference.None;
                _backupMessage = comparison switch
                {
                    null => "HearingBackup.Invalid",
                    Difference.None => "HearingBackup.Match",
                    _ => "HearingBackup.Changed",
                };
            }
        }
        catch (Exception)
        {
            if (Current()) _backupMessage = saving ? "HearingBackup.SaveFailed" : "HearingBackup.Invalid";
        }
        finally
        {
            _backupWork = null;
            if (_backupMessage is null) ClearBackup();
            RenderBackup();
        }
    }
}
