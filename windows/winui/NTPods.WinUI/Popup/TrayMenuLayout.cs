using NTPods.WinUI.Services;

namespace NTPods.WinUI.Popup;

internal static class TrayMenuLayout
{
    public static (int X, int Y, int Width, int Height) Fit(
        int anchorX, int anchorY, int width, int height, int workX, int workY, int workWidth, int workHeight)
    {
        height = Math.Clamp(height, 1, Math.Max(1, workHeight));
        return WindowSizing.Fit(anchorX, anchorY - height, width, height, workX, workY, workWidth, workHeight);
    }
}
