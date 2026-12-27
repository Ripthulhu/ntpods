using NTPods.WinUI.Controls;
using NTPods.WinUI.Ipc;

internal static class PlaybackModeChecks
{
    public static void Run(Action<bool, string> check)
    {
        var request = new PlaybackModeRequest();
        var fallback = new Snapshot
        {
            PlaybackPreferredMode = "aac_eld", PlaybackMode = "aac", PlaybackState = "ready",
            PlaybackAacBitrate = new() { BestEffort = false, Kbps = 320 },
            PlaybackAacEldBitrate = new() { BestEffort = true, Kbps = 192 }
        };
        check(request.DisplayedMode(fallback) == "aac_eld" && request.BitrateMode(fallback) == "aac",
            "AAC fallback must retain the ELD preference in the picker and expose the active AAC bitrate.");
        check(PlaybackModeRequest.BitrateFor(fallback, request.BitrateMode(fallback)).Kbps == 320,
            "Fallback bitrate controls must use the separately saved AAC value.");
        check(request.Begin(fallback, "aac") is { Mode: "aac" },
            "Choosing AAC during fallback must send a preference change even though AAC is already active.");
        request.Update(fallback);
        check(request.Requested == "aac", "The active fallback codec must not acknowledge a preference change.");
        fallback.PlaybackPreferredMode = "aac";
        request.Update(fallback);
        check(request.Requested is null && request.DisplayedMode(fallback) == "aac",
            "The saved AAC preference must acknowledge the request.");
        check(request.Begin(fallback, "aac") is null, "Selecting the saved preference must not restart playback.");

        check(request.Begin(fallback, "aac_eld") is { Mode: "aac_eld" }, "ELD remains selectable after saving AAC.");
        request.Update(fallback);
        check(request.PickerIndex(fallback, null) == 1 && request.BitrateMode(fallback) == "aac",
            "A delayed codec report must leave the new preference selected and the active bitrate controls in place.");
        fallback.PlaybackPreferredMode = "aac_eld";
        request.Update(fallback);
        check(request.Requested is null && request.DisplayedMode(fallback) == "aac_eld" && request.BitrateMode(fallback) == "aac",
            "An ELD preference must finish pending UI state even when playback falls back to AAC.");

        fallback.PlaybackState = "error";
        fallback.PlaybackError = "The AirPods cannot use this AAC bitrate.";
        check(request.BitrateMode(fallback) == "aac" && !PlaybackModeRequest.BitrateFor(fallback, request.BitrateMode(fallback)).BestEffort,
            "An AAC fallback bitrate error must expose the offending AAC manual setting, not the ELD preference.");
        request.Begin(fallback, "aac");
        request.Cancel();
        check(request.Requested is null && request.DisplayedMode(fallback) == "aac_eld",
            "A timeout or failed send must restore the confirmed preference.");

        var nextPair = new Snapshot { PlaybackPreferredMode = "aac_eld", PlaybackMode = "aac_eld", PlaybackState = "ready" };
        request.Update(nextPair);
        check(request.DisplayedMode(nextPair) == "aac_eld" && request.BitrateMode(nextPair) == "aac_eld",
            "An ELD-capable pair must display its active codec while retaining the same preference.");
        var legacy = new Snapshot { PlaybackMode = "aac" };
        check(request.DisplayedMode(legacy) == "aac", "Older backends must use their existing mode as the preference.");
        request.Begin(legacy, "aac_eld");
        legacy.PlaybackMode = "aac_eld";
        request.Update(legacy);
        check(request.Requested is null, "Older backend mode reports must still acknowledge requests.");
        Console.WriteLine("Playback preference and fallback controls checks passed.");
        foreach (string mode in new[] { "off", "automatic", "manual" })
        foreach (ushort kbps in new ushort[] { 128, 174, 256 })
            check(PlaybackLinkSettings.FromInput(mode, kbps) == new PlaybackLinkSettings { Mode = mode, Kbps = kbps },
                "Frame policy choices must preserve their exact bounded values.");
        foreach (double kbps in new[] { double.NaN, double.PositiveInfinity, 0, 127, 174.5, 257, 65536 })
            check(PlaybackLinkSettings.FromInput("manual", kbps) is null, "Invalid or incomplete frame limits must never be sent.");
        check(PlaybackLinkSettings.FromInput("unknown", 174) is null, "Unknown frame policies must be rejected.");
        check(Wire.ParseEvent("{\"event\":\"state\"}") is DaemonEvent.State { Snapshot.PlaybackLink: null },
            "A legacy daemon must not gain an enabled frame-policy control.");
        check(Wire.ParseEvent("{\"event\":\"state\"}") is DaemonEvent.State { Snapshot.PlaybackGameMode: null },
            "A legacy daemon must not gain an enabled Game Mode control.");
        foreach (string value in new[] { "false", "true" })
            check(Wire.ParseEvent("{\"event\":\"state\",\"playback_game_mode\":" + value + "}") is DaemonEvent.State state &&
                state.Snapshot.PlaybackGameMode == bool.Parse(value), "Game Mode must preserve the saved boolean.");
        foreach (string value in new[] { "1", "\"false\"", "{}", "[]" })
            check(Wire.ParseEvent("{\"event\":\"state\",\"playback_game_mode\":" + value + "}") is null,
                "Malformed Game Mode values must be rejected.");
        var game = new Snapshot { PlaybackGameMode = false, PlaybackNativeDriver = true };
        check(SetPlaybackGameModeCmd.ForTarget(game, 15) is null &&
            !Wire.ToLine(new SetPlaybackGameModeCmd { Enabled = true }).Contains("target_ms"),
            "The original Game Mode toggle must work without target support or changing the saved target.");
        check(SetPlaybackGameModeCmd.TargetsMs.SequenceEqual(new ushort[] { 15, 30, 60 }),
            "Game Mode must offer both low buffer settings and the 60 ms default.");
        foreach (bool enabled in new[] { false, true })
        foreach (ushort target in SetPlaybackGameModeCmd.TargetsMs)
        {
            game.PlaybackGameMode = enabled;
            game.PlaybackGameTargetMs = (ushort)(target == 60 ? 15 : 60);
            game.PlaybackBufferTargetMs = target;
            var change = SetPlaybackGameModeCmd.ForTarget(game, target)
                ?? throw new InvalidOperationException($"Could not select the {target} ms Game Mode target.");
            check(change.Enabled == enabled && change.TargetMs == target && !change.Matches(game),
                "Changing the saved target preserves the switch, and a live buffer report cannot acknowledge the edit.");
            game.PlaybackGameTargetMs = target;
            check(change.Matches(game) && SetPlaybackGameModeCmd.ForTarget(game, target) is null,
                "Only a saved target change should finish the edit. Re-selecting it must not restart audio.");
            game.PlaybackGameMode = !enabled;
            check(!change.Matches(game), "The target alone cannot confirm a different Game Mode preference.");
        }
        foreach (string value in new[] { "-1", "0", "16", "20", "150", "65536", "15.5", "\"15\"" })
            check(Wire.ParseEvent("{\"event\":\"state\",\"playback_game_target_ms\":" + value + "}") is null,
                "Unsupported Game Mode targets must be rejected.");
        check(SetPlaybackGameModeCmd.ForTarget(game, 20) is null, "Unknown targets must not be sent.");
        foreach (string link in new[] { "{}", "{\"mode\":\"unknown\",\"kbps\":174}", "{\"mode\":\"manual\",\"kbps\":127}", "{\"mode\":\"automatic\",\"kbps\":257}", "{\"mode\":\"off\",\"kbps\":null}" })
            check(Wire.ParseEvent("{\"event\":\"state\",\"playback_link\":" + link + "}") is null,
                "Malformed frame policies must fail closed.");
        CheckAdaptiveBuffer(check);
        CheckReports(check);
    }

