# Client channel

The launcher and the DarqlineMP client inside a running SA DE talk over a local named pipe. The launcher tells the
client which server to join and proves this computer's credential for it; the client reports how joining goes, when the
session ends, and a move to another server the player agreed to. Nothing else crosses this channel.

## Transport

| Item | Value |
|---|---|
| Name | `\\.\pipe\darqlinemp-<pid>`, `<pid>` = the SA DE process id in decimal |
| Server | The client, inside the game process. It creates the pipe once with `FILE_FLAG_FIRST_PIPE_INSTANCE` and keeps the instance for the life of the game |
| Peers | One at a time. A launcher that restarts connects again and gets the current state |
| Access | The current user only (DACL); `PIPE_REJECT_REMOTE_CLIENTS` |
| Mode | Byte stream |
| Launcher check | Before every connection, the process must run the SA DE executable the player chose, as the same Windows user as the launcher; after connecting, `GetNamedPipeServerProcessId` must equal `<pid>`. A process that fails the check gets nothing: no Connect, no password, no proof |

## Framing

Every message is one frame, all integers little-endian:

```
[u16 length]   // bytes after this field: 1 + payload, at most 1024
[u8  type]
[payload]
```

- `str` is `[u8 n][n bytes of UTF-8]`.
- `ipv4` is 4 bytes in network order (`203.0.113.40` = `CB 00 71 28`).
- A known type whose payload has the wrong size or content is malformed: the receiver closes the connection.
- An unknown type is skipped by its length. New types and new reason codes may be added without a version change;
  any other change raises `CHANNEL_VERSION`.

`CHANNEL_VERSION` = **6**.

## Client → launcher

