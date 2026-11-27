# Client manifest

A client version is a folder of files and a manifest that lists them, signed with the project's minisign key. The
launcher shows, checks and loads into SA DE only what a manifest signed by a trusted key lists.

## Layout

```
<install folder>\client\<version>\
    client-manifest.json          the manifest
    client-manifest.json.minisig  its minisign signature
    ...                           the files it lists
```

- The install folder is the one the launcher is installed in, `%LOCALAPPDATA%\DarqlineMP` by default, so the player
  chooses the disk for the heavy data: client versions and the files servers give the client (`Cache\files\`).
  Settings (`launcher.json`), remembered server keys (`servers.json`), the saved [server list](server-list.md)
  (`server-list.json`), logs (`Logs\`), [crash reports](crash-reports.md) (`Crashes\`) and CEF profiles
  (`Cache\cef\`) stay in `%LOCALAPPDATA%\DarqlineMP`. A Debug launcher keeps everything in `%LOCALAPPDATA%\DarqlineMP`
  or in `DARQLINEMP_DATA_DIR`.
- Only this Windows account, SYSTEM and Administrators may change what DarqlineMP runs or loads from the install
  folder. Outside the profile a folder would otherwise inherit its drive's ACL, under which another account could
  replace the launcher or a client version. A part is private when one of these three accounts owns it (an owner may
  always change the permissions) and its ACL grants access to them alone. This guards against another standard account
  on the same computer. It does not guard against an administrator, a process of this account, a folder another
  account already changed before DarqlineMP made it private, or a volume without permissions (FAT, exFAT, network
  shares), which the installer refuses.
  - Neither the install folder nor a folder above it may be a link: the folders above its target would go unchecked.
    No folder above may let another account rename or replace it: such a folder has a trusted owner (one of the three,
    or TrustedInstaller) and grants no one else the right to delete it or what is in it, or to change its permissions or
    owner. A volume's root can't be renamed, so its delete right does not count; nor does a grant
    that only what is made in the folder inherits. No permission of the install folder itself can stop such a swap, so
    the installer refuses the folder and the launcher fails the update check and the repair; neither changes anything
    above.
  - The installer takes an empty folder or the folder of an earlier install: one with the launcher in it, or the one
    recorded for this account under `HKCU\Software\DarqlineMP\DarqlineMP`, which outlives an interrupted setup. Before it
    copies a file there, it makes the folder itself private: this account becomes the owner, and the folder gets a
    protected ACL that what is made in it inherits. The setup recreates an empty folder with these permissions, so it
    never reuses a folder that other accounts could access; if it can't remove the folder, or the name is taken
    again, the setup stops. It then sets the uninstaller and the launcher aside as `.old`,
    deleted after the copy, so the new copies inherit that ACL: an overwritten file would keep its own, and a hard link
    would carry the new file to another path. An `.old` already there is the backup of a setup that was cut off (a
    rename is atomic, so it is a whole file), and the file in its place, perhaps half copied, is deleted instead. A
    setup that fails from there on, or ends without both new files, puts every `.old` back. The backups are deleted
    with retries, as one left behind would count as a backup at the next setup.
  - The installed launcher, before each update check and repair, checks the folder, itself and `uninstall.exe`, then
    `Cache\files\` and `client\`, top down, and makes each part that is not private so. The rule is what DarqlineMP
    uses. The client uses all of `Cache\files\`, so the launcher checks the entire folder. A `client\` with the
    `.darqlinemp` marker is DarqlineMP's, and the launcher checks the entire folder; without it, the folder may be shared with another program, and only the folder
    itself, the folders in it with the marker and the version folders the launcher would run (a manifest that verifies
    and names the folder's version, the test that picks the client) are checked; a link in it is skipped, as the
    launcher neither writes nor loads through one. Other files keep their permissions. A link below the folder, a file with a second name elsewhere (a hard link) that would need a
    change, a part that changes while it is set, and a part whose permissions can't be set fail the update check or the
    repair. Only the launcher that runs from the folder its installed-programs entry for this account names
    (`InstallLocation`, which an uninstall removes) does this; a Debug launcher, a copy run from elsewhere and one left
    behind after an uninstall leave permissions as they are. The same entry decides whether the launcher updates itself.
  - Both use low-level Win32 calls in their own process, not `icacls` (antivirus takes a program that runs icacls on its
    own folder for malware), and change no object but the one they set.
- A `client\` or `Cache\files\` that DarqlineMP creates in the install folder holds an empty `.darqlinemp` file. The
  uninstaller removes such a folder whole only with that file in it, so a folder of the same name that belongs to
  another program stays.
- Every version folder the launcher makes (`<version>`, `<version>.partial`, `<version>.old`) holds a `.darqlinemp` file
  too, written before anything else. The launcher writes into, replaces or removes only folders with it, so the rest of
  a `client\` shared with another program stays. At start it marks the version folders of launchers that predate the
  file: a folder named for a version whose manifest verifies and names that version. A `<version>.partial` without the
  file (a download an older launcher stopped before its manifest) stays as it is, and the version downloads into
  `<version>.<n>.partial`, the first such name that is free or the launcher's.
- The launcher uses the newest version (SemVer order) whose manifest verifies.
- A folder whose name differs from its manifest's `version` is skipped, so a signed old version cannot pose as a newer
  one. `<version>.partial` (a download in progress) and `<version>.old` (a version being replaced) are never used.

## Signature

- minisign over the exact bytes of `client-manifest.json`; legacy (non-prehashed) signatures are refused.
- Trusted comment: `darqlinemp-client <version>`, the role and the version the key signed; a manifest a channel offers
  adds `\tchannel:<channel>\texpires:<unix seconds>`. The signature covers the comment: a server list's signature, one
  over another version's manifest, one for another channel or one past its expiry is refused for this manifest.
- Nothing in the manifest is read before the signature passes; then the comment must name the manifest's own version.
- A Release launcher trusts only the project keys built into it. A Debug launcher also trusts a development key in
  `%LOCALAPPDATA%\DarqlineMP\dev\manifest-dev.pub`, which is never part of the source tree.

## Format

UTF-8 JSON. Unknown fields are refused.

| Field | Type | Meaning |
|---|---|---|
| `format` | number | `1`; any other value is refused |
| `version` | string | The client's SemVer |
| `protocol` | number | The wire revision the client speaks (`PROTOCOL_VERSION`, u16) |
| `entry` | string | The library loaded into the game process; one of `files` |
| `license` | `{ version, file }` | The client license the player accepts; `file` is one of `files` |
| `privacy` | `{ version, file }` | The privacy notice the player acknowledges; `file` is one of `files` |
| `game_builds` | `[{ name, sha256 }]` | The `SanAndreas.exe` builds this client supports, at least one; `name` is shown to the player (`1.112`) |
| `sources` | `[string]` | Base URLs the files are downloaded from, tried in order; each is `http(s)://…` ending with `/`. A file's URL is the base followed by its `sha256`. May be empty for a version that is never downloaded |
| `files` | `[{ path, size, sha256 }]` | Every file of the version except the manifest and its signature |

- Every `sha256` is 64 lowercase hex digits.
- A version's license and privacy texts are shown only when their hash matches: the player agrees to exactly what was
  signed. A new `version` of either asks the player again.

## Paths

A `path` is relative to the version folder and `/`-separated, at most 200 bytes. It is refused if any component:

- is empty, `.` or `..`;
- holds a control character or one of `< > : " \ | ? *` (so no drive letter and no alternate stream);
- ends with a dot or a space;
- is a device name (`CON`, `PRN`, `AUX`, `NUL`, `COM0`–`COM9`, `LPT0`–`LPT9`, `CONIN$`, `CONOUT$`), with or without an
  extension.

Two paths that differ only in case are refused: Windows would read one file for both.

## Folder check

Before every load into SA DE the launcher checks the whole folder. The folder is used only when all three lists are
empty:

| Finding | Rule |
|---|---|
| Damaged | A listed file is absent, is not a regular file, or differs in size or SHA-256 |
| Extra executable | An unlisted file that Windows could load or run: by extension (`exe`, `dll`, `sys`, `com`, `scr`, `cpl`, `ocx`, `drv`, `efi`, `bat`, `cmd`, `ps1`, `vbs`, `msi`) or by an `MZ` header |
| Link | A symbolic link, junction or other reparse point anywhere in the folder, the folder itself included; links are never followed |

The player's `SanAndreas.exe` must hash to one of `game_builds`; nothing about the game is checked besides that hash.

## Updates

The launcher follows one channel (`test` or `stable`), set when it is built. A channel lives at
`https://updates.darqline.com/<channel>/`:

| File | What |
|---|---|
| `client-manifest.json`, `client-manifest.json.minisig` | The client version the channel offers |
| `launcher.json` | The Tauri updater's answer for the launcher (see below) |

The client update, on every start and on “Check for updates”:

1. Fetch the manifest and its signature (at most 1 MiB and 4 KiB) and verify them; the signature must name the
   launcher's own channel and an expiry still ahead. Nothing else is trusted from the update service, so whoever
   controls it can neither move a manifest to another channel nor go on offering an old one past its expiry.
2. A version not newer than the installed one is ignored: the launcher never goes back. A version older than the
   oldest one the launcher installs (`MIN_CLIENT_VERSION`) is refused, a clean install included: an old signed
   manifest can't put an old client on a new computer.
3. Download into `client\<version>.partial\`: files already there and intact are kept, files with the same SHA-256 in the
   installed version are copied, the rest is fetched from `sources` in order; a file longer than its `size` or with
   another hash is discarded and the next source is tried. The license and the privacy notice come first. A Release
   launcher fetches over HTTPS only. Nothing is written when `client\` is a link, when the folder is not the
   launcher's, or when a link is anywhere in it. Until the download ends, `client\` and every folder written into are
   held open so that no other program can move them or put a link in their place, and every file, temporary ones
   included, is created new, never written through what was at its path.
4. Remove unlisted files and run the [folder check](#folder-check).
5. If the player has agreed to this `license` and acknowledged this `privacy` version, rename the folder to
   `client\<version>\`. Otherwise it waits for “I agree”; “Decline” keeps it waiting without asking again for that
   license version, and the installed version keeps working.
6. After the first join with the new version, the launcher's folders of older versions are removed, once no check,
   download, install or repair runs. Newer and staged versions stay, and so does the version a game was started from.

Repair downloads the damaged files of the installed version the same way, from its own manifest, and replaces the
folder; not while any copy of SA DE runs or a launch is under way, and also not when an update that waited for the
license would replace a version a launch uses. A launch of the version being repaired is refused until Repair ends.
From its check until it is loaded into SA DE, the client DLL is held open so that nothing can replace it; a link on its
path or a size other than listed is refused before it is read.

These checks keep the launcher's writes, removals and loads inside its own folders when links or other programs'
folders are already there. A program that runs as the player and swaps folders while the launcher works could change
the client files directly as well; guarding against it is not a goal.

The launcher updates itself through the Tauri updater: `launcher.json` names the NSIS installer and its signature, a
minisign signature by the same project key whose trusted comment carries `version:<version>`,
`channel:<channel>` and `expires:<unix seconds>`. The updater refuses an installer whose signed version differs from
the announced one; before that the launcher refuses one signed for another channel or past its expiry. The launcher
downloads `launcher.json` (up to 64 KiB) and the installer (up to 64 MiB) itself, over HTTPS only, and hands both to
the updater. Only the launcher that runs from the folder its installed-programs entry names updates itself.

A release can move launchers to another channel: the installer is built for the new channel, and its `launcher.json`
in the old channel carries a second signature that names the old channel. Launchers of the old channel install it
like any update and follow the new channel from then on. A client manifest is never moved: each channel signs its
own.

An offer is signed for 90 days. A channel with no new version signs its manifest again before that (`refresh`) and
publishes a new `launcher.json` the same way; an offer that has expired leaves the installed versions working.

## Tool

`darqlinemp-manifest` (in `manifest/`, built with `--features tool`) writes and checks manifests:

```
darqlinemp-manifest keygen <secret-key-out> <public-key-out>
darqlinemp-manifest build  <client-folder> <template.json> <secret-key> [<channel> [valid-days]]
darqlinemp-manifest refresh <client-folder> <public-key> <secret-key> <channel> [valid-days]
darqlinemp-manifest check  <client-folder> <public-key>
darqlinemp-manifest publish <client-folder> <public-key> <out-folder>
darqlinemp-manifest sign-launcher <installer> <version> <url> <secret-key> <out-json> <channel> [valid-days]
```

- `build` takes every field except `format` and `files` from the template and lists the folder itself; it refuses
  links and bad paths.
- `publish` checks a signed version folder and writes its manifest and signature to `<out-folder>` and every file once
  to `<out-folder>/files/<sha256>`, the names the launcher asks `sources` for.
- `sign-launcher` signs an installer for the Tauri updater and writes `launcher.json` with its `url`.
- `keygen` makes a key without a password, for development only. The project key is password-protected and kept
  offline; `build` asks for the password when the key is encrypted.
