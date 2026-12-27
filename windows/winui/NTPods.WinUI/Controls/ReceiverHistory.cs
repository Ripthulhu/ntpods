// SPDX-License-Identifier: GPL-3.0-only
// Saved MTIC layouts follow NTPods' dongle_reports.rs and LibrePods' MticReceiverReport.
using System.Buffers.Binary;
using System.IO;
using System.Text.Json;

namespace NTPods.WinUI.Controls;

internal sealed class ReceiverHistory
{
    private const int MaxFile = 4 * 1024 * 1024;
    private const int MaxAsset = 128 * 1024;
    private const int MaxRows = 64;
    private static ReadOnlySpan<byte> Version => [0, 0, 0, 9, 0, 0, 0, 1, 0, 0, 0, 47, 0, 0, 0, 0];

    internal sealed record Entry(string Kind, byte? Side, byte? Role, object[] Values);
    private readonly List<Entry> _entries = [];
    internal IReadOnlyList<Entry> Entries => _entries;
    internal int Skipped { get; private set; }

    internal static async Task<ReceiverHistory> ReadAsync(Stream stream)
    {
        var length = stream.Length;
        if (length is <= 0 or > MaxFile) throw new InvalidDataException();
        byte[] bytes = new byte[(int)length];
        await stream.ReadExactlyAsync(bytes).ConfigureAwait(false);
        if (stream.Length != length) throw new InvalidDataException();
        return await Task.Run(() => Decode(bytes)).ConfigureAwait(false);
    }

    internal static ReceiverHistory Decode(byte[] bytes)
    {
        if (bytes.Length is 0 or > MaxFile) throw new InvalidDataException();
        var history = new ReceiverHistory();
        if (bytes[0] == 0) history.Asset(bytes);
        else history.Export(bytes);
        history._entries.Reverse();
        return history;
    }

    private static int Big(ReadOnlySpan<byte> data, int at) =>
        BinaryPrimitives.ReadInt32BigEndian(data[at..]);

    private static void Binary(JsonElement source, Span<byte> destination)
    {
        if (source.ValueKind != JsonValueKind.String || source.GetString() is not { } text ||
            text.Length != (destination.Length + 2) / 3 * 4 ||
            !Convert.TryFromBase64String(text, destination, out int written) || written != destination.Length)
            throw new InvalidDataException();
    }

    // Exported summaries are display hints. Use the original headers and byte
    // ranges for the same checks as a binary file, without retaining raw data.
    private void Export(byte[] bytes)
    {
        using var doc = JsonDocument.Parse(bytes, new JsonDocumentOptions { AllowDuplicateProperties = false });
        var root = doc.RootElement;
        if (root.GetProperty("format").GetString() != "librepods-mtic-diagnostics" ||
            root.GetProperty("version").GetInt32() is not (1 or 2) ||
            root.GetProperty("rawEncoding").GetString() != "base64") throw new InvalidDataException();
        var assets = root.GetProperty("assets");
        if (assets.GetArrayLength() > 16) throw new InvalidDataException();
        foreach (var asset in assets.EnumerateArray())
        {
            var offer = new byte[30];
            Binary(asset.GetProperty("announcement"), offer);
            int length = Big(offer, 24);
            int count = BinaryPrimitives.ReadUInt16BigEndian(offer.AsSpan(28));
            if (!offer.AsSpan(0, 6).SequenceEqual("MTIC\0\n"u8) ||
                BinaryPrimitives.ReadUInt16BigEndian(offer.AsSpan(6)) is 0 or 0xffff ||
                count is < 1 or > MaxRows || length < 44 + count * 40 || length > MaxAsset)
                throw new InvalidDataException();

            var peer = asset.GetProperty("peerModel").GetString();
            var firmware = asset.GetProperty("activeFirmware").GetString();
            var rows = asset.GetProperty("rows");
            bool supported = peer switch
            {
                "A3063" or "A3064" => firmware == "9B47",
                "A3122" => firmware is null or "9B47",
                _ => false,
            };
            if (!supported || !offer.AsSpan(8, 16).SequenceEqual(Version) ||
                asset.TryGetProperty("assetVersion", out var version) &&
                    (version.GetArrayLength() != 4 ||
                        !version.EnumerateArray().Select(v => v.GetInt32()).SequenceEqual([9, 1, 47, 0])) ||
                rows.GetArrayLength() != count ||
                asset.TryGetProperty("globalMetadataOmitted", out var omitted) && omitted.GetBoolean() ||
                rows.EnumerateArray().Any(r => r.TryGetProperty("omissions", out var list) && list.GetArrayLength() != 0))
            {
                Skipped += count;
                continue;
            }
            var data = new byte[length];
            Binary(asset.GetProperty("header"), data.AsSpan(0, 44));
            if (!data.AsSpan(12, 16).SequenceEqual(Version) || Big(data, 40) != count * 40)
                throw new InvalidDataException();
            for (int i = 0; i < count; ++i)
            {
                var row = rows[i];
                if (row.GetProperty("index").GetInt32() != i) throw new InvalidDataException();
                Binary(row.GetProperty("descriptor"), data.AsSpan(44 + 40 * i, 40));
            }
            Asset(data, asset, peer == "A3122");
        }
    }

