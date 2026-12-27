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
    private (string? Family, bool Case) _artwork;
    private string? _errorKey;
    private bool _foreground;
    private bool _rendering;
    public string DeviceId => _presentation.DeviceId;

    public DaemonClient? Client
    {
        get => _client;
        set
        {
            if (ReferenceEquals(_client, value)) return;
            ResetSession();
            _client = value;
            Render();
        }
    }

    public NearbyFinderCard()
    {
        InitializeComponent();
        _ = new ArtworkTransitions(this, BudsImage, CaseImage);
        _timer.Tick += (_, _) => Pulse();
        Loaded += (_, _) => { Loc.Instance.PropertyChanged += LanguageChanged; Pulse(); };
        Unloaded += (_, _) => { Stop(); Loc.Instance.PropertyChanged -= LanguageChanged; };
        Render();
    }

    private void LanguageChanged(object? sender, PropertyChangedEventArgs args) => DispatcherQueue.TryEnqueue(() =>
    {
        if (IsLoaded) Render();
    });

    public void Update(Snapshot snapshot, string model, bool showCase)
    {
        if (!string.Equals(DeviceId, snapshot.DeviceId, StringComparison.OrdinalIgnoreCase))
        {
            _model = null;
            _errorKey = null;
        }
        SendStop(_presentation.Update(snapshot, Environment.TickCount64));
        if (DeviceId.Length > 0)
        {
            string resolved = DeviceArt.ResolveModel(model, _model,
                string.Equals(DeviceId, AppSettings.LastDeviceId, StringComparison.OrdinalIgnoreCase) ? AppSettings.LastModel : null);
            bool headphone = DeviceModels.Find(resolved).Headphone || DeviceModels.Headphone(snapshot);
            bool caseVisible = showCase && !headphone && NearbyFinderPresentation.ShowCase(snapshot);
            _model = resolved;
            var artwork = (DeviceArt.Family(resolved, headphone), caseVisible);
            if (_artwork != artwork)
            {
                _artwork = artwork;
                ArtworkTransitions.SetSource(BudsImage, DeviceArt.IslandImage(resolved, headphone));
                ArtworkTransitions.SetSource(CaseImage, caseVisible ? DeviceArt.SettingsCaseImage(resolved) : null);
                CaseDivider.Visibility = CaseRow.Visibility = caseVisible ? Visibility.Visible : Visibility.Collapsed;
            }
        }
        if (_foreground) Pulse();
    }

    internal void SetForeground(bool active, bool opened = false)
    {
        if (opened) _presentation.Opened();
        if (_foreground == active && !opened) return;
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
        _errorKey = null;
        Render();
    }

    public void ResetSession()
    {
        Stop();
        _presentation.Reset();
        _model = null;
        _errorKey = null;
        Render();
    }

    private void SendStop(string? target)
    {
        if (target is not null) Client?.Send(new StopNearbyFinderCmd { DeviceId = target });
    }

    private void StartStop_Click(object sender, RoutedEventArgs args)
    {
        if (!_foreground) return;
        _errorKey = null;
        if (_presentation.Target is not null) SendStop(_presentation.Stop(byUser: true));
        else if (_presentation.CanStart(Client?.IsReady == true)) Start(Environment.TickCount64);
        Render();
    }

    private void Start(long now)
    {
        if (Client?.Send(new StartNearbyFinderCmd { DeviceId = DeviceId }) == true)
        {
            _errorKey = null;
            _presentation.Started(now);
        }
        else
        {
            _presentation.StartFailed(now);
            _errorKey = "NearbyFinder.StartFailed";
        }
    }

    private void Pulse()
    {
        if (!_foreground || !IsLoaded) return;
        long now = Environment.TickCount64;
        if (_presentation.ExpireEdit(now)) Client?.RequestState();
        if (_presentation.ExpireStart(now) is { } target)
        {
            SendStop(target);
            _presentation.StartFailed(now);
            _errorKey = "NearbyFinder.StartFailed";
            Client?.RequestState();
        }
        if (_presentation.StartDue(Client?.IsReady == true, now)) Start(now);
        Render();
    }

    private void AwakeSwitch_Toggled(object sender, RoutedEventArgs args)
    {
        if (_rendering || !_foreground) return;
        if (Client?.IsReady == true &&
            _presentation.BeginEdit(AwakeSwitch.IsOn, Environment.TickCount64) is { } edit &&
            !Client.Send(edit)) _presentation.FailEdit();
        Render();
    }

    private void Render()
    {
        long now = Environment.TickCount64;
        bool ready = _foreground && Client?.IsReady == true;
        bool searching = _presentation.Target is not null;
        RenderSignal(false, ready, now, BudsValue, BudsBar, BudsStatus, BudsAge);
        if (CaseRow.Visibility == Visibility.Visible)
            RenderSignal(true, ready, now, CaseValue, CaseBar, CaseStatus, CaseAge);
        ActionText.Text = Localize.Get(searching ? "NearbyFinder.Stop" : "NearbyFinder.Start");
        StartStopButton.IsEnabled = searching || _presentation.CanStart(ready);
        AutomationProperties.SetName(StartStopButton, ActionText.Text);
        Instructions.Text = Localize.Get("NearbyFinder.Description") +
            (ready && _presentation.ForegroundAwake ? " " + Localize.Get("NearbyFinder.Foreground") : "");
        AwakeGroup.Visibility = _presentation.ShowAwake ? Visibility.Visible : Visibility.Collapsed;
        AwakeStatus.Text = _presentation.AwakeText(now);
        AutomationProperties.SetHelpText(AwakeSwitch, AwakeStatus.Text);
        _rendering = true;
        try { AwakeSwitch.IsOn = _presentation.KeepAwake; }
        finally { _rendering = false; }
        AwakeSwitch.IsEnabled = ready && _presentation.CanEdit;
        ErrorText.Text = _presentation.SaveFailed ? Localize.Get("NearbyFinder.SaveFailed") :
            _errorKey is null ? "" : Localize.Get(_errorKey);
        ErrorText.Visibility = ErrorText.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
    }

    private void RenderSignal(bool chargingCase, bool ready, long now,
        TextBlock value, ProgressBar bar, TextBlock status, TextBlock age)
    {
        var signal = chargingCase ? _presentation.Case : _presentation.Buds;
        bool owned = ready && _presentation.Target is not null && !_presentation.Starting;
        bool fresh = ready && _presentation.Fresh(now, chargingCase);
        value.Text = fresh ? $"{signal.Rssi} dBm" : "—";
        bar.Value = owned ? signal.Signal : 0;
        bar.Opacity = fresh ? 1 : 0.4;
        status.Text = Localize.Get(_presentation.StatusKey(ready, now, chargingCase));
        string trend = fresh ? _presentation.TrendKey(now, chargingCase) : "";
        string last = owned ? signal.LastHeardText(now) : "";
        age.Text = trend.Length == 0 ? last : $"{Localize.Get(trend)} · {last}";
        AutomationProperties.SetHelpText(bar, $"{status.Text} {value.Text} {age.Text}".TrimEnd());
    }
}
