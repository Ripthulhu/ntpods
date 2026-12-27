using System.Buffers.Binary;
using System.IO.Compression;
using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Xml;
using NTPods.WinUI.Controls;

// All catalog, ZIP and UARP data are synthetic. No external service or hardware.
const string folder = "com_apple_MobileAsset_UARP_A3064";
const string origin = "https://updates.cdn-apple.com/2026/test/";
const string dtd = """<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">""";
string path = folder + "/" + new string('a', 64) + ".zip";
byte[] package = Archive();
string measurement = $"<key>_Measurement-SHA256</key><data>{Convert.ToBase64String(SHA256.HashData(package))}</data>";
string row = $"""
    <dict><key>DeviceName</key><string>A3064</string><key>Build</key><string>9B47</string>
    <key>FormatVersion</key><integer>1</integer><key>_CompressionAlgorithm</key><string>zip</string>
    <key>_MeasurementAlgorithm</key><string>SHA-1</string>
    <key>_Measurement</key><data>{Convert.ToBase64String(new byte[20])}</data>{measurement}
    <key>_DownloadSize</key><integer>{package.Length}</integer>
    <key>__BaseURL</key><string>{origin}</string><key>__RelativePath</key><string>{path}</string></dict>
    """;
string Catalog(string rows) => $"""
    {dtd}<plist><dict><key>AssetType</key><string>com.apple.MobileAsset.UARP.A3064</string>
    <key>FormatVersion</key><integer>1</integer><key>Assets</key><array>{rows}</array></dict></plist>
    """;
FirmwareCatalog.Offer Parse(string xml) => FirmwareCatalog.Latest(Encoding.UTF8.GetBytes(xml), "A3064");

static void Require(bool expected, string message)
{
    if (!expected) throw new Exception(message);
}

static async Task Reject(Func<Task> action)
{
    try { await action(); }
    catch (Exception ex) when (ex is InvalidDataException or FormatException or XmlException or EndOfStreamException) { return; }
    throw new Exception("Invalid firmware input was accepted.");
}

using var models = typeof(FirmwareCatalog).Assembly.GetManifestResourceStream("ntpods.device-models.json")!;
using var json = JsonDocument.Parse(models);
var lookup = json.RootElement.EnumerateArray().Select(entry =>
    entry.GetProperty("models").EnumerateArray().Select(model => model.GetString()!).ToArray())
    .SelectMany(group => group.Select(model => (model, catalog: FirmwareCatalog.ForModels(group))))
    .ToDictionary(item => item.model, item => item.catalog);
string[] families =
[
    "A3064 A3063 A3064 A3065", "A2618 A2698 A2699 A2931", "A3048 A3047 A3048 A3049",
    "A3053 A3050 A3053 A3054", "A3056 A3055 A3056 A3057", "A3532 A3531 A3532 A3533", "A3440 A3439 A3440 A3441"
];
foreach (string family in families)
{
    string[] ids = family.Split(' ');
    foreach (string model in ids.Skip(1)) Require(lookup[model] == ids[0], model);
    string xml = Catalog(row).Replace("A3064", ids[0]);
    Require(FirmwareCatalog.Latest(Encoding.UTF8.GetBytes(xml), ids[0]).Catalog == ids[0], ids[0]);
}
Require(lookup.Values.Count(id => id != null) == 21 && !lookup.ContainsKey("A2618"), "Unverified model");
Require(FirmwareCatalog.ForModels(["A3053", "A3056"]) == null, "Ambiguous group");
Require(Parse(Catalog(row + row.Replace("9B47", "9B9") + row)).Build == "9B47", "Numeric release order");
Require(Parse(Catalog(row + row.Replace("9B47", "10A1"))).Build == "10A1", "Major release order");
var unavailable = Parse(Catalog(row.Replace(measurement, "")));
Require(!unavailable.CanDownload, "SHA-1 only");
foreach (string bad in new[]
{
    Catalog(""), Catalog(row.Replace("A3064", "A3065")), Catalog(row.Replace("9B47", "9B47a")),
    Catalog(row.Replace("<key>Build", "<key>Build</key><string>9B47</string><key>Build")),
    Catalog(row.Replace("</dict>", "<key>PrerequisiteBuild</key><string>8A1</string></dict>")),
    Catalog(row.Replace(origin, "https://updates.cdn-apple.com.example.invalid/2026/")),
    Catalog(row.Replace(path, "../file.zip")), Catalog(row.Replace(origin, origin + "../")),
    Catalog(row + row.Replace(measurement, "")), Catalog(row).Replace("UARP.A3064", "UARP.A3048"),
    Catalog(row).Replace(dtd, "<!DOCTYPE plist [<!ENTITY x 'test'>]>"),
    Catalog(row.Replace(measurement, "<key>_Measurement-SHA256</key><data>AA==</data>"))
}) await Reject(() => Task.FromResult(Parse(bad)));

