using System.Diagnostics;
using System.IO;
using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

public sealed partial class DongleCard
{
    private readonly ReceiverHistory _history = new();
    private readonly DispatcherTimer _motionExpiry = new() { Interval = TimeSpan.FromSeconds(5) };
    private int _revision = -1;
    private string? _culture;
    private string? _reportStatus;
    private bool _reading;
    private bool _reportReady;
    private uint _skipped;

    internal void RefreshDiagnostics() => Render();

    internal void ShowMotionRate(double? rate)
    {
        _motionExpiry.Stop();
        DeliveredRate.Visibility = rate.HasValue ? Visibility.Visible : Visibility.Collapsed;
        if (rate is double hz)
        {
            DeliveredRate.Text = Localize.Get("Reports_Delivered", hz.ToString("0.0"));
            _motionExpiry.Start();
        }
    }

    private void RenderReports(bool ready)
    {
        bool enabled = AppSettings.EnableExperimental;
        ReceiverSection.Visibility = enabled ? Visibility.Visible : Visibility.Collapsed;
        _reportReady = ready;
        if (_history.Observe(_state, Client?.SessionEpoch ?? 0, enabled))
        {
            _reportStatus = null;
            ShowMotionRate(null);
        }
        bool idle = ReceiverHistory.Idle(_state) && _history.Matches(_state);
        ReadReport.IsEnabled = enabled && !_reading && ready && idle;
        OpenReport.IsEnabled = enabled && !_reading;
        ReportStatus.Text = _reportStatus is { } key ? Localize.Get(key, _skipped)
            : Localize.Get(idle ? "Reports_Ready" : "Reports_Idle");
        if (_revision == _history.Revision && _culture == Loc.Instance?.CurrentCulture) return;
        _revision = _history.Revision;
        _culture = Loc.Instance?.CurrentCulture;
        ReportHistory.Visibility = _history.Entries.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        RecordPicker.ItemsSource = _history.Entries.Select((item, index) =>
            $"{_history.Entries.Count - index} · {Localize.Get("Reports_" + ReceiverHistory.Kind(item.Row))}").ToArray();
        RecordPicker.SelectedIndex = _history.Entries.Count > 0 ? 0 : -1;
        DisplayRecord();
    }

    private void DisplayRecord()
    {
        int index = RecordPicker.SelectedIndex;
        if (index < 0 || index >= _history.Entries.Count)
        {
            RecordOrigin.Text = RecordSummary.Text = RecordHelp.Text = "";
            return;
        }
        var entry = _history.Entries[index];
        string kind = ReceiverHistory.Kind(entry.Row);
        RecordOrigin.Text = Localize.Get(entry.Imported ? "Reports_Imported" : "Reports_Received", entry.ReadAt.ToString("g"));
        if (entry.Row.Fields.TryGetValue("bud_side", out long side) && entry.Row.Fields.TryGetValue("role", out long role))
            RecordOrigin.Text += " · " + Localize.Get("Reports_Role", side, role);
        RecordSummary.Text = Localize.Get("Reports_" + kind + "Detail", ReceiverHistory.Values(entry.Row));
        RecordHelp.Text = Localize.Get(kind == "Timing" ? "Reports_TimingHelp" : "Reports_HistoryHelp");
        if (entry.Unconfirmed) RecordHelp.Text += " " + Localize.Get("Reports_Unconfirmed");
    }

    private void Record_Changed(object sender, SelectionChangedEventArgs args) => DisplayRecord();

    private void ClearReports_Click(object sender, RoutedEventArgs args)
    {
        _history.Clear();
        _reportStatus = null;
        Render();
    }

    private void AppendReport(DongleReport report, bool imported)
    {
        _skipped = report.Skipped;
        _reportStatus = report.Skipped > 0 ? "Reports_Skipped"
            : report.Rows.Length == 0 ? "Reports_None" : "Reports_Loaded";
        _history.Add(report, imported);
    }

