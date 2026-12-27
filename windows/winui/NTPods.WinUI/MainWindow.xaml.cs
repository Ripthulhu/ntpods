using System.IO;
using System.Numerics;
using Microsoft.UI.Composition;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Media;
using Windows.System;
using Windows.UI.ViewManagement;

namespace NTPods.WinUI;

/// Hosts device and app settings, forwards daemon events and hides to the tray on close.
public sealed partial class MainWindow : Window
{
    private readonly DaemonClient _client;
    private readonly UISettings _uiSettings = new();
    private bool _entrancePending;
    private bool _closed;
    private bool _showingSettings;
    private bool _windowActive;
    private int _navigationVersion;
    private (ulong Epoch, string DeviceId, bool Dongle)? _companionQuery;

    public MainWindow(DaemonClient client)
    {
        _client = client;
        InitializeComponent();
        ElementCompositionPreview.GetElementVisual(SettingsView).Opacity = 0;
        DevicePageView.GettingFocus += (_, args) => { if (_showingSettings) args.TryCancel(); };
        SettingsView.GettingFocus += (_, args) => { if (!_showingSettings) args.TryCancel(); };
        BackButton.KeyboardAccelerators.Add(new() { Key = VirtualKey.Left, Modifiers = VirtualKeyModifiers.Menu, ScopeOwner = SettingsView });
        BackButton.KeyboardAccelerators.Add(new() { Key = VirtualKey.GoBack, ScopeOwner = SettingsView });

        WindowDisplay.Observe(this, RootGrid, () => FitWindow());
        RootGrid.Loaded += (_, _) =>
        {
            if (_entrancePending && AppWindow.IsVisible) AnimateEntrance();
        };
        if (OperatingSystem.IsWindowsVersionAtLeast(10, 0, 19041))
            _uiSettings.AnimationsEnabledChanged += OnAnimationsEnabledChanged;
        Closed += (_, _) =>
        {
            _closed = true;
            DevicePageView.StopNearbyFinder();
            DevicePageView.StopEditing();
            FinishEntrance();
            FinishNavigation();
            if (OperatingSystem.IsWindowsVersionAtLeast(10, 0, 19041))
                _uiSettings.AnimationsEnabledChanged -= OnAnimationsEnabledChanged;
        };

        RootGrid.ActualThemeChanged += (_, _) => ApplyTitleBarTheme();

        DevicePageView.Client = _client;
        DevicePageView.SettingsRequested += () => ShowSettings(true);
        InitializePairing();
        SettingsPageView.Client = _client;
        SettingsPageView.SetCompanionSession(_client.SessionEpoch, _client.IsReady);
        DevicePageView.SetDaemonReady(_client.IsReady);

        // The settings theme picker owns the choice; the window root owns the theme.
        SettingsPageView.ThemeChanged += theme =>
        {
            if (RootGrid is not null) RootGrid.RequestedTheme = theme;
        };
        // Apply the saved theme before showing the window.
        if (RootGrid is not null) RootGrid.RequestedTheme = AppSettings.Theme;
        SettingsPageView.InitThemeSelector(AppSettings.ThemeIndex);

        SettingsPageView.ExperimentalVisibilityChanged += () => DevicePageView.RefreshExperimentalVisibility();
        SettingsPageView.InitExperimentalSetting();

        FitWindow(opening: true);
        ApplyTitleBarTheme();
        Activated += (_, args) =>
        {
            _windowActive = args.WindowActivationState != WindowActivationState.Deactivated;
            RefreshDeviceWindow();
        };
        AppWindow.Changed += (sender, e) =>
        {
            if (e.DidVisibilityChange || e.DidSizeChange || e.DidPresenterChange) RefreshDeviceWindow();
            if (e.DidVisibilityChange && !sender.IsVisible)
            {
                DevicePageView.CancelShortcutCapture();
                DevicePageView.StopNearbyFinder();
                DevicePageView.StopEditing();
            }
            if (e.DidVisibilityChange && sender.IsVisible) FitWindow();
            else if (e.DidSizeChange) FitWindow(minimumOnly: true);
        };
        TrySetWindowIcon();

        Services.Loc.Instance.PropertyChanged += (_, _) =>
            DispatcherQueue.TryEnqueue(() =>
            {
                if (_lastSnapshot is { } s) RenderSnapshot(s);
            });

        // Close hides to tray (the app keeps running as an IPC client).
        AppWindow.Closing += OnClosing;

        // Daemon → UI. These fire on a background thread; marshal to the UI queue.
        _client.SnapshotReceived += OnSnapshot;
        _client.ConnectPromptReceived += OnConnectPrompt;
        _client.ConnectionChanged += OnConnectionChanged;
        _client.CompanionStatusReceived += OnCompanionStatus;
        _client.CompanionPreferencesReceived += OnCompanionPreferences;
        _client.CommandResultReceived += OnCompanionResult;
    }

