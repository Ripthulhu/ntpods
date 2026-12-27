using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;

internal static class CompanionSetupChecks
{
    public static void Run(Action<bool, string> check)
    {
        const string first = "001122334455", second = "aabbccddeeff";
        var saved = new CompanionStatus { Linked = true, DeviceId = first, PeerAddress = "12:34:56:78:9A:BC" };
        var controls = new CompanionSetupControls();
        controls.Apply(saved);
        check(!controls.Visible && controls.BeginForget(1) is null,
            "An offline status cannot authorize a future unlink.");
        controls.SetSession(3, true);
        check(!controls.Visible && !controls.CanForget, "Wait for the current session's saved link.");
        controls.Apply(new());
        check(!controls.Visible && controls.BeginForget(1) is null, "Hide phone settings when no link exists.");

        controls.Apply(saved);
        check(controls.Visible && controls.CanForget && controls.BeginForget(0) is null,
            "A saved link can be forgotten without a selected audio route using a nonzero request.");
        check(controls.BeginForget(ulong.MaxValue)?.RequestId == ulong.MaxValue && controls.Busy &&
            controls.BeginForget(2) is null, "Allow one unlink request at a time.");
        controls.Apply(saved);
        check(!controls.Complete(Result(ulong.MaxValue, true), 2) &&
            !controls.Complete(Result(1, true), 3) &&
            !controls.Complete(new("companion_link", ulong.MaxValue, true, ""), 3) && controls.Busy,
            "Ignore old sessions, different request IDs and unrelated results.");
        check(controls.Complete(Result(ulong.MaxValue, false), 3) && controls.Failed && controls.CanForget,
            "An unlink failure leaves the approval available for explicit retry.");
        var failed = new CompanionStatus { Linked = true, Phase = "forget_failed" };
        controls.Apply(failed);
        check(controls.Visible && controls.Failed && controls.CanForget,
            "The status refresh after a failed unlink must keep the retry visible.");
        controls.SetSession(4, true);
        controls.Apply(failed);
        controls.Update(new Snapshot { DeviceId = first });
        check(controls.Visible && controls.Failed && controls.CanForget,
            "A new session and route must still show the unfinished removal.");
        var actions = new CompanionControls();
        actions.SetSession(4, true);
        actions.Update(new Snapshot { DeviceId = first });
        actions.Apply(failed);
        check(!actions.Visible && !actions.CanSwitch,
            "An unfinished removal only offers a retry in App Settings.");
        check(controls.BeginForget(3) is not null && !controls.Failed &&
            controls.Complete(Result(3, true), 4) && controls.Visible && !controls.CanForget,
            "Refresh authoritative status after a successful unlink result.");
        controls.Apply(new());
        check(!controls.Visible && !controls.Busy && !controls.CanForget,
            "Once the daemon reports no link, hide phone settings.");

        var route = new Snapshot { DeviceId = first };
        controls.Update(route);
        controls.Apply(saved);
        controls.BeginForget(4);
        route.DeviceId = second;
        controls.Update(route);
        check(controls.CanForget && !controls.Complete(Result(4, true), 4),
            "Switching pairs retires a delayed result but preserves access to the saved approval.");
        route.Dongle.Ambiguous = true;
        controls.Update(route);
        check(controls.BeginForget(5) is not null, "An ambiguous route cannot trap a saved link.");
        controls.SendFailed();
        check(controls.Failed && controls.CanForget && !controls.Complete(Result(5, true), 4),
            "A send failure or timeout allows retry and discards late results.");
        controls.BeginForget(6);
        controls.SetSession(5, true);
        check(!controls.Visible && !controls.Busy && !controls.Complete(Result(6, true), 4),
            "A replacement session needs fresh approval status.");
        controls.Apply(saved);
        controls.BeginForget(7);
        controls.SetSession(5, false);
        check(!controls.Visible && !controls.CanForget && !controls.Complete(Result(7, true), 5),
            "Connection loss retires pending requests and cached approvals.");
    }

    private static DaemonEvent.CommandResult Result(ulong request, bool ok) => new("companion_forget", request, ok, "");
}