var mock = new OfflineHandler { Body = Encoding.UTF8.GetBytes(Catalog(row)) };
using var http = new HttpClient(mock);
var service = new FirmwareCatalog(http);
var offer = await service.CheckAsync("A3064", default);
Require(mock.Requests.Single() == $"https://mesu.apple.com/assets/macos/{folder}/{folder}.xml", "Check only");
mock.Status = HttpStatusCode.Redirect;
await Reject(() => service.CheckAsync("A3064", default));
mock.Status = HttpStatusCode.OK;
mock.Body = new byte[256 * 1024 + 1];
await Reject(() => service.CheckAsync("A3064", default));
var scratch = Directory.CreateTempSubdirectory("ntpods-verify-");
try
{
    Task<string> Download(FirmwareCatalog.Offer item) => service.DownloadAsync(item, scratch.FullName, default);
    int calls = mock.Requests.Count;
    await Reject(() => Download(unavailable));
    await Reject(() => Download(offer with { Size = FirmwareCatalog.MaxPackage }));
    await Reject(() => Download(offer with { Catalog = "../A3064" }));
    await Reject(() => Download(offer with { Build = "../9B47" }));
    await Reject(() => Download(offer with { Url = origin + "../" + path }));
    Require(mock.Requests.Count == calls, "Invalid requests blocked before HTTP");
    mock.Body = package;
    await Reject(() => Download(offer with { Size = package.Length - 1 }));
    await Reject(() => Download(offer with { Size = package.Length + 1 }));
    await Reject(() => Download(offer with { Sha256 = new string('0', 64) }));
    foreach (byte[] bytes in new[]
    {
        "invalid archive"u8.ToArray(), Archive(model: "A3048"), Archive(revision: 48), Archive(tag: 0),
        Archive(offset: 83), Archive(offset: uint.MaxValue), Archive(duplicate: true), Archive(truncated: true)
    })
    {
        mock.Body = bytes;
        await Reject(() => Download(offer with { Size = bytes.Length, Sha256 = Convert.ToHexString(SHA256.HashData(bytes)) }));
    }

    using var cancel = new CancellationTokenSource();
    mock.Body = package;
    mock.OnRequest = cancel.Cancel;
    try
    {
        await service.DownloadAsync(offer, scratch.FullName, cancel.Token);
        throw new Exception("Ignored cancellation");
    }
    catch (OperationCanceledException) when (cancel.IsCancellationRequested) { }
    mock.OnRequest = null;
    Require(!scratch.EnumerateFileSystemInfos().Any(), "Temporary file leaked");
    string result = await Download(offer);
    Require(mock.Requests.Last() == origin + path, "Unexpected download location");
    Require(result == Path.Combine(scratch.FullName, "A3064-9B47.zip"), "Cache filename");
    await Reject(() => Download(offer with { Sha256 = new string('0', 64) }));
    Require(File.ReadAllBytes(result).SequenceEqual(package) && scratch.GetFiles().Length == 1, "Cache corrupted");
}
finally
{
    foreach (var file in scratch.GetFiles()) file.Delete();
    scratch.Delete();
}
Console.WriteLine("Firmware catalog and package checks passed offline.");

static byte[] Archive(string model = "A3064", uint revision = 47, uint tag = 0x46544142,
    uint offset = 84, bool duplicate = false, bool truncated = false)
{
    using var output = new MemoryStream();
    using (var zip = new ZipArchive(output, ZipArchiveMode.Create, leaveOpen: true))
    {
        void Write(string name, byte[] bytes)
        {
            using var stream = zip.CreateEntry(name).Open();
            stream.Write(bytes);
        }
        byte[] Info(string id, string extra = "") => Encoding.UTF8.GetBytes(
            $"<plist><dict><key>CFBundleIdentifier</key><string>{id}.{model}</string>{extra}</dict></plist>");
        Write("Info.plist", Info("com.apple.MobileAsset.UARP"));
        Write("AssetData/Firmware.acsw/Info.plist", Info("com.apple.accessory.updater.payload",
            "<key>FirmwareImageFile</key><string>firmware.uarp</string>"));
        uint[] words = [3, 44, 85, 9, 1, revision, 0, 0, 0, 44, 40, 40, tag, 0, 0, 0, 0, 0, 0, offset, 1];
        byte[] image = new byte[truncated ? 84 : 88];
        for (int i = 0; i < words.Length; i++) BinaryPrimitives.WriteUInt32BigEndian(image.AsSpan(i * 4), words[i]);
        Write("AssetData/Firmware.acsw/firmware.uarp", image);
        if (duplicate) Write("AssetData/Firmware.acsw/firmware.uarp", image);
    }
    return output.ToArray();
}

sealed class OfflineHandler : HttpMessageHandler
{
    internal List<string> Requests { get; } = [];
    internal required byte[] Body { get; set; }
    internal HttpStatusCode Status { get; set; } = HttpStatusCode.OK;
    internal Action? OnRequest { get; set; }
    protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken token)
    {
        Requests.Add(request.RequestUri!.AbsoluteUri);
        OnRequest?.Invoke();
        token.ThrowIfCancellationRequested();
        return Task.FromResult(new HttpResponseMessage(Status) { Content = new ByteArrayContent(Body) });
    }
}
