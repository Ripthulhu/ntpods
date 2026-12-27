using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Tray;

internal sealed class TrayPresentation(Snapshot source, ulong? receivedAtMs = null)
{
    // The tray and Island share one projection so reopening either keeps the original observation times.
    public Snapshot Device { get; } = SelectedDevicePresentation.Project(source,
        receivedAtMs ?? (ulong)DateTimeOffset.UtcNow.ToUnixTimeMilliseconds());
    public Snapshot? Native { get; } = DongleHealthPresentation.UsesDongle(source) ? null : source;
    public string PreferenceDeviceId => Device.PreferenceDeviceId;
    public string Name => DeviceModels.DisplayName(Device, "NTPods");
    public byte? NoiseMode => Native is { Connected: true, LinkStale: false, AncUnconfirmed: false }
        ? Native.Anc : null;
    public byte? Badge => BatteryPresentation.DisplayedEarbudReading(Device);

    public (string Status, string Readings) BatteryText(string separator)
    {
        bool live = BatteryPresentation.HasCurrentReading(Device);
        string statusKey = BatteryPresentation.StatusKey(Device);
        string status = Localize.Get(statusKey);
        if (!live && BatteryPresentation.HasData(Device)) status += " · " + Localize.Get("Battery.LastKnown");
        else if (BatteryPresentation.IsCharging(Device) && statusKey != "Battery.NearbyCharging")
            status += " · " + Localize.Get("Battery_Charging");
        var parts = new List<string>();
        foreach (var (part, label) in new[] { (BatteryPart.Left, Localize.Get("Battery_LeftShort")),
            (BatteryPart.Right, Localize.Get("Battery_RightShort")), (BatteryPart.Headphone, ""), (BatteryPart.Case, Localize.Get("Tray_CaseShort")) })
            if (BatteryPresentation.ReadingText(Device, part, label) is { Length: > 0 } text) parts.Add(text);
        return (status, string.Join(separator, parts));
    }

    public string Tooltip()
    {
        var (status, readings) = BatteryText("  ");
        string name = Name;
        string tip = name == "NTPods" ? status : $"{status}\n{Clip(name, 40)}";
        if (readings.Length > 0) tip += "\n" + readings;
        if (NoiseMode is byte anc && AncName(anc) is string mode)
            tip += " · " + mode;
        return Clip(tip, 127);
    }

    /// The localized noise-control mode name for anc 1..4, or null if unknown.
    private static string? AncName(byte anc) => anc switch
    {
        1 => Localize.Get("Anc_Off"),
        2 => Localize.Get("Anc_NoiseCancellation"),
        3 => Localize.Get("Anc_Transparency"),
        4 => Localize.Get("Anc_Adaptive"),
        _ => null,
    };

    private static string Clip(string value, int limit)
    {
        if (value.Length <= limit) return value;
        int length = limit - 1;
        if (char.IsHighSurrogate(value[length - 1])) length--;
        return value[..length] + "…";
    }
}