    private static void CheckAdaptiveBuffer(Action<bool, string> check)
    {
        var s = new Snapshot { PlaybackNativeDriver = true, PlaybackGameMode = false, PlaybackGameTargetMs = 15, PlaybackMode = "aac_eld" };
        check(SetPlaybackGameModeCmd.ForAdaptive(s, true) is null &&
            SetPlaybackGameModeCmd.ForTarget(s, 60) is { Adaptive: null } &&
            !Wire.ToLine(new SetPlaybackGameModeCmd { Enabled = true }).Contains("adaptive"),
            "Older backends and ordinary Game Mode toggles must leave adaptive preferences untouched.");
        foreach (string value in new[] { "1", "0", "\"true\"", "{}", "[]" })
            check(Wire.ParseEvent("{\"event\":\"state\",\"playback_game_adaptive\":" + value + "}") is null,
                "Only a boolean or missing adaptive preference is valid.");
        foreach (bool enabled in new[] { false, true })
        foreach (ushort target in new ushort[] { 15, 30 })
        {
            s.PlaybackGameMode = enabled;
            s.PlaybackGameTargetMs = target;
            s.PlaybackGameAdaptive = false;
            var change = SetPlaybackGameModeCmd.ForAdaptive(s, true) ?? throw new InvalidOperationException("Missing adaptive command.");
            s.PlaybackBufferTargetMs = 60;
            check(change.Enabled == enabled && change.Adaptive == true && change.TargetMs is null && !change.Matches(s),
                "An adaptive edit must preserve the switch and manual target. A live buffer change cannot acknowledge it.");
            s.PlaybackGameAdaptive = true;
            check(change.Matches(s) && SetPlaybackGameModeCmd.ForAdaptive(s, true) is null &&
                SetPlaybackGameModeCmd.ForAdaptive(s, false) is { Adaptive: false, TargetMs: null },
                "The saved adaptive preference acknowledges the edit and remains reversible.");
            var manual = SetPlaybackGameModeCmd.ForTarget(s, 60) ?? throw new InvalidOperationException("Missing manual command.");
            s.PlaybackGameTargetMs = 60;
            check(manual.Adaptive == false && !manual.Matches(s) && !SetPlaybackGameModeCmd.CanAdapt(s),
                "A 60 ms target disables adaptation and waits for both explicit changes.");
            s.PlaybackGameAdaptive = false;
            check(manual.Matches(s), "The fixed 60 ms setting must clear the pending change.");
        }
        s.PlaybackGameTargetMs = 15;
        s.PlaybackMode = "aac";
        s.PlaybackPreferredMode = "aac_eld";
        check(!SetPlaybackGameModeCmd.CanAdapt(s), "An AAC fallback must not offer AAC-ELD adaptation.");
        s.PlaybackMode = "aac_eld";
        s.PlaybackNativeDriver = false;
        check(SetPlaybackGameModeCmd.ForAdaptive(s, true) is null, "Adaptive buffering needs native playback.");
    }

