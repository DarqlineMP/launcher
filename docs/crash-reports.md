# Crash reports

The DarqlineMP client leaves two kinds of files that tell the launcher how a game session ended. The client sends
nothing; the launcher sends a report only with the player's approval ([Sending](#sending)). All paths are under
`%LOCALAPPDATA%\DarqlineMP`.

## Session marker

| Item | Value |
|---|---|
| Path | `Logs\session-<pid>-<process_start>.json` |
| Written | When the client starts in the game process, before it touches the game |
| Removed | By the client when the game exits normally. A crash or hang the client recorded keeps it |
| Left behind | The session ended abnormally: a crash, a hang the player ended, a fast-fail that no handler sees, a killed process or a power loss |

```json
{"format":1,"pid":9552,"process_start":134385372737298457,"client":"0.1.0-alpha.3","build":"dev","log":"darqlinemp.log"}
```

| Field | Meaning |
|---|---|
| `format` | `1`. A launcher ignores a marker with a format it does not know |
| `pid` | Game process id |
| `process_start` | The process creation time as a Windows `FILETIME` in one number (100 ns since 1601, UTC) |
| `client`, `build` | Client version and diagnostic build id |
| `log` | File name of the session log in `Logs\` |

A marker whose process is still running is a live session, not a crash: the launcher compares `pid` and
`process_start` with the running process (`GetProcessTimes`), since Windows reuses process ids. A process runs until its
object is signaled, not until it has an exit code: `ExitProcess` sets the code before `DLL_PROCESS_DETACH`, where the
client removes the marker. The launcher deletes a marker once it has handled it.

## Report folder

`Crashes\<YYYY-MM-DD_HH-MM-SS>-<pid>\`, named by local time; a second report in the same second ends in `-2`. The client
keeps the 10 newest report folders and deletes older ones when it starts.

| File | Content |
|---|---|
| `report.json` | Written last: a folder without it is incomplete |
| `crash.dmp` | Minidump: threads, their stacks and the loaded modules, without the heap. It may still hold bits of game memory (nickname, chat, server address), so it is shared privately on request, never in a public issue |
| `client.log` | The last 1 MiB of the session log |

Kinds:

- `crash`: the game ended on an exception. The dump is taken on the crashed thread's exception.
- `hang`: the game thread stopped for 15 s. The dump holds every thread as it stood. If the game recovers, the client
  removes the folder; if the player ends the game, the folder and the marker stay.

```json
{
  "format": 1,
  "kind": "crash",
  "time": "2026-11-07T15:02:05Z",
  "pid": 9552,
  "process_start": 134385372737298457,
  "session_seconds": 51,
  "client": "0.1.0-alpha.3",
  "build": "dev",
  "protocol": 140,
  "windows": "10.0.26200",
  "exception": "0xC0000005",
  "module": "darqlinemp_client.dll",
  "offset": "0x16F47E",
  "game_thread": true,
  "dump": "crash.dmp",
  "log": "client.log"
}
```

| Field | Meaning |
|---|---|
| `format` | `1`; unknown fields are ignored, an incompatible change gets a new number |
| `kind` | `crash` or `hang` |
| `time` | UTC, ISO 8601 |
| `pid`, `process_start` | As in the marker: they pair a report with its marker |
| `session_seconds` | From the process start to the report |
| `client`, `build`, `protocol` | Client version, build id, wire protocol version |
| `windows` | `major.minor.build` |
| `exception` | Exception code in hex; `crash` only |
| `module`, `offset` | The module holding the faulting instruction (for `hang`, the game thread's current instruction) and the offset into it, in hex. An empty `module` means no module holds it, and `offset` is then the address |
| `game_thread` | The thread is the game's main loop thread |
| `dump`, `log` | File name, or `null` when the file could not be written |

The report holds no nickname, server address or IP. `client.log` may hold the server address the player joined.

## What the launcher does

The launcher reads these files and sends a report about the newest abnormal session only as [Sending](#sending)
describes.

| When | What |
|---|---|
| Start (after first-run setup) | Every marker whose process is gone is an abnormal session |
| The game it runs ends | The same check, at once; the dialog then names the server the session was on |

- A marker is read only if it is at most 4 KiB with `format` 1, a report only if `report.json` is at most 16 KiB with
  valid fields; anything else is skipped. A marker with no matching report is shown as a session that ended without one.
- The newest abnormal session is shown in a dialog with a button that opens its report folder (or `Logs\` when it has
  none); the others are counted. The dialog names only the files the report says were written (`dump`, `log`). Every marker shown is deleted, so a session is reported once. Report folders stay.
- A game the launcher closed itself (Close the game, Cancel), matched by `pid` and `process_start`, that left no report is
  not reported; one with a `hang` report is.
- Settings → Reports opens `Crashes\` and `Logs\`. The launcher opens only these folders and the report folders in
  `Crashes\`.

## Sending

Sending starts only once the player has acknowledged Privacy Notice 1.1 or later, which describes it. Before that the
launcher sends nothing and Settings says the reports are saved on this computer only.

### Consent

| Choice | Default | Effect |
|---|---|---|
| Send report (crash dialog) | — | Sends the report shown, once |
| Include the memory dump | off, each time | Adds `crash.dmp` to that one report. The dialog shows its name and size and warns that it may hold data from game memory (nickname, chat, server address) |
| Send reports automatically | off | Later reports go without the dialog asking, never with the memory dump. Set in the crash dialog or Settings → Reports; turning it off there withdraws consent. Reports already sent are not affected |

Before anything is sent, the dialog shows every field and the whole cleaned log; the report sent holds exactly these
values, as one compact JSON object. The installation ID and the automatic choice are saved only once a report is stored.
Only the newest abnormal session is offered; the earlier ones are counted.

### Installation ID

32 lowercase hex characters, random. The launcher creates it when the first report is sent and keeps it in
`launcher.json`; Settings → Reports shows it with Copy and Reset. After Reset the next report gets a new ID. Reports
already sent keep the old one: a player has them deleted by writing to `contact@darqline.com` with it.

### What is sent

`POST https://api.darqline.com/v1/crash-reports`, `multipart/form-data`:

