using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;

internal static class HeadTrackingChecks
{
    public static void Run(Action<bool, string> check)
    {
        var state = new HeadTrackingLiveState();
        var connected = new Snapshot { Connected = true, HeadTrackingEnabled = true, HeadTrackingState = "streaming" };
        check(!state.Add(new(1_000, 50, -50), 1_000), "Unrequested movement must not enter the chart.");
        state.Update(connected);
        check(state.Add(new(1_000, short.MinValue, short.MaxValue), 1_000), "Signed sensor extremes must remain valid.");
        check(state.Range > 32_768 && state.IsFresh(2_999) && !state.IsFresh(3_000), "Motion scale and freshness must be bounded.");
        check(!state.Add(new(1_000, 1, 2), 1_001) && !state.Add(new(999, 1, 2), 1_001), "Duplicates and reordered events must be ignored.");
        check(!state.Add(new(2_000, 1, 2), 1_001) && !state.Add(new(1_001, 1, 2), 3_001), "Future or delayed motion must not look current.");
        for (ulong i = 1_001; i <= 1_110; ++i) state.Add(new(i, (short)i, (short)-(short)i), i);
        check(state.Samples.Count == 100 && state.Samples[0].TimestampMs == 1_011 && Math.Abs(state.Range - 1_332) < 0.01,
            "The plot must retain only its latest 100 samples and rescale after a peak leaves.");
        connected.HeadTrackingEnabled = false;
        state.Update(connected);
        check(!state.IsFresh(1_111) && !state.Add(new(1_111, 1, 2), 1_111), "Paused history must not accept late movement.");
        connected.HeadTrackingEnabled = true;
        state.Update(connected);
        check(state.Samples.Count == 0, "A new tracking session must begin without the old trace.");
        state.Add(new(2_000, 3, 4), 2_000);
        state.Update(new Snapshot());
        check(state.Samples.Count == 0 && !state.IsFresh(2_000), "Disconnect must clear the previous device's movement.");
        SpatialEdits(check);
        RoomEditDuringFallback(check);
        Calibration(check);
        Console.WriteLine("Head tracking history, freshness and bounded plotting checks passed.");
    }

