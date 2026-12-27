// SPDX-License-Identifier: GPL-3.0-or-later
// Windows port of LibrePods / NTPods dongle's airpods_catalog.py checks.
using System.Globalization;
using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Xml;
using System.Xml.Linq;

namespace NTPods.WinUI.Controls;

internal sealed class FirmwareCatalog(HttpClient http)
{
    private const int MaxCatalog = 256 * 1024;
    internal const int MaxPackage = 64 * 1024 * 1024;
    private const string Cdn = @"https://updates\.cdn-apple\.com/(?:[A-Za-z0-9_-]+/)+";
    private const string Archive = @"(?:[0-9a-f]{40}|[0-9a-f]{64})\.zip";
    private const string PlistDtd = """<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">""";
    private static readonly HashSet<string> AssetKeys =
    [
        "Build", "DeviceName", "FirmwareBundle", "FirmwareVersionBuild", "FirmwareVersionMajor",
        "FirmwareVersionMinor", "FirmwareVersionRelease", "FormatVersion", "TrainName", "_CompressionAlgorithm",
        "_DownloadSize", "_IsZipStreamable", "_MasteredVersion", "_Measurement", "_Measurement-SHA256",
        "_MeasurementAlgorithm", "_UnarchivedSize", "__BaseURL", "__CanUseLocalCacheServer", "__RelativePath",
        "__override_dupe__"
    ];

    internal static readonly FirmwareCatalog Apple = new(new HttpClient(new HttpClientHandler
    {
        AllowAutoRedirect = false,
        UseCookies = false
    }) { Timeout = Timeout.InfiniteTimeSpan });

    // Each key identifies one group in device-models.json. Pro 2 Lightning uses
    // a separate catalog ID that isn't the A-number advertised by either bud.
    private static readonly Dictionary<string, string> Catalogs = new()
    {
        ["A3064"] = "A3064", ["A2931"] = "A2618", ["A3048"] = "A3048",
        ["A3053"] = "A3053", ["A3056"] = "A3056", ["A3532"] = "A3532", ["A3440"] = "A3440"
    };

    internal static string? ForModels(string[] models)
    {
        string? found = null;
        foreach (string model in models)
        {
            if (!Catalogs.TryGetValue(model, out string? catalog)) continue;
            if (found != null) return null;
            found = catalog;
        }
        return found;
    }

    internal sealed record Offer(string Catalog, string Build, string Url, long Size, string Sha1, string? Sha256)
    {
        internal bool CanDownload => Size is > 0 and <= MaxPackage - 44 && Sha256 is { Length: 64 };
    }

    internal static string AssetType(string catalog)
    {
        if (!Catalogs.ContainsValue(catalog)) throw new InvalidDataException("Unsupported firmware catalog.");
        return "com.apple.MobileAsset.UARP." + catalog;
    }

    private static string Folder(string catalog) => AssetType(catalog).Replace('.', '_');

    internal async Task<Offer> CheckAsync(string catalog, CancellationToken token)
    {
        string folder = Folder(catalog);
        using var buffer = new MemoryStream();
        await FetchAsync($"https://mesu.apple.com/assets/macos/{folder}/{folder}.xml",
            buffer, MaxCatalog, 20, token).ConfigureAwait(false);
        return Latest(buffer.ToArray(), catalog);
    }

    internal async Task<string> DownloadAsync(Offer offer, string directory, CancellationToken token)
    {
        string folder = Folder(offer.Catalog);
        ReleaseOrder(offer.Build);
        if (!offer.CanDownload || !Matches(offer.Url, Cdn + folder + "/" + Archive) ||
            !Path.IsPathFullyQualified(directory)) throw new InvalidDataException("Invalid package.");

        token.ThrowIfCancellationRequested();
        Directory.CreateDirectory(directory);
        string destination = Path.Combine(directory, $"{offer.Catalog}-{offer.Build}.zip");
        string temporary = Path.Combine(directory, Path.GetRandomFileName());
        var file = new FileStream(temporary, FileMode.CreateNew, FileAccess.ReadWrite, FileShare.None,
            64 * 1024, FileOptions.Asynchronous);
        try
        {
            using (file)
            {
                await FetchAsync(offer.Url, file, offer.Size, 180, token).ConfigureAwait(false);
                if (file.Length != offer.Size) throw new InvalidDataException("Package length mismatch.");
                file.Position = 0;
                byte[] hash = await SHA256.HashDataAsync(file, token).ConfigureAwait(false);
                if (Convert.ToHexString(hash) != offer.Sha256) throw new InvalidDataException("Package hash mismatch.");
                file.Position = 0;
                FirmwarePackage.Verify(file, offer, token);
            }
            token.ThrowIfCancellationRequested();
            File.Move(temporary, destination, overwrite: true);
            return destination;
        }
        finally
        {
            File.Delete(temporary);
        }
    }