    private static void CheckReports(Action<bool, string> check)
    {
        var s = new Snapshot
        {
            Connected = true, PlaybackNativeDriver = true, PlaybackAvailable = true, AudioOutputReady = true,
            PlaybackMode = "aac", PlaybackPreferredMode = "aac_eld", PlaybackState = "ready",
            PlaybackAacEldBitrate = new() { BestEffort = true, Kbps = 256, Variable = true },
            PlaybackGameMode = true, PlaybackGameTargetMs = 15, PlaybackBufferTargetMs = 30,
            PlaybackBitrateKbps = 220, PlaybackDelayReporting = true, PlaybackDelayTenthsMs = 437
        };
        s.Dongle.Health.Audio = new() { Pending = true, Codec = 3, Bitrate = 192000, ReportedDelayTenthsMs = 120 };
        check(PlaybackReport.From(s) == new PlaybackReport("AAC", 220, false, 43.7m) && PlaybackModeRequest.ProfileIdle(s),
            "The active AAC rate and receiver delay must ignore the preferred codec, buffer targets and attached dongle.");
        s.PlaybackMode = "aac_eld";
        s.PlaybackBitrateKbps = 256;
        check(PlaybackReport.From(s) == new PlaybackReport("AAC-ELD", 256, true, 43.7m),
            "Variable playback shows the reported limit without claiming an average rate.");
        s.PlaybackGameTargetMs = 60;
        s.PlaybackBufferTargetMs = null;
        s.PlaybackBufferError = "Could not set the receiver buffer.";
        check(PlaybackModeRequest.GameModeFailed(s) && PlaybackModeRequest.Retry(s) is null &&
            PlaybackReport.From(s).DelayMs == 43.7m,
            "A ready stream can fail to apply the saved 60 ms target without losing its actual delay or needing a playback retry.");
        s.LinkStale = true;
        check(!PlaybackModeRequest.GameModeFailed(s), "An old link cannot report a current Game Mode failure.");
        s.LinkStale = false;
        s.PlaybackGameMode = false;
        check(!PlaybackModeRequest.GameModeFailed(s), "A diagnostic buffer error must not enable an alert for disabled Game Mode.");
        s.PlaybackGameMode = true;
        s.PlaybackBufferError = null;
        s.PlaybackBufferTargetMs = 60;
        check(!PlaybackModeRequest.GameModeFailed(s) && PlaybackModeRequest.ShowGameMode(s),
            "A successful buffer update restores the saved Game Mode summary.");
        s.PlaybackBitrateKbps = null;
        s.PlaybackDelayReporting = false;
        check(PlaybackReport.From(s) is { Kbps: null, DelayMs: null },
            "Saved settings must never fill in a missing bitrate or unsupported delay.");
        s.PlaybackDelayReporting = true;
        foreach (ushort? delay in new ushort?[] { null, 0, ushort.MaxValue })
        {
            s.PlaybackDelayTenthsMs = delay;
            check(PlaybackReport.From(s).DelayMs is null, "Unknown receiver delay must stay blank.");
        }
        s.PlaybackDelayTenthsMs = 1;
        check(PlaybackReport.From(s).DelayMs == 0.1m, "Preserve the tenths of a millisecond in an AirPods report.");
        s.AudioOutputReady = false;
        check(PlaybackReport.From(s) == default, "The selected output must be ready before displaying live values.");
        s.AudioOutputReady = true;
        s.LinkStale = true;
        check(PlaybackReport.From(s) == default, "Stale snapshots cannot supply live playback details.");
        s.LinkStale = false;
        s.PlaybackState = "error";
        check(PlaybackReport.From(s) == default && PlaybackModeRequest.Retry(s) is RetryPlaybackCmd,
            "A playback failure clears old readings and retries the native output.");
        s.MicState = "recovering";
        check(PlaybackModeRequest.Retry(s) is null, "A playback retry must wait for microphone recovery.");

        var source = new Snapshot();
        var d = source.Dongle;
        d.Selected = d.Present = d.Connected = d.ControlsReady = d.Health.Available = true;
        d.Session = 1;
        d.Generation = 2;
        d.Capabilities = 16;
        d.Health.Audio = new() { Codec = 2, RequestedCodec = 2, Streaming = true, Bitrate = 173600,
            ReportedDelayTenthsMs = 251, GameModeSupported = true, GameModeRequested = true, GameModeState = "failed" };
        var board = DongleHealthPresentation.Project(source);
        foreach (bool adaptive in new[] { false, true })
            check(DongleHealthPresentation.Route(source, board.DeviceId, new SetPlaybackGameModeCmd { Enabled = true, Adaptive = adaptive }) is null,
                "The dongle must reject even an explicit adaptive opt-out.");
        check(PlaybackReport.From(board) == new PlaybackReport("AAC", 173.6m, false, 25.1m),
            "Use the board's full reported rate and delay while streaming.");
        check(!PlaybackModeRequest.ProfileIdle(board) &&
            PlaybackModeRequest.Retry(board) is SetPlaybackGameModeCmd { Enabled: true, TargetMs: null },
            "A failed Game Mode change retries the switch even when streaming prevents a codec change.");
        var off = new SetPlaybackGameModeCmd { Enabled = false };
        d.Health.Audio = new() { Codec = 2, Streaming = true, GameModeRequested = true, GameModeState = "unsupported" };
        board = DongleHealthPresentation.Project(source);
        check(board.PlaybackGameMode == true && PlaybackModeRequest.ShowGameMode(board) &&
            DongleHealthPresentation.Route(source, board.DeviceId, off) is DongleHealthCmd &&
            DongleHealthPresentation.Route(source, board.DeviceId, new SetPlaybackGameModeCmd { Enabled = true }) is null,
            "A retained USB request must allow Off but refuse On after Game Mode support drops.");
        d.MicrophoneActive = true;
        check(DongleHealthPresentation.Route(source, board.DeviceId, off) is null,
            "Clearing a retained request must still respect the USB microphone guard.");
        d.MicrophoneActive = false;
        d.Health.Audio = new() { Codec = 2, GameModeRequested = true, GameModeState = "failed" };
        check(PlaybackModeRequest.Retry(DongleHealthPresentation.Project(source)) is null,
            "Retry cannot turn Game Mode on while the USB connection is unsupported.");
        d.Health.Audio = new() { RequestedCodec = 2, Codec = 2, Bitrate = 173600, ReportedDelayTenthsMs = 251 };
        board = DongleHealthPresentation.Project(source);
        check(off.Matches(board) && !PlaybackModeRequest.ShowGameMode(board),
            "The USB Off receipt must finish the pending change before the unsupported switch disappears.");
        check(PlaybackReport.From(board) == default && PlaybackModeRequest.Retry(board) is null,
            "An idle board does not carry over the previous stream or offer a stale retry.");
        var request = new PlaybackModeRequest();
        request.Begin(board, "aac_eld");
        request.Update(board);
        check(request.PickerIndex(board, null) == 1 && request.BitrateMode(board) == "aac",
            "Board snapshots must not replace a pending AAC-ELD choice with the preceding AAC preference.");
        request.Cancel();
        check(request.PickerIndex(board, null) == 0 && request.PickerIndex(board, 1) == 3,
            "A rejected preference restores the reported codec, while a pending SBC profile remains selected.");
    }
}