    private void Asset(byte[] data, JsonElement? export = null, bool? fromCase = null)
    {
        if (data.Length is < 84 or > MaxAsset || Big(data, 0) != 2 || Big(data, 4) != 44 ||
            Big(data, 8) != data.Length || Big(data, 36) != 44 || Big(data, 40) % 40 != 0)
            throw new InvalidDataException();
        int count = Big(data, 40) / 40;
        if (count is < 1 or > MaxRows || 44 + count * 40 > data.Length) throw new InvalidDataException();
        List<(int Start, int End)> ranges = [(0, 44 + count * 40)];
        ReadOnlyMemory<byte> Section(int offset, JsonElement? record, string key)
        {
            int start = Big(data, offset), size = Big(data, offset + 4);
            if (start < 0 || size < 0 || start > data.Length - size) throw new InvalidDataException();
            if (size > 0)
            {
                if (ranges.Any(r => start < r.End && start + size > r.Start)) throw new InvalidDataException();
                ranges.Add((start, start + size));
            }
            var section = data.AsMemory(start, size);
            if (record is { } source && size > 0) Binary(source.GetProperty(key), section.Span);
            return section;
        }

        Section(28, export, "globalMetadata");
        bool known = data.AsSpan(12, 16).SequenceEqual(Version);
        var rows = export?.GetProperty("rows");
        for (int i = 0; i < count; ++i)
        {
            int at = 44 + i * 40;
            if (Big(data, at) != 40 || !data.AsSpan(at + 4, 4).SequenceEqual("MTIC"u8))
                throw new InvalidDataException();
            var metadata = Section(at + 24, rows?[i], "metadata");
            var payload = Section(at + 32, rows?[i], "payload");
            if (metadata.IsEmpty || payload.IsEmpty) throw new InvalidDataException();
            if (!known || Parse(metadata.Span, payload, fromCase) is not { } entry)
            {
                ++Skipped;
                continue;
            }
            if (_entries.Count == MaxRows) _entries.RemoveAt(0);
            _entries.Add(entry);
        }
    }

    private static Entry? Parse(ReadOnlySpan<byte> meta, ReadOnlyMemory<byte> payload, bool? fromCase)
    {
        if (meta.Length != 25) return null;
        const int modelTag = 0x20158200, eventTag = 0x20158201;
        int model = Big(meta, 0) == modelTag ? 0 : 12;
        int type = model == 0 ? 13 : 0;
        if (Big(meta, model) != modelTag || Big(meta, model + 4) != 5 ||
            Big(meta, type) != eventTag || Big(meta, type + 4) != 4) return null;
        var id = meta.Slice(model + 8, 5);
        int code = Big(meta, type + 8);
        byte U8(int at) => payload.Span[at];
        ushort U16(int at) => BinaryPrimitives.ReadUInt16LittleEndian(payload.Span[at..]);
        short I16(int at) => BinaryPrimitives.ReadInt16LittleEndian(payload.Span[at..]);
        uint U32(int at) => BinaryPrimitives.ReadUInt32LittleEndian(payload.Span[at..]);
        string Charge(int at) => U8(at) <= 100 && U8(at + 1) <= 100 ? $"{U8(at)}% → {U8(at + 1)}%" : "—";
        if (id.SequenceEqual("A3122"u8))
        {
            if (fromCase == false || code != 0x000f0001 || payload.Length != 61 ||
                !payload.Span.Slice(0x15, 12).SequenceEqual("9B47\0\0\0\0\0\0\0\0"u8) || U32(0x25) != code)
                return null;
            return new("Case", null, null, [Charge(42), U16(47), U8(51) == 1 ? Charge(52) : "—",
                U8(56) == 1 ? Charge(57) : "—", U8(41)]);
        }
        if (fromCase == true || !id.SequenceEqual("A3064"u8) || payload.Length < 81 ||
            U32(0x40) != 0x009102f0 || U32(0x4c) != code || U8(0x35) is not (1 or 2) || U8(0x50) is not (1 or 2))
            return null;
        Entry Bud(string kind, object[] values) => new(kind, U8(0x35), U8(0x50), values);
        return (code, payload.Length) switch
        {
            (0x00110001, 451) => Bud(U8(81) == 2 && U8(82) == 3 ? "Timing" : "Audio",
                [U16(83), U8(81), U8(82), U32(125), U32(129),
                    string.Join(" · ", Enumerable.Range(0, 5).Select(i => U16(0x73 + i * 2))), U8(433), U8(445)]),
            (0x00010000, 595) => Bud("Dsp", [U8(81), U32(113), U32(144), U16(220), U16(222), I16(148), I16(172), I16(224)]),
            (0x00140000, 141) => Bud("Charge", [U32(81), U32(130), U32(134)]),
            (0x00100000, 114) => Bud("Volume", [U16(82), U16(90), U16(94), U16(96), U16(98)]),
            (0x00170000, 111) => Bud("Connection", [U8(81), U16(82), U8(101), U8(109), U8(105),
                U16(99), U8(90), U8(102), U32(95)]),
            (0x00180000, 107) => Bud("Conversation", [U16(81), U8(83), U8(84), U16(89), U16(91)]),
            (0x00190000, 155) => Bud("Daily", [U16(81), U32(109), U16(91), U32(101), U16(83), U16(85), U16(97), U16(99)]),
            (0x00220000, 132) => Bud("Click", [U16(82), U16(84), U16(90), U16(92), unchecked((int)U32(112))]),
            (0x00230000, 141) => Bud("Swipe", [U16(82), U16(84), U16(90), U16(92), I16(94), I16(96), I16(104), U32(117)]),
            _ => null,
        };
    }
}
