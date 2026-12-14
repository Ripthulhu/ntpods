using NTPods.WinUI.Ipc;

namespace NTPods.WinUI.Controls;

/// The arrival time is local. A report can describe audio from an earlier connection.
internal sealed class ReceiverHistory
{
    internal sealed record Entry(DongleReportRow Row, bool Imported, DateTimeOffset ReadAt, bool Unconfirmed);
    private readonly List<Entry> _entries = [];
    private (ulong Session, uint Generation, ulong Pair, string? Serial) _scope;
    private ulong _clientEpoch;
    private bool _enabled = true;
    internal IReadOnlyList<Entry> Entries => _entries;
    internal int Revision { get; private set; }

    private static (ulong, uint, ulong, string?) Scope(DongleState d) =>
        d is { Present: true, Selected: true, Connected: true, Ambiguous: false }
            ? (d.Session, d.Generation, d.PairToken, d.Serial) : default;

    internal bool Observe(DongleState d, ulong clientEpoch = 0, bool enabled = true)
    {
        var scope = Scope(d);
        if (_scope == scope && _clientEpoch == clientEpoch && _enabled == enabled) return false;
        _scope = scope;
        _clientEpoch = clientEpoch;
        _enabled = enabled;
        _entries.RemoveAll(e => !enabled || !e.Imported);
        // Invalidate pending dialogs, imports and reads even if the list was empty.
        Revision++;
        return true;
    }

    internal bool Matches(DongleState d) => _scope.Pair != 0 && _scope.Session != 0 && _scope.Generation != 0 &&
        _scope == Scope(d);

    internal bool Current(int revision, DongleState d, ulong clientEpoch, bool enabled, bool live) =>
        enabled && _enabled && revision == Revision && _clientEpoch == clientEpoch &&
        (live ? Matches(d) : _scope == Scope(d));

    internal static bool Idle(DongleState d) => d is { Selected: true, ControlsReady: true, Connected: true,
        Present: true, Ambiguous: false, Pending: false, PhoneConnected: false, MicrophoneActive: false,
        UsbPlayback: false, Streaming: false } && (d.Capabilities & 16) != 0 &&
        d.Health.Audio is { Pending: false, Streaming: false, MicrophoneActive: false,
            GameModeState: not ("pending" or "restoring") };

    public void Add(DongleReport report, bool imported)
    {
        var now = DateTimeOffset.Now;
        if (imported) _entries.RemoveAll(e => e.Imported);
        _entries.InsertRange(0, report.Rows.Reverse().Take(64).Select(row =>
            new Entry(row, imported, now, !imported && report.CompletionUnconfirmed)));
        if (_entries.Count > 64) _entries.RemoveRange(64, _entries.Count - 64);
        Revision++;
    }

    public void Clear()
    {
        _entries.Clear();
        Revision++;
    }

    public static string Kind(DongleReportRow row) => row.Event switch
    {
        0x000f0001 => "Case",
        0x00010000 => "Dsp",
        0x00110001 => row.Fields.ContainsKey("overwait_0") ? "Timing" : "Audio",
        0x00140000 => "Charge",
        0x00100000 => "Volume",
        0x00170000 => "Connection",
        0x00180000 => "Conversation",
        0x00190000 => "Daily",
        0x00220000 => "Click",
        0x00230000 => "Swipe",
        _ => "Unknown",
    };

    // Emit raw codes where enum meanings and physical units are unverified.
    public static string[] Values(DongleReportRow row)
    {
        string N(string key) => row.Fields.TryGetValue(key, out long value) ? value.ToString() : "—";
        string Charge(string side)
        {
            if (side.Length > 0 && N(side + "valid") != "1") return "—";
            return row.Fields.TryGetValue(side + "start_soc", out var from) && from is >= 0 and <= 100 &&
                row.Fields.TryGetValue(side + "end_soc", out var to) && to is >= 0 and <= 100
                ? $"{from}% → {to}%" : "—";
        }
        string Words(string prefix) => string.Join(" · ", Enumerable.Range(0, 5).Select(i => N($"{prefix}_{i}")));
        return Kind(row) switch
        {
            "Case" => [Charge(""), N("total_time_m"), Charge("l_"), Charge("r_"), N("power_src_type")],
            "Dsp" => [N("num_buds_in_ear"), N("host_error_code"), N("anc_error_code"), N("anc_adapt_count"), N("anc_freeze_count"),
                N("anc_noise_spl_avg"), N("anc_average_attn"), N("anc_wind_pwr_avg")],
            "Timing" or "Audio" => [N("stream_duration"), N("stream_type"), N("codec_type"), N("total_silent_packets"),
                N("total_loud_packets"), Words(Kind(row) == "Timing" ? "overwait" : "raw_73"),
                N("num_ulq_swaps_requested"), N("num_ulq_swaps_completed")],
            "Charge" => [N("total_requests"), N("total_sessions"), N("total_sessions_no_utc")],
            "Volume" => [N("num_manual_volumes"), N("num_auto_volumes"), N("num_av_user_more_change"), N("num_av_user_less_change"), N("num_av_user_undo_change")],
            "Connection" => [N("conn_event"), N("status_code"), N("connection_state"), N("audio_state"), N("num_connected_devices"),
                N("num_connections_since_boot"), N("page_timeout_count"), N("event_trigger"), N("time_since_last_swap")],
            "Conversation" => [N("cd_duration_s"), N("cd_end_trigger_reason"), N("num_false_transition"), N("cd_quiesce_duration_ms"), N("duration_mode_change_delay_ms")],
            "Daily" => [N("num_cd_trigger"), N("total_cd_session_duration_s"), N("num_cd_pause"), N("total_cd_pause_duration_s"),
                N("num_false_start"), N("num_false_transition"), N("num_cd_pause_hfp"), N("num_cd_pause_sourcepause")],
            "Click" => [N("event_name"), N("event_action"), N("error_code"), N("gest_duration"), N("gest_force_peak")],
            "Swipe" => [N("event_name"), N("event_action"), N("error_code"), N("swipe_prediction_duration"),
                N("swipe_start"), N("swipe_end"), N("force_peak"), N("num_consecutive_swipes")],
            _ => [],
        };
    }
}
