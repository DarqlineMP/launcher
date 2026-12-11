//! The launcher's own settings file, `launcher.json` in the data folder.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::game::Install;

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub nick: String,
    /// The client license version the player agreed to; a newer one asks again.
    pub accepted_license: Option<String>,
    /// The Privacy Notice version the player acknowledged.
    pub acknowledged_privacy: Option<String>,
    /// The client license version the player declined: its update waits without asking again.
    pub declined_license: Option<String>,
    /// The SA DE installation chosen in setup or Settings.
    pub game: Option<Install>,
    /// Starred servers, in the order they were starred.
    pub favorites: Vec<SavedServer>,
    /// The servers joined last, the newest first.
    pub recent: Vec<SavedServer>,
    /// What closing the window does: keep running in the notification area, or quit; None until the player chose.
    pub close_to_tray: Option<bool>,
    /// Sends crash reports without asking, never with the memory dump; off until the player turns it on.
    pub send_reports: bool,
    /// Random, sent with every crash report; created by the first one sent, dropped by Reset.
    pub installation_id: Option<String>,
    /// Leaves the server and its mode out of the Discord status, which then shows only DarqlineMP and the timer.
    pub discord_hide_server: bool,
}

/// A server kept by its address as the player reached it; `name` is what the list or the player's link called it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SavedServer {
    pub host: String,
    pub port: u16,
    pub name: Option<String>,
    /// Unix seconds it was starred or last joined.
    pub at: u64,
}

pub const MAX_RECENT: usize = 20;
pub const MAX_FAVORITES: usize = 100;
/// Servers one list query covers: the list, the favorites and the recent ones together stay under it.
pub const MAX_PROBES: usize = 1000;

fn same(s: &SavedServer, host: &str, port: u16) -> bool {
    s.port == port && s.host.eq_ignore_ascii_case(host)
}

impl Settings {
    pub fn add_recent(&mut self, host: &str, port: u16, name: Option<String>, now: u64) {
        self.recent.retain(|s| !same(s, host, port));
        self.recent.insert(
            0,
            SavedServer {
                host: host.to_string(),
                port,
                name,
                at: now,
            },
        );
        self.recent.truncate(MAX_RECENT);
    }

    /// False when the favorites are full and `host:port` isn't among them.
    pub fn set_favorite(&mut self, host: &str, port: u16, name: Option<String>, on: bool, now: u64) -> bool {
        let present = self.favorites.iter().any(|s| same(s, host, port));
        if !on {
            self.favorites.retain(|s| !same(s, host, port));
        } else if !present {
            if self.favorites.len() >= MAX_FAVORITES {
                return false;
            }
            self.favorites.push(SavedServer {
                host: host.to_string(),
                port,
                name,
                at: now,
            });
        }
        true
    }
}

/// A missing or unreadable file gives the defaults, so a damaged file never blocks the launcher.
pub fn load(path: &Path) -> Settings {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Writes through a temporary file and a rename, so a crash leaves the old file or the new one.
pub fn save(path: &Path, settings: &Settings) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = tmp_path(path);
    fs::write(&tmp, serde_json::to_vec_pretty(settings).map_err(io::Error::other)?)?;
    fs::rename(&tmp, path)
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("darqlinemp-launcher-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn round_trips_and_replaces_the_file() {
        let dir = temp_dir("settings");
        let path = dir.join("launcher.json");
        assert_eq!(load(&path), Settings::default());
        save(
            &path,
            &Settings {
                nick: "first".into(),
                ..Settings::default()
            },
        )
        .expect("save");
        save(
            &path,
            &Settings {
                nick: "Владислав".into(),
                ..Settings::default()
            },
        )
        .expect("save again");
        assert_eq!(load(&path).nick, "Владислав");
        assert!(!tmp_path(&path).exists());
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn recent_keeps_the_newest_first_once_each_and_favorites_are_bounded() {
        let mut s = Settings::default();
        for i in 0..25u16 {
            s.add_recent("a.example", i, None, u64::from(i));
        }
        s.add_recent("A.example", 3, Some("Again".into()), 99);
        assert_eq!(s.recent.len(), MAX_RECENT);
        assert_eq!((s.recent[0].port, s.recent[0].at), (3, 99));
        assert_eq!(s.recent.iter().filter(|r| r.port == 3).count(), 1);

        assert!(s.set_favorite("a.example", 1, None, true, 1));
        assert!(s.set_favorite("A.EXAMPLE", 1, None, true, 2), "already there");
        assert_eq!(s.favorites.len(), 1);
        for i in 2..=MAX_FAVORITES as u16 {
            assert!(s.set_favorite("a.example", i, None, true, 3));
        }
        assert!(!s.set_favorite("b.example", 1, None, true, 4), "full");
        assert!(s.set_favorite("a.example", 1, None, false, 5));
        assert_eq!(s.favorites.len(), MAX_FAVORITES - 1);
    }

    #[test]
    fn damaged_file_gives_defaults() {
        let dir = temp_dir("damaged");
        fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("launcher.json");
        fs::write(&path, b"{not json").expect("write");
        assert_eq!(load(&path), Settings::default());
        fs::remove_dir_all(&dir).expect("cleanup");
    }
}
