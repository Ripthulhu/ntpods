using System;
using System.Collections.Generic;
using System.IO;
using Microsoft.Data.Sqlite;

namespace NTPods.WinUI.Services;

/// Read-only access to the daemon's heart-rate tracking database
/// (%LOCALAPPDATA%\NTPods\heart-rate.sqlite3, written by ntpodsd's hrdb.rs).
/// The daemon owns the writes; the app only reads, and WAL lets both run at once.
public static class HeartRateHistory
{
    public sealed record Session(long Id, DateTime Start, DateTime End, int Count, int Min, int Avg, int Max);

    private static string DbPath => Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "NTPods", "heart-rate.sqlite3");

    private static DateTime FromUnixMs(long ms) => DateTimeOffset.FromUnixTimeMilliseconds(ms).UtcDateTime;

    private static Task<List<T>> ReadAsync<T>(string deviceId, CancellationToken cancellation,
        Func<SqliteConnection, string, List<T>> read) => Task.Run(() =>
    {
        if (Address(deviceId) is not { } address || !File.Exists(DbPath)) return [];
        try
        {
            using var c = new SqliteConnection(new SqliteConnectionStringBuilder
                { DataSource = DbPath, Mode = SqliteOpenMode.ReadOnly }.ToString());
            c.Open();
            return read(c, address);
        }
        catch (Exception error) when (error is SqliteException or ArgumentOutOfRangeException or InvalidCastException or OverflowException or FormatException)
        {
            return [];
        }
    }, cancellation);

    // Snapshot IDs are compact hex. The daemon stores lowercase colon-separated addresses.
    internal static string? Address(string deviceId) =>
        deviceId is { Length: 12 } && deviceId != "000000000000" && deviceId.All(Uri.IsHexDigit)
            ? string.Join(":", Enumerable.Range(0, 6).Select(i => deviceId.Substring(i * 2, 2))).ToLowerInvariant()
            : null;

    public static Task<List<Session>> SessionsAsync(string deviceId, CancellationToken cancellation) =>
        ReadAsync(deviceId, cancellation, (c, address) => Sessions(c, address, cancellation));

    public static Task<List<(DateTime At, ushort Bpm)>> SamplesAsync(string deviceId, long sessionId, CancellationToken cancellation) =>
        ReadAsync(deviceId, cancellation, (c, address) => Samples(c, address, sessionId, cancellation));

    internal static List<Session> Sessions(SqliteConnection c, string address, CancellationToken cancellation, int limit = 50)
    {
        var list = new List<Session>();
        using var cmd = c.CreateCommand();
        cmd.CommandText =
            @"SELECT s.id, s.started_at, COALESCE(s.ended_at, MAX(x.ts)), COUNT(x.id), MIN(x.bpm), AVG(x.bpm), MAX(x.bpm)
              FROM sessions s JOIN samples x ON x.session_id = s.id
              WHERE s.device = $device
              GROUP BY s.id ORDER BY s.started_at DESC, s.id DESC LIMIT $limit";
        cmd.Parameters.AddWithValue("$device", address);
        cmd.Parameters.AddWithValue("$limit", limit);
        using var r = cmd.ExecuteReader();
        while (r.Read())
        {
            cancellation.ThrowIfCancellationRequested();
            list.Add(new Session(r.GetInt64(0), FromUnixMs(r.GetInt64(1)), FromUnixMs(r.GetInt64(2)),
                r.GetInt32(3), r.GetInt32(4), (int)Math.Round(r.GetDouble(5)), r.GetInt32(6)));
        }
        return list;
    }

    internal static List<(DateTime At, ushort Bpm)> Samples(SqliteConnection c, string address, long sessionId, CancellationToken cancellation)
    {
        var list = new List<(DateTime, ushort)>();
        using var cmd = c.CreateCommand();
        cmd.CommandText =
            @"SELECT x.ts, x.bpm FROM samples x JOIN sessions s ON s.id = x.session_id
              WHERE s.device = $device AND s.id = $id ORDER BY x.ts, x.id";
        cmd.Parameters.AddWithValue("$device", address);
        cmd.Parameters.AddWithValue("$id", sessionId);
        using var r = cmd.ExecuteReader();
        while (r.Read())
        {
            cancellation.ThrowIfCancellationRequested();
            list.Add((FromUnixMs(r.GetInt64(0)), (ushort)r.GetInt32(1)));
        }
        return list;
    }
}
