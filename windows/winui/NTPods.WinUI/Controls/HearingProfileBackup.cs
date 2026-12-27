using System.IO;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

namespace NTPods.WinUI.Controls;

// Compare only the confirmed fitting. Imported values never enter a draft.
internal sealed class HearingProfileBackup
{
    [Flags]
    internal enum Difference
    {
        None = 0, LeftThresholds = 1, RightThresholds = 2, Amplification = 4,
        Tone = 8, Boost = 16, Ambient = 32, OwnVoice = 64
    }

    private sealed record Payload(int Version, string Pair, HearingAidSettings Settings);
    private static readonly JsonSerializerOptions Format = new()
    {
        RespectRequiredConstructorParameters = true,
        AllowDuplicateProperties = false,
        UnmappedMemberHandling = JsonUnmappedMemberHandling.Disallow,
        MaxDepth = 5,
    };
    private readonly Payload _profile;
    private readonly string _target;
    private readonly ulong _session;
    private readonly ulong _revision;

    private static bool ValidAddress(string? address) => address is { Length: 12 } &&
        address.All(char.IsAsciiHexDigit) && address != "000000000000" &&
        !address.Equals("FFFFFFFFFFFF", StringComparison.OrdinalIgnoreCase);

    private static bool UsbPair(Snapshot s) =>
        s.Dongle is { Present: true, Selected: true, Ambiguous: false, Pending: false, Connected: true,
            ControlsReady: true, Session: > 0, Generation: > 0, PairToken: > 0, Serial: { Length: > 0 },
            Health.Available: true } d && d.Serial.Any(c => c != '0') && ValidAddress(d.PairedDeviceId) &&
        s.DeviceId == $"dongle:{d.Session}:{d.Generation}" && s.HeadphoneAccommodations?.Session == d.PairToken &&
        s.Model == d.Health.Model && s.HearingAidRevision == d.Health.HearingAidRevision &&
        s.HearingAidSettings?.SameValues(d.Health.HearingAidSettings) == true;

    internal static bool Available(Snapshot s) =>
        s.Connected && !s.LinkStale && DeviceModels.Find(s.Model).HearingAid &&
        s.HeadphoneAccommodations is { Session: > 0, Pending: false } &&
        s.HearingAidRevision > 0 && s.HearingAidEnabled.HasValue && s.HearingAidEnrolled == true &&
        !s.HearingAidPending && s.HearingAidRequested is null && s.HearingAidBoostRequested is null &&
        s.HearingAidError is null && s.HearingAidSettings is { IsValid: true } &&
        (ValidAddress(s.DeviceId) ? s.Serial is { Length: > 0 and <= 20 } &&
            s.Serial.All(c => char.IsAsciiLetterUpper(c) || char.IsAsciiDigit(c)) && s.Serial.Any(c => c != '0')
            : UsbPair(s));

    private static string Pair(Snapshot s)
    {
        // The USB serial identifies the board. Bind its backup to the selected AirPods too.
        string identity = ValidAddress(s.DeviceId) ? $"{s.DeviceId.ToUpperInvariant()}|{s.Serial}"
            : $"usb|{s.Dongle.PairedDeviceId!.ToUpperInvariant()}|{s.Dongle.Serial}";
        return Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes($"{identity}|{DeviceModels.Find(s.Model).Family}")));
    }

    private HearingProfileBackup(Snapshot s)
    {
        _target = s.DeviceId;
        _session = s.HeadphoneAccommodations!.Session;
        _revision = s.HearingAidRevision;
        var settings = s.HearingAidSettings!;
        _profile = new(1, Pair(s), settings with { LeftEq = [.. settings.LeftEq], RightEq = [.. settings.RightEq] });
    }

    internal static HearingProfileBackup? Capture(Snapshot s) => Available(s) ? new(s) : null;

    internal bool Current(Snapshot s) => Available(s) && _target == s.DeviceId && _session == s.HeadphoneAccommodations!.Session &&
        _revision == s.HearingAidRevision && _profile.Settings.SameValues(s.HearingAidSettings) && _profile.Pair == Pair(s);

    internal byte[] Encode() => JsonSerializer.SerializeToUtf8Bytes(_profile, Format);

    private const int MaxFile = 16 * 1024;
    internal static byte[] ReadProtected(Stream file)
    {
        using var reader = new BinaryReader(file, Encoding.UTF8, leaveOpen: true);
        if (file.Length is <= 8 or > MaxFile || !reader.ReadBytes(4).AsSpan().SequenceEqual("NPH1"u8))
            throw new InvalidDataException();
        int length = reader.ReadInt32();
        if (length <= 0 || length > MaxFile - 8 || length != file.Length - 8) throw new InvalidDataException();
        var data = new byte[length];
        file.ReadExactly(data);
        if (file.ReadByte() != -1) throw new InvalidDataException();
        return data;
    }

    // The destination may be a synced folder. Only protected bytes reach disk.
    internal static void SaveNew(string path, byte[] protectedData, CancellationToken cancellation = default)
    {
        if (protectedData.Length == 0 || protectedData.Length > MaxFile - 8) throw new InvalidDataException();
        string temporary = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
        var stream = new FileStream(temporary, FileMode.CreateNew, FileAccess.ReadWrite, FileShare.None);
        try
        {
            using (stream)
            {
                using var writer = new BinaryWriter(stream, Encoding.UTF8, leaveOpen: true);
                writer.Write("NPH1"u8);
                writer.Write(protectedData.Length);
                writer.Write(protectedData);
                stream.Flush(true);
                stream.Position = 0;
                if (!protectedData.SequenceEqual(ReadProtected(stream))) throw new InvalidDataException();
            }
            cancellation.ThrowIfCancellationRequested();
            File.Move(temporary, path);
        }
        finally { File.Delete(temporary); }
    }

    internal Difference? Compare(ReadOnlySpan<byte> bytes)
    {
        if (bytes.Length is 0 or > 4096) return null;
        Payload? saved;
        try { saved = JsonSerializer.Deserialize<Payload>(bytes, Format); }
        catch (JsonException) { return null; }
        if (saved is not { Version: 1, Settings.IsValid: true } || saved.Pair != _profile.Pair) return null;
        var a = _profile.Settings;
        var b = saved.Settings;
        var changes = Difference.None;
        if (!a.LeftEq.SequenceEqual(b.LeftEq)) changes |= Difference.LeftThresholds;
        if (!a.RightEq.SequenceEqual(b.RightEq)) changes |= Difference.RightThresholds;
        if (a.LeftAmplification != b.LeftAmplification || a.RightAmplification != b.RightAmplification)
            changes |= Difference.Amplification;
        if (a.LeftTone != b.LeftTone || a.RightTone != b.RightTone) changes |= Difference.Tone;
        if (a.LeftConversationBoost != b.LeftConversationBoost || a.RightConversationBoost != b.RightConversationBoost)
            changes |= Difference.Boost;
        if (a.LeftAmbientNoiseReduction != b.LeftAmbientNoiseReduction || a.RightAmbientNoiseReduction != b.RightAmbientNoiseReduction)
            changes |= Difference.Ambient;
        if (a.OwnVoice != b.OwnVoice) changes |= Difference.OwnVoice;
        return changes;
    }
}
