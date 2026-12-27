using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Popup;

internal static class IslandBatteryPresentation
{
    private const ulong CaseGraceMs = 90_000;

    public static bool IsCurrentForDisplay(Snapshot snapshot, BatteryPart part, DateTimeOffset utcNow) =>
        BatteryPresentation.CurrentForDisplay(snapshot, part) ||
        part == BatteryPart.Case && CaseGraceExpiresAt(snapshot, utcNow).HasValue;

    public static DateTimeOffset? CaseGraceExpiresAt(Snapshot snapshot, DateTimeOffset utcNow)
    {
        // The case may go silent while the buds remain available; its charging state stays strict.
        if (string.IsNullOrEmpty(snapshot.DeviceId) || snapshot.BatterySource is not ("aap" or "ble" or "ble_case") ||
            !BatteryPresentation.HasCurrentReading(snapshot) || BatteryPresentation.Reading(snapshot, BatteryPart.Case) is null ||
            snapshot.BatteryFreshness?.Case is not { Present: false, TimestampMs: > 0 } observation)
            return null;
        ulong stamp = observation.TimestampMs.Value;
        long now = utcNow.ToUnixTimeMilliseconds();
        if (now < 0 || stamp > (ulong)now || (ulong)now - stamp >= CaseGraceMs ||
            stamp > 253_402_300_799_999UL - CaseGraceMs)
            return null;
        return DateTimeOffset.FromUnixTimeMilliseconds((long)(stamp + CaseGraceMs));
    }

    public static string FreshnessText(Snapshot snapshot, BatteryPart part, DateTimeOffset utcNow) =>
        IsCurrentForDisplay(snapshot, part, utcNow)
            ? snapshot.Connected ? "" : Localize.Get("Battery.LiveHelp")
            : BatteryPresentation.FreshnessText(snapshot, part);

    public static string AgeText(Snapshot s, BatteryPart part, DateTimeOffset now)
    {
        if (IsCurrentForDisplay(s, part, now) || BatteryPresentation.Reading(s, part) is null) return "";
        if (BatteryPresentation.LastSeen(s, part) is not { } seen || seen <= DateTimeOffset.UnixEpoch || seen > now)
            return Localize.Get("Battery.LastKnown");
        var age = now - seen;
        if (age.Days > 0) return Localize.Get("Battery.AgeDays", age.Days);
        if (age.Hours > 0) return Localize.Get("Battery.AgeHours", age.Hours);
        if (age.Minutes > 0) return Localize.Get("Battery.AgeMinutes", age.Minutes);
        return Localize.Get("Battery.AgeRecent");
    }

    public static string SharedFreshnessText(Snapshot snapshot, bool headphone, DateTimeOffset utcNow)
    {
        BatteryPart[] parts = headphone ? [BatteryPart.Headphone] : [BatteryPart.Left, BatteryPart.Right, BatteryPart.Case];
        var known = parts.Where(part => BatteryPresentation.Reading(snapshot, part).HasValue).ToArray();
        if (known.Length == 0 || known.Any(part => IsCurrentForDisplay(snapshot, part, utcNow))) return "";
        var labels = known.Select(part => BatteryPresentation.LastSeen(snapshot, part) is { } seen &&
            seen > DateTimeOffset.UnixEpoch && seen <= utcNow ? FreshnessText(snapshot, part, utcNow)
            : Localize.Get("Battery.LastKnown")).Distinct().ToArray();
        return labels.Length == 1 ? labels[0] : "";
    }
}
