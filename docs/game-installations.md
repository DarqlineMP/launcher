# Game installations

Where the launcher looks for SA DE, how it starts each copy and which copy gets the client. A found installation is
only a candidate: it is played only if its `SanAndreas.exe` hashes to a build of the [client manifest](client-manifest.md).
Finding an installation says nothing about the player's account or ownership.

Only Steam copies and chosen folders are supported. Finding and starting `rgl` and `epic` copies has not been tested on
a real copy yet, and DarqlineMP doesn't claim support for them.

## Sources

| Source | Where the launcher looks | Started by |
|---|---|---|
| `steam` | `HKCU\Software\Valve\Steam` `SteamPath` → every library in `steamapps\libraryfolders.vdf` that lists app `1547000` → `installdir` of its `appmanifest_1547000.acf` | `steam://rungameid/1547000` |
| `rgl` | `HKLM\SOFTWARE\WOW6432Node\Rockstar Games\Grand Theft Auto San Andreas - The Definitive Edition` `InstallFolder`; when that folder doesn't hold the game and ends in the game's own folder name, its parent | `SanAndreas.exe` directly |
| `epic` | Every `*.item` in `<AppDataPath>\Manifests`, `AppDataPath` from `HKLM\SOFTWARE\Epic Games\EpicGamesLauncher` (default `%ProgramData%\Epic\EpicGamesLauncher\Data`): a complete installation (`bIsIncompleteInstall` false) whose absolute `InstallLocation` holds the game | `SanAndreas.exe` directly |
| `folder` | A folder the player chose: the game's root folder or the executable's own one | `SanAndreas.exe` directly |

- The game is `Gameface\Binaries\Win64\SanAndreas.exe` under its root folder; nothing else in the game folder is read.
- Epic manifests are not matched by catalog ids: any installation holding that file is a candidate, and the hash decides.
- A manifest or registry value that is unreadable, malformed, relative or points at nothing is skipped; the other
  sources still count.
- Every path is made canonical (absolute, links resolved, without `\\?\`) and must still name an existing
  `SanAndreas.exe`. The same executable found twice is listed once, under the first source in the order of the table.
- The saved installation (`launcher.json`) is listed too while it exists, and is checked again by hash at every launch.
- A folder the player chose that a store also lists keeps that store's source.

## Launch

1. The saved `SanAndreas.exe` is opened shared for reading only and hashed through that handle; the handle stays open
   until the client is in the copy that shows a window. Meanwhile no one can write, rename or delete the file or move
   its folder, so every process started from its path, a store's restart included, runs the bytes that were hashed. A
   store that tries to update the game in that time can't.
2. A running `SanAndreas.exe` without DarqlineMP has to be closed first; one with DarqlineMP is taken over through its
   [channel](client-channel.md).
3. The copy is started as the table says. A copy may exit and have its store start a new process of it: while no copy
   runs, the session view has `handoff: true` and the launcher waits for the next new `SanAndreas.exe`.
4. Every new `SanAndreas.exe` must run from the checked executable (its image path is compared after making both
   canonical). Any other copy fails the launch with `wrong_copy`, and the client is never loaded into it. The same check
   runs before every connection to the client's channel, with the process's Windows account. Windows no longer reports
   the image of a process that has exited, so a process that can't be checked and exits within 5 s is not another copy:
   at launch it is a store handing over, and on the channel it is the game closing.
5. The client goes into each new copy as soon as it exists; the copy that shows a window within 120 s is the session.

## Problems

| Kind | When |
|---|---|
| `no_game` | No installation is saved, or the saved one can't be read |
| `bad_build` | Its hash is not in the client manifest |
| `start` | Steam or the executable couldn't be started |
| `store_not_running` | `rgl` / `epic`: no copy runs at the deadline and the store isn't running (RGL: its `Launcher.exe` from `HKLM\SOFTWARE\WOW6432Node\Rockstar Games\Launcher` `InstallFolder`; Epic: `EpicGamesLauncher.exe`) |
| `handoff_timeout` | `rgl` / `epic`: no copy runs at the deadline while the store runs: it didn't start the game, for example while signed out or waiting on a prompt |
| `game_not_started` | Any other copy without a window at the deadline |
| `wrong_copy` | A different `SanAndreas.exe` started |
