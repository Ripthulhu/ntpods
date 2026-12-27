using System.Diagnostics;
using System.IO;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using NTPods.WinUI.Ipc;

namespace NTPods.WinUI.Services;

internal sealed record ServiceTarget(string Serial, string Peer, ulong Pair, uint Generation, ulong Session, ulong Epoch)
{
    internal static ServiceTarget? From(DongleState d, ulong epoch) =>
        d is { Present: true, Selected: true, Ambiguous: false, Serial.Length: > 0, PairedDeviceId.Length: 12,
            Session: > 0, Generation: > 0, PairToken: > 0 } && d.IsValid
        ? new(d.Serial, d.PairedDeviceId, d.PairToken, d.Generation, d.Session, epoch) : null;

    internal bool SamePair(ServiceTarget? other) => other is not null &&
        Serial == other.Serial && string.Equals(Peer, other.Peer, StringComparison.OrdinalIgnoreCase);
}

internal sealed record PartVersion(string Model, string? Active, string? Staged);
internal sealed record ServiceReply(string Status, string? Build = null, string? Family = null,
    uint Connection = 0, bool Signing = false, bool Experimental = false, PartVersion[]? Versions = null,
    int? Buffer = null, uint[]? Counts = null, bool Retry = false, bool? Case = null, string? Progress = null)
{
    internal bool HasBuild => Build is { Length: > 0 and <= 8 } &&
        Regex.IsMatch(Build, @"\A[1-9][0-9]?[A-Z][0-9]{1,5}\z") &&
        Family is { Length: 5 } && Regex.IsMatch(Family, @"\AA[0-9]{4}\z");
    internal bool CanInstall => Status == "Available" && HasBuild && Connection != 0 &&
        (Case == true && Versions?.Length == 1 || Case == false && Versions?.Length == 2 && !Signing && !Retry);
    internal bool CanVerify => Status == "Unconfirmed" && HasBuild && Case.HasValue;

    internal ServiceReply FirmwareResult(ServiceReply result)
    {
        if (result.Status is "Current" or "Installed" or "Unconfirmed" && result.Build != Build)
            throw new InvalidDataException();
        return result.Status == "Unconfirmed"
            ? this with { Status = result.Status, Versions = result.Versions }
            : result;
    }
}

internal static class DongleService
{
    internal static bool Idle(DongleState d) => d.Connected && d.ControlsReady && !d.Pending &&
        !d.PhonePairing && !d.UsbPlayback && !d.Streaming && !d.MicrophoneActive &&
        d.Health.Audio is not { Pending: true } and not { Streaming: true } and not { MicrophoneActive: true } &&
        d.Health.Audio?.GameModeState is not ("pending" or "restoring");

    internal static string? ToolBlockReason(DongleState d, string action, bool saveBuffer = false)
    {
        if (!d.Connected || !d.ControlsReady) return "Changed";
        if ((d.Capabilities & 16) == 0) return "Unavailable";
        var audio = d.Health.Audio;
        bool streaming = d.Streaming || audio?.Streaming == true;
        bool mic = d.MicrophoneActive || audio?.MicrophoneActive == true;
        return action switch
        {
            "restart" when !streaming || mic || d.Codec != 3 || audio?.Pending == true => "RestartHelp",
            // A paused Game Mode request may stay pending until the next stream.
            "buffer" when saveBuffer && (streaming || mic || d.UsbPlayback || audio?.Pending == true) => "Busy",
            "charge" when d.Health.DeviceControls.GetValueOrDefault((byte)0x3B) != 1 => "ChargeRequired",
            "charge" when !Idle(d) => "Busy",
            _ => null
        };
    }

    private static readonly JsonSerializerOptions Json = new(JsonSerializerDefaults.Web);

    internal static ServiceReply Parse(string line)
    {
        if (line.Length > 4096) throw new InvalidDataException();
        var reply = JsonSerializer.Deserialize<ServiceReply>(line, Json) ?? throw new InvalidDataException();
        if (reply.Progress is not null)
        {
            if (reply.Status is not null || reply.Progress is not ("Download" or "Transfer" or "Apply" or
                "Preflight" or "CaseData" or "Sign" or "Readback" or "Reconnect" or "CloseCase")) throw new InvalidDataException();
            return reply;
        }
        if (reply.Status is not ("Available" or "Current" or "Installed" or "Newer" or "Staged" or
            "Unconfirmed" or "Unavailable" or "Busy" or "Missing" or "Changed" or "Network" or "Failed" or
            "BufferSet" or "Restarted" or "ChargeSent" or "Saved" or "Match" or "Different" or "MicRead" or
            "Unverified" or "ChargeRequired" or "SigningFailed" or "PackageFailed") || reply.Versions is { Length: > 2 } ||
            reply.Versions?.Any(v => v?.Model is not { Length: 5 } || v.Active?.Length > 8 || v.Staged?.Length > 8) == true ||
            reply.Status is "Current" or "Installed" && !Regex.IsMatch(reply.Build ?? "", @"\A[1-9][0-9]?[A-Z][0-9]{1,5}\z") ||
            reply.Status == "Available" && (!reply.CanInstall || reply.Versions is not { Length: > 0 }) ||
            reply.Status == "MicRead" && reply.Counts?.Length != 4 ||
            reply.Status == "BufferSet" && reply.Buffer is not (15 or 30 or 60))
            throw new InvalidDataException();
        return reply;
    }

    internal static async Task<ServiceReply> RunAsync(ServiceTarget target, string action, bool chargingCase,
        ServiceReply? offer, Action<string> progress, int? buffer = null, string? path = null)
    {
        if (action is "install" or "verify" &&
            (offer?.Case != chargingCase || !(action == "verify" ? offer.CanVerify : offer.CanInstall)))
            throw new InvalidOperationException();
        var folder = Path.Combine(AppContext.BaseDirectory, "firmware");
        var info = new ProcessStartInfo(Path.Combine(folder, "python.exe"))
        {
            WorkingDirectory = folder, UseShellExecute = false, CreateNoWindow = true,
            RedirectStandardInput = true, RedirectStandardOutput = true, StandardInputEncoding = new UTF8Encoding(false),
            StandardOutputEncoding = Encoding.UTF8,
        };
        foreach (var arg in new[] { "-I", "-B", "-X", "utf8", Path.Combine(folder, "service.py") })
            info.ArgumentList.Add(arg);
        using var child = Process.Start(info) ?? throw new IOException();
        await child.StandardInput.WriteLineAsync(JsonSerializer.Serialize(new
        {
            target.Serial, target.Peer, target.Generation, action, @case = chargingCase, build = offer?.Build,
            family = offer?.Family, connection = offer?.Connection, retry = offer?.Retry == true, buffer, path
        }, Json));
        child.StandardInput.Close();
        ServiceReply? result = null;
        while (await child.StandardOutput.ReadLineAsync() is { } line)
        {
            if (result is not null) throw new InvalidDataException();
            var reply = Parse(line);
            if (reply.Progress is { } stage) progress(stage);
            else result = reply;
        }
        await child.WaitForExitAsync();
        if (child.ExitCode != 0 || result is null) throw new IOException();
        return action is "install" or "verify" ? offer!.FirmwareResult(result) : result;
    }
}
