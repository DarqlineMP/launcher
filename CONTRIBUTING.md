# Contributing

Thank you for helping with the DarqlineMP launcher. Bug reports, fixes and documentation improvements are welcome.

## Before you start

- **Bugs:** open an issue with the launcher version, your Windows version, what you did, what you expected and what
  happened, and, if the game was running, its log from `%LOCALAPPDATA%\DarqlineMP\Logs` (Settings → Reports opens the
  folder). A problem in the game itself goes to [DarqlineMP/releases](https://github.com/DarqlineMP/releases/issues) instead.
- **Larger changes:** open an issue first and describe the problem you want to solve. The update channel, the manifest
  formats and the server list are signed by the project and read by launchers already installed, so a change to them
  is planned with the release process; a pull request for it alone cannot be merged.
- **Security issues** are never reported in public issues: see [SECURITY.md](SECURITY.md).

## Pull requests

- Keep one change per pull request, with a test when the change is in Rust (`cargo test --workspace` runs them all) and
  a clear description of what changes for a player.
- Run the checks CI runs, listed in the [README](README.md#checks).
- Write code comments and documentation in US English. A comment says what the code cannot: the reason for a
  non-obvious choice, an invariant, a trap. Update the documentation in `docs/` when behavior changes.
- New dependencies need a reason; their licenses must pass `cargo deny check` ([`deny.toml`](deny.toml)) and
  `npm run licenses`.

This repository is published from the maintainer's development repository. An accepted pull request is squash-merged
here and carried over there; later updates arrive as release commits.

## Contributor License Agreement

Before your first pull request can be merged you sign the DarqlineMP Contributor License Agreement: the CLA Assistant
bot comments on the pull request with a link, and signing takes one click with your GitHub account. You keep the
copyright to your contribution; the agreement gives the project a license to use it, including under other licenses
and in other parts of DarqlineMP. It is one agreement for all DarqlineMP repositories.

## License of contributions

Contributions are published under the [Mozilla Public License 2.0](LICENSE), the license of the whole repository.
