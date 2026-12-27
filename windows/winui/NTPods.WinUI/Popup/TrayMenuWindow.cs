using System;
using System.Runtime.InteropServices;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;
using NTPods.WinUI.Tray;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;

namespace NTPods.WinUI.Popup;

/// Hosts the themed tray menu in its own window to avoid H.NotifyIcon flyout clipping.
public sealed class TrayMenuWindow : Window
{
    private const double MenuWidthDip = 260;
    private const double FallbackHeightDip = 420;

    private readonly TrayMenuView _view = new();
    private readonly DaemonClient _client;
    private readonly Action _onOpen;
    private readonly Action _onQuit;
    private bool _closed;
    private bool _positioned;
    private PointInt32 _anchor;

    public TrayMenuWindow(DaemonClient client, Action onOpen, Action onQuit, Action? onBatteries = null)
    {
        _client = client;
        _onOpen = onOpen;
        _onQuit = onQuit;

        Content = _view;
        Title = "NTPods menu";

        _view.OnAnc = (mode, deviceId) => _client.SetAnc(mode, deviceId);
        _view.OnMute = (id, epoch) => _client.ToggleMute(id, epoch);
        _view.OnOpen = () => _onOpen();
        _view.OnBatteries = onBatteries;
        _view.OnQuit = () => _onQuit();
        _view.OnDismiss = SafeClose;
        _view.AddHandler(UIElement.KeyDownEvent, new KeyEventHandler((_, e) =>
        {
            if (e.Key != Windows.System.VirtualKey.Escape) return;
            e.Handled = true;
            SafeClose();
        }), true);

        try { ConfigurePresenter(); } catch { }
        try { SystemBackdrop = new DesktopAcrylicBackdrop(); } catch { }

        WindowDisplay.Observe(this, _view, PositionMenu);
        Activated += OnActivated;
        Closed += (_, _) => _closed = true;
    }

    /// Refresh and resize an already visible menu.
    internal void UpdateSnapshot(TrayPresentation snapshot)
    {
        if (_closed) return;
        _view.Apply(snapshot);
        if (_positioned) PositionMenu();
    }

    internal void ShowAt(TrayPresentation snapshot)
    {
        if (_closed) return;
        try
        {
            _view.RequestedTheme = AppSettings.Theme;
            _view.Apply(snapshot);
            try { ApplyExStyles(); } catch { }
            try { RoundCorners(); } catch { }
            if (!GetCursorPos(out var cursor)) { SafeClose(); return; }
            _anchor = new PointInt32(cursor.X, cursor.Y);
            PositionMenu();
            if (_closed) return;
            AppWindow.Show(true);
        }
        catch { SafeClose(); }
    }

    private void PositionMenu()
    {
        if (_closed) return;
        try
        {
            var display = DisplayArea.GetFromPoint(_anchor, DisplayAreaFallback.Nearest);
            var (work, scale) = PopupWindowNative.Target(this, display);
            _view.Width = Math.Min(MenuWidthDip, work.Width / scale);
            _view.MaxHeight = work.Height / scale;
            _view.Measure(new Windows.Foundation.Size(_view.Width, _view.MaxHeight));
            double heightDip = _view.DesiredSize.Height > 0 ? _view.DesiredSize.Height : FallbackHeightDip;
            double widthDip = _view.DesiredSize.Width > 0 ? _view.DesiredSize.Width : MenuWidthDip;

            var bounds = TrayMenuLayout.Fit(_anchor.X, _anchor.Y,
                (int)Math.Ceiling(widthDip * scale), (int)Math.Ceiling(heightDip * scale),
                work.X, work.Y, work.Width, work.Height);
            WindowDisplay.Place(AppWindow, bounds.X, bounds.Y, bounds.Width, bounds.Height);
            // Taking focus lets the first click outside dismiss the menu.
            if (_positioned || !_view.IsLoaded) return;
            try { SetForegroundWindow(WinRT.Interop.WindowNative.GetWindowHandle(this)); } catch { }
            _positioned = true;
        }
        catch { SafeClose(); }
    }

    private void OnActivated(object sender, WindowActivatedEventArgs args)
    {
        // Ignore activation changes during initial placement.
        if (_positioned && args.WindowActivationState == WindowActivationState.Deactivated)
            SafeClose();
    }

    private void ConfigurePresenter()
    {
        AppWindow.IsShownInSwitchers = false;
        if (AppWindow.Presenter is OverlappedPresenter p)
        {
            p.SetBorderAndTitleBar(false, false);
            p.IsAlwaysOnTop = true;
            p.IsResizable = false;
            p.IsMaximizable = false;
            p.IsMinimizable = false;
        }
    }

    private void SafeClose()
    {
        if (_closed) return;
        try { Close(); } catch { _closed = true; }
    }

    // ---- Win32 ex-styles + rounded corners + cursor -----------------------

    private void ApplyExStyles()
    {
        var hwnd = WinRT.Interop.WindowNative.GetWindowHandle(this);
        nint ex = GetWindowLongPtr(hwnd, GWL_EXSTYLE);
        ex |= WS_EX_TOOLWINDOW; // no taskbar / Alt-Tab (but stays activatable)
        SetWindowLongPtr(hwnd, GWL_EXSTYLE, ex);
    }

    private void RoundCorners()
    {
        var hwnd = WinRT.Interop.WindowNative.GetWindowHandle(this);
        int pref = DWMWCP_ROUND;
        DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, ref pref, sizeof(int));
    }

    private const int GWL_EXSTYLE = -20;
    private const nint WS_EX_TOOLWINDOW = 0x00000080;
    private const int DWMWA_WINDOW_CORNER_PREFERENCE = 33;
    private const int DWMWCP_ROUND = 2;

    [StructLayout(LayoutKind.Sequential)]
    private struct POINT { public int X; public int Y; }

    [DllImport("user32.dll")]
    private static extern bool GetCursorPos(out POINT lpPoint);

    [DllImport("user32.dll")]
    private static extern bool SetForegroundWindow(nint hWnd);

    [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW", SetLastError = true)]
    private static extern nint GetWindowLongPtr(nint hWnd, int nIndex);

    [DllImport("user32.dll", EntryPoint = "SetWindowLongPtrW", SetLastError = true)]
    private static extern nint SetWindowLongPtr(nint hWnd, int nIndex, nint dwNewLong);

    [DllImport("dwmapi.dll", SetLastError = true)]
    private static extern int DwmSetWindowAttribute(nint hwnd, int attribute, ref int pvAttribute, int cbAttribute);
}
