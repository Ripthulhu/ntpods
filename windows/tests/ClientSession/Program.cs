using System.Diagnostics;
using System.IO.Pipes;
using System.Text;
using System.Text.Json;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

static void Check(bool value, string message)
{
    if (!value) throw new Exception(message);
}

static async Task Until(Func<bool> predicate)
{
    using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(10));
    while (!predicate()) await Task.Delay(10, timeout.Token);
}

static void CheckDongleService()
{
    var d = new DongleState { Serial = "BOARD", PairedDeviceId = "010203040506", Session = 1, PairToken = 2,
        Generation = 3, Selected = true, Present = true, Connected = true, ControlsReady = true };
    var first = ServiceTarget.From(d, 1)!;
    Check(first != null && DongleService.Idle(d), "Ready dongle was blocked");
    d.Streaming = true;
    Check(!DongleService.Idle(d), "Streaming update allowed");
    d.Streaming = false;
    d.MicrophoneActive = true;
    Check(!DongleService.Idle(d), "Mic update allowed");
    d.MicrophoneActive = false;
    d.Generation++;
    var next = ServiceTarget.From(d, 2);
    Check(first != next && first!.SamePair(next), "Reconnection cannot preserve consent to write");
    d.PairedDeviceId = "111213141516";
    Check(!first!.SamePair(ServiceTarget.From(d, 2)), "Result carried across pairs");
    d.Ambiguous = true;
    Check(ServiceTarget.From(d, 2) is null, "Ambiguous board accepted");

    var check = DongleService.Parse("""{"status":"Available","case":true,"family":"A3064","build":"9B47","connection":7,"versions":[{"model":"A3122","active":"8B41"}],"signing":true}""");
    Check(check.CanInstall && !check.CanVerify && check.Signing, "Confirmed offer unavailable");
    Check(!(check with { Case = false }).CanInstall && !(check with { Case = null }).CanInstall,
        "An earbud operation reused an offer for a signed case");
    Check(DongleService.Parse("""{"progress":"Preflight"}""").Progress == "Preflight", "Lost signing service check");
    var pending = check.FirmwareResult(new("Unconfirmed", "9B47"));
    Check(!pending.CanInstall && pending.CanVerify, "Unconfirmed result offered a second write");
    Check(pending.Versions == null, "Reused pre-install versions after losing the reply");
    var readback = pending.FirmwareResult(DongleService.Parse(
        """{"status":"Unconfirmed","build":"9B47","versions":[{"model":"A3122","active":"8B41","staged":"9B47"}]}"""));
    Check(readback.CanVerify && !readback.CanInstall &&
        readback.Versions is [{ Model: "A3122", Active: "8B41", Staged: "9B47" }], "Lost staged case version");
    try { pending.FirmwareResult(new("Unconfirmed", "9B46")); throw new Exception("Accepted a different build"); }
    catch (InvalidDataException) { }
    Check(DongleService.Parse("""{"progress":"CloseCase"}""").Progress == "CloseCase", "Lost case cue");
    foreach (var line in new[] { """{"status":"Available"}""", """{"status":"BufferSet","buffer":99}""",
        """{"progress":"Unknown"}""", """{"status":"Installed","build":"bad"}""", """{"status":"MicRead","counts":[5]}""" })
    {
        try { DongleService.Parse(line); throw new Exception("Invalid service reply accepted"); }
        catch (InvalidDataException) { }
    }
}

static void CheckDongleTools()
{
    var d = new DongleState { Connected = true, ControlsReady = true, Streaming = true, Codec = 2 };
    Check(DongleService.ToolBlockReason(d, "mic") == "Unavailable", "Typed feature missing");
    d.Capabilities = 16;
    Check(DongleService.ToolBlockReason(d, "buffer") is null &&
        DongleService.ToolBlockReason(d, "buffer", saveBuffer: true) == "Busy", "Streaming must allow reads only");
    Check(DongleService.ToolBlockReason(d, "restart") == "RestartHelp", "AAC restart offered");
    d.Codec = 3;
    Check(DongleService.ToolBlockReason(d, "restart") is null, "AAC-ELD restart blocked");
    d.Health.Audio = new() { MicrophoneActive = true };
    Check(DongleService.ToolBlockReason(d, "restart") == "RestartHelp", "Restart during microphone use");
    d.Streaming = false;
    Check(DongleService.ToolBlockReason(d, "buffer", saveBuffer: true) == "Busy", "Buffer save during capture");
    d.Health.Audio = new() { GameModeState = "pending", GameModeRequested = true };
    Check(DongleService.ToolBlockReason(d, "buffer", saveBuffer: true) is null, "Paused Game Mode blocked a save");
    d.Health.Audio = null;
    Check(DongleService.ToolBlockReason(d, "charge") == "ChargeRequired", "Missing charging report accepted");
    d.Health.DeviceControls[0x3B] = 2;
    Check(DongleService.ToolBlockReason(d, "charge") == "ChargeRequired", "Charging opt-out ignored");
    d.Health.DeviceControls[0x3B] = 1;
    Check(DongleService.ToolBlockReason(d, "charge") is null, "Charging opt-in ignored");
    Check(DongleService.Parse("""{"status":"ChargeRequired"}""").Status == "ChargeRequired", "Lost charging help");
    d.ControlsReady = false;
    Check(DongleService.ToolBlockReason(d, "buffer", saveBuffer: true) == "Changed", "Lost connection during save");
}

