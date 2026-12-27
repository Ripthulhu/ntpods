using System.IO;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

public sealed partial class HardwareDiagnosticsCard
{
    private ReceiverHistory? _history;
    private DateTimeOffset _openedAt;
    private long _importRevision;
    private bool _importFailed;

    private void ClearReports()
    {
        _importRevision++;
        _history = null;
        _importFailed = false;
        RefreshReports();
    }

    private void ClearReports_Click(object sender, RoutedEventArgs args) => ClearReports();

    private void RefreshReports(int index = 0)
    {
        var records = _history?.Entries;
        ReportError.Text = _importFailed ? Localize.Get("Reports_Invalid") : "";
        ReportError.Visibility = _importFailed ? Visibility.Visible : Visibility.Collapsed;
        ReportNote.Text = _history is { Skipped: > 0 } report ? Localize.Get("Reports_Skipped", report.Skipped)
            : records is { Count: 0 } ? Localize.Get("Reports_Empty") : "";
        ReportNote.Visibility = ReportNote.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
        ReportHistory.Visibility = records is { Count: > 0 } ? Visibility.Visible : Visibility.Collapsed;
        RecordPicker.ItemsSource = records?.Select((entry, i) =>
            $"{records.Count - i} · {Localize.Get("Reports_" + entry.Kind)}").ToArray();
        RecordPicker.SelectedIndex = records is { Count: > 0 } ? Math.Clamp(index, 0, records.Count - 1) : -1;
        DisplayRecord();
    }

    private void Record_Changed(object sender, SelectionChangedEventArgs args) => DisplayRecord();

    private void DisplayRecord()
    {
        int index = RecordPicker.SelectedIndex;
        if (_history is null || index < 0 || index >= _history.Entries.Count)
        {
            RecordOrigin.Text = RecordSummary.Text = RecordHelp.Text = "";
            return;
        }
        var entry = _history.Entries[index];
        RecordOrigin.Text = Localize.Get("Reports_Imported", _openedAt.ToString("g"));
        if (entry.Side is byte side && entry.Role is byte role)
            RecordOrigin.Text += " · " + Localize.Get("Reports_Role", side, role);
        RecordSummary.Text = Localize.Get("Reports_" + entry.Kind + "Detail", entry.Values);
        RecordHelp.Text = Localize.Get(entry.Kind == "Timing" ? "Reports_TimingHelp" : "Reports_HistoryHelp");
    }

    private async void OpenReport_Click(object sender, RoutedEventArgs args)
    {
        if (!OpenReport.IsEnabled || !AppSettings.EnableExperimental) return;
        long revision = _importRevision;
        bool Current() => revision == _importRevision && IsLoaded &&
            Visibility == Visibility.Visible && AppSettings.EnableExperimental;
        OpenReport.IsEnabled = false;
        try
        {
            var picker = new Windows.Storage.Pickers.FileOpenPicker();
            WinRT.Interop.InitializeWithWindow.Initialize(picker, Microsoft.UI.Win32Interop.GetWindowFromWindowId(
                XamlRoot.ContentIslandEnvironment.AppWindowId));
            picker.FileTypeFilter.Add(".bin");
            picker.FileTypeFilter.Add(".json");
            var file = await picker.PickSingleFileAsync();
            if (file is null || !Current()) return;
            using var stream = await file.OpenStreamForReadAsync();
            if (!Current()) return;
            var report = await ReceiverHistory.ReadAsync(stream);
            if (!Current()) return;
            _history = report;
            _openedAt = DateTimeOffset.Now;
            _importFailed = false;
            RefreshReports();
        }
        catch (Exception)
        {
            if (!Current()) return;
            _importFailed = true;
            RefreshReports(RecordPicker.SelectedIndex);
        }
        finally { OpenReport.IsEnabled = true; }
    }
}
