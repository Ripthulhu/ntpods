using System.Diagnostics;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;
using Windows.UI.ViewManagement;

namespace NTPods.WinUI.Popup;

/// One non-activating capsule, reused for connection and control notifications.
public sealed class IslandWindow : Window
{
    private readonly IslandView _view = new();
    private readonly IslandMotion _motion = new();
    private readonly UISettings _uiSettings = new();
    private readonly Stopwatch _clock = Stopwatch.StartNew();
    private readonly DispatcherQueueTimer _dismissTimer;
    private readonly DispatcherQueueTimer _batteryExpiry;
    private Snapshot? _snapshot;
    private bool _rendering;
    private (int Left, int Width, int Height, int Diameter)? _lastRegion;
    private int _width;
    private int _height;
    private double _scale = 1;
    private bool _closed;
    private bool _frozen;
    private bool _holdConnect;

    public event Action? ConnectRequested;

    public IslandWindow()
    {
        Content = _view;
        _view.ConnectRequested += OnConnectRequested;
        Title = "NTPods";
        PopupWindowNative.Configure(this, interactive: false);

        _dismissTimer = DispatcherQueue.CreateTimer();
        _dismissTimer.IsRepeating = false;
        _dismissTimer.Tick += (_, _) => AdvanceFrame();
        _batteryExpiry = DispatcherQueue.CreateTimer();
        _batteryExpiry.IsRepeating = false;
        _batteryExpiry.Tick += (_, _) =>
        {
            if (_snapshot is { } snapshot) UpdateSnapshot(snapshot);
        };
        WindowDisplay.Observe(this, _view, () =>
        {
            if (_closed || !_motion.Visible) return;
            try { Prepare(); AdvanceFrame(); } catch { Hide(); }
        });
        if (OperatingSystem.IsWindowsVersionAtLeast(10, 0, 19041))
            _uiSettings.AnimationsEnabledChanged += OnAnimationsEnabledChanged;
        Closed += (_, _) =>
        {
            _closed = true;
            _dismissTimer.Stop();
            _batteryExpiry.Stop();
            StopRendering();
            if (OperatingSystem.IsWindowsVersionAtLeast(10, 0, 19041))
                _uiSettings.AnimationsEnabledChanged -= OnAnimationsEnabledChanged;
        };
    }

    public void ShowConnected(Snapshot snapshot)
    {
        if (_closed) return;
        try
        {
            _frozen = false;
            _holdConnect = false;
            double now = _clock.Elapsed.TotalMilliseconds;
            _snapshot = snapshot;
            _view.Apply(snapshot, now, _motion.Visible && !_motion.Closing && _uiSettings.AnimationsEnabled);
            _motion.Pin(false, now);
            Show();
        }
        catch { Hide(); }
    }

    internal bool Connecting => _motion.Visible && _view.IsConnecting;

    internal bool CanUpdateNearby(Snapshot snapshot) =>
        !_closed && !_frozen && _view.IsNearbyConnection && _motion.AcceptsUpdate(_clock.Elapsed.TotalMilliseconds) &&
        _snapshot is { } current && current.Dongle.Session == snapshot.Dongle.Session &&
        string.Equals(current.DeviceId, snapshot.DeviceId, StringComparison.OrdinalIgnoreCase);

    internal void ShowMessage(string title, string body, Snapshot? snapshot, string? model, IslandMessage? notice)
    {
        if (_closed) return;
        try
        {
            _frozen = false;
            _holdConnect = false;
            _motion.Pin(false, _clock.Elapsed.TotalMilliseconds);
            _snapshot = snapshot ?? new Snapshot { Model = model ?? "" };
            bool animate = _motion.Visible && !_motion.Closing && _uiSettings.AnimationsEnabled;
            double now = _clock.Elapsed.TotalMilliseconds;
            if (notice is { } message) _view.ApplyNotice(message, _snapshot, now, animate);
            else _view.ApplyMessage(title, body, snapshot, model, now, animate);
            Show();
        }
        catch { Hide(); }
    }