CheckDongleService();
CheckDongleTools();

if (args is ["--commands-only", var commandName])
{
    using var commands = new NamedPipeServerStream(commandName + "-cmds", PipeDirection.In, 1, PipeTransmissionMode.Byte, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
    Task connected = commands.WaitForConnectionAsync();
    Console.WriteLine("commands-ready");
    await Console.Out.FlushAsync();
    await connected.WaitAsync(TimeSpan.FromSeconds(10));
    using var reader = new StreamReader(commands);
    Check(await reader.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(10)) is null, "Mismatched servers must not receive a handshake or command.");
    return;
}

if (args is ["--fixture", var childName, var holdText])
{
    using var fixture = new Fixture(childName);
    await fixture.Connect();
    await fixture.ReadHandshake();
    await fixture.State();
    while (await fixture.Read() is { } message)
    {
        if (JsonDocument.Parse(message).RootElement.GetProperty("cmd").GetString() != "shutdown") continue;
        // Stand in for the backend's asynchronous audio recovery before process exit.
        await Task.Delay(int.Parse(holdText));
        return;
    }
    return;
}

if (args is ["--starting"])
{
    await Task.Delay(TimeSpan.FromSeconds(30));
    return;
}

if (args is ["--recovering", var recoveringChildName])
{
    using (var fixture = new Fixture(recoveringChildName))
    {
        await fixture.Connect();
        await fixture.ReadHandshake();
        await fixture.State();
        await fixture.Read();
    }
    await Task.Delay(TimeSpan.FromSeconds(30));
    return;
}

