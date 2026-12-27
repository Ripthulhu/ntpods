// SPDX-License-Identifier: GPL-3.0-or-later
using System.Buffers.Binary;
using System.IO.Compression;
using System.Xml.Linq;
using static NTPods.WinUI.Controls.FirmwareCatalog;

namespace NTPods.WinUI.Controls;

internal static class FirmwarePackage
{
    private const string Payload = "AssetData/Firmware.acsw/";
    private const int MaxInfo = 8192;

    // Called only after checking the exact length and SHA-256 of the entire ZIP.
    // Inspect the named entries in place. Never extract paths from the archive.
    internal static void Verify(Stream stream, Offer offer, CancellationToken token)
    {
        using var archive = new ZipArchive(stream, ZipArchiveMode.Read, leaveOpen: true);
        ZipArchiveEntry Entry(string name)
        {
            var entries = archive.Entries.Where(entry => entry.FullName == name).Take(2).ToArray();
            if (entries.Length != 1) throw new InvalidDataException("Missing or duplicate firmware file.");
            return entries[0];
        }

        Dictionary<string, XElement> Info(string name)
        {
            var entry = Entry(name);
            if (entry.Length is <= 0 or > MaxInfo) throw new InvalidDataException("Invalid bundle metadata.");
            using var input = entry.Open();
            byte[] data = new byte[entry.Length];
            input.ReadExactly(data);
            if (input.ReadByte() != -1) throw new InvalidDataException("Bundle metadata too long.");
            return Plist(data, MaxInfo);
        }

        var bundle = Info("Info.plist");
        var payload = Info(Payload + "Info.plist");
        if (Field(bundle, "CFBundleIdentifier") != AssetType(offer.Catalog) ||
            Field(payload, "CFBundleIdentifier") != "com.apple.accessory.updater.payload." + offer.Catalog ||
            Field(payload, "FirmwareImageFile") != "firmware.uarp")
            throw new InvalidDataException("Unexpected firmware bundle.");

        var image = Entry(Payload + "firmware.uarp");
        if (image.Length < 44 || image.Length > MaxPackage - offer.Size)
            throw new InvalidDataException("Unexpected firmware size.");
        using var file = image.Open();
        VerifyImage(file, image.Length, offer.Build, token);
    }

    private static void VerifyImage(Stream file, long length, string build, CancellationToken token)
    {
        // All fields are unsigned big-endian words. Widen before adding offsets.
        byte[] buffer = new byte[32 * 1024];
        long Word(int offset) => BinaryPrimitives.ReadUInt32BigEndian(buffer.AsSpan(offset));
        file.ReadExactly(buffer, 0, 44);
        long size = Word(8), branch = Word(16), rows = Word(40);
        if (Word(0) != 3 || Word(4) != 44 || size < 44 || size > length || branch > 25 ||
            build != FormattableString.Invariant($"{Word(12)}{(char)('A' + branch)}{Word(20)}") ||
            Word(24) != 0 || Word(28) + Word(32) > size || Word(36) != 44 ||
            rows is < 40 or > 40 * 65535 || rows % 40 != 0 || 44 + rows > size)
            throw new InvalidDataException("Unexpected firmware header or build.");

        bool earbuds = false;
        for (int i = 0; i < rows; i += 40)
        {
            token.ThrowIfCancellationRequested();
            file.ReadExactly(buffer, 0, 40);
            long offset = Word(32), count = Word(36);
            if (Word(0) != 40 || Word(24) + Word(28) > size ||
                offset + count > size || count > 0 && offset < 44 + rows)
                throw new InvalidDataException("Invalid firmware table.");
            if (Word(4) == 0x46544142 && count > 0) earbuds = true; // FTAB
        }
        if (!earbuds) throw new InvalidDataException("No earbud image.");
        for (long remaining = size - 44 - rows; remaining > 0; remaining -= buffer.Length)
        {
            token.ThrowIfCancellationRequested();
            file.ReadExactly(buffer, 0, (int)Math.Min(remaining, buffer.Length));
        }
    }
}