    private void FitWindow(bool opening = false, bool minimumOnly = false)
    {
        if (_closed || AppWindow.Presenter is not OverlappedPresenter { State: OverlappedPresenterState.Restored }) return;
        var size = AppWindow.Size;
        var client = AppWindow.ClientSize;
        var work = WindowDisplay.WorkArea(DisplayArea.GetFromWindowId(AppWindow.Id, DisplayAreaFallback.Nearest));
        if (work.Width <= 0 || work.Height <= 0) return;
        var minimum = WindowSizing.Minimum(WindowDisplay.Scale(this), client.Width > 0 ? size.Width - client.Width : 0,
            client.Height > 0 ? size.Height - client.Height : 0, work.Width, work.Height);
        // Leave ordinary user resizes alone. Apply the full work-area bounds at launch and on display changes.
        if (minimumOnly && size.Width >= minimum.Width && size.Height >= minimum.Height) return;
        var position = AppWindow.Position;
        var bounds = WindowSizing.Fit(position.X, position.Y,
            Math.Max(opening ? 820 : size.Width, minimum.Width), Math.Max(opening ? 880 : size.Height, minimum.Height),
            work.X, work.Y, work.Width, work.Height);
        WindowDisplay.Place(AppWindow, bounds.X, bounds.Y, bounds.Width, bounds.Height);
    }

    private void ApplyTitleBarTheme()
    {
        bool dark = RootGrid.ActualTheme == ElementTheme.Dark;
        var background = dark ? Microsoft.UI.Colors.Black : Windows.UI.Color.FromArgb(255, 242, 242, 247);
        var foreground = dark ? Microsoft.UI.Colors.White : Microsoft.UI.Colors.Black;
        AppWindow.TitleBar.BackgroundColor = background;
        AppWindow.TitleBar.ForegroundColor = foreground;
        AppWindow.TitleBar.ButtonBackgroundColor = background;
        AppWindow.TitleBar.ButtonForegroundColor = foreground;
        AppWindow.TitleBar.InactiveBackgroundColor = background;
        AppWindow.TitleBar.ButtonInactiveBackgroundColor = background;
    }

    private void TrySetWindowIcon()
    {
        try
        {
            var ico = Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico");
            if (File.Exists(ico)) AppWindow.SetIcon(ico);
        }
        catch { }
    }

    /// Show + focus the window (from the tray icon / "Open").
    public void ShowFromTray()
    {
        bool opening = !AppWindow.IsVisible;
        if (opening) PrepareEntrance();
        try { if (!_pairingPromptActive) _connectPrompt?.HidePrompt(); } catch { }
        AppWindow.Show();
        Activate();
        if (_entrancePending && RootGrid.IsLoaded) AnimateEntrance();
    }

    private void PrepareEntrance()
    {
        FinishEntrance();
        if (!_uiSettings.AnimationsEnabled) return;
        _entrancePending = true;
        var visual = ElementCompositionPreview.GetElementVisual(ShellGrid);
        visual.Scale = new Vector3(0.985f, 0.985f, 1);
        visual.Opacity = 0.88f;
    }