    private async Task FetchAsync(string url, Stream output, long limit, int seconds, CancellationToken token)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
        deadline.CancelAfter(TimeSpan.FromSeconds(seconds));
        using var response = await http.GetAsync(url, HttpCompletionOption.ResponseHeadersRead, deadline.Token)
            .ConfigureAwait(false);
        if (response.StatusCode != HttpStatusCode.OK || response.Content.Headers.ContentLength > limit)
            throw new InvalidDataException("Unexpected firmware response.");
        using var input = await response.Content.ReadAsStreamAsync(deadline.Token).ConfigureAwait(false);
        byte[] buffer = new byte[32 * 1024];
        int read;
        while ((read = await input.ReadAsync(buffer, deadline.Token).ConfigureAwait(false)) > 0)
        {
            limit -= read;
            if (limit < 0) throw new InvalidDataException("Response too large.");
            await output.WriteAsync(buffer.AsMemory(0, read), deadline.Token).ConfigureAwait(false);
        }
    }

    private static (int, char, int) ReleaseOrder(string build)
    {
        Match match = Regex.Match(build, @"\A([1-9][0-9]?)([A-Z])([0-9]{1,5})\z");
        if (!match.Success) throw new InvalidDataException("Unknown public release.");
        return (int.Parse(match.Groups[1].Value, CultureInfo.InvariantCulture), match.Groups[2].Value[0],
            int.Parse(match.Groups[3].Value, CultureInfo.InvariantCulture));
    }

    internal static Offer Latest(byte[] data, string catalog)
    {
        var root = Plist(data, MaxCatalog);
        if (Field(root, "AssetType") != AssetType(catalog) || Field(root, "FormatVersion", "integer") != "1" ||
            !root.TryGetValue("Assets", out var assets) || assets.Name != "array")
            throw new InvalidDataException("Unexpected catalog.");

        var newest = assets.Elements().Select(node => ParseAsset(node, catalog))
            .GroupBy(offer => ReleaseOrder(offer.Build)).OrderByDescending(group => group.Key).FirstOrDefault();
        if (newest == null || newest.Distinct().Count() != 1)
            throw new InvalidDataException("Missing or ambiguous public release.");
        return newest.First();
    }

    private static bool Matches(string input, string pattern) =>
        Regex.IsMatch(input, @"\A" + pattern + @"\z", RegexOptions.NonBacktracking);

    private static Offer ParseAsset(XElement node, string catalog)
    {
        var fields = Fields(node);
        string origin = Field(fields, "__BaseURL");
        string path = Field(fields, "__RelativePath");
        if (fields.Keys.Any(k => !AssetKeys.Contains(k)) || Field(fields, "DeviceName") != catalog ||
            Field(fields, "FormatVersion", "integer") != "1" || Field(fields, "_CompressionAlgorithm") != "zip" ||
            Field(fields, "_MeasurementAlgorithm") != "SHA-1" || !Matches(origin, Cdn) ||
            !Matches(path, Folder(catalog) + "/" + Archive) ||
            !long.TryParse(Field(fields, "_DownloadSize", "integer"), NumberStyles.None,
                CultureInfo.InvariantCulture, out long size) || size <= 0)
            throw new InvalidDataException("Unsupported firmware asset.");

        string Digest(string key, int length)
        {
            byte[] digest = Convert.FromBase64String(Field(fields, key, "data"));
            if (digest.Length != length) throw new InvalidDataException("Invalid catalog digest.");
            return Convert.ToHexString(digest);
        }

        return new(catalog, Field(fields, "Build"), origin + path, size, Digest("_Measurement", 20),
            fields.ContainsKey("_Measurement-SHA256") ? Digest("_Measurement-SHA256", 32) : null);
    }

    internal static Dictionary<string, XElement> Plist(byte[] bytes, int limit)
    {
        if (bytes.Length == 0 || bytes.Length > limit) throw new InvalidDataException("Invalid plist size.");
        string xml = new UTF8Encoding(false, true).GetString(bytes);
        int dtd = xml.IndexOf(PlistDtd, StringComparison.Ordinal);
        if (dtd >= 0) xml = xml.Remove(dtd, PlistDtd.Length);
        using var reader = XmlReader.Create(new StringReader(xml), new XmlReaderSettings
        {
            XmlResolver = null, DtdProcessing = DtdProcessing.Prohibit, MaxCharactersInDocument = limit
        });
        var root = XElement.Load(reader);
        if (root.Name != "plist" || root.Elements().Count() != 1) throw new InvalidDataException("Invalid plist.");
        return Fields(root.Elements().First());
    }

    private static Dictionary<string, XElement> Fields(XElement dict)
    {
        if (dict.Name != "dict") throw new InvalidDataException("Expected plist dictionary.");
        var fields = new Dictionary<string, XElement>();
        using var nodes = dict.Elements().GetEnumerator();
        while (nodes.MoveNext())
        {
            var key = nodes.Current;
            if (key.Name != "key" || key.HasElements || key.Value.Length == 0 ||
                !nodes.MoveNext() || !fields.TryAdd(key.Value, nodes.Current))
                throw new InvalidDataException("Missing or duplicate plist key.");
        }
        return fields;
    }

    internal static string Field(Dictionary<string, XElement> fields, string key, string type = "string")
    {
        if (!fields.TryGetValue(key, out var value) || value.Name != type || value.HasElements ||
            string.IsNullOrWhiteSpace(value.Value)) throw new InvalidDataException("Invalid plist field.");
        return value.Value.Trim();
    }
}