| Part | Type | Limit | Content |
|---|---|---|---|
| `report` | `application/json` | 1.5 MiB | The report below |
| `dump` | `application/octet-stream` | 32 MiB | `crash.dmp`, only when ticked; starts with `MDMP`; never with `kind` `none` |

```json
{
  "format": 1,
  "installation": "0123456789abcdef0123456789abcdef",
  "launcher": "0.1.0-alpha.6",
  "game": "1.112",
  "kind": "crash",
  "client": "0.1.0-alpha.9",
  "build": "dev",
  "protocol": 142,
  "windows": "10.0.26200",
  "session_seconds": 51,
  "exception": "0xC0000005",
  "module": "darqlinemp_client.dll",
  "offset": "0x16F47E",
  "game_thread": true,
  "log": "[13:38:59] [INFO] [CFG] %USERPROFILE%\\... -> nick='<nick>' server=<server>:23277\n..."
}
```

| Field | Meaning |
|---|---|
| `format` | `1`. The receiver refuses a report with fields it doesn't know |
| `installation` | The installation ID |
| `launcher` | Launcher version |
| `game` | The supported game build of the chosen installation, `null` when the launcher can't tell |
| `kind` | `crash`, `hang`, or `none` for a session that ended without a report from the client |
| `client`, `build`, `protocol`, `windows`, `session_seconds`, `exception`, `module`, `offset`, `game_thread` | As in `report.json`: for `crash` and `hang` all set (`exception` only for `crash`, `build` may be `null`); for `none` only `client` and `build` (from the marker), the rest `null` |
| `log` | The end of the log, cleaned; absent when there is none |

The log is `client.log` from the report folder; without it (or for `none`), up to the last 1 MiB of the session log
`Logs\<log>`, unless a running session's marker names the same file. It starts at a whole line. Before it is shown it is
cleaned:

| Removed | Becomes |
|---|---|
| The launcher's nickname and every `nick='…'` and `name='…'` value in the log | `<nick>` |
| Hosts of the servers the launcher knows (the list, built-in, Favorites, Recent) and every `server=<host>` in the log | `<server>` |
| Every `http://` and `https://` URL, up to a space, a quote or a bracket (a server's pages, its auth sites) | `<url>` |
| IPv4 and IPv6 addresses | `<ip>` |
| `X:\Users\<name>` | `%USERPROFILE%` |
| The Windows user name | `<user>` |
| The rest of a line after `[NET] kicked by server: ` or `[NET] connect refused - ` (server text, may name players) | `<removed>` |

Names and hosts are matched regardless of ASCII case; those shorter than 3 characters are left alone.

### Answers

| Status | Meaning |
|---|---|
| `204` | Stored |
| `400` | A part or field is wrong, or the dump is not a minidump |
| `413` | A part is over its limit |
| `429` | Too many reports from this address or installation (`Retry-After`) |
| `503` | The receiver is busy or its storage is full (`Retry-After`) |

A failed report stays on the computer; the dialog offers to try again.

### The receiver

`darqlinemp-reports` ([reports/](../reports)) stores each report as `<UTC day>/<id>/report.json`, with `received` (UTC)
and `dump` (whether a minidump came) added, and `crash.dmp` next to it. It stores nothing about the connection: the
sender's IP address is used only in memory to limit reports to 4 in a row and one more every 15 minutes, the same for
each installation ID. Reports are deleted after 90 days, minidumps after 30.
