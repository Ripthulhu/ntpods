using System.Drawing;
using System.IO;
using System.Runtime.InteropServices;
using System.Windows.Input;
using H.NotifyIcon;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Popup;
using NTPods.WinUI.Services;
using Microsoft.UI.Dispatching;
using Microsoft.Win32;

namespace NTPods.WinUI.Tray;

/// Owns the tray icon, battery badge and menu window.
public sealed class TrayController : IDisposable
{
    private readonly TaskbarIcon _icon;
    private readonly DaemonClient _client;
    private readonly Action _onOpen;
    private readonly Action _onQuit;
    private readonly Action? _onBatteries;

    private TrayPresentation _lastSnapshot = new(new Snapshot(), 0);
    private TrayMenuWindow? _menuWindow;

    private readonly DispatcherQueue _dispatcher = DispatcherQueue.GetForCurrentThread();
    private Icon? _activeIcon;
    private (byte? Level, bool Light, int Pixels)? _rendered;
    private int _pixels = TaskbarIconPixels();

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern nint FindWindow(string className, string? windowName);

    [DllImport("user32.dll")]
    private static extern uint GetDpiForWindow(nint hwnd);

    [DllImport("user32.dll")]
    private static extern uint GetDpiForSystem();

    [DllImport("user32.dll")]
    private static extern int GetSystemMetricsForDpi(int index, uint dpi);

    private static int TaskbarIconPixels()
    {
        // The app window can be on a different monitor from the notification area.
        const int SM_CXSMICON = 49;
        uint dpi = GetDpiForWindow(FindWindow("Shell_TrayWnd", null));
        int size = GetSystemMetricsForDpi(SM_CXSMICON, dpi == 0 ? GetDpiForSystem() : dpi);
        return Math.Clamp(size, 16, 256);
    }

    public TrayController(Action onOpen, Action onQuit, DaemonClient client, Action? onBatteries = null)
    {
        _client = client;
        _onOpen = onOpen;
        _onQuit = onQuit;
        _onBatteries = onBatteries;

        _icon = new TaskbarIcon
        {
            ToolTipText = "NTPods",
            // Right-click opens our custom themed menu window instead of a flyout.
            ContextFlyout = null,
            RightClickCommand = new RelayCommand(ShowMenu),
            // Leave single-click unbound so it does not consume double-click.
            DoubleClickCommand = new RelayCommand(onOpen),
        };

        UpdateIconBadge(null);
    }

    // The tray icon is outside the visual tree, so it must be created explicitly.
    public void Show()
    {
        _icon.ForceCreate();
        _icon.TrayIcon.MessageWindow.DpiChanged += OnDisplayChanged;
        _icon.TrayIcon.MessageWindow.TaskbarCreated += OnDisplayChanged;
        SystemEvents.DisplaySettingsChanged += OnDisplayChanged;
    }

    private void OnDisplayChanged(object? sender, EventArgs args) =>
        _dispatcher.TryEnqueue(() =>
        {
            if (_icon.IsDisposed) return;
            _pixels = TaskbarIconPixels();
            UpdateIconBadge(_lastSnapshot.Badge);
        });

    /// Open the custom tray menu at the cursor, from the latest snapshot.
    private void ShowMenu()
    {
        try
        {
            try { _menuWindow?.Close(); } catch { }
            var menu = new TrayMenuWindow(_client, _onOpen, _onQuit, _onBatteries);
            _menuWindow = menu;
            menu.Closed += (_, _) => { if (ReferenceEquals(_menuWindow, menu)) _menuWindow = null; };
            menu.ShowAt(_lastSnapshot);
        }
        catch { }
    }

    /// Update the tooltip, badge and menu on the UI thread.
    internal void UpdateSnapshot(TrayPresentation snapshot)
    {
        _lastSnapshot = snapshot;
        _menuWindow?.UpdateSnapshot(snapshot);
        _icon.ToolTipText = snapshot.Tooltip();
        UpdateIconBadge(snapshot.Badge);
    }

    private void UpdateIconBadge(byte? level)
    {
        bool light = level is not null && LightTaskbar();
        if (_rendered == (level, light, _pixels)) return;
        Icon next;
        try
        {
            next = level is byte value
                ? TrayIconRenderer.Badge(value, light, _pixels)
                : TrayIconRenderer.Logo(Path.Combine(AppContext.BaseDirectory, "Assets", "app.ico"), _pixels);
        }
        catch
        {
            next = (Icon)SystemIcons.Application.Clone();
        }

        try { _icon.Icon = next; }
        catch
        {
            next.Dispose();
            return;
        }
        _activeIcon?.Dispose();
        _activeIcon = next;
        _rendered = (level, light, _pixels);
    }

    /// Use white badge text if the taskbar theme cannot be read.
    private static bool LightTaskbar()
    {
        try
        {
            using var key = Microsoft.Win32.Registry.CurrentUser.OpenSubKey(
                @"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
            return key?.GetValue("SystemUsesLightTheme") is int i && i != 0;
        }
        catch
        {
            return false;
        }
    }

    public void Dispose()
    {
        _icon.TrayIcon.MessageWindow.DpiChanged -= OnDisplayChanged;
        _icon.TrayIcon.MessageWindow.TaskbarCreated -= OnDisplayChanged;
        SystemEvents.DisplaySettingsChanged -= OnDisplayChanged;
        _icon.Dispose();
        _activeIcon?.Dispose();
    }

    private sealed class RelayCommand(Action execute) : ICommand
    {
        public event EventHandler? CanExecuteChanged { add { } remove { } }
        public bool CanExecute(object? parameter) => true;
        public void Execute(object? parameter) => execute();
    }
}