    private void AnimateEntrance()
    {
        _entrancePending = false;
        if (!_uiSettings.AnimationsEnabled) { FinishEntrance(); return; }

        var visual = ElementCompositionPreview.GetElementVisual(ShellGrid);
        var compositor = visual.Compositor;
        visual.CenterPoint = new Vector3((float)ShellGrid.ActualWidth / 2, (float)ShellGrid.ActualHeight / 2, 0);
        var ease = compositor.CreateCubicBezierEasingFunction(new Vector2(0.16f, 1), new Vector2(0.3f, 1));
        var scale = compositor.CreateVector3KeyFrameAnimation();
        scale.InsertKeyFrame(0, new Vector3(0.985f, 0.985f, 1));
        scale.InsertKeyFrame(1, Vector3.One, ease);
        scale.Duration = TimeSpan.FromMilliseconds(220);
        var opacity = compositor.CreateScalarKeyFrameAnimation();
        opacity.InsertKeyFrame(0, 0.88f);
        opacity.InsertKeyFrame(1, 1, ease);
        opacity.Duration = TimeSpan.FromMilliseconds(140);
        visual.StartAnimation(nameof(visual.Scale), scale);
        visual.StartAnimation(nameof(visual.Opacity), opacity);
    }

    private void FinishEntrance()
    {
        _entrancePending = false;
        var visual = ElementCompositionPreview.GetElementVisual(ShellGrid);
        visual.StopAnimation(nameof(visual.Scale));
        visual.StopAnimation(nameof(visual.Opacity));
        visual.Scale = Vector3.One;
        visual.Opacity = 1;
    }

    private void OnAnimationsEnabledChanged(UISettings sender, UISettingsAnimationsEnabledChangedEventArgs args) =>
        DispatcherQueue.TryEnqueue(() =>
        {
            if (!_closed && !sender.AnimationsEnabled) { FinishEntrance(); FinishNavigation(); }
        });

    public void SetClosingState(bool closing)
    {
        _pairingShuttingDown = closing;
        if (closing)
        {
            StopPairing();
            DevicePageView.StopHeadTracking();
            DevicePageView.StopNearbyFinder();
            DevicePageView.StopEditing();
        }
        else UpdatePairingAvailability();
        Title = closing ? Localize.Get("Shutdown.Closing") : "NTPods";
        DevicePageView.SetDaemonReady(!closing && _client.IsReady);
    }

    internal Task<bool> StopNearbyCaseInformationAsync() => DevicePageView.StopNearbyCaseInformationAsync();

    public Task ShowShutdownFailureAsync() => ShowMessageAsync("Shutdown.FailedTitle", "Shutdown.FailedBody");

    internal Task ShowCaseCleanupFailureAsync() => ShowMessageAsync("NearbyCase.Title", "NearbyCase.RestoreUncertain");

    private async Task ShowMessageAsync(string titleKey, string bodyKey)
    {
        ShowFromTray();
        var dialog = new ContentDialog
        {
            XamlRoot = RootGrid.XamlRoot,
            RequestedTheme = RootGrid.RequestedTheme,
            Title = Localize.Get(titleKey),
            Content = Localize.Get(bodyKey),
            CloseButtonText = Localize.Get("Action_Close"),
        };
        await dialog.ShowAsync();
    }

    private void OnClosing(AppWindow sender, AppWindowClosingEventArgs args)
    {
        args.Cancel = true;   // Keep the tray client alive when the window closes.
        DevicePageView.StopHeadTracking();
        DevicePageView.StopNearbyFinder();
        DevicePageView.StopEditing();
        FinishEntrance();
        FinishNavigation();
        AppWindow.Hide();
    }

    // ---- Navigation --------------------------------------------------------

    private void RefreshDeviceWindow()
    {
        bool visible = !_closed && !_showingSettings && AppWindow.IsVisible &&
            AppWindow.Presenter is not OverlappedPresenter { State: OverlappedPresenterState.Minimized };
        DevicePageView.SetFinderWindowActive(visible && _windowActive);
        DevicePageView.SetRoomWindowVisible(visible);
    }