    private static void SpatialEdits(Action<bool, string> check)
    {
        var edit = new SpatialEditState();
        var s = new Snapshot { DeviceId = "001122334455", Connected = true, Model = "A3063", Firmware = "8A123" };
        edit.Update(s, true, 1, 0);
        edit.Choose("fixed");
        check(!edit.Ready && edit.TakeChoice(0) is null && !edit.EditRoom(3, "ROOM 120"),
            "The original motion graph remains independent of native spatial support.");
        s.Spatial = new();
        edit.Update(s, true, 1, 1);
        check(edit.Ready && edit.Mask == 3 && edit.TakeChoice(1) is null && edit.TakeRoom(1) is null,
            "Opening a stopped spatial endpoint must show its stereo room without sending settings.");
        edit.Choose("fixed");
        check(edit.TakeChoice(2) is { DeviceId: "001122334455", Mode: "fixed", Profile: "default" },
            "Mode changes must carry the selected pair and profile.");
        edit.Choose(profile: "h3");
        edit.Choose(profile: "h20");
        edit.Update(s, true, 1, 3);
        check(edit.Choice is { Mode: "fixed", Profile: "h20" } && edit.TakeChoice(3) is null,
            "A late snapshot cannot overwrite the newest ear profile or send it before mode confirmation.");
        s.Spatial = s.Spatial with { Mode = "fixed" };
        edit.Update(s, true, 1, 4);
        check(edit.TakeChoice(4) is { Mode: "fixed", Profile: "h20" }, "Only the last pending profile is sent.");
        s.Spatial = s.Spatial with { Profile = "h20" };
        edit.Update(s, true, 1, 5);
        check(!edit.Waiting && SpatialEditState.SummaryKey(s) is null,
            "A saved preference alone cannot claim that the renderer is active.");
        check(!edit.EditRoom(0x3f, "ROOM 120") && !edit.EditRoom(3, "ROOM 120 2,0,0,0") &&
            edit.EditRoom(3, "ROOM 120") && edit.TakeRoom(6) is { DeviceId: "001122334455", ChannelMask: 3, Room: "ROOM 120" },
            "A stopped output accepts only valid stereo edits.");
        edit.EditRoom(3, "ROOM 140");
        s.Spatial = s.Spatial with { ChannelMask = 0x60f, Active = true };
        edit.Update(s, true, 1, 7);
        check(!edit.EditingRoom && edit.TakeRoom(7) is null && SpatialEditState.SummaryKey(s) == "Spatial_Fixed",
            "Format changes cancel even the unsent tail of a speaker drag.");
        check(edit.EditRoom(0x60f, "ROOM 100 9,-90,0,-1") && edit.TakeRoom(8) is { ChannelMask: 0x60f },
            "The alternate Windows 5.1 mask must retain its side channels.");
        s.Spatial = s.Spatial with { Room = "ROOM 100 9,-90,0,-1" };
        edit.Update(s, true, 1, 9);
        check(edit.EditRoom(0x60f, "ROOM 100") && edit.TakeRoom(10) is { Room: "" },
            "Reset must remove the saved layout for this mask.");
        check(!edit.Expire(5_009, out _) && edit.Expire(5_010, out bool expiredRoom) && expiredRoom && !edit.Waiting,
            "Missing room acknowledgements must restore the reported layout after a bounded wait.");
        edit.Choose("off");
        edit.TakeChoice(6_000);
        edit.Update(s, true, 2, 6_001);
        check(!edit.Current(1) && !edit.Waiting && edit.Choice?.Mode == "fixed",
            "A new daemon session cannot inherit pending choices.");
        edit.Choose(profile: "h3");
        edit.EditRoom(0x60f, "ROOM 150");
        s.DeviceId = "aabbccddeeff";
        edit.Update(s, true, 2, 6_002);
        check(edit.TakeChoice(6_002) is null && edit.TakeRoom(6_002) is null &&
            edit.EditRoom(0x60f, "ROOM 160") && edit.TakeRoom(6_002) is { DeviceId: "aabbccddeeff", Room: "ROOM 160" },
            "Changing pairs with the same layout drops unsent edits and targets new edits at the new pair.");
        edit.Choose(profile: "h3");
        check(edit.TakeChoice(6_002)?.Profile == "h3", "An ear profile change can precede a mode change.");
        edit.Choose("tracked");
        s.Spatial = s.Spatial with { Profile = "h3" };
        s.Model = "unknown";
        edit.Update(s, true, 2, 6_002);
        edit.Choose("tracked");
        check(!edit.SupportedTracking && edit.TakeChoice(6_002) is null,
            "Losing model support drops queued and new head tracking choices.");
        s.Spatial = s.Spatial with { Mode = "tracked", Tracking = true };
        check(SpatialEditState.SummaryKey(s) is null, "A late tracking report cannot advertise tracking on an unknown model.");
        s.LinkStale = true;
        edit.Update(s, true, 2, 6_003);
        check(!edit.Ready && edit.Mask == 0 && SpatialEditState.SummaryKey(s) is null,
            "A stale session clears the editor and its active summary.");
        s.LinkStale = false;
        s.DeviceId = "dongle:1:1";
        edit.Update(s, true, 2, 6_004);
        check(!edit.Ready && !edit.EditRoom(3, "ROOM 120"), "A projected dongle cannot inherit native spatial commands.");
    }

    private static void RoomEditDuringFallback(Action<bool, string> check)
    {
        var edit = new SpatialEditState();
        var room = new RoomEditState();
        var s = new Snapshot { DeviceId = "000000000011", Connected = true,
            Spatial = new() { Mode = "fixed", Profile = "h3", ChannelMask = 3, Active = true } };
        edit.Update(s, true, 1, 0);
        room.Update((int)edit.Mask, s.Spatial.Room);
        room.Layout.Width = 140;
        room.Edited();
        const string warning = "Requested HRTF unavailable. Using the default HRTF.";
        s.Spatial = s.Spatial with { Error = warning };
        edit.Update(s, true, 1, 30);
        check(!edit.RoomRejected && edit.State?.Error == warning &&
            !room.Update((int)edit.Mask, s.Spatial.Room, editing: true) &&
            edit.EditRoom(room.Mask, room.Layout.Command()) && edit.TakeRoom(60) is { Room: "ROOM 140" },
            "An ear profile fallback during the 60 ms delay must preserve the new room width.");

        s.Spatial = s.Spatial with { Error = "Spatial audio requires the Float32 audio driver." };
        edit.Update(s, true, 1, 70);
        check(edit.EditingRoom && !edit.RoomRejected, "Renderer messages cannot reject a submitted layout.");
        s.Spatial = s.Spatial with { EditError = "Could not save spatial audio settings." };
        edit.Update(s, true, 1, 80);
        check(edit.RoomRejected && !edit.EditingRoom && edit.TakeRoom(80) is null,
            "A failed save still rejects the room edit while a renderer message is visible.");
    }

