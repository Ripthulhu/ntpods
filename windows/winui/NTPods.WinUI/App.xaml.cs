using System.Diagnostics;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Controls;
using NTPods.WinUI.Popup;
using NTPods.WinUI.Services;
using NTPods.WinUI.Tray;
using Microsoft.UI.Xaml;
using Microsoft.UI.Dispatching;
using Microsoft.Windows.AppLifecycle;

namespace NTPods.WinUI;

/// Tray client of ntpodsd. Normal launches show the window; --tray keeps it hidden.
public partial class App : Application
{
    private static bool AttachOnly => Array.IndexOf(Environment.GetCommandLineArgs(), "--attach") >= 0;
    public DaemonClient Daemon { get; } = new(startDaemon: !AttachOnly);

    private MainWindow? _window;
    private TrayController? _tray;
    private AppInstance? _instance;

    // Reuse the island window to avoid WinUI theme teardown on dismissal.
    private IslandWindow? _island;
    private readonly IslandActivity _islandActivity = new();
    private readonly IslandPresence _islandPresence = new();
    private readonly IslandTakeover _islandTakeover = new();
    private readonly Stopwatch _islandClock = Stopwatch.StartNew();
    private DispatcherQueueTimer? _islandTimer;
    private readonly MicrophoneNotifications _micNotifications = new();
    internal GlobalHotkey? MicHotkey { get; private set; }
    internal int MicHotkeyError { get; private set; }
    private TrayPresentation? _latestTray;
    private Snapshot? _latestSnapshot => _latestTray?.Device;
    // Retain artwork identity for messages that arrive without a snapshot.
    private string _lastModel = "";
    private bool _quitting;

    public App()
    {
        // App.xaml creates the Loc instance shared by code and XAML.
        InitializeComponent();
    }

