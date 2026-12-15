namespace NTPods.WinUI.Services;

internal static class WindowSizing
{
    public static (int X, int Y, int Width, int Height) Fit(int x, int y, int width, int height,
        int workX, int workY, int workWidth, int workHeight)
    {
        width = Math.Clamp(width, 1, Math.Max(1, workWidth));
        height = Math.Clamp(height, 1, Math.Max(1, workHeight));
        return (Math.Clamp(x, workX, workX + Math.Max(0, workWidth - width)),
            Math.Clamp(y, workY, workY + Math.Max(0, workHeight - height)), width, height);
    }

    public static (int X, int Inset, int Width, double WidthDip) Popup(double scale, int maxWidthDip,
        int workX, int workWidth)
    {
        int inset = (int)Math.Round(16 * scale);
        int width = Math.Min((int)Math.Ceiling(maxWidthDip * scale), Math.Max(1, workWidth - 2 * inset));
        return (workX + (workWidth - width) / 2, inset, width, Math.Min(maxWidthDip, width / scale));
    }

    public static (int Width, int Height) Minimum(double scale, int frameWidth, int frameHeight,
        int workWidth, int workHeight)
    {
        if (!double.IsFinite(scale) || scale <= 0) scale = 1;
        return (Math.Min(workWidth, (int)Math.Ceiling(420 * scale) + Math.Max(0, frameWidth)),
            Math.Min(workHeight, (int)Math.Ceiling(540 * scale) + Math.Max(0, frameHeight)));
    }
}