Check(OperatingSystem.IsWindows(), "Named-pipe process identity tests require Windows.");
{
    var session = new SnapshotChanges();
    Snapshot Report(int level, bool muted = false, uint generation = 1, bool pending = false,
        bool mic = false, string extra = "", ulong pair = 4)
    {
        string line = $$"""
            {"event":"state","dongle":{"serial":"TEST","selected":true,"session":3,"present":true,
            "connected":true,"usb_audio_available":true,"generation":{{generation}},"pair_token":{{pair}},
            "output_volume":{"percent":{{level}},"muted":{{JsonSerializer.Serialize(muted)}}},
            "pending":{{JsonSerializer.Serialize(pending)}}},"mic_available":{{JsonSerializer.Serialize(mic)}}{{extra}}}
            """;
        return ((DaemonEvent.State)Wire.ParseEvent(line, session)!).Snapshot;
    }

    Check(!Report(3, pair: 0).VolumeOnly && !Report(4, pair: 0).VolumeOnly,
        "Endpoint updates before pair discovery must not skip the full refresh.");
    Check(!Report(5).VolumeOnly, "A newly identified pair needs a full refresh.");
    for (int level = 6; level <= 100; level++)
        Check(Report(level).VolumeOnly, "A slider burst must not refresh unrelated controls.");
    Check(Report(100, true).VolumeOnly, "Mute changes belong to the volume card.");
    Check(!Report(99, generation: 2).VolumeOnly, "Never skip a change of owner.");
    Check(!Report(98, pending: true).VolumeOnly && !Report(97).VolumeOnly, "Preserve command transitions.");
    Check(!Report(96, mic: true).VolumeOnly, "Process other state changes after the volume object.");
    Check(!Report(95, mic: true, extra: ",\"future\":true").VolumeOnly, "New fields must trigger a full refresh.");
    session = new();
    Check(!Report(94, mic: true, extra: ",\"future\":true").VolumeOnly, "A new pipe needs its own baseline.");
}
var name = "ntpods-test-" + Guid.NewGuid().ToString("N");
await using (var client = new DaemonClient(name + "-events", name + "-cmds", () => null))
{
    int disconnected = 0;
    ulong firstEpoch = 0, secondEpoch = 0;
    Snapshot? last = null;
    DaemonEvent.PairedLid? lastLid = null;
    CompanionPreferences? lastPreferences = null;
    client.ConnectionChanged += connected => { if (!connected) Interlocked.Increment(ref disconnected); };
    client.SnapshotReceived += snapshot => Volatile.Write(ref last, snapshot);
    client.PairedLidReceived += lid => Volatile.Write(ref lastLid, lid);
    client.CompanionPreferencesReceived += preferences => Volatile.Write(ref lastPreferences, preferences);
    Check(!client.Send(new SetVolumeCmd { Percent = 99 }), "Offline commands must be rejected.");
    Check(!client.RequestPreferences(), "An offline preference query must not be queued for a later session.");
    using (var first = new Fixture(name))
    {
        client.Start();
        await first.Connect();
        await first.ReadHandshake();
        Check(!client.IsReady && !client.Send(new SetVolumeCmd { Percent = 98 }), "Two connected pipes are not ready before a fresh snapshot.");
        Check(!client.RequestPreferences(), "A preference query requires authoritative state readiness.");
        Check(!client.SetCompanionPreference("theme", "dark"), "Offline preference edits must not enter a reconnecting command queue.");
        await first.State();
        await Until(() => client.IsReady);
        await first.Event("""{"event":"companion_preferences","preferences":{"device_id":"001122334455","records":[{"key":"cache_disconnected_battery","rev":"ffffffffffffffff","origin":"pc","value":false}]}}""");
        await Until(() => Volatile.Read(ref lastPreferences) is { Records.Length: 1 });
        Check(Volatile.Read(ref lastPreferences)?.Boolean("cache_disconnected_battery") == false,
            "The local battery preference must reach the app without a phone.");
        Check(client.Send(new PingCmd()), "Receipt-only projection must leave the command queue idle.");
        Check((await first.Read()) == "{\"cmd\":\"ping\"}", "Receiving a preference must not echo it as an edit.");
        Check(client.SetCompanionPreference("conversation_policy", new ConversationPolicy
            { Mode = "relative", First = "43.25", Second = "19.8", PauseMedia = true }, "001122334455", ulong.MaxValue),
            "An explicit selected-pair preference can enter the current ready session.");
        using (var preferenceCommand = JsonDocument.Parse((await first.Read())!))
        {
            var command = preferenceCommand.RootElement;
            Check(command.GetProperty("cmd").GetString() == "companion_set_preference" &&
                command.GetProperty("device_id").GetString() == "001122334455" &&
                command.GetProperty("request_id").GetUInt64() == ulong.MaxValue &&
                command.GetProperty("value").GetProperty("first").GetString() == "43.25",
                "The real writer must preserve canonical strings, selected pair and full request correlation.");
        }
        firstEpoch = client.SessionEpoch;
        Check(firstEpoch > 0, "The first pipe session needs an identity for queued UI callbacks.");
        Check(client.RequestPreferences(), "A ready session can request its local preferences.");
        using (var query = JsonDocument.Parse((await first.Read())!))
            Check(query.RootElement.GetProperty("cmd").GetString() == "companion_status",
                "The preference helper must preserve the daemon wire command.");
        await first.Event("{\"event\":\"paired_lid\",\"device_id\":\"001122334455\",\"lid_open\":false,\"sequence\":2}");
        await Until(() => Volatile.Read(ref lastLid) is not null);
        Check(Volatile.Read(ref lastLid) is DaemonEvent.PairedLid("001122334455", false, 2),
            "A paired lid edge must reach the client with its exact owner and order.");
        DaemonEvent.HeartRate? rate = null;
        client.HeartRateReceived += reply => Volatile.Write(ref rate, reply);
        await first.Event("""{"event":"heart_rate","session":1,"generation":2,"pair_token":3,"request_id":4,"active":true,"bpm":70,"age_ms":50,"as_of_ms":1000}""");
        await Until(() => Volatile.Read(ref rate) != null);
        Check(Volatile.Read(ref rate) is DaemonEvent.HeartRate(1, 2, 3, 4, true, 70, 50, 1000),
            "A private heart-rate response must retain the target and age.");
        var abandoned = new HeartRateCmd { Action = "start", Session = 1, Generation = 2, PairToken = 3, RequestId = 4 };
        Check(client.Send(abandoned, firstEpoch, new CancellationToken(canceled: true)),
            "The expired command must reach the queue for this check.");
        Check(client.Send(new SetVolumeCmd { Percent = 30 }), "A ready connection accepts commands.");
        Check((await first.Read())!.Contains("\"percent\":30"), "Discard an abandoned sensor request and deliver the next command.");
        int before = Volatile.Read(ref disconnected);
        first.Commands.Dispose();
        // No user command: the idle probe must notice a closed command direction.
        await Until(() => Volatile.Read(ref disconnected) > before);
        Check(!client.IsReady && Volatile.Read(ref last) is { Connected: false }, "Command-pipe loss must invalidate the whole session.");
        Check(Volatile.Read(ref lastPreferences) is { DeviceId: null, Records.Length: 0 },
            "Command-pipe loss must retire local preferences from that session.");
        Check(!client.Send(new SetVolumeCmd { Percent = 97 }), "Commands during reconnect must not be stored for later.");
    }
    using (var second = new Fixture(name))
    {
        await second.Connect();
        await second.ReadHandshake();
        Check(!client.IsReady, "Reconnecting must wait for new authoritative state.");
        await second.State();
        await Until(() => client.IsReady);
        secondEpoch = client.SessionEpoch;
        Check(secondEpoch > firstEpoch, "A replacement pipe session must retire queued callbacks from the previous one.");
        Check(Volatile.Read(ref lastPreferences) is { DeviceId: null, Records.Length: 0 },
            "A fresh snapshot must not revive another pair's settings.");
        await second.Event("""{"event":"companion_preferences","preferences":{"device_id":"aabbccddeeff","records":[{"key":"theme","rev":"0000000000000001","origin":"pc","value":"dark"}]}}""");
        await Until(() => Volatile.Read(ref lastPreferences) is { DeviceId: "aabbccddeeff" });
        Check(Volatile.Read(ref lastPreferences)?.Find("theme")?.GetString() == "dark",
            "The new session receives local settings.");
        await Until(() => Volatile.Read(ref last)?.SessionEpoch == secondEpoch);
        Check(!client.Send(new SetVolumeCmd { Percent = 95 }, firstEpoch) &&
            !client.Send(new ToggleMuteCmd(), firstEpoch), "Stale volume or mute actions must not reach a replacement session.");
        Check(client.Send(new SetVolumeCmd { Percent = 55 }, secondEpoch), "Fresh volume changes must still work.");
        Check((await second.Read())!.Contains("\"percent\":55"), "Queued commands from the old session must not replay.");
        int before = Volatile.Read(ref disconnected);
        for (int i = 0; i < 64; i++) client.Send(new SetVolumeCmd { Percent = 40 });
        second.Events.Dispose();
        await Until(() => Volatile.Read(ref disconnected) > before);
        Check(!client.IsReady, "Events-pipe loss must also disable commands.");
        Check(Volatile.Read(ref lastPreferences) is { DeviceId: null, Records.Length: 0 },
            "Events-pipe loss must also clear the previous pair's settings.");
    }
    using (var third = new Fixture(name))
    {
        await third.Connect();
        await third.ReadHandshake();
        await third.State();
        await Until(() => client.IsReady);
        Check(client.SessionEpoch > secondEpoch, "Each replacement pipe session needs a newer identity.");
        client.Send(new SetVolumeCmd { Percent = 56 });
        Check((await third.Read())!.Contains("\"percent\":56"), "A burst queued before events loss must not cross into a new session.");
    }
}