| Type | Name | Payload |
|---|---|---|
| `0x01` | Hello | `u16 channel_version`, `str client_version` (SemVer, at most 64 bytes), `u16 protocol_version` |
| `0x02` | Stage | `u8 stage` |
| `0x03` | Connected | `ipv4 address`, `u16 port`, `u64 joined_at` (Unix milliseconds of the join), `u8 key_len` (0 or 32), `key_len` bytes of the server identity key the join asked for — the server just joined. `key_len` 0: the join asked for no key (a Debug client took the one the server presented). A Connected repeated to a new connection is the same frame, with the same `joined_at` |
| `0x04` | Rejected | `u8 reason`, `str text` (at most 64 bytes), `u32 ban_seconds` (0 = permanent or not a ban) |
| `0x05` | SessionEnded | `u8 reason`, `str text` (at most 64 bytes) |
| `0x06` | CredentialRequest | `u32 request`, 32 bytes `binding` — the proof for one game connection to the server (see Credential) |
| `0x07` | ChannelProofRequest | `u32 request`, 32 bytes `binding` — the credential's signature for one connection of the server's secure control channel (see Credential) |
| `0x08` | Queued | `u16 ahead` — the server is busy and the join waits for its turn, with at most `ahead` joins before it (the server's protocol spec, §The join line); sent while `connecting` each time the place changes, replaced by the next stage |
| `0x09` | Redirect | `str host` (at most 253 bytes), `u16 port`, `str password` (at most 64 bytes, empty: none) — the server the player is on offered a move to `host:port`, and the player agreed in the game (the server's protocol spec, §Moving to another server). An empty `host` is the host the current server was joined by |

On every new connection the client sends Hello, then Stage, then Queued if its join waits for its turn, then Connected if
it is in a session. A launcher that gets a
`channel_version` other than its own closes the connection and tells the player the versions don't match.

Stages:

| Value | Stage |
|---|---|
| 1 | `loading` — SA DE is still starting; a Connect is kept until it is ready |
| 2 | `idle` — ready, no server |
| 3 | `connecting` — the handshake with a server is under way |
| 4 | `playing` — in a session (also signalled by Connected) |
| 5 | `signing_in` — the server took the player and waits for its login to let them in: Connected follows when it does, Rejected (`refused` with the server's text, or `no_answer`) when it does not |

Rejected reasons:

| Value | Reason | Text |
|---|---|---|
| 1 | `invalid_name` | — |
| 2 | `name_taken` | — |
| 3 | `server_full` | — |
| 4 | `too_many_connections` | — |
| 5 | `banned` | The server's reason, if any |
| 6 | `refused` | The server's reason, if any |
| 7 | `no_answer` | — The server didn't answer in time: it is down, or speaks another protocol revision |
| 8 | `bad_request` | — The Connect itself was not acceptable (see below) |
| 9 | `network_error` | — A local socket error |
| 10 | `identity_changed` | — The server completed no handshake with the key the Connect named |
| 11 | `wrong_password` | — The server needs a password and the Connect had another or none |
| 12 | `password_attempts` | — Too many wrong passwords from this address; `ban_seconds` is the wait before the next one is checked |
| 13 | `auth_unavailable` | — The server's login resource is not running, so it lets nobody in |
| 14 | `invalid_credential` | — The server did not accept the credential proof the launcher made for it |

SessionEnded reasons:

| Value | Reason | Text |
|---|---|---|
| 1 | `left` | — The player or the launcher ended it (Disconnect, a Connect to another server) |
| 2 | `kicked` | The server's reason, if any |
| 3 | `timed_out` | — The server stopped answering |
| 4 | `link_lost` | — The server stopped acknowledging |

A **Redirect** is a Play of `host:port`, sent only while the client is `playing`: the launcher resolves the host, asks the
server for its identity and applies the same checks as a join from its list. When nothing needs the player, it sends
Connect, and the client leaves the current server. Otherwise the player stays where they are, and the launcher's window
comes up without taking the focus, with the dialog a Play would show: a server not joined before, a changed or rotated
key, a server listed at another address, a password, an incompatible version. A host that does not resolve shows the
problem in the window and leaves the session as it is. The answers the player gives in that window go on with the
move, a Join of the address where the server is listed too. If by the time the move would send Connect the client has
left the session it was sent from, the move is dropped, also after a dialog: it switches no other session, starts no
game, and the window says the move was dropped.
The password of a Redirect is used only by that move, its Play and the Plays of its dialogs, until one sends Connect,
and is never remembered; a Play the player starts from the list goes without it. An empty `host` is the host the launcher
joined the current server by; for a session it did not start, such as after a restart of the launcher, it is the one
host the launcher remembers the server's key under on that port, or the server's IP address when it remembers none or
several. A host that is neither empty nor a DNS name or an IPv4 address of ASCII letters, digits, `-` and `.`, a port
of 0 or a password with a control character is malformed. A Redirect while the client is not `playing` is ignored.

## Launcher → client

| Type | Name | Payload |
|---|---|---|
| `0x81` | Connect | `ipv4 address`, `u16 port`, `str nick`, `u8 key_len`, `key_len` bytes of the server identity key, `str password` (empty: none) |
| `0x82` | Disconnect | — |
| `0x83` | Quit | — |
| `0x84` | Credential | `u32 request`, `u8 key_len` (0 or 32), then with 32: the 32-byte credential key and its 64-byte signature |
| `0x85` | ChannelProof | `u32 request`, `u8 signature_len` (0 or 64), then with 64: the 64-byte signature |

- **Connect** joins the server, leaving the current one first (SessionEnded `left`). While SA DE is loading or a
  handshake is under way, the latest Connect waits for its turn. A nick that isn't whole UTF-8 within 64 bytes, a port
  of 0, a `key_len` other than 32 or a password that isn't whole UTF-8 within 64 bytes gets Rejected `bad_request`. The
  client never sends the password: it proves it in ClientHello for this server key and game connection (the server's
  protocol spec, §Handshake). The client joins only if its game connection completes its TLS handshake with this key
  (the server's protocol spec, §Transport); a Debug client also takes `key_len` 0 and then takes the key the server
  presents.
- **Disconnect** leaves the server; SA DE stays open.
- **Quit** closes SA DE.
- **Credential** answers the CredentialRequest with the same `request`. `key_len` 0 is no credential: the client joins
  without one, and the server's login decides what that means. Any other `key_len` than 0 or 32 is malformed.
- **ChannelProof** answers the ChannelProofRequest with the same `request`. `signature_len` 0 is no signature: the
  client then opens the control channel without one, and a server that got a credential in the handshake refuses it.
  Any other `signature_len` than 0 or 64 is malformed. A launcher that does not know the request never answers, and
  the client goes on without a signature after one second.

## Credential

The launcher keeps one Ed25519 key per server identity key, so no two servers see the same one. Its seed is encrypted
for the current Windows user (DPAPI) in `credentials.json` in the launcher's data folder, created on the first request
for that server and saved before the first proof goes out. The key never reaches the game process.

A proof is the key's signature over `"DarqlineMP credential\0"` (22 bytes) ‖ server key ‖ `binding`, where `binding`
names one game connection to the server (the server's protocol spec, §Handshake). The server key is the one of the launcher's own Connect to this game process,
never one the client names: a client can get proofs only for the server the launcher sent it to. The launcher answers
with no credential when it sent no Connect to this process, when the file can't be read or saved, and past the budget
of 4 proofs at once, then 1 every 2 s, per game process. The server of a Connect is forgotten when its game process ends.

A channel proof is the same key's signature over `"DarqlineMP control\0"` (19 bytes) ‖ server key ‖ `binding`, where
`binding` names one TLS connection of the server's secure control channel (the server's control channel spec, §Open).
It shows the server that the connection comes from the game process the credential's handshake came from. The same
rules apply: the server key is the launcher's own, and channel proofs draw on the same budget.

## Example

`fixtures/` holds one frame of each message; both implementations are tested against them.

| File | Message |
|---|---|
| `hello.bin` | Hello: channel 6, client `0.1.0-alpha.1`, protocol 145 |
| `stage.bin` | Stage `connecting` |
| `connected.bin` | Connected `203.0.113.40:7777` at 1800000000123 ms, key of 32 bytes `0x22` |
| `rejected.bin` | Rejected `banned`, "cheating", 187200 s |
| `session_ended.bin` | SessionEnded `kicked`, "afk" |
| `credential_request.bin` | CredentialRequest 7, binding of 32 bytes `0x5A` |
| `channel_proof_request.bin` | ChannelProofRequest 8, binding of 32 bytes `0x6B` |
| `redirect.bin` | Redirect `play.example.net:7778`, password `пароль` |
| `connect.bin` | Connect `203.0.113.40:7777`, nick `Владислав_K`, key of 32 bytes `0x11`, password `пароль` |
| `disconnect.bin` | Disconnect |
| `quit.bin` | Quit |
| `credential.bin` | Credential 7: the key of seed 32 bytes `0x33` and its proof for request 7's binding at the server key of seed 32 bytes `0x42` |
| `channel_proof.bin` | ChannelProof 8: the same key's signature for that binding at the same server key |
