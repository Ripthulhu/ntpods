using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;

namespace NTPods.WinUI.Controls;

// Keep the gauge in the XAML vector layer at each monitor's rasterization scale.
public sealed partial class BatteryRing : UserControl
{
    public static readonly DependencyProperty TrackProperty =
        DependencyProperty.Register(nameof(Track), typeof(Brush), typeof(BatteryRing), new PropertyMetadata(null));

    public Brush? Track
    {
        get => (Brush?)GetValue(TrackProperty);
        set => SetValue(TrackProperty, value);
    }

    public BatteryRing() => InitializeComponent();

    private double _value;
    public double Value
    {
        get => _value;
        set
        {
            double level = Math.Clamp(value, 0, 100);
            if (level == _value) return;
            _value = level;
            FillArc.Visibility = level > 0 ? Visibility.Visible : Visibility.Collapsed;
            // A single arc whose endpoints coincide disappears at 100%.
            double angle = level * Math.Tau / 100;
            var end = new Point(14 + 12.75 * Math.Sin(angle), 14 - 12.75 * Math.Cos(angle));
            FirstHalf.Point = level < 50 ? end : new Point(14, 26.75);
            SecondHalf.Point = end;
        }
    }
}
