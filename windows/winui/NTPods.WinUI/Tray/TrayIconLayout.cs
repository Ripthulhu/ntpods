namespace NTPods.WinUI.Tray;

internal static class TrayIconLayout
{
    // System.Drawing.Icon picks the smaller frame on ties, including 16 px for a 20 px tray.
    public static int SourcePixels(int pixels) => pixels switch
    {
        <= 16 => 16,
        <= 24 => 24,
        <= 32 => 32,
        <= 48 => 48,
        <= 64 => 64,
        <= 128 => 128,
        _ => 256,
    };

    public static (float Scale, float X, float Y) Fit(int pixels, System.Drawing.RectangleF ink)
    {
        float scale = Math.Min((pixels - 1f) / ink.Width, pixels * 0.8f / ink.Height);
        return (scale, (pixels - ink.Width * scale) / 2 - ink.Left * scale,
            (pixels - ink.Height * scale) / 2 - ink.Top * scale);
    }
}