    private void ShowSettings(bool settings)
    {
        if (_showingSettings == settings) return;
        _showingSettings = settings;
        RefreshDeviceWindow();
        UpdatePairingAvailability();
        if (settings)
        {
            DevicePageView.StopHeadTracking();
            DevicePageView.StopNearbyFinder();
            DevicePageView.StopEditing();
        }
        DevicePageView.IsHitTestVisible = !settings;
        SettingsView.IsHitTestVisible = settings;
        DevicePageView.Visibility = SettingsView.Visibility = Visibility.Visible;
        int version = ++_navigationVersion;
        if (!_uiSettings.AnimationsEnabled || !RootGrid.IsLoaded) FinishNavigation();
        else
        {
            var compositor = ElementCompositionPreview.GetElementVisual(ShellGrid).Compositor;
            var batch = compositor.CreateScopedBatch(CompositionBatchTypes.Animation);
            foreach (var (page, visible) in new (FrameworkElement, bool)[] { (DevicePageView, !settings), (SettingsView, settings) })
            {
                var visual = ElementCompositionPreview.GetElementVisual(page);
                var fade = compositor.CreateScalarKeyFrameAnimation();
                fade.InsertExpressionKeyFrame(0, "this.StartingValue");
                fade.InsertKeyFrame(1, visible ? 1 : 0);
                fade.Duration = TimeSpan.FromMilliseconds(160);
                visual.StartAnimation(nameof(visual.Opacity), fade);
            }
            batch.Completed += (_, _) =>
            {
                if (!_closed && version == _navigationVersion) FinishNavigation();
                batch.Dispose();
            };
            batch.End();
        }
        FocusCurrentPage();
        DispatcherQueue.TryEnqueue(FocusCurrentPage);

        void FocusCurrentPage()
        {
            if (_showingSettings) BackButton.Focus(FocusState.Programmatic);
            else DevicePageView.FocusActions();
        }
    }

    private void FinishNavigation()
    {
        ++_navigationVersion;
        foreach (var (page, visible) in new (FrameworkElement, bool)[] { (DevicePageView, !_showingSettings), (SettingsView, _showingSettings) })
        {
            var visual = ElementCompositionPreview.GetElementVisual(page);
            visual.StopAnimation(nameof(visual.Opacity));
            visual.Opacity = visible ? 1 : 0;
            page.Visibility = visible ? Visibility.Visible : Visibility.Collapsed;
            page.IsHitTestVisible = visible;
        }
    }

    private void Back_Click(object sender, RoutedEventArgs args) => ShowSettings(false);

    // ---- Daemon events (marshalled to the UI thread) -----------------------

    private void OnSnapshot(Snapshot s)
    {
        ulong epoch = _client.SessionEpoch;
        DispatcherQueue.TryEnqueue(() =>
        {
            if (_closed || epoch != _client.SessionEpoch) return;
            _lastSnapshot = s;
            RenderSnapshot(s);
        });
    }

    // Language changes also refresh strings set from the last snapshot.
    private void RenderSnapshot(Snapshot s)
    {
            _connected = s.Connected;
            UpdatePairingSnapshot(s);
            UpdatePairingAvailability();

            // A live connection dismisses any stale nearby connection prompt.
            if (s.Connected)
            {
                try { if (!_pairingPromptActive) _connectPrompt?.HidePrompt(); } catch { }
            }

            DevicePageView.Update(s);
            SettingsPageView.UpdateDeviceInfo(s);
    }

    private Popup.ConnectPromptWindow? _connectPrompt;
    private bool _connected;
    private Snapshot? _lastSnapshot;

    private void OnConnectPrompt(string name) =>
        DispatcherQueue.TryEnqueue(() =>
        {
            if (_connected || AppWindow.IsVisible || _pairingDialog is not null || _pairingPromptActive) return;
            try
            {
                _pairingLid.Clear();
                if (!AppSettings.ConnectionPopupEnabled(_lastSnapshot?.DeviceId ?? "")) return;
                var prompt = GetConnectPrompt();
                prompt.ShowPrompt(name, _ =>
                {
                    _client.Connect();
                    return Task.FromResult<string?>(null);
                }, "ConnectPrompt_Nearby");
                UpdatePairingAvailability();
            }
            catch { }

        });

    private void OnCompanionStatus(CompanionStatus status)
    {
        ulong epoch = _client.SessionEpoch;
        long receivedAt = Environment.TickCount64;
        CompanionUiTrace.Write("status_callback", new { epoch, phase = CompanionUiTrace.Phase(status.Phase) });
        bool queued = DispatcherQueue.TryEnqueue(() =>
        {
            bool ready = _client.IsReady;
            string reason = _closed ? "closed" : epoch != _client.SessionEpoch ? "epoch" : !ready ? "offline" : "accepted";
            CompanionUiTrace.Write("status_dispatch", new { epoch, current_epoch = _client.SessionEpoch, ready, closed = _closed, reason,
                phase = CompanionUiTrace.Phase(status.Phase) });
            if (reason == "accepted")
            {
                DevicePageView.UpdateCompanionStatus(status, receivedAt);
                SettingsPageView.UpdateCompanionStatus(status);
            }
        });
        if (!queued) CompanionUiTrace.Write("status_queue_failed", new { epoch });
    }