static async Task CheckStalledSession(bool sendState)
{
    var name = "ntpods-stall-" + Guid.NewGuid().ToString("N");
    await using var client = new DaemonClient(name + "-events", name + "-cmds", () => null);
    int disconnected = 0;
    client.ConnectionChanged += connected => { if (!connected) Interlocked.Increment(ref disconnected); };
    using (var stalled = new Fixture(name))
    {
        client.Start();
        await stalled.Connect();
        await stalled.ReadHandshake();
        int before = Volatile.Read(ref disconnected);
        if (sendState)
        {
            await stalled.State();
            await Until(() => client.IsReady);
            // Fill the unread pipe without reaching the 256-message queue limit.
            var large = new { cmd = "ping", padding = new string('x', 8192) };
            for (int i = 0; i < 16; i++) Check(client.Send(large), "Could not queue the blocked write.");
        }
        await Until(() => Volatile.Read(ref disconnected) > before);
        Check(!client.IsReady, "A missing first state or stalled write must retire both pipes.");
    }
    using var next = new Fixture(name);
    await next.Connect();
    await next.ReadHandshake();
    await next.State();
    await Until(() => client.IsReady);
    Check(client.Send(new PingCmd()) && await next.Read() == "{\"cmd\":\"ping\"}",
        "A stalled session must reconnect without replaying its backlog.");
}

