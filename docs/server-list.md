# Server list

The servers the launcher lists, and the identity key each must present, come from one JSON file signed with the
server list's minisign key. A listed server is shown as "Verified" (its tooltip: by the DarqlineMP server list): the launcher joins it only
if it presents that key, both in its server query answer and in the handshake ([server query](https://github.com/DarqlineMP/server/blob/main/docs/protocol/connection.md#server-query) and
[handshake](https://github.com/DarqlineMP/server/blob/main/docs/protocol/connection.md#handshake) of the DarqlineMP server protocol).

## Where

| URL | What |
|---|---|
| `https://api.darqline.com/v1/servers.json` | The list |
| `https://api.darqline.com/v1/servers.json.minisig` | Its minisign signature |

The launcher fetches both at start and on Refresh (at most 256 KiB and 4 KiB). A Debug launcher reads
`DARQLINEMP_LIST_URL` instead (the list's URL; the signature is at the same URL plus `.minisig`) and also trusts the
development key (see the [client manifest](client-manifest.md)).

## Signature

- minisign over the exact bytes of `servers.json`; legacy (non-prehashed) signatures are refused.
- The list has its own key (key id `34E0D43DA72F8623`), which signs nothing else: a client manifest or an installer
  signed with it is refused, and a list signed with the project key is refused too. A launcher from before the list key
  shows no verified list until it updates itself, which it does at its next start.
- Trusted comment: `darqlinemp-server-list serial:<serial>`. A signature by the same key with any other trusted comment,
  such as a client manifest's, is refused: a manifest can never pass for a list.

## Format

```json
{
  "format": 1,
  "serial": 2026110701,
  "expires": 1796592000,
  "servers": [
    {
      "name": "DarqlineMP",
      "host": "play.darqline.com",
      "port": 23277,
      "key": "6a1f5e0c9b2d47a3f8e1c0b9d2a4e6f80123456789abcdef0fedcba987654321",
      "language": "English, Russian",
      "official": true
    }
  ]
}
```

| Field | Rule |
|---|---|
| `format` | `1`. Another value is refused; a change older launchers would misread takes a new one |
| `serial` | Grows with every published list. The launcher never takes a list with a smaller `serial` than the one it has: an older list could bring back a server that was taken off |
| `expires` | Unix seconds. Until then the list vouches for its keys; after it, the list only names servers (see below), so an old list, kept or replayed, can't keep a server verified. The signing tool sets it |
| `servers` | At most 500 |
| `name` | 1 to 48 characters, no control or format characters, no spaces at the ends. Shown as it is: a listed server's own name in its query answer is not used |
| `host` | A DNS name or an IPv4 address: lowercase letters, digits, `-` and `.`, at most 253 bytes. Servers are compared by these exact bytes and `port` |
| `port` | 1 to 65535 |
| `key` | The server's identity key as its log prints it at start (`server identity <fingerprint> (key <hex>)`): 64 lowercase hex digits. Never all zeros. An entry whose key is no usable Ed25519 key (a small-order point) is left out by the launcher |
| `language` | Optional, at most 48 characters: the languages spoken on the server, as English names separated by commas (`English, Russian`). The launcher's language filter splits it at the commas and compares the names ignoring case |
| `official` | Optional, `false` by default: run by the DarqlineMP project |

No two entries share an address or a key: one key under two addresses would send players from one to the other.
Fields a launcher doesn't know are ignored, so the list can grow without leaving older launchers behind.

## In the launcher

- The last list that verified is kept in the data folder (`server-list.json` and its `.minisig`) and shown, with a
  notice, while the list service can't be reached. Without it, only the servers built into the launcher are listed.
- A list from the service that has expired is refused. A kept list that has expired still names its servers, with a
  notice, but vouches for no key: such a server is joined with the key this computer remembers for it (previously
  verified) or asks like any new server.
- A server built into the launcher keeps its built-in key; the list gives it a name and a language.
- The server's panel shows what the server reports in its query answer: its map, its website and its Discord invite,
  and its language when the list names none or does not list the server. The launcher opens a link only if it is
  `https://` to a domain name, or a Discord invite, as the
  [protocol spec](https://github.com/DarqlineMP/server/blob/main/docs/protocol/connection.md#server-query) defines
  them; other links are not shown. The links are hidden while the server presents a changed identity.
- After the first join of a listed server, its key is saved on the computer. If the server later leaves the list, it
  shows as "Previously verified" (its tooltip: no longer in the server list) and can be joined while it presents the same key.
- A server this computer doesn't know that answers with a listed server's key is not offered as a new server: the
  launcher sends the player to the listed address instead.

## Signing

```
cargo run -p darqlinemp-manifest --features tool -- sign-server-list <servers.json> <secret-key> [valid-days]
```

The tool sets `expires` to `valid-days` from now (30 by default, at most 365) in the file, leaving the rest of the text
as written, checks the list against the rules above (including the 256 KiB limit), and writes `<servers.json>.minisig`
next to it. So edit the list first, raise `serial`, then sign; sign again before it expires. `verify-server-list
<servers.json> <public-key>` checks a signed pair as the launcher does and fails on an expired list.

## Fixtures

| File | What |
|---|---|
| `fixtures/server-list/servers.json` | The example above; the manifest crate's tests check that it is a valid list |
