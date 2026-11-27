//! Finding SA DE installations and checking a `SanAndreas.exe` by its SHA-256 against the client manifest. The
//! launcher reads only what Steam, RGL and the Epic Games Launcher record about installations, and never reads or
//! changes anything else in the game folder. Where each store keeps it: docs/game-installations.md.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{vdf, win};

/// SA DE's Steam app id.
pub const STEAM_APP_ID: &str = "1547000";
/// Where the executable sits under the game's root folder.
const EXE_IN_ROOT: [&str; 4] = ["Gameface", "Binaries", "Win64", "SanAndreas.exe"];
/// RGL's own key for the game, in the 32-bit registry view.
const RGL_GAME_KEY: &str = r"SOFTWARE\WOW6432Node\Rockstar Games\Grand Theft Auto San Andreas - The Definitive Edition";
/// RGL may register a folder with this name appended although the game sits in the folder itself.
const RGL_GAME_DIR: &str = "Grand Theft Auto San Andreas - The Definitive Edition";
const RGL_KEY: &str = r"SOFTWARE\WOW6432Node\Rockstar Games\Launcher";
const RGL_EXE: &str = "Launcher.exe";
const EPIC_KEY: &str = r"SOFTWARE\Epic Games\EpicGamesLauncher";
const EPIC_EXE: &str = "EpicGamesLauncher.exe";

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Steam,
    Rgl,
    Epic,
    Folder,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Install {
    pub source: Source,
    /// Full path of `SanAndreas.exe`.
    pub exe: PathBuf,
}

/// Every installation Steam, RGL and the Epic Games Launcher know of, once each.
pub fn detected() -> Vec<Install> {
    let steam = steam_dir().map(|d| steam_installs(&d)).unwrap_or_default();
    let rgl = rgl_folder().and_then(|f| rgl_install(&f));
    let epic = epic_manifests().map(|d| epic_installs(&d)).unwrap_or_default();
    merge(steam.into_iter().chain(rgl).chain(epic))
}

/// Each installation once under its canonical path, the first source to name it kept; missing ones are left out.
pub fn merge(found: impl IntoIterator<Item = Install>) -> Vec<Install> {
    let mut installs: Vec<Install> = Vec::new();
    for install in found {
        let Some(exe) = canonical(&install.exe) else { continue };
        if !installs.iter().any(|i| same_path(&i.exe, &exe)) {
            installs.push(Install {
                source: install.source,
                exe,
            });
        }
    }
    installs
}

/// The one spelling of an existing `SanAndreas.exe`: absolute, links resolved, without the `\\?\` prefix. None for
/// anything else, a link to another file name included.
pub fn canonical(exe: &Path) -> Option<PathBuf> {
    let full = plain(fs::canonicalize(exe).ok()?);
    let named = full.file_name().is_some_and(|n| n.eq_ignore_ascii_case(win::GAME_EXE));
    (named && full.is_file()).then_some(full)
}

fn plain(full: PathBuf) -> PathBuf {
    let Some(text) = full.to_str() else { return full };
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{share}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(drive) if drive.as_bytes().get(1) == Some(&b':') => PathBuf::from(drive),
        _ => full,
    }
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

/// Steam installations of SA DE in every Steam library, given Steam's own folder.
pub fn steam_installs(steam_dir: &Path) -> Vec<Install> {
    let Ok(text) = fs::read_to_string(steam_dir.join("steamapps").join("libraryfolders.vdf")) else {
        return vec![];
    };
    let Some(root) = vdf::parse(&text) else { return vec![] };
    let Some(folders) = vdf::child(&root, "libraryfolders") else {
        return vec![];
    };
    let mut installs = Vec::new();
    for library in folders.values() {
        let vdf::Value::Block(library) = library else { continue };
        let has_game = vdf::child(library, "apps").is_some_and(|apps| apps.contains_key(STEAM_APP_ID));
        let Some(path) = vdf::text(library, "path") else {
            continue;
        };
        if !has_game {
            continue;
        }
        if let Some(exe) = steam_exe(Path::new(path)) {
            installs.push(Install {
                source: Source::Steam,
                exe,
            });
        }
    }
    installs
}

fn steam_exe(library: &Path) -> Option<PathBuf> {
    let steamapps = library.join("steamapps");
    let acf = fs::read_to_string(steamapps.join(format!("appmanifest_{STEAM_APP_ID}.acf"))).ok()?;
    let root = vdf::parse(&acf)?;
    let dir = vdf::text(vdf::child(&root, "AppState")?, "installdir")?;
    // A folder name, nothing that could step out of `common`.
    if dir.is_empty() || dir.contains(['/', '\\', ':']) || dir == "." || dir == ".." {
        return None;
    }
    let exe = EXE_IN_ROOT
        .iter()
        .fold(steamapps.join("common").join(dir), |p, part| p.join(part));
    exe.is_file().then_some(exe)
}