await Task.WhenAll(CheckStalledSession(false), CheckStalledSession(true));

for (int attempt = 0; attempt < 5; attempt++)
{
    string mismatch = "ntpods-pid-test-" + Guid.NewGuid().ToString("N");
    using var events = new NamedPipeServerStream(mismatch + "-events", PipeDirection.Out, 1, PipeTransmissionMode.Byte, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
    var start = new ProcessStartInfo(Environment.ProcessPath!) { UseShellExecute = false, CreateNoWindow = true, RedirectStandardError = true, RedirectStandardOutput = true };
    start.ArgumentList.Add("--commands-only");
    start.ArgumentList.Add(mismatch);
    using var process = Process.Start(start)!;
    Task<string> childError = process.StandardError.ReadToEndAsync();
    // Accept on both pipes before starting the client. PID rejection can close either immediately.
    Check(await process.StandardOutput.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(10)) == "commands-ready",
        "The command fixture must be accepting connections before the mismatch test starts.");
    await using var client = new DaemonClient(mismatch + "-events", mismatch + "-cmds", () => null);
    int ready = 0;
    client.ConnectionChanged += connected => { if (connected) Interlocked.Increment(ref ready); };
    Task eventsConnected = events.WaitForConnectionAsync();
    client.Start();
    await eventsConnected.WaitAsync(TimeSpan.FromSeconds(10));
    await process.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(10));
    Check(process.ExitCode == 0 && ready == 0 && !client.IsReady,
        $"Pipes from two backend processes must never form a ready session. Exit={process.ExitCode}, ready={ready}, IsReady={client.IsReady}. {await childError}");
}

foreach (bool timeout in new[] { false, true })
{
    string fixtureName = "ntpods-shutdown-test-" + Guid.NewGuid().ToString("N");
    var start = new ProcessStartInfo(Environment.ProcessPath!) { UseShellExecute = false, CreateNoWindow = true };
    start.ArgumentList.Add("--fixture");
    start.ArgumentList.Add(fixtureName);
    start.ArgumentList.Add("800");
    using var process = Process.Start(start)!;
    int respawns = 0;
    await using var client = new DaemonClient(fixtureName + "-events", fixtureName + "-cmds",
        () => { Interlocked.Increment(ref respawns); return null; });
    client.Start();
    await Until(() => client.IsReady);
    var elapsed = Stopwatch.StartNew();
    if (timeout)
    {
        bool failed = false;
        try { await client.ShutdownAsync(TimeSpan.FromMilliseconds(150)); }
        catch (TimeoutException) { failed = true; }
        Check(failed && !process.HasExited, "An expired shutdown wait must report failure and leave recovery running.");
    }
    else
    {
        await client.ShutdownAsync(TimeSpan.FromSeconds(4));
        Check(process.HasExited && elapsed.ElapsedMilliseconds >= 650, "Quit must wait for backend recovery and actual process exit.");
        Check(respawns == 0, "A successful shutdown must never respawn the daemon.");
    }
    await process.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(5));
    Check(process.ExitCode == 0, "The fake backend must exit cleanly.");
}

await using (var absent = new DaemonClient("ntpods-absent-" + Guid.NewGuid(), "ntpods-absent-" + Guid.NewGuid(),
    () => throw new Exception("Quit must not start a missing backend.")))
{
    absent.Start();
    await absent.ShutdownAsync();
    Check(!absent.IsReady, "A missing backend must allow Quit without becoming ready.");
}

string crashedName = "ntpods-crashed-" + Guid.NewGuid().ToString("N");
var crashedStart = new ProcessStartInfo(Environment.ProcessPath!) { UseShellExecute = false, CreateNoWindow = true };
crashedStart.ArgumentList.Add("--fixture");
crashedStart.ArgumentList.Add(crashedName);
crashedStart.ArgumentList.Add("100");
using (var process = Process.Start(crashedStart)!)
await using (var client = new DaemonClient(crashedName + "-events", crashedName + "-cmds", () => null, () => !process.HasExited))
{
    client.Start();
    await Until(() => client.IsReady);
    process.Kill();
    await process.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(5));
    await Until(() => !client.IsReady);
    await client.ShutdownAsync();
    Check(process.HasExited, "An exited former backend must not prevent Quit.");
}

