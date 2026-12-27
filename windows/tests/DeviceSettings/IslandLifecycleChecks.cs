using NTPods.WinUI.Popup;

internal static class IslandLifecycleChecks
{
    public static void Run(Action<bool, string> check)
    {
        foreach (bool animate in new[] { true, false })
        {
            var motion = new IslandMotion();
            check(!motion.AcceptsUpdate(0), "A hidden island cannot accept battery or action updates.");
            motion.Show(0, animate);
            motion.Advance(320);
            motion.Pin(true, 400);
            motion.Show(600, animate, pinned: true);
            motion.Advance(5_000);
            check(motion.Pinned && motion.AcceptsUpdate(5_000),
                "Showing batteries during a connection must keep the request open.");

            motion.Pin(false, 5_000);
            check(motion.AcceptsUpdate(8_999) && !motion.AcceptsUpdate(9_000) && motion.Visible,
                "The result accepts updates for four seconds even if the dismissal tick is late.");
            motion.Advance(9_001);
            check(!motion.AcceptsUpdate(9_001),
                "Updates stay blocked during dismissal and after an immediate hide.");

            motion.Show(9_010, animate, pinned: true);
            motion.Show(9_020, animate);
            motion.Advance(9_400);
            check(!motion.Pinned && motion.AcceptsUpdate(9_400),
                "A replacement notice clears the previous request's hold.");
        }
    }
}