/// Steam's folder from the registry, if Steam is installed for this user.
pub fn steam_dir() -> Option<PathBuf> {
    let key = windows_registry::CURRENT_USER.open(r"Software\Valve\Steam").ok()?;
    let path = key.get_string("SteamPath").ok()?;
    Some(PathBuf::from(path.replace('/', "\\")))
}

/// The folder RGL registered for its own copy of the game. A copy bought elsewhere and linked to RGL has a
/// store-specific value instead, so it is found through its own store.
fn rgl_folder() -> Option<PathBuf> {
    registry_path(RGL_GAME_KEY, "InstallFolder")
}

/// The RGL copy in the folder RGL registered for it.
pub fn rgl_install(folder: &Path) -> Option<Install> {
    if !folder.is_absolute() {
        return None;
    }
    let exe = exe_in_folder(folder).or_else(|| {
        let appended = folder.file_name().is_some_and(|n| n.eq_ignore_ascii_case(RGL_GAME_DIR));
        if appended {
            exe_in_folder(folder.parent()?)
        } else {
            None
        }
    })?;
    Some(Install {
        source: Source::Rgl,
        exe,
    })
}

/// The folder of the Epic Games Launcher's installation manifests.
fn epic_manifests() -> Option<PathBuf> {
    let data = registry_path(EPIC_KEY, "AppDataPath").or_else(|| {
        let program_data = PathBuf::from(std::env::var_os("ProgramData")?);
        Some(program_data.join("Epic").join("EpicGamesLauncher").join("Data"))
    })?;
    Some(data.join("Manifests"))
}

/// One installation manifest (`<guid>.item`, JSON) of the Epic Games Launcher; only these fields are read.
#[derive(Deserialize)]
struct EpicItem {
    #[serde(rename = "InstallLocation")]
    install_location: PathBuf,
    #[serde(rename = "bIsIncompleteInstall", default)]
    incomplete: bool,
}

/// Epic installations of SA DE: every complete installation whose folder holds the game. The game's own catalog ids
/// aren't relied on; the executable's hash decides whether it can be played.
pub fn epic_installs(manifests: &Path) -> Vec<Install> {
    let Ok(entries) = fs::read_dir(manifests) else {
        return vec![];
    };
    let mut items: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("item")) && p.is_file())
        .collect();
    items.sort();
    items.iter().map(PathBuf::as_path).filter_map(epic_install).collect()
}

fn epic_install(item: &Path) -> Option<Install> {
    let text = fs::read_to_string(item).ok()?;
    let item: EpicItem = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    if item.incomplete || !item.install_location.is_absolute() {
        return None;
    }
    Some(Install {
        source: Source::Epic,
        exe: exe_in_folder(&item.install_location)?,
    })
}

fn registry_path(key: &str, value: &str) -> Option<PathBuf> {
    let path = windows_registry::LOCAL_MACHINE.open(key).ok()?.get_string(value).ok()?;
    let path = PathBuf::from(path);
    path.is_absolute().then_some(path)
}

/// A `SanAndreas.exe` that no one else can write, replace, rename or delete while this lives, and the SHA-256 of its
/// bytes. Running it stays possible, so every process started from its path, a store's restart included, runs exactly
/// the bytes that were hashed.
pub struct Held {
    _file: fs::File,
    pub sha256: String,
}

pub fn hold(exe: &Path) -> Result<Held, String> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_SHARE_READ alone: other handles may read and execute, but not write or delete (rename needs delete).
    const SHARE_READ_ONLY: u32 = 0x1;
    let failed = |e: std::io::Error| format!("{}: {e}", exe.display());
    let mut file = fs::OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ_ONLY)
        .open(exe)
        .map_err(failed)?;
    let sha256 = darqlinemp_manifest::hash_reader(&mut file).map_err(failed)?;
    Ok(Held { _file: file, sha256 })
}

/// Whether the store that may restart this copy runs; None for a copy no store restarts.
pub fn store_running(source: Source) -> Option<bool> {
    match source {
        Source::Rgl => {
            let Some(dir) = registry_path(RGL_KEY, "InstallFolder") else {
                return Some(false);
            };
            let ours = |pid: u32| win::image_path(pid).is_some_and(|p| p.parent().is_some_and(|d| same_path(d, &dir)));
            Some(win::pids_named(RGL_EXE).into_iter().any(ours))
        }
        Source::Epic => Some(!win::pids_named(EPIC_EXE).is_empty()),
        Source::Steam | Source::Folder => None,
    }
}

