using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;

internal static class HeartRateLeaseChecks
{
    public static void Run(Action<bool, string> check)
    {
        List<(HeartRateCmd Cmd, ulong Epoch, CancellationToken Pending)> sent = [];
        bool writable = true;
        var lease = new HeartRateLease((cmd, epoch, pending) =>
        {
            sent.Add((cmd, epoch, pending));
            return writable;
        });
        var d = new DongleState
        {
            Present = true, Selected = true, Connected = true, ControlsReady = true, Serial = "BOARD",
            Session = 1, Generation = 2, PairToken = 3, PairedDeviceId = "010203040506",
            Health = new() { Model = "A3064", Firmware = "9A348" }
        };
        var s = new Snapshot { SessionEpoch = 4, Dongle = d, HeartRateEnabled = true, HeartRate = 99 };
        lease.Update(s, true);
        check(!lease.Supported && !lease.CanStart && lease.Bpm is null, "Legacy snapshot data cannot imply USB support.");
        d.Health.HeartRateSupported = true;
        d.Health.Model = "unknown";
        lease.Update(s, true);
        check(!lease.Supported, "A probe cannot grant heart rate to an unknown model.");
        d.Health.Model = "A3064";
        d.Health.Firmware = "8B12";
        lease.Update(s, true);
        check(!lease.Supported, "Only verified firmware is eligible.");
        d.Health.Firmware = "9A348";
        lease.Update(s, false);
        lease.Start(0);
        lease.Update(s, true);
        lease.Tick(800);
        check(lease.CanStart && sent.Count == 0, "Opening, loading and focusing must never start monitoring.");
        lease.Start(1000);
        var start = sent.Single();
        check(start.Cmd is { Action: "start", Session: 1, Generation: 2, PairToken: 3, RequestId: > 0 } &&
            start.Epoch == 4 && lease.Bpm is null, "Start must name exactly one USB pair and pipe.");
        var ack = new DaemonEvent.HeartRate(1, 2, 3, start.Cmd.RequestId, true, null, 0, 10010);
        lease.Receive(ack, 1010, 10010);
        lease.Tick(1809);
        check(lease.Running && sent.Count == 1, "Early renew.");
        lease.Tick(1810);
        check(sent.Count == 2 && sent[1].Cmd.Action == "renew" && sent[1].Cmd.RequestId == start.Cmd.RequestId,
            "Renew the same request after 800 ms.");
        var sample = ack with { AsOfMs = 10820, AgeMs = 2200, Bpm = 72 };
        lease.Receive(sample with { PairToken = 44 }, 1870, 10870);
        lease.Receive(sample with { RequestId = 0 }, 1870, 10870);
        check(lease.Bpm is null, "Ignore replies for other pairs and requests.");
        lease.Receive(sample, 1870, 10870);
        lease.Receive(sample with { Bpm = 99 }, 1870, 10870);
        lease.Tick(2119);
        check(lease.Bpm == 72 && lease.NextTick == 2120, "Duplicate or delayed delivery cannot extend freshness.");
        lease.Tick(2120);
        check(lease.Running && lease.Bpm is null, "The reading must expire exactly at 2500 ms.");
        lease.Tick(2620);
        lease.Receive(sample with { AsOfMs = 11630, AgeMs = 10 }, 2630, 11630);
        lease.Update(s, false);
        check(lease.Bpm is null && !lease.Running && start.Pending.IsCancellationRequested &&
            sent[^1].Cmd.Action == "stop" && !sent[^1].Pending.IsCancellationRequested,
            "Leaving must discard queued commands and readings but send stop.");
        lease.Update(s, true);
        lease.Receive(sample, 2640, 11640);
        check(!lease.Running && lease.Bpm is null, "Returning or receiving a late sample cannot restart.");
        lease.Start(3000);
        check(sent[^1].Cmd.RequestId != start.Cmd.RequestId, "A fresh opt-in needs a new request.");
        d.PairToken++;
        lease.Update(s, true);
        check(!lease.Running && sent[^1].Cmd is { Action: "stop", PairToken: 3 }, "Stop only the previous pair.");
        lease.Start(3100);
        s.SessionEpoch++;
        lease.Update(s, true);
        check(!lease.Running && sent[^1].Epoch == 4, "Never route an old request to a new pipe.");
        lease.Start(3200);
        d.MicrophoneActive = true;
        lease.Update(s, true);
        check(!lease.Running && lease.Busy && !lease.CanStart, "A microphone conflict ends monitoring.");
        d.MicrophoneActive = false;
        d.Health.Audio = new() { Input = 2 };
        lease.Update(s, true);
        check(!lease.CanStart, "A phone takeover must block monitoring.");
        d.Health.Audio = null;
        lease.Update(s, true, tracking: true);
        check(!lease.CanStart && lease.Tracking, "The active spatial renderer keeps its motion lease.");
        lease.Update(s, true);
        lease.Start(3300);
        lease.Tick(5800);
        check(!lease.Running && lease.Failed, "An unacknowledged start must time out without renewal.");
        lease.Start(5900);
        lease.Receive(ack with { PairToken = 4, RequestId = sent[^1].Cmd.RequestId, Active = false }, 5901, 10010);
        check(!lease.Running && lease.Failed, "A refusal ends the request.");
        writable = false;
        lease.Start(6000);
        check(!lease.Running && lease.Failed, "A failed send must not leave the switch on.");
        writable = true;
        lease.Start(6100);
        d.Connected = false;
        lease.Update(s, true);
        check(!lease.Running && !lease.Supported, "Disconnect retires the request and its navigation row.");
    }
}
