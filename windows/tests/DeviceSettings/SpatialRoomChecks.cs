using NTPods.WinUI.Controls;

internal static class SpatialRoomChecks
{
    internal static void Run(Action<bool, string> Check)
    {
        var editor = new RoomEditState();
        Check(editor.Update(0, "") && editor.Mask == 3 && editor.Layout.Get(0).Azimuth == -30 &&
            editor.Layout.Get(1).Azimuth == 30 && !editor.Layout.Includes(2),
            "The stopped output exposes the editable stereo front pair.");
        var stereo = editor.Layout;
        stereo.BeginDrag();
        Check(stereo.DragSelection(3, 0, -40, 15) && stereo.AdjustGain(3, 0, -3) &&
            stereo.Command() == "ROOM 100 0,-40,15,-3 1,20,15,-3",
            "A stereo drag and group trim preserve the spacing between both speakers.");
        editor.Edited();
        Check(!editor.Update(3, "", editing: true) && !editor.Update(3, "ROOM 100 0,-40,15,0 1,20,15,0", editing: true) &&
            !editor.Update(3, stereo.Command()) && ReferenceEquals(editor.Layout, stereo),
            "Repeated snapshots and earlier writes preserve the drag origin when stereo starts.");
        Check(stereo.DragSelection(3, 0, -30, 0) && stereo.Get(1) == new SpeakerPosition(30, 0, -3),
            "An acknowledged drag can return to its original position without losing the trim.");
        editor.Edited();
        Check(editor.Update(0x60f, "ROOM 120 9,-115,20,-7", editing: true) && editor.Layout.Width == 120 &&
            editor.Layout.Get(9).Elevation == 20 && editor.Layout.Get(0).Gain == 0,
            "A 5.1 format change cancels a queued stereo edit and loads its own layout.");
        editor.Reset();
        editor.Edited();
        editor.Restore();
        Check(editor.Layout.Command() == "ROOM 120 9,-115,20,-7",
            "A failed reset restores the last reported room.");
        editor.Reset();
        editor.Edited();
        Check(!editor.Update(0x60f, "ROOM 160", editing: true) &&
            editor.Update(0x60f, "ROOM 160") && editor.Layout.Width == 160,
            "An authoritative layout replaces a rejected local edit once the request completes.");
        Check(editor.Update(0, null) && editor.Mask == 0 && editor.Layout.Command() == "ROOM 100",
            "Disconnect clears the previous output's room.");
        Check(SpatialRoomLayout.Load(3, "ROOM  120  1,24,10").Command() == "ROOM 120 1,24,10,0" &&
            SpatialRoomLayout.Load(3, "ROOM 120 0,-40,5,-2 2,0,0,-6").Command() == "ROOM 100",
            "A missing gain defaults to zero. A center channel invalidates the entire stereo layout.");
        Check(RoomFrame.Parse("ROOM_POSE -60 10 5 3 3 -8,-20") is { Yaw: -60, Mask: 3 } pair &&
            pair.Level(0) == -8 && pair.Level(1) == -20 && pair.Level(2) == -60 &&
            RoomFrame.Parse("ROOM_POSE none none none 3 4") is null,
            "Stereo uses two independent meters and rejects activity outside the front pair.");

        var room = SpatialRoomLayout.Load(0x63f, "ROOM 150 0,-42,25,-4 3,0,0,-8");
        Check(room.Command() == "ROOM 150 0,-42,25,-4 3,0,0,-8" && room.Bearing(0) < -42 * Math.PI / 180,
            "The diagram uses the saved width and the renderer's clockwise speaker angles.");
        foreach (int width in new[] { 50, 100, 150, 151, 200, 299, 300, 301, 400, 499, 500 })
        {
            foreach (int mask in new[] { 3, 0x3f, 0x60f, 0x63f })
            {
                string saved = $"ROOM {width} 0,-42,25,-4";
                var layout = SpatialRoomLayout.Load(mask, saved);
                Check(layout.Command() == saved, "Saved widths and speaker overrides round-trip in every channel layout.");
                foreach (var (bit, _) in SpatialRoomLayout.Channels.Where(c => layout.Includes(c.Bit) && c.Bit != 3))
                foreach (int angle in new[] { -179, -175, -90, -30, 0, 90, 150, 179 })
                {
                    layout.Set(bit, new(angle, 25, -4));
                    Check(layout.AzimuthAt(bit, layout.Bearing(bit)) == angle,
                        "Dragging a speaker to its displayed bearing preserves the configured angle at every width.");
                }
            }
        }
        var wide = SpatialRoomLayout.Load(0x63f, "ROOM 300");
        foreach (var (bit, degrees) in new[] { (0, -60), (1, 60), (2, 0), (9, -90), (10, 90), (4, -120), (5, 120) })
            Check(Math.Abs(wide.Bearing(bit) * 180 / Math.PI - degrees) < 1e-9, "Existing 300% layouts retain every bearing.");
        foreach (int width in new[] { 301, 400, 499, 500 })
        {
            wide.Width = width;
            double front = 60 + (width - 300) * 0.15;
            foreach (var (bit, degrees) in new[] { (0, -front), (1, front), (2, 0), (4, -120), (5, 120), (9, -90), (10, 90) })
                Check(Math.Abs(wide.Bearing(bit) * 180 / Math.PI - degrees) < 1e-9, "The final stretch moves stereo out to the side channels.");
        }
        Check(SpatialRoomLayout.Load(0x63f, "ROOM 501").Width == 100, "An out-of-range saved width falls back to the default.");
        Check(SpatialRoomLayout.Load(0x60f, "ROOM 100").Get(10).Azimuth == 110 && room.Get(10).Azimuth == 90,
            "Side speakers retain the native 5.1 and 7.1 placements.");
        Check(SpatialRoomLayout.Load(0x63f, "ROOM 70 3,30,0,-8").Command() == "ROOM 100" &&
            RoomFrame.Parse("ROOM_POSE none none none 1599 0") is { Yaw: null } &&
            RoomFrame.Parse("ROOM_POSE 5 none none 1599 4") is { Yaw: 5, Active: 4 } &&
            RoomFrame.Parse("ROOM_POSE 5 999 0 1599 4") is null,
            "Invalid room settings and unavailable motion do not invent a speaker or head orientation.");
        Check(RoomFrame.Parse("ROOM_POSE none none none 1551 1024 -60,-60,-60,-60,-60,-9") is { } peaks &&
            peaks.Level(10) == -9 && peaks.Level(9) == -60 &&
            RoomFrame.Parse("ROOM_POSE 1 2 3 1599 1 0") is null &&
            RoomFrame.Parse("ROOM_POSE 1 2 3 1599 1 0,0,0,0,0,0,0,1") is null,
            "Speaker meters follow the input channel mask and reject partial or out-of-range reports.");
    }
}
