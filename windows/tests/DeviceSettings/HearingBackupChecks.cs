using System.Text;
using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;
using Difference = NTPods.WinUI.Controls.HearingProfileBackup.Difference;

internal static class HearingBackupChecks
{
    private static Snapshot Synthetic() => new()
    {
        DeviceId = "010203040506", Serial = "SYNTHETIC", Model = "A3063", Connected = true,
        HeadphoneAccommodations = new() { Session = 4 },
        HearingAidEnrolled = true, HearingAidEnabled = false, HearingAidRevision = 1,
        HearingAidSettings = new() { LeftEq = new float[8], RightEq = new float[8] },
    };

    private static Snapshot Usb()
    {
        var source = new Snapshot();
        var board = source.Dongle;
        board.Present = board.Connected = board.Selected = board.ControlsReady = true;
        board.Serial = "BOARD";
        board.PairedDeviceId = "010203040506";
        board.Session = 7;
        board.Generation = 2;
        board.PairToken = 4;
        board.Health = new() {
            Model = "A3063", Available = true, HearingAidEnrolled = true, HearingAidEnabled = false,
            HearingAidRevision = 1, HeadphoneAccommodations = new() { Session = 4 },
            HearingAidSettings = new() { LeftEq = new float[8], RightEq = new float[8] },
        };
        return source;
    }

    private static void CheckUsb(Action<bool, string> check)
    {
        var source = Usb();
        Snapshot View() => DongleHealthPresentation.Project(source);
        var original = HearingProfileBackup.Capture(View()) ?? throw new Exception("A confirmed USB profile is eligible.");
        byte[] bytes = original.Encode();
        string payload = Encoding.UTF8.GetString(bytes);
        check(!payload.Contains("BOARD") && !payload.Contains("010203040506") &&
            original.Compare(bytes) == Difference.None, "Backups omit the board and AirPods identifiers.");
        foreach (Action<DongleState> invalidate in new Action<DongleState>[]
        {
            d => d.Connected = false, d => d.Ambiguous = true, d => d.Selected = false, d => d.Serial = null,
            d => d.PairedDeviceId = null, d => d.PairedDeviceId = "FFFFFFFFFFFF", d => d.Generation = 0,
            d => d.PairToken++, d => d.Health.HearingAidPending = true, d => d.Health.HearingAidError = "failed",
            d => d.Health.HearingAidEnrolled = false, d => d.Health.HearingAidEnabled = null,
            d => d.Health.HearingAidSettings!.LeftEq[0] = 91,
        })
        {
            source = Usb();
            invalidate(source.Dongle);
            check(HearingProfileBackup.Capture(View()) is null && !original.Current(View()),
                "No backup for a stale target, unknown identity, invalid profile or pending change.");
        }
        source = Usb();
        source.Dongle.Generation++;
        check(!original.Current(View()) && HearingProfileBackup.Capture(View())!.Compare(bytes) == Difference.None,
            "Reconnect cancels the picker but a fresh comparison on the same pair remains possible.");
        source.Dongle.Serial = "OTHER";
        check(HearingProfileBackup.Capture(View())!.Compare(bytes) is null, "Another board cannot open the backup.");
        source = Usb();
        source.Dongle.PairedDeviceId = "020304050607";
        check(HearingProfileBackup.Capture(View())!.Compare(bytes) is null, "A new pair on the same board cannot open the backup.");
        source = Usb();
        source.Dongle.Health.HearingAidSettings!.RightEq[3] = 22;
        check(!original.Current(View()) && HearingProfileBackup.Capture(View())!.Compare(bytes) == Difference.RightThresholds &&
            View().HearingAidSettings!.RightEq[3] == 22, "Comparison detects the changed ear without editing the profile.");
    }