    private async void ReadReport_Click(object sender, RoutedEventArgs args)
    {
        if (!ReadReport.IsEnabled || Client is not { IsReady: true } client) return;
        var session = _state.Session;
        var generation = _state.Generation;
        var revision = _history.Revision;
        bool Current() => client == Client && client.IsReady &&
            _history.Current(revision, _state, client.SessionEpoch, AppSettings.EnableExperimental, live: true);
        _reading = true;
        Render();
        ulong id = (ulong)Random.Shared.NextInt64(1, long.MaxValue);
        var completion = new TaskCompletionSource<DongleReport?>(TaskCreationOptions.RunContinuationsAsynchronously);
        void Arrived(DaemonEvent.ReceiverReport e)
        {
            if (e.RequestId == id && e.Session == session && e.Generation == generation)
                completion.TrySetResult(e.Report);
        }
        void Failed(DaemonEvent.CommandResult e)
        {
            if (e.RequestId == id && e.Command == "read_dongle_report" && !e.Ok)
                completion.TrySetResult(null);
        }
        try
        {
            var dialog = new ContentDialog
            {
                XamlRoot = XamlRoot, RequestedTheme = ActualTheme, Title = Localize.Get("Reports_Read"),
                Content = Localize.Get("Reports_Confirm"), PrimaryButtonText = Localize.Get("Reports_Read"),
                CloseButtonText = Localize.Get("Dongle_Cancel"), DefaultButton = ContentDialogButton.Close,
            };
            if (await dialog.ShowAsync() != ContentDialogResult.Primary) return;
            if (!Current() || !_reportReady || !ReceiverHistory.Idle(_state)) return;
            _reportStatus = "Reports_Reading";
            Render();
            client.ReportReceived += Arrived;
            client.CommandResultReceived += Failed;
            if (!client.Send(new DongleHealthCmd { Session = session, Generation = generation,
                Command = new ReadDongleReportCmd { RequestId = id } })) throw new IOException();
            var report = await completion.Task.WaitAsync(TimeSpan.FromSeconds(24));
            if (!Current()) return;
            if (report is null) _reportStatus = "Reports_Failed";
            else AppendReport(report, false);
        }
        catch (Exception) { if (Current()) _reportStatus = "Reports_Failed"; }
        finally
        {
            client.ReportReceived -= Arrived;
            client.CommandResultReceived -= Failed;
            _reading = false;
            Render();
        }
    }

    private async void OpenReport_Click(object sender, RoutedEventArgs args)
    {
        if (!OpenReport.IsEnabled) return;
        var client = Client;
        var revision = _history.Revision;
        bool Current() => client == Client && _history.Current(revision, _state,
            client?.SessionEpoch ?? 0, AppSettings.EnableExperimental, live: false);
        _reading = true;
        Render();
        try
        {
            var picker = new Windows.Storage.Pickers.FileOpenPicker();
            WinRT.Interop.InitializeWithWindow.Initialize(picker, Microsoft.UI.Win32Interop.GetWindowFromWindowId(
                XamlRoot.ContentIslandEnvironment.AppWindowId));
            picker.FileTypeFilter.Add(".bin");
            picker.FileTypeFilter.Add(".json");
            var file = await picker.PickSingleFileAsync();
            if (file is null || !Current()) return;
            _reportStatus = "Reports_Reading";
            Render();
            using var stream = await file.OpenStreamForReadAsync();
            if (!Current()) return;
            var report = await ReadSavedAsync(stream);
            if (Current()) AppendReport(report, true);
        }
        catch (Exception) { if (Current()) _reportStatus = "Reports_Invalid"; }
        finally { _reading = false; Render(); }
    }

    internal static async Task<DongleReport> ReadSavedAsync(Stream stream)
    {
        const int max = 4 * 1024 * 1024;
        if (stream.Length is <= 0 or > max) throw new InvalidDataException();
        var info = new ProcessStartInfo(DaemonClient.FindDaemon() ?? throw new FileNotFoundException())
        {
            UseShellExecute = false, CreateNoWindow = true, RedirectStandardInput = true, RedirectStandardOutput = true,
        };
        info.ArgumentList.Add("--decode-report");
        using var process = Process.Start(info) ?? throw new IOException();
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        try
        {
            using (var input = process.StandardInput.BaseStream)
                await stream.CopyToAsync(input, timeout.Token);
            var report = await JsonSerializer.DeserializeAsync<DongleReport>(process.StandardOutput.BaseStream,
                cancellationToken: timeout.Token);
            await process.WaitForExitAsync(timeout.Token);
            if (process.ExitCode != 0 || report?.Valid(1024) != true) throw new InvalidDataException();
            return report;
        }
        finally { if (!process.HasExited) process.Kill(); }
    }
}