    private ulong? _themeSentEpoch;
    private int? _themeSentIndex;

    private void OnCompanionPreferences(CompanionPreferences preferences)
    {
        ulong epoch = _client.SessionEpoch;
        DispatcherQueue.TryEnqueue(() =>
        {
            if (_closed || epoch != _client.SessionEpoch || !_client.IsReady) return;
            if (preferences.DeviceId is { Length: > 0 } deviceId)
            {
                if (preferences.Boolean("cache_disconnected_battery") is { } cache && AppSettings.CacheDisconnectedBattery(deviceId) != cache)
                    AppSettings.SetCacheDisconnectedBattery(deviceId, cache);
                if (preferences.Boolean("connection_popup_enabled") is { } popups && AppSettings.ConnectionPopupEnabled(deviceId) != popups)
                    AppSettings.SetConnectionPopupEnabled(deviceId, popups);
            }
            DevicePageView.UpdateCompanionPreferences(preferences);
            if (preferences.Find("theme") is not { ValueKind: System.Text.Json.JsonValueKind.String } theme) return;
            int index = theme.GetString() switch { "light" => 1, "dark" => 2, _ => 0 };
            if (AppSettings.PendingThemeIndex is { } pending && pending != index)
            {
                if ((_themeSentEpoch != epoch || _themeSentIndex != pending) &&
                    _client.SetCompanionPreference("theme", pending switch { 1 => "light", 2 => "dark", _ => "system" }))
                { _themeSentEpoch = epoch; _themeSentIndex = pending; }
                return;
            }
            if (AppSettings.ThemeIndex != index || AppSettings.PendingThemeIndex is not null)
                AppSettings.AcknowledgeTheme(index);
            SettingsPageView.InitThemeSelector(index);
            RootGrid.RequestedTheme = AppSettings.Theme;
            _themeSentEpoch = null;
            _themeSentIndex = null;
        });
    }

    private void OnCompanionResult(DaemonEvent.CommandResult result)
    {
        if (result.Command is not ("companion_switch" or "companion_set_preference" or "companion_call_consent" or "companion_forget")) return;
        ulong epoch = _client.SessionEpoch;
        CompanionUiTrace.Write("result_callback", new { epoch, request_id = result.RequestId });
        bool queued = DispatcherQueue.TryEnqueue(() =>
        {
            bool ready = _client.IsReady;
            string reason = _closed ? "closed" : epoch != _client.SessionEpoch ? "epoch" : !ready ? "offline" : "accepted";
            CompanionUiTrace.Write("result_dispatch", new { epoch, current_epoch = _client.SessionEpoch, ready, closed = _closed, reason,
                request_id = result.RequestId });
            if (reason == "accepted")
            {
                DevicePageView.CompleteCompanion(result, epoch);
                SettingsPageView.CompleteCompanion(result, epoch);
            }
        });
        if (!queued) CompanionUiTrace.Write("result_queue_failed", new { epoch, request_id = result.RequestId });
    }

    private void OnConnectionChanged(bool connected)
    {
        ulong epoch = _client.SessionEpoch;
        DispatcherQueue.TryEnqueue(() =>
        {
            if (_closed || epoch != _client.SessionEpoch) return;
            bool ready = connected && _client.IsReady;
            DevicePageView.SetDaemonReady(ready);
            DevicePageView.SetCompanionSession(epoch, ready);
            SettingsPageView.SetCompanionSession(epoch, ready);
            if (!ready)
            {
                _companionQuery = null;
                DevicePageView.ShowWaitingForDaemon();
            }
            else if (_lastSnapshot is { } snapshot)
            {
                // A new native pair or a change of receiver can reuse the same daemon session.
                var target = (epoch, Controls.CompanionControls.SelectedDeviceId(snapshot),
                    snapshot.Dongle.Attached);
                if (_companionQuery != target && _client.RequestCompanionStatus()) _companionQuery = target;
            }
        });
    }
}
