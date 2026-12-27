using System.Text.Json;
using System.Text.Json.Nodes;
using NTPods.WinUI.Ipc;

internal static class DongleChecks
{
    public static void Run(string input, string output)
    {
        var result = new List<string>();
        var lines = File.ReadAllLines(input);
        var currentEq = new Equalizer { Mode = 2, Low = 40, Mid = 50, High = 60 };
        var nextEq = new Equalizer { Mode = 1, Low = 50, Mid = 50, High = 50 };
        if (lines.Length != 4 || Wire.ParseEvent(lines[2]) is not DaemonEvent.ReceiverReport {
                Session: ulong.MaxValue, Generation: uint.MaxValue, RequestId: 91, Report.Skipped: 0, Report.CompletionUnconfirmed: true } report ||
            report.Report.Rows.Single().Fields["force_peak"] != -34)
            throw new InvalidOperationException("The selected dongle's signed diagnostic data must survive IPC.");
        var stale = JsonNode.Parse(lines[2])!.AsObject();
        stale["generation"] = "1";
        if (Wire.ParseEvent(stale.ToJsonString()) is not null)
            throw new InvalidOperationException("Never accept or throw on a malformed report generation.");
        foreach (string line in lines.Take(2))
        {
            var state = (Wire.ParseEvent(line) as DaemonEvent.State)?.Snapshot
                ?? throw new InvalidOperationException("USB state did not parse.");
            if (!JsonNode.DeepEquals(JsonNode.Parse(line)!["dongle"], JsonSerializer.SerializeToNode(state.Dongle, Wire.Json)))
                throw new InvalidOperationException("USB fields changed across IPC.");
            if (line == lines[0] && (state.Dongle.Health.Eq != currentEq || state.Dongle.Health.EqPending != nextEq))
                throw new InvalidOperationException("Confirmed and pending USB EQ values must stay separate.");
            if (line == lines[0] && state.Dongle.BatteryAgeAsOfMs != 1_750_000_000_200)
                throw new InvalidOperationException("The HID observation time must survive in Unix milliseconds.");
            if (line == lines[0] && state.Dongle.Health is not {
                CaseFinder: { AvailableIdentity: true, Active: true, Paused: false, Rssi: -56, Trend: "stronger", LastHeardAgeMs: 123, Revision: 42 },
                CaseKeepAwakeSupported: true, CaseKeepAwakeEnabled: true, CaseKeepAwakeActive: true, CaseKeepAwakeRemainingMs: 12345678 })
                throw new InvalidOperationException("The case's signal and awake interval must be independent of the earbud signal.");
            var roundtrip = JsonSerializer.SerializeToNode(state, Wire.Json)!.AsObject();
            roundtrip["event"] = "state";
            result.Add(roundtrip.ToJsonString());
        }
        var legacy = JsonNode.Parse(lines[1])!.AsObject(); legacy.Remove("dongle");
        if ((Wire.ParseEvent(legacy.ToJsonString()) as DaemonEvent.State)?.Snapshot.Dongle is not { Present: false, Session: 0 })
            throw new InvalidOperationException("Older daemons must not invent a dongle.");
        foreach (string serial in new[] { "", "a b", new string('x', 65), "board\n" })
        {
            var broken = JsonNode.Parse(lines[0])!.AsObject();
            broken["dongle"]!["serial"] = serial;
            if (Wire.ParseEvent(broken.ToJsonString()) is not null)
                throw new InvalidOperationException("Malformed board identities must not become selection keys.");
        }
        var duplicate = JsonNode.Parse(lines[0])!.AsObject();
        duplicate["dongle"]!["available_devices"]![1]!["serial"] = "BOARD-A";
        if (Wire.ParseEvent(duplicate.ToJsonString()) is not null)
            throw new InvalidOperationException("Duplicate board identities must not become an unambiguous selection.");
        var nullSerial = JsonNode.Parse(lines[0])!.AsObject();
        nullSerial["dongle"]!["available_devices"]![0]!["serial"] = null;
        if (Wire.ParseEvent(nullSerial.ToJsonString()) is not null)
            throw new InvalidOperationException("Null discovery identities must be rejected without throwing.");
        var oldBoard = JsonNode.Parse(lines[0])!.AsObject();
        var modes = JsonNode.Parse(lines[0])!.AsObject();
        var health = modes["dongle"]!["health"]!.AsObject();
        health["hearing_aid_enabled"] = null;
        foreach (bool? requested in new bool?[] { true, false, null })
        {
            health["hearing_aid_requested"] = requested;
            var state = (Wire.ParseEvent(modes.ToJsonString()) as DaemonEvent.State)?.Snapshot;
            if (state is null || state.Dongle.Health.HearingAidRequested != requested ||
                state.Dongle.Health.HearingAidEnabled is not null)
                throw new InvalidOperationException("The switch request must remain separate from the dongle report.");
            var resultState = JsonSerializer.SerializeToNode(state, Wire.Json)!.AsObject();
            if (resultState.ContainsKey("hearing_aid_requested") ||
                resultState["dongle"]!["health"]!.AsObject().ContainsKey("hearing_aid_requested") != requested.HasValue)
                throw new InvalidOperationException("Only a dongle with an outstanding mode request serializes that field.");
        }
        health["hearing_aid_requested"] = "true";
        if (Wire.ParseEvent(modes.ToJsonString()) is not null)
            throw new InvalidOperationException("A string cannot be interpreted as a Hearing Aid request.");
        oldBoard["dongle"]!["health"]!.AsObject().Remove("hearing_aid_requested");
        foreach (var key in new[] { "case_finder", "case_keep_awake_supported", "case_keep_awake_enabled", "case_keep_awake_active", "case_keep_awake_remaining_ms" })
            oldBoard["dongle"]!["health"]!.AsObject().Remove(key);
        if (Wire.ParseEvent(oldBoard.ToJsonString()) is not DaemonEvent.State { Snapshot.Dongle.Health: {
            CaseFinder.AvailableIdentity: false, CaseKeepAwakeSupported: false, CaseKeepAwakeEnabled: false,
            HearingAidRequested: null } })
            throw new InvalidOperationException("Older dongles cannot inherit a case identity or enable keep awake.");
        foreach (var invalid in new[] { -127, 127 })
        {
            var broken = JsonNode.Parse(lines[0])!.AsObject();
            broken["dongle"]!["health"]!["case_finder"]!["rssi"] = invalid;
            if (Wire.ParseEvent(broken.ToJsonString()) is not null)
                throw new InvalidOperationException("Invalid case signals must not become live readings.");
        }
        oldBoard["dongle"]!["health"]!.AsObject().Remove("stem_shortcuts_available");
        foreach (string field in new[] { "serial", "available_devices", "usb_audio_available" }) oldBoard["dongle"]!.AsObject().Remove(field);
        if (Wire.ParseEvent(oldBoard.ToJsonString()) is not DaemonEvent.State { Snapshot.Dongle.Health.StemShortcutsAvailable: false })
            throw new InvalidOperationException("Legacy snapshots must remain readable without enabling stem shortcuts.");
        foreach (string identity in new[] { "", "000000000000", "00112233445z", "dongle:7:1" })
        {
            var broken = JsonNode.Parse(lines[0])!.AsObject();
            broken["dongle"]!["paired_device_id"] = identity;
            if (Wire.ParseEvent(broken.ToJsonString()) is not null)
                throw new InvalidOperationException("Malformed durable USB peer identities must not become preference keys.");
        }
        foreach (string field in new[] { "battery_present", "battery_case_source" })
        {
            var broken = JsonNode.Parse(lines[0])!.AsObject();
            broken["dongle"]![field] = 8;
            if (Wire.ParseEvent(broken.ToJsonString()) is not null)
                throw new InvalidOperationException("Unknown dongle battery-mask bits must be rejected.");
        }
        foreach (string field in new[] { "left", "left_charging", "battery_age_ms" })
        {
            var broken = JsonNode.Parse(lines[0])!.AsObject();
            if (field == "battery_age_ms") broken["dongle"]![field]![0] = null;
            else if (field == "left") broken["dongle"]!["battery"]![field] = null;
            else broken["dongle"]!["battery"]!["right_charging"] = true;
            if (Wire.ParseEvent(broken.ToJsonString()) is not null)
                throw new InvalidOperationException("Presence requires a level and age; absent components cannot charge.");
        }
        var old = JsonNode.Parse(lines[1])!.AsObject();
        old["dongle"]!.AsObject().Remove("battery_present");
        old["dongle"]!.AsObject().Remove("battery_case_source");
        old["dongle"]!.AsObject().Remove("battery_age_as_of_ms");
        if (Wire.ParseEvent(old.ToJsonString()) is not DaemonEvent.State { Snapshot.Dongle.BatteryAgeAsOfMs: null })
            throw new InvalidOperationException("Older dongle snapshots keep relative ages without battery masks or an observation time.");
        result.Add(Wire.ToLine(new DongleControlCmd { Session = ulong.MaxValue, Generation = uint.MaxValue, Opcode = 3, Argument = 2 }).TrimEnd('\n'));
        object[] healthCommands = [
            new SetHearingAidModeCmd { RequestId = ulong.MaxValue, On = false },
            new GetHearingMetadataCmd { DeviceId = $"dongle:{ulong.MaxValue}:{uint.MaxValue}" },
            new StartHardwareCheckCmd { RequestId = ulong.MaxValue, DeviceId = $"dongle:{ulong.MaxValue}:{uint.MaxValue}", BudsInCaseConfirmed = true },
            new SetDongleAudioProfileCmd { Codec = 3, Variable = true, Bitrate = 174000 },
            new GetDonglePerformanceCmd(),
            new SetDongleReconnectPolicyCmd { Automatic = false },
            new ReadDongleReportCmd { RequestId = 91 },
            new SetDeviceControlCmd { Id = 0x2E, Value = 50, DeviceId = $"dongle:{ulong.MaxValue}:{uint.MaxValue}" },
            new SetAncCmd { Mode = 4, DeviceId = $"dongle:{ulong.MaxValue}:{uint.MaxValue}" },
            new SetDongleEqCmd { DeviceId = $"dongle:{ulong.MaxValue}:{uint.MaxValue}", PairToken = ulong.MaxValue - 2,
                Expected = currentEq, Requested = nextEq },
        ];
        foreach (object command in healthCommands)
            result.Add(Wire.ToLine(new DongleHealthCmd { Session = ulong.MaxValue, Generation = uint.MaxValue, Command = command }).TrimEnd('\n'));
        result.Add(Wire.ToLine(new SelectDongleCmd { Serial = "BOARD-B" }).TrimEnd('\n'));
        var volumeBoard = ((DaemonEvent.State)Wire.ParseEvent(lines[0])!).Snapshot.Dongle;
        if (!volumeBoard.HasOutputVolume || volumeBoard.OutputVolume is not { Percent: 41, Muted: false })
            throw new InvalidOperationException("The selected USB endpoint must report its actual volume.");
        result.Add(Wire.ToLine(SetDongleVolumeCmd.For(volumeBoard, percent: 59)!).TrimEnd('\n'));
        result.Add(Wire.ToLine(SetDongleVolumeCmd.For(volumeBoard, muted: false)!).TrimEnd('\n'));
        foreach (string field in new[] { "health", "hearing_aid_settings", "hardware_diagnostics", "hearing_metadata", "transparency" })
        {
            var broken = JsonNode.Parse(lines[0])!.AsObject();
            if (field == "health") broken["dongle"]!["health"] = null;
            else broken["dongle"]!["health"]![field] = new JsonObject();
            if (Wire.ParseEvent(broken.ToJsonString()) is not null)
                throw new InvalidOperationException("Malformed USB health data must not become editable settings.");
        }
        foreach (string field in new[] { "audio", "performance", "device_controls", "nearby_finder" })
        {
            var broken = JsonNode.Parse(lines[0])!.AsObject();
            if (field is "device_controls" or "nearby_finder") broken["dongle"]!["health"]![field] = null;
            else broken["dongle"]!["health"]![field]![field == "audio" ? "priming_ms" : "input"] = 255;
            if (Wire.ParseEvent(broken.ToJsonString()) is not null)
                throw new InvalidOperationException("Malformed dongle feature data must not authorize controls.");
        }
        if (volumeBoard.Health is not { HearingBoostRequested: false, HearingAidSettings: { } fitting })
            throw new InvalidOperationException("Keep the last Boost request separate from the reported fitting.");
        result.Add(Wire.ToLine(new DongleHealthCmd {
            Session = ulong.MaxValue, Generation = uint.MaxValue,
            Command = new EditDongleFittingCmd { RequestId = 93, Expected = fitting, Settings = fitting, ExpectedBoostRequest = false },
        }).TrimEnd('\n'));
        foreach (string field in new[] { "eq", "eq_pending" })
        {
            var broken = JsonNode.Parse(lines[0])!.AsObject();
            broken["dongle"]!["health"]![field]!["high"] = 101;
            if (Wire.ParseEvent(broken.ToJsonString()) is not null)
                throw new InvalidOperationException("Out-of-range USB EQ bands must not become editable.");
        }
        if (!volumeBoard.Health.HeartRateSupported ||
            Wire.ParseEvent(lines[3]) is not DaemonEvent.HeartRate(ulong.MaxValue, uint.MaxValue,
                ulong.MaxValue - 2, ulong.MaxValue - 1, true, 72, 2499, 1_750_000_000_200))
            throw new InvalidOperationException("The private reading must keep its exact pair, foreground request and age.");
        foreach (var (field, value) in new (string, string)[] {
            ("session", "0"), ("generation", "0"), ("pair_token", "0"), ("request_id", "0"),
            ("active", "false"), ("bpm", "29"), ("bpm", "221"), ("bpm", "null"),
            ("age_ms", "2500"), ("as_of_ms", "0"),
        })
        {
            var broken = JsonNode.Parse(lines[3])!.AsObject();
            broken[field] = JsonNode.Parse(value);
            if (Wire.ParseEvent(broken.ToJsonString()) is not null)
                throw new InvalidOperationException("An invalid reading must never reach the live view.");
            broken.Remove(field);
            if (Wire.ParseEvent(broken.ToJsonString()) is not null)
                throw new InvalidOperationException("An incomplete reading must never reach the live view.");
        }
        var waiting = JsonNode.Parse(lines[3])!.AsObject();
        waiting["bpm"] = null;
        waiting["age_ms"] = 0;
        if (Wire.ParseEvent(waiting.ToJsonString()) is not DaemonEvent.HeartRate { Active: true, Bpm: null })
            throw new InvalidOperationException("A view can be active without a reading.");
        foreach (string action in new[] { "start", "renew", "stop" })
            result.Add(Wire.ToLine(new HeartRateCmd {
                Session = volumeBoard.Session, Generation = volumeBoard.Generation,
                PairToken = volumeBoard.PairToken, RequestId = ulong.MaxValue - 1, Action = action,
            }).TrimEnd('\n'));
        File.WriteAllLines(output, result);
    }
}
