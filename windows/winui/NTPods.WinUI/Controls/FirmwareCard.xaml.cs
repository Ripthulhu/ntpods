using System.ComponentModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

public sealed partial class FirmwareCard : UserControl
{
    private sealed record Target(string Device, string Model, string Firmware, string Catalog);
    private Target? _target;
    private CancellationTokenSource? _active;
    private FirmwareCatalog.Offer? _offer;
    private string? _saved;
    private string? _error;

    public FirmwareCard()
    {
        InitializeComponent();
        Loaded += (_, _) =>
        {
            Loc.Instance.PropertyChanged += LanguageChanged;
            Render();
        };
        Unloaded += (_, _) =>
        {
            Loc.Instance.PropertyChanged -= LanguageChanged;
            Stop();
        };
    }

    private void LanguageChanged(object? sender, PropertyChangedEventArgs args) => Render();

    public void Update(Snapshot snapshot)
    {
        Target? next = null;
        if (snapshot.Connected && !snapshot.LinkStale && !DongleHealthPresentation.UsesDongle(snapshot) &&
            snapshot.DeviceId is { Length: 12 } id && id.All(Uri.IsHexDigit) && id.Any(c => c != '0') &&
            FirmwareCatalog.ForModels(DeviceModels.Find(snapshot.Model).Models) is { } catalog)
            next = new(id, snapshot.Model, snapshot.Firmware, catalog);

        if (_target == next) return;
        Stop();
        _target = next;
        _offer = null;
        _saved = _error = null;
        Render();
    }

    private void Stop()
    {
        _active?.Cancel();
        _active = null;
    }

    private async void Check_Click(object sender, RoutedEventArgs args) => await RunAsync(null);

    private async void Download_Click(object sender, RoutedEventArgs args)
    {
        if (_offer is { CanDownload: true } offer) await RunAsync(offer);
    }

    private void Cancel_Click(object sender, RoutedEventArgs args)
    {
        Stop();
        Render();
    }

    private async Task RunAsync(FirmwareCatalog.Offer? download)
    {
        if (_active != null || _target is not { } target) return;
        using var request = new CancellationTokenSource();
        _active = request;
        _error = _saved = null;
        _offer = download;
        Render();
        try
        {
            if (download == null)
            {
                var offer = await FirmwareCatalog.Apple.CheckAsync(target.Catalog, request.Token);
                if (_active == request) _offer = offer;
            }
            else
            {
                string directory = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                    "NTPods", "Firmware");
                string file = await FirmwareCatalog.Apple.DownloadAsync(download, directory, request.Token);
                if (_active == request) _saved = file;
            }
        }
        catch (Exception)
        {
            // A cancellation or a different device invalidates this entire result.
            if (_active == request) _error = download == null ? "Firmware.CheckFailed" : "Firmware.DownloadFailed";
        }
        finally
        {
            if (_active == request)
            {
                _active = null;
                Render();
            }
        }
    }

    private void Render()
    {
        Visibility = _target == null ? Visibility.Collapsed : Visibility.Visible;
        bool busy = _active != null;
        Check.Visibility = busy ? Visibility.Collapsed : Visibility.Visible;
        Cancel.Visibility = Progress.Visibility = busy ? Visibility.Visible : Visibility.Collapsed;
        Progress.IsIndeterminate = busy;
        Download.Visibility = !busy && _offer is { CanDownload: true } && _saved == null
            ? Visibility.Visible : Visibility.Collapsed;

        var lines = new List<string>();
        if (_offer != null)
        {
            bool current = _target?.Firmware.Trim() == _offer.Build;
            lines.Add(Localize.Get(current ? "Firmware.Current" : "Firmware.Latest", _offer.Build));
            if (!_offer.CanDownload) lines.Add(Localize.Get("Firmware.Unavailable"));
        }
        if (_error != null) lines.Add(Localize.Get(_error));
        if (_saved != null) lines.Add(Localize.Get("Firmware.Verified", _saved));
        Status.Text = string.Join(Environment.NewLine, lines);
        Status.Visibility = lines.Count == 0 ? Visibility.Collapsed : Visibility.Visible;
    }
}
