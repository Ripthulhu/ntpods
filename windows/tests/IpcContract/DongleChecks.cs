using System.Text.Json;
using System.Text.Json.Nodes;
using NTPods.WinUI.Ipc;

internal static class DongleChecks
{
    public static void Run(string input, string output)
    {
        var result = new List<string>();
        var lines = File.ReadAllLines(input);
        if (lines.Length != 3 || Wire.ParseEvent(lines[2]) is not DaemonEvent.ReceiverReport {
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
        foreach (string field in new[] { "serial", "available_devices", "usb_audio_available" }) oldBoard["dongle"]!.AsObject().Remove(field);
        if (Wire.ParseEvent(oldBoard.ToJsonString()) is not DaemonEvent.State)
            throw new InvalidOperationException("Legacy dongle snapshots must remain readable without board discovery metadata.");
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
        if (Wire.ParseEvent(old.ToJsonString()) is not DaemonEvent.State)
            throw new InvalidOperationException("Older dongle snapshots remain readable without battery masks.");
        result.Add(Wire.ToLine(new DongleControlCmd { Session = ulong.MaxValue, Generation = uint.MaxValue, Opcode = 3, Argument = 2 }).TrimEnd('\n'));
        object[] healthCommands = [
            new SetHearingAidModeCmd { RequestId = ulong.MaxValue, On = false },
            new GetHearingMetadataCmd { DeviceId = $"dongle:{ulong.MaxValue}:{uint.MaxValue}" },
            new StartHardwareCheckCmd { RequestId = ulong.MaxValue, DeviceId = $"dongle:{ulong.MaxValue}:{uint.MaxValue}", BudsInCaseConfirmed = true },
            new SetDongleAudioProfileCmd { Codec = 3, Variable = true, Bitrate = 174000 },
            new GetDonglePerformanceCmd(),
            new SetDongleReconnectPolicyCmd { Automatic = false },
            new ReadDongleReportCmd { RequestId = 91 },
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
        File.WriteAllLines(output, result);
    }
}