    protected override async void OnLaunched(LaunchActivatedEventArgs args)
    {
        _instance = AppInstance.FindOrRegisterForKey("NTPods.Dongle.WinUI");
        if (!_instance.IsCurrent)
        {
            await _instance.RedirectActivationToAsync(AppInstance.GetCurrent().GetActivatedEventArgs());
            Exit();
            return;
        }
        var dispatcher = DispatcherQueue.GetForCurrentThread();
        _instance.Activated += (_, _) => dispatcher.TryEnqueue(() => _window?.ShowFromTray());

        // Queue events before the heavier device page, preserving IPC order.
        Daemon.SnapshotReceived += OnIslandSnapshot;
        _window = new MainWindow(Daemon);
        _window.NearbyPairingSucceeded += deviceId =>
        {
            if (_islandTakeover.PairingSucceeded(deviceId)) _island?.DismissConnection();
            RefreshIslandAction();
        };
        _islandTimer = dispatcher.CreateTimer();
        _islandTimer.Interval = TimeSpan.FromMilliseconds(250);
        _islandTimer.Tick += (_, _) => RefreshIslandAction();
        try
        {
            MicHotkey = new GlobalHotkey(WinRT.Interop.WindowNative.GetWindowHandle(_window));
            MicHotkey.Pressed += ToggleMicrophone;
            MicHotkey.TrySet(AppSettings.MicHotkey, out int error);
            MicHotkeyError = error;
        }
        catch (InvalidOperationException) { MicHotkeyError = -1; }
        _window.Closed += (_, _) => MicHotkey?.Dispose();

        _tray = new TrayController(
            onOpen: () => _window.ShowFromTray(),
            onQuit: ExitApp,
            onBatteries: () => ShowIsland(_latestSnapshot ?? new Snapshot()),
            client: Daemon);
        _tray.Show();

        Daemon.CompanionPreferencesReceived += preferences =>
        {
            ulong epoch = Daemon.SessionEpoch;
            _window.DispatcherQueue.TryEnqueue(() =>
            {
                if (epoch != Daemon.SessionEpoch || !Daemon.IsReady || preferences.DeviceId is not { Length: > 0 } deviceId ||
                    preferences.Boolean("connection_popup_enabled") is not { } enabled) return;
                if (AppSettings.ConnectionPopupEnabled(deviceId) != enabled)
                    AppSettings.SetConnectionPopupEnabled(deviceId, enabled);
                if (_latestTray is { } tray)
                {
                    _tray?.UpdateSnapshot(tray);
                    _island?.UpdateSnapshot(tray.Device);
                }
            });
        };

        Daemon.OverlayReceived += (title, body) =>
        {
            ulong epoch = Daemon.SessionEpoch;
            _window.DispatcherQueue.TryEnqueue(() =>
            {
                if (epoch == Daemon.SessionEpoch && Daemon.IsReady &&
                    AppSettings.ConnectionPopupEnabled(_latestSnapshot?.PreferenceDeviceId ?? "")) ShowIslandMessage(title, body);
            });
        };
        Daemon.PairedLidReceived += lid =>
        {
            ulong epoch = Daemon.SessionEpoch;
            _window.DispatcherQueue.TryEnqueue(() =>
            {
                if (epoch != Daemon.SessionEpoch || !Daemon.IsReady) return;
                bool? dismiss = _islandTakeover.ObserveLid(lid, _latestSnapshot, _islandClock.ElapsedMilliseconds);
                if (dismiss is null || _latestSnapshot is not { } current) return;
                current.NearbyCaseOpen = lid.LidOpen && !current.AudioOutputReady;
                if (lid.LidOpen)
                {
                    if (_islandPresence.Update(current, true, _islandTakeover.MayShow(current), opened: true)
                        && AppSettings.Island.Connections
                        && AppSettings.ConnectionPopupEnabled(current.PreferenceDeviceId)) ShowIsland(current);
                }
                else
                {
                    _islandPresence.OnPairedLidClose();
                    if (dismiss == true) _island?.DismissConnection();
                }
                RefreshIslandAction();
            });
        };

        Daemon.ConnectionChanged += connected =>
        {
            ulong epoch = Daemon.SessionEpoch;
            if (!connected) _window.DispatcherQueue.TryEnqueue(() =>
            {
                if (epoch != Daemon.SessionEpoch) return;
                _latestTray = null;
                _islandTakeover.SessionLost();
                _islandActivity.Reset();
                _lastModel = "";
                _islandTimer?.Stop();
                _micNotifications.Reset();
                _tray?.UpdateSnapshot(new TrayPresentation(new Snapshot(), 0));
                _island?.Hide();
            });
        };

        // Reuse a running daemon so opening the app does not interrupt capture.
        Daemon.Start();
        dispatcher.TryEnqueue(DispatcherQueuePriority.Low, () =>
        {
            // Build the hidden XAML tree while idle, never activating a window.
            if (!_quitting) try { EnsureIsland(); } catch { /* Retry at first use. */ }
        });

        // Startup opens only the tray; manual launches share the tray's entrance.
        var argv = Environment.GetCommandLineArgs();
        bool startHidden = Array.IndexOf(argv, "--tray") >= 0
                        || Array.IndexOf(argv, "--minimized") >= 0;
        if (!startHidden) _window.ShowFromTray();
    }

    internal bool SetMicHotkey(HotkeyGesture? gesture)
    {
        if (MicHotkey is null) { MicHotkeyError = -1; return false; }
        bool registered = MicHotkey.TrySet(gesture, out int error);
        MicHotkeyError = error;
        if (registered && !AppSettings.SetMicHotkey(gesture))
            ShowIslandMessage("", Localize.Get("Settings.SaveFailed"));
        return registered;
    }

    private void ToggleMicrophone()
    {
        if (_quitting) return;
        if (!Daemon.Send(new ToggleMicManualCmd()))
            ShowIslandMessage(_latestSnapshot?.DevName ?? "", Localize.Get("Mic_ShortcutUnavailable"));
    }