    public void SetConnectState(IslandConnectState state, bool hold = false)
    {
        if (_closed || _frozen || _motion.Closing) return;
        state = _view.IsNearbyConnection ? state : IslandConnectState.Hidden;
        hold &= _view.IsNearbyConnection;
        if (_view.ConnectState == state && _holdConnect == hold) return;
        try
        {
            double now = _clock.Elapsed.TotalMilliseconds;
            _view.SetConnectState(state, now, _uiSettings.AnimationsEnabled);
            _holdConnect = hold;
            _motion.Pin(_view.IsConnecting || _holdConnect, now);
            if (_motion.Visible) AdvanceFrame();
        }
        catch { Hide(); }
    }

    public bool DismissNearby() => DismissConnection(nearbyOnly: true);

    public bool DismissConnection() => DismissConnection(nearbyOnly: false);

    private bool DismissConnection(bool nearbyOnly)
    {
        if (_closed || !_motion.Visible || _motion.Closing || !_view.IsConnectionPayload ||
            nearbyOnly && !_view.IsNearbyConnection) return false;
        try
        {
            _frozen = true;
            _batteryExpiry.Stop();
            _holdConnect = false;
            double now = _clock.Elapsed.TotalMilliseconds;
            _motion.Pin(false, now);
            _motion.Dismiss(now, _uiSettings.AnimationsEnabled);
            if (_motion.Visible) AdvanceFrame();
            else Hide();
            return true;
        }
        catch { Hide(); return false; }
    }

    public void UpdateSnapshot(Snapshot snapshot)
    {
        if (_closed || !_motion.Visible || _frozen || _motion.Closing) return;
        try
        {
            double now = _clock.Elapsed.TotalMilliseconds;
            _snapshot = snapshot;
            _view.UpdateSnapshot(snapshot, now, _uiSettings.AnimationsEnabled);
            _motion.Pin(_view.IsConnecting || _holdConnect && _view.IsNearbyConnection, now);
            Prepare();
            AdvanceFrame();
            ArmBatteryExpiry();
        }
        catch { Hide(); }
    }

    private void Show()
    {
        _view.RequestedTheme = AppSettings.Theme;
        // Snap a hidden popup to its final size; reverse dismissal before measuring a visible one.
        bool wasVisible = _motion.Visible;
        if (!wasVisible) Prepare();
        _motion.Show(_clock.Elapsed.TotalMilliseconds, _uiSettings.AnimationsEnabled);
        if (wasVisible) Prepare();
        Render(_clock.Elapsed.TotalMilliseconds);
        AppWindow.Show(false);
        ScheduleFrame(_clock.Elapsed.TotalMilliseconds);
        ArmBatteryExpiry();
    }

    private void ArmBatteryExpiry()
    {
        _batteryExpiry.Stop();
        if (_closed || _frozen || !_motion.Visible || _motion.Closing ||
            _view.BatteryDisplayExpiresAt is not { } expires) return;
        _batteryExpiry.Interval = TimeSpan.FromMilliseconds(Math.Max(1, (expires - DateTimeOffset.UtcNow).TotalMilliseconds));
        _batteryExpiry.Start();
    }

    private void Prepare()
    {
        var (work, scale) = PopupWindowNative.Target(this, DisplayArea.Primary);
        var bounds = WindowSizing.Popup(scale, 420, work.X, work.Width);
        bool scaleChanged = scale != _scale;
        _scale = scale;
        _view.Width = bounds.WidthDip;
        _view.Measure(new Windows.Foundation.Size(_view.Width, double.PositiveInfinity));
        _width = bounds.Width;
        _height = (int)Math.Ceiling(Math.Max(_view.MinHeight, _view.DesiredSize.Height) * _scale);
        // A DPI change must replace the old pixel height immediately, even while pinned.
        _motion.SetHeight(_height, _clock.Elapsed.TotalMilliseconds, !scaleChanged && _uiSettings.AnimationsEnabled);
        WindowDisplay.Place(AppWindow, bounds.X, work.Y + bounds.Inset, _width, SurfaceHeight);
    }

