using System.Runtime.InteropServices;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Windows.Graphics;

namespace NTPods.WinUI.Services;

internal static class WindowDisplay
{
    // The HWND has its destination DPI before the XAML tree has loaded.
    public static double Scale(Window window) =>
        Math.Max(1, GetDpiForWindow(WinRT.Interop.WindowNative.GetWindowHandle(window)) / 96.0);

    [DllImport("user32.dll")]
    private static extern uint GetDpiForWindow(nint hwnd);

    public static RectInt32 WorkArea(DisplayArea display)
    {
        // WorkArea is relative to the monitor. AppWindow and GetCursorPos use desktop coordinates.
        var monitor = display.OuterBounds;
        var work = display.WorkArea;
        return new RectInt32(monitor.X + work.X, monitor.Y + work.Y, work.Width, work.Height);
    }

    public static void Place(AppWindow window, int x, int y, int width, int height)
    {
        var position = window.Position;
        var size = window.Size;
        if (position.X != x || position.Y != y || size.Width != width || size.Height != height)
            window.MoveAndResize(new RectInt32(x, y, width, height));
    }

    public static void Observe(Window window, FrameworkElement view, Action refresh)
    {
        var queue = window.DispatcherQueue;
        var displays = DisplayArea.CreateWatcher();
        XamlRoot? root = null;
        double scale = 0;
        void Schedule() => queue.TryEnqueue(() => { if (root is not null) refresh(); });
        void OnRootChanged(XamlRoot sender, XamlRootChangedEventArgs args)
        {
            // A resize also fires Changed. Only a new rasterization scale needs another measure.
            if (scale == sender.RasterizationScale) return;
            scale = sender.RasterizationScale;
            Schedule();
        }

        view.Loaded += (_, _) =>
        {
            if (root is null)
            {
                root = view.XamlRoot;
                scale = root.RasterizationScale;
                root.Changed += OnRootChanged;
            }
            refresh();
        };
        // A primary-display switch or taskbar move can leave the DPI unchanged.
        void OnDisplayChanged(DisplayAreaWatcher sender, DisplayArea display) => Schedule();
        void OnDisplayAdded(DisplayAreaWatcher sender, DisplayArea display)
        {
            if (sender.Status == DisplayAreaWatcherStatus.EnumerationCompleted) Schedule();
        }
        displays.Updated += OnDisplayChanged;
        displays.Removed += OnDisplayChanged;
        displays.Added += OnDisplayAdded;
        displays.Start();
        window.Closed += (_, _) =>
        {
            if (root is not null) root.Changed -= OnRootChanged;
            root = null;
            displays.Updated -= OnDisplayChanged;
            displays.Removed -= OnDisplayChanged;
            displays.Added -= OnDisplayAdded;
            if (displays.Status is DisplayAreaWatcherStatus.Started or DisplayAreaWatcherStatus.EnumerationCompleted)
                displays.Stop();
        };
    }
}
