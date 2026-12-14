using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;

internal static class ReceiverHistoryChecks
{
    internal static void Run(Action<bool, string> check)
    {
        var board = new DongleState
        {
            Session = 1, Generation = 3, PairToken = 7, Capabilities = 16,
            Present = true, Selected = true, Connected = true, ControlsReady = true,
            Health = new() { Audio = new DongleAudioState() }
        };
        var h = new ReceiverHistory();
        check(h.Observe(board) && h.Matches(board) && ReceiverHistory.Idle(board), "Idle report target.");
        board.UsbPlayback = true;
        check(!ReceiverHistory.Idle(board), "USB playback blocks report collection.");
        board.UsbPlayback = false;
        board.MicrophoneActive = true;
        check(!ReceiverHistory.Idle(board), "Microphone blocks report collection.");
        board.MicrophoneActive = false;
        board.PhoneConnected = true;
        check(!ReceiverHistory.Idle(board), "Relay blocks report collection.");
        board.PhoneConnected = false;

        var row = new DongleReportRow { Event = 0x110001, Fields = new() };
        var report = new DongleReport { Rows = [row], Skipped = 0, CompletionUnconfirmed = true };
        check(ReceiverHistory.Kind(row) == "Audio", "Unqualified timing words remain raw.");
        for (int i = 0; i < 5; i++) row.Fields[$"overwait_{i}"] = 0;
        check(ReceiverHistory.Kind(row) == "Timing" && ReceiverHistory.Values(row)[5] == "0 · 0 · 0 · 0 · 0",
            "A real empty timing histogram differs from missing data.");
        h.Add(report, true);
        h.Add(report, false);
        check(h.Entries.Count == 2 && !h.Entries[0].Imported, "Keep live and imported sources separate.");
        check(h.Entries[0].Unconfirmed && !h.Entries[1].Unconfirmed, "Only live reads need a confirmation warning.");
        board.Generation++;
        check(h.Observe(board) && h.Entries.Single().Imported, "A new connection cannot inherit a live reading.");
        h.Add(report, false);
        board.PairToken++;
        check(h.Observe(board) && h.Entries.Single().Imported, "Retire live readings when the selected pair changes.");
        for (int i = 0; i < 100; i++) h.Add(report, false);
        check(h.Entries.Count == 64, "Bound history while streaming other settings.");
        h.Clear();
        check(h.Entries.Count == 0, "Clear removes every displayed row.");

        var revision = h.Revision;
        check(h.Current(revision, board, 0, true, live: true), "Accept an active read.");
        board.Selected = false;
        check(!h.Current(revision, board, 0, true, live: true), "Reject a deselection before the next render.");
        board.Selected = true;
        board.PairToken++;
        h.Observe(board);
        board.PairToken--;
        h.Observe(board);
        check(!h.Current(revision, board, 0, true, live: true) && !h.Current(revision, board, 0, true, live: false),
            "Switching away and back invalidates both a pending live read and a pending file picker.");
        revision = h.Revision;
        h.Clear();
        check(!h.Current(revision, board, 0, true, live: true), "Cleared history cannot be repopulated by a late read.");
        h.Add(report, false);
        revision = h.Revision;
        check(!h.Current(revision, board, 1, true, live: true) && h.Observe(board, 1) && h.Entries.Count == 0,
            "A new daemon session cannot reuse an old reading even if dongle counters repeat.");
        h.Add(report, false);
        board.Serial = "replacement";
        check(h.Observe(board, 1) && h.Entries.Count == 0, "A new dongle retires live readings.");
        h.Add(report, true);
        revision = h.Revision;
        check(!h.Current(revision, board, 1, false, live: false) && h.Observe(board, 1, false) && h.Entries.Count == 0,
            "Disabling diagnostics retires imports as well as live readings.");
        h.Observe(board, 1, true);
        check(!h.Current(revision, board, 1, true, live: false), "Re-enabling cannot revive a file read.");
        board.Connected = false;
        h.Observe(board, 1);
        check(h.Current(h.Revision, board, 1, true, live: false) && !h.Current(h.Revision, board, 1, true, live: true),
            "A saved report can still be opened offline without accepting stale live readings.");

        var charge = new DongleReportRow { Event = 0xf0001, Fields = new() {
            ["start_soc"] = 5, ["end_soc"] = 94, ["l_valid"] = 0, ["l_start_soc"] = 5, ["l_end_soc"] = 90,
            ["r_valid"] = 1, ["r_start_soc"] = 2, ["r_end_soc"] = 101 } };
        check(ReceiverHistory.Values(charge) is ["5% → 94%", _, "—", "—", _],
            "A valid case must not make unavailable or invalid bud percentages visible.");
        Console.WriteLine("Receiver history, report ownership and availability checks passed.");
    }
}
