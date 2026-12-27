using System.Buffers.Binary;
using System.Text.Json;
using NTPods.WinUI.Controls;

internal static class ReceiverHistoryChecks
{
    private static byte[] AudioAsset()
    {
        var data = new byte[109 + 451];
        void Big(int offset, int number) => BinaryPrimitives.WriteInt32BigEndian(data.AsSpan(offset), number);
        Big(0, 2);
        Big(4, 44);
        Big(8, data.Length);
        Big(12, 9);
        Big(16, 1);
        Big(20, 47);
        Big(36, 44);
        Big(40, 40);
        Big(44, 40);
        "MTIC"u8.CopyTo(data.AsSpan(48));
        Big(68, 84);
        Big(72, 25);
        Big(76, 109);
        Big(80, 451);
        Big(84, 0x20158200);
        Big(88, 5);
        "A3064"u8.CopyTo(data.AsSpan(92));
        Big(97, 0x20158201);
        Big(101, 4);
        Big(105, 0x00110001);
        var payload = data.AsSpan(109);
        payload[0x35] = 1;
        payload[0x50] = 2;
        BinaryPrimitives.WriteInt32LittleEndian(payload[0x40..], 0x009102f0);
        BinaryPrimitives.WriteInt32LittleEndian(payload[0x4c..], 0x00110001);
        payload[0x51] = 2;
        payload[0x52] = 3;
        BinaryPrimitives.WriteUInt16LittleEndian(payload[0x73..], 1025);
        BinaryPrimitives.WriteUInt32LittleEndian(payload[0x7d..], uint.MaxValue);
        return data;
    }

    private static byte[] Export(byte[] data, int version, string firmware = "9B47", bool omit = false)
    {
        var offer = new byte[30];
        "MTIC\0\n\0\u0001"u8.CopyTo(offer);
        data.AsSpan(12, 16).CopyTo(offer.AsSpan(8));
        BinaryPrimitives.WriteInt32BigEndian(offer.AsSpan(24), data.Length);
        offer[29] = 1;
        return JsonSerializer.SerializeToUtf8Bytes(new
        {
            format = "librepods-mtic-diagnostics", version, rawEncoding = "base64",
            assets = new[] { new {
                peerModel = "A3063", activeFirmware = firmware, announcement = offer, header = data[..44],
                rows = new[] { new {
                    index = 0, descriptor = data[44..84], metadata = data[84..109], payload = data[109..],
                    omissions = omit ? new[] { "PAYLOAD_LIMIT" } : Array.Empty<string>(),
                    nativeEvent = 0x000f0001, model = "A3122",
                } },
            } },
        });
    }

    internal static void Run(Action<bool, string> check)
    {
        var data = AudioAsset();
        foreach (var input in new[] { data, Export(data, 1), Export(data, 2) })
        {
            var entry = ReceiverHistory.Decode(input).Entries.Single();
            check(entry is { Kind: "Timing", Side: 1, Role: 2 } &&
                entry.Values[3] is uint.MaxValue && entry.Values[5] is "1025 · 0 · 0 · 0 · 0",
                "Saved reports must use the original unsigned audio fields even when export hints disagree.");
        }
        check(ReceiverHistory.Decode(Export(data, 2, "9A348")).Skipped == 1 &&
            ReceiverHistory.Decode(Export(data, 2, omit: true)).Skipped == 1,
            "The importer must skip incomplete exports and other firmware layouts.");
        data[109 + 0x52] = 2;
        check(ReceiverHistory.Decode(data).Entries.Single().Kind == "Audio",
            "The five words are timing counts only for stream 2 and codec 3.");
        data[109 + 0x35] = 0;
        check(ReceiverHistory.Decode(data).Skipped == 1, "A bud report needs a verified side and role.");
        foreach (int start in new[] { -1, 0, 44, 84, 108, int.MaxValue })
        {
            var bad = AudioAsset();
            BinaryPrimitives.WriteInt32BigEndian(bad.AsSpan(76), start);
            try
            {
                ReceiverHistory.Decode(bad);
                check(false, "Reject overlapping or out-of-range report sections.");
            }
            catch (InvalidDataException) { }
        }
    }
}
