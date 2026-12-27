using NTPods.WinUI.Ipc;

namespace NTPods.WinUI.Controls;

internal sealed class HeartRateLiveState
{
    public const long FreshForMs = 10_000;
    private ulong? _latestTimestamp;
    private ushort? _latestBpm;
    public string DeviceId { get; private set; } = "";
    public bool Enabled { get; private set; }
    public List<(DateTime At, ushort Bpm)> Samples { get; } = new();

    public void Update(Snapshot snapshot, DateTimeOffset now)
    {
        Enabled = snapshot.HeartRateEnabled;
        if (DeviceId != snapshot.DeviceId || !snapshot.Connected || !Enabled)
        {
            Clear();
            DeviceId = snapshot.DeviceId;
            if (!snapshot.Connected || !Enabled) return;
        }

        Expire(now);
        if (snapshot.HeartRate is not ushort bpm || snapshot.HeartRateTimestampMs is not ulong timestamp)
        {
            _latestBpm = null;
            return;
        }
        if (timestamp <= _latestTimestamp || bpm is < 30 or > 220 || !Fresh(timestamp, now)) return;
        if (Samples.Count == 120) Samples.RemoveAt(0);
        Samples.Add((DateTimeOffset.FromUnixTimeMilliseconds((long)timestamp).UtcDateTime, bpm));
        _latestTimestamp = timestamp;
        _latestBpm = bpm;
    }

    private void Clear()
    {
        _latestTimestamp = null;
        _latestBpm = null;
        Samples.Clear();
    }

    private static bool Fresh(ulong timestamp, DateTimeOffset now) =>
        timestamp <= (ulong)now.ToUnixTimeMilliseconds() && (ulong)now.ToUnixTimeMilliseconds() - timestamp < FreshForMs;

    public ushort? Current(DateTimeOffset now) =>
        _latestTimestamp is ulong timestamp && Fresh(timestamp, now) ? _latestBpm : null;

    public void Expire(DateTimeOffset now)
    {
        // A clock correction must not block new samples behind a future timestamp.
        if (_latestTimestamp > (ulong)now.ToUnixTimeMilliseconds()) Clear();
        var cutoff = now.UtcDateTime.AddMinutes(-1);
        Samples.RemoveAll(sample => sample.At < cutoff);
    }
}
