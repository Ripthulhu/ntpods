using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Text;
using System.IO;
using System.Runtime.InteropServices;
using System.Windows.Input;
using H.NotifyIcon;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Popup;
using NTPods.WinUI.Services;
using Microsoft.UI.Xaml.Media.Imaging;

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

    // Keep the base icon; release each generated badge's HICON when replacing it.
    private readonly Icon? _baseIcon;
    private Icon? _generatedIcon;
    private IntPtr _generatedHandle;
    private bool _badgeInitialized;
    private byte? _badgeLevel;
    private bool _badgeLight;

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool DestroyIcon(IntPtr hIcon);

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
            IconSource = new BitmapImage(new Uri("ms-appx:///Assets/tray.ico")),
            // Leave single-click unbound so it does not consume double-click.
            DoubleClickCommand = new RelayCommand(onOpen),
        };

        try
        {
            var path = Path.Combine(AppContext.BaseDirectory, "Assets", "tray.ico");
            _baseIcon = File.Exists(path) ? new Icon(path) : (Icon)SystemIcons.Application.Clone();
        }
        catch { _baseIcon = (Icon)SystemIcons.Application.Clone(); }
    }

    // The tray icon is outside the visual tree, so it must be created explicitly.
    public void Show() => _icon.ForceCreate();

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
        if (_badgeInitialized && _badgeLevel == level && _badgeLight == light) return;
        if (level is not byte v)
        {
            if (_baseIcon is not null && SetIcon(_baseIcon, IntPtr.Zero)) RememberBadge(null, light);
            return;
        }

        try
        {
            var (icon, handle) = RenderNumberIcon(v.ToString(), light);
            if (SetIcon(icon, handle)) RememberBadge(level, light);
        }
        catch
        {
            _badgeInitialized = false;
            if (_baseIcon is not null) SetIcon(_baseIcon, IntPtr.Zero);
        }
    }

    private void RememberBadge(byte? level, bool light)
    {
        _badgeInitialized = true;
        _badgeLevel = level;
        _badgeLight = light;
    }

    /// Assign a new tray icon and release the previously generated one (never the
    /// persistent base icon, which is passed with a zero handle).
    private bool SetIcon(Icon icon, IntPtr generatedHandle)
    {
        try { _icon.Icon = icon; }
        catch
        {
            if (generatedHandle != IntPtr.Zero) { icon.Dispose(); DestroyIcon(generatedHandle); }
            return false;
        }

        _generatedIcon?.Dispose();
        if (_generatedHandle != IntPtr.Zero) DestroyIcon(_generatedHandle);

        _generatedIcon = generatedHandle == IntPtr.Zero ? null : icon;
        _generatedHandle = generatedHandle;
        return true;
    }

    /// Render at 64px for tray downscaling; the caller owns the Icon and its HICON.
    private static (Icon icon, IntPtr handle) RenderNumberIcon(string text, bool lightTaskbar)
    {
        const int size = 64;
        using var bmp = new Bitmap(size, size);
        using (var g = Graphics.FromImage(bmp))
        {
            g.SmoothingMode = SmoothingMode.AntiAlias;
            g.TextRenderingHint = TextRenderingHint.AntiAliasGridFit;
            g.Clear(Color.Transparent);

            using var brush = new SolidBrush(lightTaskbar ? Color.FromArgb(255, 32, 32, 32) : Color.White);
            using var fmt = new StringFormat
            {
                Alignment = StringAlignment.Center,
                LineAlignment = StringAlignment.Center,
            };

            float emSize = 64f;
            while (emSize > 12f)
            {
                using var probe = new Font("Segoe UI", emSize, FontStyle.Bold, GraphicsUnit.Pixel);
                var m = g.MeasureString(text, probe);
                if (m.Width <= size * 1.0f && m.Height <= size) break;
                emSize -= 2f;
            }
            using var font = new Font("Segoe UI", emSize, FontStyle.Bold, GraphicsUnit.Pixel);
            g.DrawString(text, font, brush, new RectangleF(0, 0, size, size), fmt);
        }

        var handle = bmp.GetHicon();
        return (Icon.FromHandle(handle), handle);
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
        _icon.Dispose();
        _generatedIcon?.Dispose();
        if (_generatedHandle != IntPtr.Zero) DestroyIcon(_generatedHandle);
        _baseIcon?.Dispose();
    }

    private sealed class RelayCommand(Action execute) : ICommand
    {
        public event EventHandler? CanExecuteChanged { add { } remove { } }
        public bool CanExecute(object? parameter) => true;
        public void Execute(object? parameter) => execute();
    }
}
