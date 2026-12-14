# DarqlineMP launcher

The Windows app players use to play DarqlineMP, a multiplayer platform for Grand Theft Auto: San Andreas – The
Definitive Edition: it downloads and updates the client from its signed manifest, finds the game, checks the installed
client, starts the game, loads the client into it and tells the client which server to join.
It also updates itself.

Built with Tauri 2 (Rust) and a TypeScript UI without a framework.

## Layout

| Path | What |
|---|---|
| `src-tauri/` | The app: client and launcher updates, game detection, the server list, server identity, launch, the client channel, settings |
| `src-tauri/windows/hooks.nsh` | The uninstaller step that removes the downloaded client |
| `ui/` | The web UI, built by Vite into `dist/` |
| `manifest/` | The client manifest and server list library and the `darqlinemp-manifest` tool |
| `reports/` | `darqlinemp-reports`, the service behind `api.darqline.com` that receives the crash reports players choose to send; a `reports-v<version>` tag publishes it as the image `ghcr.io/darqlinemp/reports:<version>` |
| `docs/` | [Client channel](docs/client-channel.md), [client manifest](docs/client-manifest.md), [game installations](docs/game-installations.md), [server list](docs/server-list.md) and [crash report](docs/crash-reports.md) specs; fixtures of the channel, the server query and the list |

## Build

Needs Rust stable, Node.js 20.19 or 22.12 and later, and the WebView2 runtime (part of Windows 11).

```
npm ci
npm run tauri dev      # Debug app with hot reload
npm run tauri build    # Release app and NSIS installer
```

A Release launcher trusts only the project's manifest key. A Debug launcher also trusts a development key in
`%LOCALAPPDATA%\DarqlineMP\dev\manifest-dev.pub`; a client version signed with it goes into
`%LOCALAPPDATA%\DarqlineMP\client\<version>\` (see the manifest spec). The `darqlinemp-manifest` tool makes the key and
signs the folder:

```
cargo run -p darqlinemp-manifest --features tool -- keygen <secret-key-out> <public-key-out>
cargo run -p darqlinemp-manifest --features tool -- build <client-folder> <template.json> <secret-key>
```

Updates come from the channel built into the launcher (`DARQLINEMP_CHANNEL` at build time, `test` by default) at
`https://updates.darqline.com/<channel>/`; formats are in the [manifest spec](docs/client-manifest.md#updates). A Debug
launcher reads four more variables, so an update, a server list or a crash report can be tried against a local server
without touching the real install:

| Variable | Effect |
|---|---|
| `DARQLINEMP_UPDATE_URL` | The channel URL, e.g. `http://127.0.0.1:8799/test/` (Debug also accepts plain HTTP from this computer) |
| `DARQLINEMP_DATA_DIR` | The folder for settings and client versions instead of `%LOCALAPPDATA%\DarqlineMP`; put the development key in its `dev\` |
| `DARQLINEMP_LIST_URL` | The server list's URL instead of `https://api.darqline.com/v1/servers.json`; a list signed with the development key is accepted |
| `DARQLINEMP_REPORTS_URL` | Where crash reports go instead of `https://api.darqline.com/v1/crash-reports`, e.g. a local `darqlinemp-reports` at `http://127.0.0.1:8080/v1/crash-reports` |

## Checks

```
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
npm audit
npm run typecheck
npm run licenses
```

## License

[Mozilla Public License 2.0](LICENSE). Copyright 2026 darkstussy and DarqlineMP contributors.

The license covers the code and the documentation, not the DarqlineMP name or logo: see [TRADEMARKS.md](TRADEMARKS.md).
Report a vulnerability as [SECURITY.md](SECURITY.md) describes.

DarqlineMP is an independent, non-commercial project. It is not affiliated with, endorsed or sponsored by Rockstar
Games or Take-Two Interactive. Grand Theft Auto and Grand Theft Auto: San Andreas are trademarks of Take-Two
Interactive Software, Inc. You need your own legal copy of the game to use DarqlineMP.
