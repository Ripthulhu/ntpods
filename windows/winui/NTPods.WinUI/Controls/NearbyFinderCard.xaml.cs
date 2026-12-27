using System.ComponentModel;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

public sealed partial class NearbyFinderCard : UserControl
{
    private readonly NearbyFinderPresentation _presentation = new();
    private readonly DispatcherTimer _timer = new() { Interval = TimeSpan.FromSeconds(1) };
    private DaemonClient? _client;
    private string? _model;
    private bool _foreground;
    private bool _rendering;
    private bool _startFailed;
    public string DeviceId => _presentation.DeviceId;

    public DaemonClient? Client
    {
        get => _client;
        set
        {
            if (ReferenceEquals(_client, value)) return;
            ResetSession();
            _client = value;
        }
    }

    public NearbyFinderCard()
    {
        InitializeComponent();
        _timer.Tick += (_, _) => Pulse();
        Loaded += (_, _) => { Loc.Instance.PropertyChanged += LanguageChanged; Pulse(); };
        Unloaded += (_, _) => { Stop(); Loc.Instance.PropertyChanged -= LanguageChanged; };
        Render();
    }

    private void LanguageChanged(object? sender, PropertyChangedEventArgs args) => DispatcherQueue.TryEnqueue(() =>
    {
        if (IsLoaded) Render();
    });

    public void Update(Snapshot snapshot)
    {
        var model = DeviceArt.ResolveModel(snapshot.Model, snapshot.DeviceId == DeviceId ? _model : null, null);
        if (_model != model)
        {
            _model = model;
            bool headphone = DeviceModels.Find(model).Headphone;
            ArtworkTransitions.SetSource(BudsImage, DeviceArt.IslandImage(model, headphone));
            ArtworkTransitions.SetSource(CaseImage, headphone ? null : DeviceArt.SettingsCaseImage(model));
            CaseDivider.Visibility = CaseRow.Visibility = headphone ? Visibility.Collapsed : Visibility.Visible;
        }
        SendStop(_presentation.Update(snapshot, Environment.TickCount64));
        if (_foreground) Pulse();
    }

    public void SetForeground(bool active)
    {
        if (_foreground == active) return;
        if (!active) { Stop(); return; }
        _foreground = true;
        _timer.Start();
        Pulse();
    }

    public void Stop()
    {
        _foreground = false;
        _timer.Stop();
        SendStop(_presentation.Stop());
        _startFailed = false;
        Render();
    }

    public void ResetSession()
    {
        Stop();
        _presentation.Reset();
        _model = null;
        Render();
    }

    private void SendStop(string? target)
    {
        if (target is not null) Client?.Send(new StopNearbyFinderCmd { DeviceId = target });
    }

    private void Pulse()
    {
        if (!_foreground || !IsLoaded) return;
        long now = Environment.TickCount64;
        if (_presentation.ExpireEdit(now)) Client?.RequestState();
        if (_presentation.StartDue(Client?.IsReady == true, now))
        {
            _startFailed = Client?.Send(new StartNearbyFinderCmd { DeviceId = DeviceId }) != true;
            _presentation.Started(now, !_startFailed);
        }
        Render();
    }

    private void AwakeSwitch_Toggled(object sender, RoutedEventArgs args)
    {
        if (_rendering || !_foreground || Client?.IsReady != true) return;
        bool value = AwakeSwitch.IsOn;
        if (_presentation.BeginEdit(value, Environment.TickCount64) is { } edit &&
            !Client.SetCompanionPreference("case_keep_awake", value, edit.DeviceId, edit.RequestId))
            _presentation.FailEdit(edit.RequestId);
        Render();
    }

    public void CompletePreference(DaemonEvent.CommandResult result)
    {
        if (result.Command != "companion_set_preference" || result.Ok) return;
        _presentation.FailEdit(result.RequestId);
        Render();
    }

    private void Render()
    {
        long now = Environment.TickCount64;
        bool ready = _foreground && Client?.IsReady == true;
        bool guiding = ready && _presentation.Target != null && !_presentation.Starting;
        RenderSignal(_presentation.Buds, _presentation.StatusKey(ready, now), guiding, now, BudsValue, BudsBar, BudsStatus, BudsAge);
        RenderSignal(_presentation.Case, _presentation.StatusKey(ready, now, true), guiding, now, CaseValue, CaseBar, CaseStatus, CaseAge);
        Instructions.Text = Localize.Get("NearbyFinder.Description") +
            (guiding && _presentation.ForegroundAwake ? " " + Localize.Get("NearbyFinder.Foreground") : "");
        AwakeGroup.Visibility = _presentation.Supported || _presentation.KeepAwake ? Visibility.Visible : Visibility.Collapsed;
        AwakeStatus.Text = _presentation.AwakeText(now);
        AutomationProperties.SetHelpText(AwakeSwitch, AwakeStatus.Text);
        _rendering = true;
        try { AwakeSwitch.IsOn = _presentation.KeepAwake; }
        finally { _rendering = false; }
        AwakeSwitch.IsEnabled = ready && _presentation.CanEdit;
        ErrorText.Text = _presentation.SaveFailed ? Localize.Get("NearbyFinder.SaveFailed") :
            _startFailed ? Localize.Get("NearbyFinder.StartFailed") : "";
        ErrorText.Visibility = ErrorText.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
    }

    private static void RenderSignal(NearbySignal signal, string statusKey, bool guiding, long now,
        TextBlock value, ProgressBar bar, TextBlock status, TextBlock age)
    {
        short? rssi = guiding ? signal.Reading(now) : null;
        value.Text = rssi.HasValue ? $"{rssi} dBm" : "—";
        bar.Value = guiding ? signal.Strength(now) : 0;
        status.Text = Localize.Get(statusKey);
        string trend = guiding ? signal.TrendKey(now) : "";
        string last = guiding ? signal.LastHeardText(now) : "";
        age.Text = trend.Length == 0 ? last : $"{Localize.Get(trend)} · {last}";
        AutomationProperties.SetHelpText(bar, $"{status.Text}. {age.Text}");
    }
}
