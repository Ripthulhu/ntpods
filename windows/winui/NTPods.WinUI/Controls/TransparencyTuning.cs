using NTPods.WinUI.Ipc;

namespace NTPods.WinUI.Controls;

internal static class TransparencyTuning
{
    public static float Amplification(TransparencySettings value) => Math.Min(value.LeftAmplification, value.RightAmplification);
    public static float Balance(TransparencySettings value) => value.RightAmplification - value.LeftAmplification;
    public static bool CanEditCombined(TransparencySettings value, bool dongle = false) => value.IsValid &&
        (dongle || Amplification(value) is >= -1 and <= 1 && Balance(value) is >= -1 and <= 1);

    // Balance raises just one ear. Limit the edited value before deriving
    // either ear's gain so the other slider keeps its selected value.
    public static float AmplificationLimit(TransparencySettings value) => 2 - Math.Abs(Balance(value));
    public static float BalanceLimit(TransparencySettings value) => 2 - Amplification(value);

    public static TransparencySettings WithAmplification(TransparencySettings value, float amplification, bool dongle = false)
    {
        if (!CanEditCombined(value, dongle) || !float.IsFinite(amplification) ||
            dongle && (amplification < -1 || amplification + Math.Abs(Balance(value)) > 2)) return value;
        return WithGains(value, dongle ? amplification : Math.Clamp(amplification, -1, 1), Balance(value));
    }

    public static TransparencySettings WithBalance(TransparencySettings value, float balance, bool dongle = false)
    {
        if (!CanEditCombined(value, dongle) || !float.IsFinite(balance) ||
            dongle && Amplification(value) + Math.Abs(balance) > 2) return value;
        return WithGains(value, Amplification(value), dongle ? balance : Math.Clamp(balance, -1, 1));
    }

    // PersonalAudio v4: balance raises one ear above the shared base amplification.
    private static TransparencySettings WithGains(TransparencySettings value, float amplification, float balance) => value with
    {
        LeftAmplification = Math.Clamp(amplification - Math.Min(balance, 0), -1, 2),
        RightAmplification = Math.Clamp(amplification + Math.Max(balance, 0), -1, 2)
    };
}
