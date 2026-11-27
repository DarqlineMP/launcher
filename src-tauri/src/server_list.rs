//! The server list: fetched from the list service at start and on Refresh, checked against the project key, and kept in
//! the data folder as the last good copy for when the service can't be reached. Format: docs/server-list.md.

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use darqlinemp_manifest::server_list::{MAX_LIST_BYTES, ServerList, verify_list};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::{Launcher, client, lock, update};

pub const LIST_URL: &str = "https://api.darqline.com/v1/servers.json";
const MAX_SIGNATURE: u64 = 4096;
/// The last good list in the data folder, as it was signed.
const SAVED_FILE: &str = "server-list.json";
const SAVED_SIGNATURE_FILE: &str = "server-list.json.minisig";

/// What the list screen says about the list itself.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum Status {
    /// Being fetched, with no list to show yet.
    Loading,
    /// As the list service gave it in this run.
    Fresh,
    /// The service couldn't be reached or gave nothing usable: the list saved at `saved_at` (Unix ms) is shown.
    Saved { saved_at: u64, error: String },
    /// Neither the service nor a saved copy: only the built-in servers.
    Unavailable { error: String },
}

pub struct Current {
    pub status: Status,
    pub list: Option<ServerList>,
    saved_at: u64,
}

impl Current {
    /// The saved copy, if it still verifies; the status stays Loading until the first fetch settles.
    pub fn load(data_dir: &Path) -> Current {
        let saved = read_saved(data_dir);
        Current {
            status: Status::Loading,
            saved_at: saved.as_ref().map_or(0, |s| s.1),
            list: saved.map(|s| s.0),
        }
    }
}

fn read_saved(data_dir: &Path) -> Option<(ServerList, u64)> {
    let path = data_dir.join(SAVED_FILE);
    let bytes = fs::read(&path).ok()?;
    let signature = fs::read_to_string(data_dir.join(SAVED_SIGNATURE_FILE)).ok()?;
    let keys = client::list_keys(data_dir);
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    let list = verify_list(&bytes, &signature, &keys).ok()?;
    let saved_at = fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);
    Some((list, saved_at))
}

/// Where the list comes from. A Debug launcher can be pointed at a local test server.
fn list_url() -> String {
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("DARQLINEMP_LIST_URL") {
        return url;
    }
    LIST_URL.to_string()
}

async fn fetch(data_dir: &Path) -> Result<(ServerList, Vec<u8>, String), String> {
    let http = update::http().map_err(reason)?;
    let url = list_url();
    let bytes = update::get_small(&http, &url, MAX_LIST_BYTES).await.map_err(reason)?;
    let signature = update::get_small(&http, &format!("{url}.minisig"), MAX_SIGNATURE)
        .await
        .map_err(reason)?;
    let signature = String::from_utf8(signature).map_err(|_| "the signature is not text".to_string())?;
    let keys = client::list_keys(data_dir);
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    let list = verify_list(&bytes, &signature, &keys).map_err(|e| e.to_string())?;
    // An expired list from the service is an old one replayed, or one the project forgot to sign again.
    if !list.is_current(now_ms() / 1000) {
        return Err(format!("the list service gave list {}, which has expired", list.serial));
    }
    Ok((list, bytes, signature))
}

fn reason(e: update::Error) -> String {
    match e {
        update::Error::Network(why) => why,
        other => format!("{other:?}"),
    }
}

fn save(data_dir: &Path, bytes: &[u8], signature: &str) -> std::io::Result<()> {
    fs::create_dir_all(data_dir)?;
    // The signature first: a list without its own signature beside it is never read back.
    let _ = fs::remove_file(data_dir.join(SAVED_SIGNATURE_FILE));
    write_atomic(&data_dir.join(SAVED_FILE), bytes)?;
    write_atomic(&data_dir.join(SAVED_SIGNATURE_FILE), signature.as_bytes())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Fetches the list and tells the page. A list older than the one in hand is refused: going back could bring back a
/// server that was taken off.
pub async fn refresh(app: &AppHandle) {
    let launcher = app.state::<Launcher>();
    let _one_at_a_time = launcher.list_busy.lock().await;
    let data_dir = launcher.data_dir.clone();
    {
        let mut current = lock(&launcher.list);
        if current.list.is_none() {
            current.status = Status::Loading;
        }
    }
    let _ = app.emit("server_list", ());
    let fetched = fetch(&data_dir).await;
    {
        let mut current = lock(&launcher.list);
        let held = current.list.as_ref().map(|l| l.serial);
        let result = fetched.and_then(|(list, bytes, signature)| match held {
            Some(serial) if list.serial < serial => Err(format!(
                "the list service gave list {} after list {serial}",
                list.serial
            )),
            _ => {
                // A list that can't be saved is still shown; without a copy, the next start shows the built-in ones
                // until the service answers.
                let _ = save(&data_dir, &bytes, &signature);
                Ok(list)
            }
        });
        match result {
            Ok(list) => {
                current.list = Some(list);
                current.saved_at = now_ms();
                current.status = Status::Fresh;
            }
            Err(error) if current.list.is_some() => {
                current.status = Status::Saved {
                    saved_at: current.saved_at,
                    error,
                };
            }
            Err(error) => current.status = Status::Unavailable { error },
        }
    }
    let _ = app.emit("server_list", ());
}
