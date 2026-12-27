using Microsoft.Data.Sqlite;
using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;
using NTPods.WinUI.Services;

static void Check(bool condition, string message)
{
    if (!condition) throw new InvalidOperationException(message);
}

var data = new HeartRateGraphData();
var now = new DateTime(2026, 1, 1, 12, 0, 0);
Check(data.Nearest(.5, false, now) == -1 && data.Points(0).Count == 0, "Empty charts have no selected reading.");
var raw = Enumerable.Range(0, 10_000).Select(i => (now.AddSeconds(i), (ushort)(60 + i % 40))).ToArray();
raw[1234] = (raw[1234].Item1, 180);
Check(data.SetSamples(raw), "New history must refresh the cached chart data.");
Check(data.Minimum == 60 && data.Maximum == 180 && data.Average == (int)Math.Round(raw.Average(point => point.Item2)),
    "Statistics must retain raw readings that disappear into graph buckets.");
var points = data.Points(100);
Check(points.Count == 100 && ReferenceEquals(points, data.Points(100)), "Pointer inspection must reuse downsampled points.");
Check(!data.SetSamples(raw) && ReferenceEquals(points, data.Points(100)), "Identical snapshots must not invalidate the graph cache.");
int selected = data.Nearest(1234d / 9999, false, now);
Check(selected == 1234 && data.Samples[selected].Bpm == 180, "Selection must return the exact sample, not a bucket average.");
Check(data.Nearest(-2, false, now) == 0 && data.Nearest(2, false, now) == 9999, "Selection must clamp to real endpoints.");
Check(data.Points(50).Count == 50 && !ReferenceEquals(points, data.Points(50)), "Resize must rebuild only the point buckets.");
data.SetSamples([(now.AddSeconds(-50), 65), (now.AddSeconds(-10), 75), (now.AddSeconds(-1), 85)]);
Check(data.Nearest(.5, true, now) == 1 && data.Nearest(.98, true, now) == 2 && data.Nearest(0, true, now) == 0,
    "Live selection must follow timestamps across missing samples.");
Check(data.Points(100).Count == 3 && data.Points(100)[1].Bpm == 75, "Small data sets must preserve every sample.");
data.SetSamples([]);
Check(data.Points(100).Count == 0 && data.Minimum == 0 && data.Nearest(1, false, now) == -1, "Clearing history must clear cached points and selection.");
Console.WriteLine("Heart-rate graph caching, exact readings and timestamp selection checks passed.");

var live = new HeartRateLiveState();
var at = DateTimeOffset.FromUnixTimeMilliseconds(1_700_000_000_000);
var snapshot = new Snapshot
{
    DeviceId = "0011223344AA", Connected = true, HeartRateEnabled = true, HeartRate = 72,
    HeartRateTimestampMs = (ulong)at.ToUnixTimeMilliseconds()
};
live.Update(snapshot, at);
snapshot.HeartRate = 95;
live.Update(snapshot, at);
Check(live.Current(at) == 72 && live.Samples.Single().Bpm == 72, "Duplicate timestamps cannot change the displayed BPM.");
snapshot.HeartRateTimestampMs -= 20_000;
live.Update(snapshot, at);
Check(live.Current(at) == 72, "An old packet cannot clear a newer reading.");
Check(live.Current(at.AddMilliseconds(9999)) == 72 && live.Current(at.AddSeconds(10)) is null,
    "The live display must expire at the daemon's ten-second cutoff.");
live.Update(snapshot, at.AddSeconds(-20));
Check(live.Samples.Single() == (at.UtcDateTime.AddSeconds(-20), 95), "A clock correction must release future samples.");
snapshot.DeviceId = "0011223344BB";
snapshot.HeartRate = 75;
live.Update(snapshot, at.AddSeconds(-20));
Check(live.Samples.Single().Bpm == 75 && live.DeviceId == snapshot.DeviceId, "A new pair cannot inherit the last reading.");
snapshot.Connected = false;
live.Update(snapshot, at);
Check(live.Enabled && live.Samples.Count == 0 && live.Current(at) is null, "A disconnect clears readings but preserves the opt-in.");

using var database = new SqliteConnection("Data Source=:memory:");
database.Open();
using (var cmd = database.CreateCommand())
{
    cmd.CommandText = """
        CREATE TABLE sessions(id INTEGER PRIMARY KEY, device TEXT, started_at INTEGER, ended_at INTEGER);
        CREATE TABLE samples(id INTEGER PRIMARY KEY, session_id INTEGER, ts INTEGER, bpm INTEGER, confidence INTEGER);
        INSERT INTO sessions VALUES (1,'00:11:22:33:44:aa',1000,NULL),(2,'00:11:22:33:44:bb',4000,6000);
        INSERT INTO samples VALUES (1,1,1000,70,160),(2,1,3000,80,160),(3,2,4000,90,160);
        """;
    cmd.ExecuteNonQuery();
}
var first = HeartRateHistory.Address("0011223344AA")!;
var second = HeartRateHistory.Address(snapshot.DeviceId)!;
Check(HeartRateHistory.Address("") is null && HeartRateHistory.Address("000000000000") is null &&
    HeartRateHistory.Address("not-a-device") is null, "Missing or malformed IDs must not load stored history.");
var session = HeartRateHistory.Sessions(database, first, default, limit: 1).Single();
Check(session is { Id: 1, Count: 2, Avg: 75 } && (session.End - session.Start).TotalSeconds == 2,
    "Filter by pair before the limit and use the last reading for open sessions.");
Check(HeartRateHistory.Samples(database, second, session.Id, default).Count == 0,
    "A previous pair's selected session must not load for the new pair.");
Check(HeartRateHistory.Samples(database, first, session.Id, default).Select(x => x.Bpm).SequenceEqual(new ushort[] { 70, 80 }),
    "The selected pair's original readings must remain available.");
Console.WriteLine("Heart-rate freshness, clock correction and per-pair history checks passed.");
