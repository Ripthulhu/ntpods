using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using NTPods.WinUI.Ipc;

namespace NTPods.WinUI.Controls;

public sealed partial class HeartRateCard : UserControl
{
    private readonly HeartRateLease _lease;
    private readonly DispatcherTimer _timer = new();
    private DaemonClient? _client;
    private ulong _epoch;
    private bool _rendering;

    public DaemonClient? Client
    {
        get => _client;
        set
        {
            if (_client == value) return;
            Detach();
            _client = value;
            if (IsLoaded && _client != null) _client.HeartRateReceived += Receive;
        }
    }

    public HeartRateCard()
    {
        _lease = new((command, epoch, queued) => _client?.Send(command, epoch, queued) == true);
        InitializeComponent();
        _timer.Tick += (_, _) => Render();
        Loaded += (_, _) => { if (_client != null) _client.HeartRateReceived += Receive; };
        Unloaded += (_, _) => Detach();
    }

    private void Detach()
    {
        if (_client != null) _client.HeartRateReceived -= Receive;
        Update(new Snapshot(), false, false);
    }

    private bool Ready => _client is { IsReady: true } && _client.SessionEpoch == _epoch;

    public void Update(Snapshot snapshot, bool foreground, bool tracking)
    {
        _epoch = snapshot.SessionEpoch;
        _lease.Update(snapshot, foreground && Ready, tracking);
        Visibility = _lease.Supported ? Visibility.Visible : Visibility.Collapsed;
        Render();
    }

    private void Receive(DaemonEvent.HeartRate reply) => DispatcherQueue.TryEnqueue(() =>
    {
        if (!IsLoaded || !_lease.Running) return;
        _lease.Receive(reply, Environment.TickCount64, (ulong)DateTimeOffset.UtcNow.ToUnixTimeMilliseconds());
        Render();
    });

    private void HeartRate_Toggled(object sender, RoutedEventArgs e)
    {
        if (_rendering) return;
        if (HeartRateSwitch.IsOn && IsLoaded && Ready) _lease.Start(Environment.TickCount64);
        else _lease.Stop();
        Render();
    }

    private void Render()
    {
        _timer.Stop();
        long now = Environment.TickCount64;
        if (!Ready) _lease.Stop();
        _lease.Tick(now);
        if (_lease.Running)
        {
            _timer.Interval = TimeSpan.FromMilliseconds(Math.Max(1, _lease.NextTick - now));
            _timer.Start();
        }
        _rendering = true;
        try { HeartRateSwitch.IsOn = _lease.Running; }
        finally { _rendering = false; }
        HeartRateSwitch.IsEnabled = _lease.CanStart && Ready;
        HeartRateBpm.Text = _lease.Bpm?.ToString() ?? "—";
        BusyHint.Visibility = _lease.Busy && !_lease.Tracking ? Visibility.Visible : Visibility.Collapsed;
        FailedHint.Visibility = _lease.Failed || _lease.Tracking ? Visibility.Visible : Visibility.Collapsed;
    }
}