string recoveringName = "ntpods-recovering-" + Guid.NewGuid().ToString("N");
var recoveringStart = new ProcessStartInfo(Environment.ProcessPath!) { UseShellExecute = false, CreateNoWindow = true };
recoveringStart.ArgumentList.Add("--recovering");
recoveringStart.ArgumentList.Add(recoveringName);
using (var process = Process.Start(recoveringStart)!)
await using (var client = new DaemonClient(recoveringName + "-events", recoveringName + "-cmds", () => null))
{
    try
    {
        client.Start();
        await Until(() => client.IsReady);
        Check(client.Send(new PingCmd()), "The live fixture must receive its disconnect trigger.");
        await Until(() => !client.IsReady);
        bool failed = false;
        try { await client.ShutdownAsync(); }
        catch (TimeoutException) { failed = true; }
        Check(failed && !process.HasExited,
            "An authenticated backend must stay protected after pipe loss, even without a lifetime mutex.");
    }
    finally
    {
        if (!process.HasExited) process.Kill();
        await process.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(5));
    }
}

foreach (bool spawnedHere in new[] { false, true })
{
    string startingName = "ntpods-starting-" + Guid.NewGuid().ToString("N");
    var start = new ProcessStartInfo(Environment.ProcessPath!) { UseShellExecute = false, CreateNoWindow = true };
    start.ArgumentList.Add("--starting");
    Process? process = spawnedHere ? null : Process.Start(start)!;
    await using var client = new DaemonClient(startingName + "-events", startingName + "-cmds",
        () => spawnedHere ? process = Process.Start(start)! : null,
        () => !spawnedHere && process is { HasExited: false });
    try
    {
        client.Start();
        await Until(() => process is not null);
        bool failed = false;
        try { await client.ShutdownAsync(); }
        catch (TimeoutException) { failed = true; }
        Check(failed && process is { HasExited: false },
            spawnedHere ? "Quit must wait for a spawned backend that has not created its singleton or pipes yet."
                : "A live backend with unavailable pipes must not be mistaken for an absent backend.");
    }
    finally
    {
        if (process is { HasExited: false }) process.Kill();
        if (process is not null) await process.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(5));
        if (!spawnedHere) process?.Dispose();
    }
}
Console.WriteLine("IPC session checks passed: readiness, local preferences, both pipe failures, no stale replay, shutdown delivery, absent/exited backends, startup guards and bounded recovery failure.");

sealed class Fixture : IDisposable
{
    public NamedPipeServerStream Events { get; }
    public NamedPipeServerStream Commands { get; }
    private readonly StreamReader _reader;
    private readonly StreamWriter _writer;

    public Fixture(string name)
    {
        Events = new NamedPipeServerStream(name + "-events", PipeDirection.Out, 1, PipeTransmissionMode.Byte, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
        Commands = new NamedPipeServerStream(name + "-cmds", PipeDirection.In, 1, PipeTransmissionMode.Byte, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
        _reader = new StreamReader(Commands, Encoding.UTF8, false, leaveOpen: true);
        _writer = new StreamWriter(Events, new UTF8Encoding(false), leaveOpen: true);
    }
    public async Task Connect()
    {
        await Task.WhenAll(Events.WaitForConnectionAsync(), Commands.WaitForConnectionAsync()).WaitAsync(TimeSpan.FromSeconds(10));
        _writer.AutoFlush = true;
    }
    public async Task ReadHandshake()
    {
        if (!(await Read())!.Contains("\"cmd\":\"hello\"") || !(await Read())!.Contains("\"cmd\":\"get_state\""))
            throw new Exception("Each new pipe session must begin with its own handshake.");
    }
    public Task State() => _writer.WriteLineAsync("{\"event\":\"state\",\"connected\":true,\"mic_available\":true}");
    public Task Event(string line) => _writer.WriteLineAsync(line);
    public async Task<string?> Read() => await _reader.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(10));
    public void Dispose()
    {
        _reader.Dispose();
        try { _writer.Dispose(); } catch (ObjectDisposedException) { }
        Events.Dispose();
        Commands.Dispose();
    }
}

namespace NTPods.WinUI.Services
{
    internal static class OverlayText { public static string Resolve(string body) => body; }
}