    private void OnRendering(object? sender, object args) => AdvanceFrame();

    private void AdvanceFrame()
    {
        if (_closed) { _dismissTimer.Stop(); StopRendering(); return; }
        try
        {
            double now = _clock.Elapsed.TotalMilliseconds;
            _motion.Advance(now);
            if (!_motion.Visible) { Hide(); return; }
            Render(now);
            ScheduleFrame(now);
        }
        catch { Hide(); }
    }

    private void ScheduleFrame(double now)
    {
        if (_motion.Animating || _view.Animating)
        {
            _dismissTimer.Stop();
            if (_rendering) return;
            // Follow the display's frames; a rearmed timer adds render time to every interval.
            CompositionTarget.Rendering += OnRendering;
            _rendering = true;
        }
        else
        {
            StopRendering();
            _dismissTimer.Stop();
            if (_motion.Pinned) return;
            _dismissTimer.Interval = TimeSpan.FromMilliseconds(_motion.DismissDelay(now));
            _dismissTimer.Start();
        }
    }

    private void StopRendering()
    {
        if (!_rendering) return;
        CompositionTarget.Rendering -= OnRendering;
        _rendering = false;
    }

    private void OnAnimationsEnabledChanged(UISettings sender, UISettingsAnimationsEnabledChangedEventArgs args) =>
        DispatcherQueue.TryEnqueue(() =>
        {
            if (_closed || !_motion.Visible) return;
            try
            {
                _motion.SetAnimationsEnabled(_clock.Elapsed.TotalMilliseconds, _uiSettings.AnimationsEnabled);
                if (!_uiSettings.AnimationsEnabled) _view.FinishAnimations();
                if (!_motion.Visible) { Hide(); return; }
                AdvanceFrame();
            }
            catch { Hide(); }
        });

    private void Render(double now)
    {
        int height = SurfaceHeight;
        if (AppWindow.Size.Width != _width || AppWindow.Size.Height != height)
            AppWindow.Resize(new SizeInt32(_width, height));
        int revealedWidth = Math.Min(_width, (int)Math.Round(96 * _scale + (_width - 96 * _scale) * _motion.WidthExpansion));
        int revealedHeight = (int)Math.Round(34 * _scale + (_motion.Height - 34 * _scale) * _motion.Expansion);
        int diameter = (int)Math.Round((34 + 38 * _motion.Expansion) * _scale);
        int left = (_width - revealedWidth) / 2;
        var bounds = (left, revealedWidth, revealedHeight, diameter);
        if (_lastRegion != bounds)
        {
            PopupWindowNative.SetRegion(this, left, 0, revealedWidth, revealedHeight, diameter);
            // SetWindowRgn transfers ownership to Windows and needlessly invalidates unchanged edges.
            _lastRegion = bounds;
        }
        _view.RenderFrame(now, _motion);
    }

    // Keep enough backing surface while the rounded region changes height.
    private int SurfaceHeight => _motion.Resizing ? Math.Max(AppWindow.Size.Height, _height) : _height;

    internal void Hide()
    {
        _dismissTimer.Stop();
        _batteryExpiry.Stop();
        _snapshot = null;
        StopRendering();
        _motion.Hide();
        // Reuse the window: closing themed WinUI content here has crashed XAML teardown.
        if (!_closed) try { AppWindow.Hide(); } catch { }
    }

    private void OnConnectRequested()
    {
        var callback = ConnectRequested;
        if (_closed || _frozen || !_view.CanConnect || callback is null) return;
        if (_motion.Closing) _motion.Show(_clock.Elapsed.TotalMilliseconds, _uiSettings.AnimationsEnabled);
        SetConnectState(IslandConnectState.Connecting);
        callback();
    }

}