/// `SanAndreas.exe` in a folder the player chose: the game's root folder or the executable's own folder.
pub fn exe_in_folder(folder: &Path) -> Option<PathBuf> {
    let direct = folder.join("SanAndreas.exe");
    if direct.is_file() {
        return Some(direct);
    }
    let nested = EXE_IN_ROOT.iter().fold(folder.to_path_buf(), |p, part| p.join(part));
    nested.is_file().then_some(nested)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("darqlinemp-launcher-game-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        // The test's own spelling of the folder, as `canonical` will give it back.
        plain(fs::canonicalize(&dir).expect("canonical"))
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, text).expect("write");
    }

    fn game_in(root: &Path) -> PathBuf {
        let exe = EXE_IN_ROOT.iter().fold(root.to_path_buf(), |p, s| p.join(s));
        write(&exe, "MZ");
        exe
    }

    fn json_path(path: &Path) -> String {
        path.display().to_string().replace('\\', "\\\\")
    }

    fn epic_item(dir: &Path, name: &str, location: &str, incomplete: bool) {
        write(
            &dir.join(name),
            &format!(
                r#"{{ "FormatVersion": 0, "bIsIncompleteInstall": {incomplete}, "InstallLocation": "{location}", "AppName": "x" }}"#
            ),
        );
    }

    #[test]
    fn finds_the_game_in_any_steam_library() {
        let steam = temp_dir("steam");
        let library = steam.join("lib2");
        let vdf = format!(
            r#""libraryfolders" {{ "0" {{ "path" "{}" "apps" {{ "10" "1" }} }} "1" {{ "path" "{}" "apps" {{ "1547000" "5" }} }} }}"#,
            json_path(&steam),
            json_path(&library),
        );
        write(&steam.join("steamapps").join("libraryfolders.vdf"), &vdf);
        write(
            &library.join("steamapps").join("appmanifest_1547000.acf"),
            r#""AppState" { "appid" "1547000" "installdir" "SA DE" }"#,
        );
        let exe = game_in(&library.join("steamapps").join("common").join("SA DE"));

        assert_eq!(
            steam_installs(&steam),
            vec![Install {
                source: Source::Steam,
                exe: exe.clone()
            }]
        );
        assert_eq!(
            exe_in_folder(&library.join("steamapps").join("common").join("SA DE")),
            Some(exe.clone())
        );
        assert_eq!(exe_in_folder(exe.parent().expect("win64")), Some(exe));
        fs::remove_dir_all(&steam).expect("cleanup");
    }

    #[test]
    fn install_dir_cannot_leave_the_library() {
        let steam = temp_dir("escape");
        write(
            &steam.join("steamapps").join("appmanifest_1547000.acf"),
            r#""AppState" { "installdir" "..\\..\\x" }"#,
        );
        assert_eq!(steam_exe(&steam), None);
        fs::remove_dir_all(&steam).expect("cleanup");
    }

    #[test]
    fn rgl_folder_with_or_without_the_appended_game_folder() {
        let dir = temp_dir("rgl");
        let exe = game_in(&dir.join("SA DE"));
        let rgl = |folder: &Path| rgl_install(folder).map(|i| i.exe);

        assert_eq!(rgl(&dir.join("SA DE")), Some(exe.clone()));
        assert_eq!(rgl(&dir.join("SA DE").join(RGL_GAME_DIR)), Some(exe));
        assert_eq!(
            rgl(&dir.join("SA DE").join("Other")),
            None,
            "only RGL's own folder name is stripped"
        );
        assert_eq!(rgl(&dir.join("missing")), None);
        assert_eq!(rgl(Path::new(r"SA DE")), None, "a relative folder is not resolved");
        assert_eq!(rgl_install(&dir.join("SA DE")).map(|i| i.source), Some(Source::Rgl));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn epic_manifests_name_the_game_by_its_folder() {
        let dir = temp_dir("epic");
        let manifests = dir.join("Manifests");
        let exe = game_in(&dir.join("Games").join("SA DE"));
        game_in(&dir.join("Games").join("Partial"));
        fs::create_dir_all(dir.join("Games").join("Other")).expect("other");
        epic_item(
            &manifests,
            "A.item",
            &json_path(&dir.join("Games").join("SA DE")),
            false,
        );
        epic_item(
            &manifests,
            "B.item",
            &json_path(&dir.join("Games").join("Other")),
            false,
        );
        epic_item(
            &manifests,
            "C.item",
            &json_path(&dir.join("Games").join("Partial")),
            true,
        );
        epic_item(&manifests, "D.item", r"Games\\SA DE", false);
        epic_item(
            &manifests,
            "E.item",
            &json_path(&dir.join("Games").join("Missing")),
            false,
        );
        write(&manifests.join("F.item"), r#"{ "InstallLocation": "#);
        write(&manifests.join("G.item"), r#"{ "DisplayName": "no location" }"#);
        write(&manifests.join("H.item"), r#"{ "InstallLocation": 5 }"#);
        // A manifest saved with a byte order mark still counts; other files in the folder don't.
        let bom = format!(
            "\u{feff}{{ \"InstallLocation\": \"{}\" }}",
            json_path(&dir.join("Games").join("SA DE"))
        );
        write(&manifests.join("I.item"), &bom);
        write(
            &manifests.join("J.json"),
            &format!(
                r#"{{ "InstallLocation": "{}" }}"#,
                json_path(&dir.join("Games").join("Partial"))
            ),
        );

        let found = epic_installs(&manifests);
        assert_eq!(
            found,
            vec![
                Install {
                    source: Source::Epic,
                    exe: exe.clone()
                };
                2
            ]
        );
        assert_eq!(merge(found).len(), 1);
        assert!(epic_installs(&dir.join("absent")).is_empty());
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn merge_keeps_one_canonical_entry_per_executable() {
        let dir = temp_dir("merge");
        let exe = game_in(&dir.join("SA DE"));
        let other = game_in(&dir.join("Copy"));
        let roundabout = dir
            .join("Copy")
            .join("..")
            .join("SA DE")
            .join(exe.strip_prefix(dir.join("SA DE")).expect("inside"));
        let shouted = PathBuf::from(exe.display().to_string().to_uppercase());
        let at = |source, exe: &Path| Install {
            source,
            exe: exe.to_path_buf(),
        };

        let merged = merge([
            at(Source::Steam, &roundabout),
            at(Source::Rgl, &exe),
            at(Source::Epic, &shouted),
            at(Source::Folder, &dir.join("missing").join("SanAndreas.exe")),
            at(Source::Folder, &other),
        ]);
        assert_eq!(merged, vec![at(Source::Steam, &exe), at(Source::Folder, &other)]);
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn canonical_accepts_only_an_existing_game_executable() {
        let dir = temp_dir("canonical");
        let exe = game_in(&dir.join("SA DE"));
        write(&dir.join("SA DE").join("Other.exe"), "MZ");
        fs::create_dir_all(dir.join("Folder").join("SanAndreas.exe")).expect("folder");

        assert_eq!(canonical(&exe), Some(exe.clone()));
        assert!(
            !canonical(&exe)
                .expect("found")
                .display()
                .to_string()
                .starts_with(r"\\?\")
        );
        assert_eq!(canonical(&dir.join("SA DE").join("Other.exe")), None);
        assert_eq!(canonical(&dir.join("Folder").join("SanAndreas.exe")), None);
        assert_eq!(canonical(&dir.join("gone").join("SanAndreas.exe")), None);
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn a_held_executable_runs_but_cannot_be_swapped() {
        let dir = temp_dir("hold");
        let exe = dir.join("SanAndreas.exe");
        let system = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"));
        fs::copy(system.join("System32").join("whoami.exe"), &exe).expect("copy");

        let held = hold(&exe).expect("hold");
        assert_eq!(held.sha256, darqlinemp_manifest::hash_file(&exe).expect("hash"));
        let ran = std::process::Command::new(&exe).output().expect("start");
        assert!(ran.status.success(), "starting the held file still works");
        assert!(fs::write(&exe, "MZ").is_err(), "no in-place change");
        assert!(
            fs::rename(&exe, dir.join("Moved.exe")).is_err(),
            "no rename to put another file there"
        );
        assert!(fs::remove_file(&exe).is_err(), "no delete");
        assert!(
            fs::rename(&dir, dir.with_extension("moved")).is_err(),
            "no moving its folder"
        );
        drop(held);
        fs::rename(&exe, dir.join("Moved.exe")).expect("free again");
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn plain_drops_only_the_verbatim_prefix() {
        assert_eq!(plain(PathBuf::from(r"\\?\D:\Games\x")), PathBuf::from(r"D:\Games\x"));
        assert_eq!(
            plain(PathBuf::from(r"\\?\UNC\nas\games\x")),
            PathBuf::from(r"\\nas\games\x")
        );
        assert_eq!(
            plain(PathBuf::from(r"\\?\Volume{1}\x")),
            PathBuf::from(r"\\?\Volume{1}\x")
        );
    }
}