    private void OnIslandSnapshot(Snapshot source)
    {
        ulong epoch = Daemon.SessionEpoch;
        if (!Daemon.IsReady || _window is null) return;
        _window.DispatcherQueue.TryEnqueue(() =>
        {
            if (_quitting || !Daemon.IsReady || epoch != Daemon.SessionEpoch) return;
            if (_latestTray?.NeedsRefresh(source) == false) return;
            var tray = new TrayPresentation(source, (ulong)DateTimeOffset.UtcNow.ToUnixTimeMilliseconds());
            var s = tray.Device;
            if (_latestSnapshot is { } previous &&
                (!string.Equals(previous.DeviceId, s.DeviceId, StringComparison.OrdinalIgnoreCase) ||
                 previous.Dongle.Session != s.Dongle.Session))
            {
                _island?.Hide();
                _lastModel = "";
            }
            _latestTray = tray;
            long now = _islandClock.ElapsedMilliseconds;
            var lid = _islandTakeover.ObserveSnapshot(s, now);
            if (lid == IslandTakeover.LidChange.Closed)
            {
                _islandPresence.OnPairedLidClose();
                _island?.DismissConnection();
            }
            bool connection = _islandPresence.Update(s, true, _islandTakeover.MayShow(s),
                lid == IslandTakeover.LidChange.Opened, _island?.CanUpdateNearby(s) == true);
            var prefs = AppSettings.Island;
            var activity = _islandActivity.Update(s, now, prefs);
            string? micMessage = _micNotifications.Update(tray.Controls, true);
            bool enabled = AppSettings.ConnectionPopupEnabled(s.PreferenceDeviceId);
            if (micMessage is not null) ShowIslandMessage(s.DevName, Localize.Get(micMessage));
            else if (enabled && prefs.Connections && connection) ShowIsland(s);
            else if (enabled && activity is { } notice &&
                _island?.Connecting != true &&
                lid != IslandTakeover.LidChange.Closed)
                ShowIslandMessage("", notice.Text, notice);
            else _island?.UpdateSnapshot(s);
            RefreshIslandAction();
            _tray?.UpdateSnapshot(tray);
            if (!string.IsNullOrEmpty(s.Model))
            {
                _lastModel = s.Model;
                AppSettings.SetLastModel(s.Model, s.DeviceId);
            }
        });
    }

    private IslandWindow EnsureIsland()
    {
        if (_island is not null) return _island;
        var island = new IslandWindow();
        island.ConnectRequested += ConnectFromIsland;
        island.Closed += (_, _) => _island = null;
        return _island = island;
    }

    private void ShowIsland(Snapshot snapshot)
    {
        try
        {
            EnsureIsland().ShowConnected(snapshot);
            _islandTakeover.Shown(snapshot);
            RefreshIslandAction();
        }
        catch { _island?.Hide(); }
    }

    private void ShowIslandMessage(string title, string body, IslandMessage? notice = null)
    {
        if (body.StartsWith(Localize.Get("Status_Connected") + "  ·  ", StringComparison.Ordinal) && _latestSnapshot is { Connected: true } snapshot)
        {
            _island?.UpdateSnapshot(snapshot);
            return;
        }
        try
        {
            _islandTakeover.MessageReplaced();
            _islandTimer?.Stop();
            EnsureIsland().ShowMessage(title, body, _latestSnapshot, _lastModel, notice);
        }
        catch { _island?.Hide(); }
    }

    private void ConnectFromIsland()
    {
        if (_latestTray is not { } tray || !Daemon.IsReady ||
            !_islandTakeover.BeginConnect(tray.Device, _islandClock.ElapsedMilliseconds))
        {
            RefreshIslandAction();
            return;
        }
        object? command = DongleHealthPresentation.UsesDongle(tray.Source)
            ? SelectedDevicePresentation.ConnectCommand(tray.Source)
            : new ConnectCmd { DeviceId = tray.Device.DeviceId };
        if (command is null || !Daemon.Send(command)) _islandTakeover.ConnectSendFailed();
        RefreshIslandAction();
    }

    private void RefreshIslandAction()
    {
        if (_latestSnapshot is not { } snapshot || _island is null)
        {
            _islandTimer?.Stop();
            return;
        }
        long now = _islandClock.ElapsedMilliseconds;
        _island.SetConnectState(_islandTakeover.State(snapshot, now), _islandTakeover.InGrace(now));
        if (_islandTakeover.NeedsTimer(now))
        {
            if (_islandTimer is { IsRunning: false }) _islandTimer.Start();
        }
        else _islandTimer?.Stop();
    }

    /// Quit waits for daemon shutdown; closing the main window only hides it to the tray.
    public async void ExitApp()
    {
        if (_quitting) return;
        _quitting = true;
        _window?.SetClosingState(true);
        try
        {
            bool caseCleanupConfirmed = _window is null || await _window.StopNearbyCaseInformationAsync();
            if (!AttachOnly) await Daemon.ShutdownAsync();
            if (!caseCleanupConfirmed && _window is not null) await _window.ShowCaseCleanupFailureAsync();
        }
        catch (Exception)
        {
            _quitting = false;
            _window?.SetClosingState(false);
            if (_window is not null) await _window.ShowShutdownFailureAsync();
            return;
        }
        _tray?.Dispose();
        MicHotkey?.Dispose();
        await Daemon.DisposeAsync();
        Exit();
    }
}