    private static void Calibration(Action<bool, string> check)
    {
        var edit = new SpatialEditState();
        var s = new Snapshot { DeviceId = "001122334455", Connected = true, Model = "A3063", Firmware = "8A123",
            Spatial = new() { Mode = "tracked", ChannelMask = 0x63f, Active = true, Calibration = "ready" } };
        edit.Update(s, true, 1, 0);
        check(!edit.CanRecenter && edit.BeginStage(0) is null, "Recenter and tilt calibration require actual tracking.");
        const string frame = "ROOM_POSE 25 -2 5 1599 4";
        check(edit.ReadPose(frame) is { Yaw: null, Pitch: null, Roll: null, Active: 4 },
            "A late meter report keeps channel activity without restoring stale angles.");
        s.Spatial = s.Spatial with { Tracking = true };
        edit.Update(s, true, 1, 1);
        check(edit.ReadPose(frame) is { Yaw: 25, Pitch: -2, Roll: 5 } && edit.ReadPose("ROOM_POSE 25 -2 5 3 1") is null,
            "Live orientation belongs only to the current speaker layout.");
        edit.Reject(edit.BeginStage(1)!);
        check(!edit.OwnsCalibration && edit.BeginStage(1, cancel: true) is null,
            "An unsent start leaves no calibration to cancel.");
        check(edit.Recenter()?.DeviceId == s.DeviceId && edit.BeginStage(1) is { DeviceId: "001122334455", Stage: "neutral" } &&
            edit.Recenter() is null,
            "Calibration must lock recenter until the hold ends.");
        long start = 2_000;
        foreach (var (stage, next) in new[] { ("neutral", "up"), ("up", "return"), ("return", "finish") })
        {
            check(edit.BeginStage(start - 1) is null, "Another click cannot advance an unconfirmed hold.");
            s.Spatial = s.Spatial with { Calibration = stage };
            edit.Update(s, true, 1, start);
            var observer = new SpatialEditState();
            observer.Update(s, true, 1, start);
            check(!observer.CanRecenter && !observer.OwnsCalibration && observer.BeginStage(start + 1_200) is null &&
                observer.BeginStage(start + 1_200, cancel: true) is null, "Another client cannot advance or cancel this hold.");
            edit.Update(s, true, 1, start + 500);
            check(edit.BeginStage(start + 1_199) is null && edit.BeginStage(start + 1_200)?.Stage == next,
                "Each instruction needs a full hold after its first confirmation.");
            start += 2_000;
        }
        s.Spatial = s.Spatial with { Calibration = "calibrated" };
        edit.Update(s, true, 1, start);
        check(edit.CanRecenter && !edit.Calibrating && edit.BeginStage(start, cancel: true) is null,
            "Leaving a calibrated room cannot send a stop or cancel.");
        edit.BeginStage(start);
        check(edit.BeginStage(start + 1, cancel: true) is { DeviceId: "001122334455", Stage: "cancel" } &&
            edit.BeginStage(start + 2, cancel: true) is null, "Leaving during setup sends at most one cancellation.");
        s.Spatial = s.Spatial with { Calibration = "neutral" };
        edit.Update(s, true, 2, start + 2);
        check(!edit.OwnsCalibration && edit.BeginStage(start + 2, cancel: true) is null,
            "A new command connection cannot inherit calibration ownership.");
        s.DeviceId = "next";
        s.Spatial = new();
        edit.Update(s, true, 1, start + 3);
        check(!edit.Calibrating && edit.TakeChoice(start + 4) is null && edit.Choice?.Mode == "off",
            "Pair changes clear calibration without modifying the replacement pair.");
    }
}
