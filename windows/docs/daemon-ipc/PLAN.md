# WinUI and the dongle daemon

The WinUI client starts `ntpodsd-dongle.exe` and uses two local Windows
named pipes. USB playback and microphone samples travel through the Windows
audio endpoints. They do not cross these pipes.

| Pipe | Direction | Payload |
| --- | --- | --- |
| `\\.\pipe\NTPodsDongle-events` | Daemon to client | Snapshots, results and UI events |
| `\\.\pipe\NTPodsDongle-cmds` | Client to daemon | Commands and session messages |

Each pipe carries newline-delimited UTF-8 JSON. Windows pipe reads can
split lines. Keep command writes independent of blocking event reads.
The [server](../../daemon/src/ipc_server.rs) limits pending input and uses
separate writers so a slow client cannot hold up the whole daemon.

The historical `companion_status` request reads local preferences.
The daemon replies with `companion_preferences` and accepts a local edit via
`companion_set_preference`. Older phone pairing and transfer commands are
no longer part of the schema. Phone audio switching happens on the dongle.

## Connection lifecycle

[DaemonClient](../../winui/NTPods.WinUI/Ipc/DaemonClient.cs) waits for a full
snapshot before enabling control requests. A volume-only update cannot
establish a new session. Idle connections use Ping to detect a broken
command pipe even when events keep arriving.

The [USB connection](../../../docs/AIRPODS-PROTOCOL.md) has its own lifetime.
A fresh pipe may attach to an existing USB session. Conversely a board can
reappear with a new session while the pipe stays up. Match replies to the
request and the current device before updating controls. Discard stale
work on a disconnect. Closing a pipe releases the client. **Quit** requests
daemon shutdown.

## Find nearby

`start_nearby_finder` and `stop_nearby_finder` use the selected
`dongle-finder:<usb session>:<pair token>` as their device ID. The command
pipe owns its foreground request. Closing the pipe releases it. A new
AirPods control generation can retain the same USB session and pair.

The dongle health snapshot carries separate `nearby_finder` and
`case_finder` readings. Each has its own revision, identity, active and
paused flags, RSSI and age in milliseconds. Use each reading’s own time
of arrival when aging it. The case reading expires at 15 seconds.

The optional `case_keep_awake` preference uses the paired device ID
instead of the foreground ID. The health fields distinguish availability
(`case_keep_awake_supported`), opt-in (`case_keep_awake_enabled`) and
a verified case lease (`case_keep_awake_active`). A lease may be held
for background work without a foreground signal. The field
`case_keep_awake_remaining_ms` is null before the first matching report
or while disabled. Zero means the deadline passed. A new countdown
requires a close and reopen followed by a fresh report.

## Heart rate

The only heart rate field in the dongle health snapshot is `heart_rate_supported`. Send
`cmd=heart_rate` with `action` set to `start`, `renew` or `stop`, the current
`session`, `generation` and `pair_token`, a nonzero `request_id` unique to
the view, and `sent_at_ms` in UTC milliseconds. Keep the same target and
request ID until Stop. Start and Renew must arrive less than one second
after `sent_at_ms`. [WinUI](../../winui/NTPods.WinUI/Controls/HeartRateLease.cs)
renews about every 800 ms while the view is active.

The [server](../../daemon/src/ipc_server.rs) binds the command pipe to the
requesting process's single events pipe. Only that connection receives
`event=heart_rate` with the same target and request ID, `active`, nullable
`bpm`, `age_ms` and the reply time `as_of_ms`. Include delivery time when
checking [freshness](../../../docs/WINDOWS-AIRPODS-CONTROL-PROTOCOL.md#heart-rate).
Closing the command pipe ends the request. Reconnecting cannot resume it.

## Changing messages

Change [Rust](../../ipc/src/lib.rs) and [C#](../../winui/NTPods.WinUI/Ipc/Messages.cs)
together. Add cross-language fixtures to [test-ipc.ps1](../../tests/test-ipc.ps1)
and exercise loss, reconnection and command ordering in
[ClientSession](../../tests/ClientSession). Ship the client and daemon together.
