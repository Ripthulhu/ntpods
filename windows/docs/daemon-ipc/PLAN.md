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

## Changing messages

Change [Rust](../../ipc/src/lib.rs) and [C#](../../winui/NTPods.WinUI/Ipc/Messages.cs)
together. Add cross-language fixtures to [test-ipc.ps1](../../tests/test-ipc.ps1)
and exercise loss, reconnection and command ordering in
[ClientSession](../../tests/ClientSession). Ship the client and daemon together.