    public static void Run(Action<bool, string> check)
    {
        CheckUsb(check);
        var state = Synthetic();
        var original = HearingProfileBackup.Capture(state) ?? throw new Exception("A read-only profile is eligible.");
        byte[] bytes = original.Encode();
        string payload = Encoding.UTF8.GetString(bytes);
        check(!payload.Contains(state.DeviceId) && !payload.Contains(state.Serial) &&
            original.Compare(bytes) == Difference.None, "Backups bind to a pair without storing raw identifiers.");
        foreach (Action<Snapshot> invalidate in new Action<Snapshot>[]
        {
            s => s.Connected = false, s => s.LinkStale = true, s => s.Serial = "", s => s.Serial = "000",
            s => s.DeviceId = "dongle:1:2", s => s.DeviceId = "000000000000", s => s.Model = "unknown",
            s => s.HeadphoneAccommodations = null, s => s.HeadphoneAccommodations = new() { Session = 4, Pending = true },
            s => s.HearingAidEnrolled = false, s => s.HearingAidEnabled = null, s => s.HearingAidRevision = 0,
            s => s.HearingAidPending = true, s => s.HearingAidRequested = false, s => s.HearingAidBoostRequested = true,
            s => s.HearingAidError = "failed", s => s.HearingAidSettings = null,
            s => s.HearingAidSettings!.LeftEq[0] = float.NaN, s => s.HearingAidSettings!.RightEq[0] = 91,
        })
        {
            var stale = Synthetic();
            invalidate(stale);
            check(HearingProfileBackup.Capture(stale) is null && !original.Current(stale),
                "Only a current, complete, confirmed native read may start or finish a backup.");
        }
        var newAddress = Synthetic();
        newAddress.DeviceId = "020304050607";
        var newSerial = Synthetic();
        newSerial.Serial = "OTHER";
        foreach (var other in new[] { newAddress, newSerial })
            check(!original.Current(other) && HearingProfileBackup.Capture(other)!.Compare(bytes) is null,
                "The address and serial must both match the saved profile.");

        state.HeadphoneAccommodations = new() { Session = 5 };
        check(!original.Current(state) && HearingProfileBackup.Capture(state)!.Compare(bytes) == Difference.None,
            "A reconnect cancels the picker but a fresh comparison can use the same pair's file.");
        state = Synthetic();
        state.HearingAidRevision++;
        check(!original.Current(state), "A new mode revision expires the pending comparison.");
        state = Synthetic();
        var settings = state.HearingAidSettings!;
        settings.RightEq[7] = 0.25f;
        var live = HearingProfileBackup.Capture(state)!;
        check(!original.Current(state) && live.Compare(bytes) == Difference.RightThresholds &&
            settings.RightEq[7] == 0.25f, "Comparing a backup never changes the live fitting.");
        settings.LeftEq[0] = 90;
        state.HearingAidSettings = settings with
        {
            RightAmplification = 0.25f, LeftTone = 0.5f, RightConversationBoost = true,
            LeftAmbientNoiseReduction = 0.25f, OwnVoice = 0.5f
        };
        check(!live.Current(state) && live.Compare(bytes) == Difference.RightThresholds &&
            HearingProfileBackup.Capture(state)!.Compare(bytes) == (Difference.LeftThresholds | Difference.RightThresholds |
            Difference.Amplification | Difference.Tone | Difference.Boost | Difference.Ambient | Difference.OwnVoice),
            "Saved copies own both arrays and compare every adjustment, including asymmetric ones.");

        foreach (var bad in new[] { payload[..^1], payload.Replace("\"Version\":1", "\"Version\":2"),
            payload.Replace("\"Version\":1", "\"Version\":1,\"Version\":1"), payload.Replace("\"own_voice\":0", "\"own_voice\":2"),
            payload.Replace("\"left_eq\"", "\"missing\""), payload.Replace("[0,0,0,0,0,0,0,0]", "[0]") })
            check(original.Compare(Encoding.UTF8.GetBytes(bad)) is null, "Reject damaged, ambiguous or incomplete imports.");

        var directory = Directory.CreateTempSubdirectory("ntpods-synthetic-");
        string path = Path.Combine(directory.FullName, "test.nthearing");
        try
        {
            byte[] mockProtected = [1, 2, 3];
            try { HearingProfileBackup.SaveNew(path, mockProtected, new CancellationToken(true)); }
            catch (OperationCanceledException) { }
            check(directory.GetFiles().Length == 0, "A cancelled save cannot leave a file for an old pair.");
            HearingProfileBackup.SaveNew(path, mockProtected);
            try { HearingProfileBackup.SaveNew(path, [4]); check(false, "Existing backups cannot be overwritten."); }
            catch (IOException) { }
            byte[] file = File.ReadAllBytes(path);
            check(HearingProfileBackup.ReadProtected(new MemoryStream(file)).SequenceEqual(mockProtected) &&
                directory.GetFiles().Length == 1, "Keep the original file and clean up temporary files.");
            foreach (byte[] bad in new byte[][] { file[..^1], [.. file, 0], [0, .. file[1..]], new byte[16385] })
            {
                try { HearingProfileBackup.ReadProtected(new MemoryStream(bad)); check(false, "Invalid file accepted."); }
                catch (InvalidDataException) { }
            }
        }
        finally { File.Delete(path); directory.Delete(); }
    }
}
