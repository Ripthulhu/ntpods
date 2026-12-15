using System.Drawing;
using System.Drawing.Drawing2D;
using System.Globalization;
using System.Runtime.InteropServices;

namespace NTPods.WinUI.Tray;

internal static class TrayIconRenderer
{
    public static Icon Logo(string path, int pixels)
    {
        int source = TrayIconLayout.SourcePixels(pixels);
        if (source == pixels) return Load(path, pixels);

        using var icon = Load(path, source);
        using var image = icon.ToBitmap();
        using var bitmap = new Bitmap(pixels, pixels);
        using (var graphics = Graphics.FromImage(bitmap))
        {
            graphics.InterpolationMode = InterpolationMode.HighQualityBicubic;
            graphics.PixelOffsetMode = PixelOffsetMode.Half;
            graphics.DrawImage(image, 0, 0, pixels, pixels);
        }
        return ToIcon(bitmap);
    }

    private static Icon Load(string path, int size) =>
        Icon.ExtractIcon(path, 0, size) ?? throw new InvalidOperationException("Missing application icon.");

    public static Icon Badge(byte level, bool light, int pixels)
    {
        using var bitmap = new Bitmap(pixels, pixels);
        using (var graphics = Graphics.FromImage(bitmap))
        {
            using var font = new FontFamily("Segoe UI");
            using var glyphs = new GraphicsPath();
            glyphs.AddString(level.ToString(CultureInfo.InvariantCulture), font, (int)FontStyle.Bold,
                100, PointF.Empty, null);
            var (scale, x, y) = TrayIconLayout.Fit(pixels, glyphs.GetBounds());
            using var transform = new Matrix(scale, 0, 0, scale, x, y);
            glyphs.Transform(transform);
            graphics.SmoothingMode = SmoothingMode.AntiAlias;
            graphics.PixelOffsetMode = PixelOffsetMode.Half;
            using var ink = new SolidBrush(light ? Color.FromArgb(32, 32, 32) : Color.White);
            graphics.FillPath(ink, glyphs);
        }
        return ToIcon(bitmap);
    }

    private static Icon ToIcon(Bitmap bitmap)
    {
        // FromHandle borrows the HICON. A clone has the same lifetime as a file-backed Icon.
        nint handle = bitmap.GetHicon();
        try
        {
            using var borrowed = Icon.FromHandle(handle);
            return (Icon)borrowed.Clone();
        }
        finally { DestroyIcon(handle); }
    }

    [DllImport("user32.dll")]
    private static extern bool DestroyIcon(nint icon);
}
