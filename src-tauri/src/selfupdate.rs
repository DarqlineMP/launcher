//! The launcher updates itself when it opens, through the Tauri updater: an NSIS installer signed with the project key
//! and announced by the channel's `launcher.json`. The signed version must match the announced one
//! (`requireSignedVersion` in tauri.conf.json), so an old signed installer can't be passed off as new; the signature must
//! also name this launcher's channel and an expiry still ahead, so an installer can't be offered by another channel or
//! forever.

use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::UpdaterExt;

use crate::session::Sessions;
use crate::{lock, update};

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum State {
    /// Not checked: a development build, or a copy not run from its installation.
    Off,
    Checking,
    UpToDate,
    /// The installer is downloading; it closes the launcher and starts the new one.
    Installing {
        version: String,
    },
    /// Downloaded while a join was starting; installed at the next start.
    Postponed {
        version: String,
    },
    Failed {
        detail: String,
    },
}

pub struct SelfUpdate(Mutex<State>);

impl SelfUpdate {
    pub fn new() -> Self {
        SelfUpdate(Mutex::new(State::Off))
    }

    pub fn state(&self) -> State {
        lock(&self.0).clone()
    }
}

/// The largest launcher installer downloaded; today's is about 4 MiB.
const MAX_INSTALLER: u64 = 64 << 20;
/// The largest `launcher.json` read; today's is under 1 KiB.
const MAX_ANNOUNCEMENT: u64 = 64 << 10;

fn set(app: &AppHandle, state: State) {
    *lock(&app.state::<SelfUpdate>().0) = state.clone();
    let _ = app.emit("launcher_update", state);
}

/// The installer's entry in the installed programs for this Windows account; an uninstall removes it.
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\DarqlineMP";

/// Only the launcher the installer put in place replaces itself or sets its folder's permissions: the one that runs from
/// the folder its installed-programs entry names. A copy elsewhere is not, even next to another program's
/// `uninstall.exe`, and neither is one left in the folder after an uninstall.
pub fn installed() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let (Some(dir), Some(recorded)) = (
        exe.parent(),
        crate::win::user_registry_string(UNINSTALL_KEY, "InstallLocation"),
    ) else {
        return false;
    };
    // The installer writes the folder in quotes. UTF-16 throughout: a Windows path need not be valid Unicode.
    let units: Vec<u16> = recorded.encode_wide().collect();
    let quote = u16::from(b'"');
    let start = usize::from(units.first() == Some(&quote));
    let end = units.len() - usize::from(units.len() > start && units.last() == Some(&quote));
    let recorded = std::ffi::OsString::from_wide(&units[start..end]);
    matches!(
        (std::fs::canonicalize(dir), std::fs::canonicalize(recorded)),
        (Ok(a), Ok(b)) if a == b
    )
}

pub fn check(app: &AppHandle) {
    if cfg!(debug_assertions) || !installed() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        set(&app, State::Checking);
        let state = run(&app)
            .await
            .unwrap_or_else(|e| State::Failed { detail: e.to_string() });
        set(&app, state);
    });
}

async fn run(app: &AppHandle) -> tauri_plugin_updater::Result<State> {
    let failed = |e: update::Error| {
        tauri_plugin_updater::Error::Network(match e {
            update::Error::Network(detail) => detail,
            other => format!("{other:?}"),
        })
    };
    let http = update::http().map_err(failed)?;
    // Our own downloads, not the updater's: they stop at a size limit and hold every redirect to HTTPS. The updater
    // only reads the announcement it is handed, and `install` checks the signature over the installer's bytes.
    let url = format!("{}launcher.json", update::channel_url());
    let announcement = update::get_small(&http, &url, MAX_ANNOUNCEMENT).await.map_err(failed)?;
    let endpoint = url
        .parse()
        .map_err(|_| tauri_plugin_updater::Error::Network(format!("bad endpoint {url}")))?;
    // The builder wants an endpoint; `restore_update` makes no request to it.
    let Some(found) = app
        .updater_builder()
        .endpoints(vec![endpoint])?
        .build()?
        .restore_update(serde_json::from_slice(&announcement)?)?
    else {
        return Ok(State::UpToDate);
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if let Err(detail) = offered_here(&found.signature, now) {
        return Ok(State::Failed { detail });
    }
    let version = found.version.clone();
    set(
        app,
        State::Installing {
            version: version.clone(),
        },
    );
    let installer = update::get_small(&http, found.download_url.as_str(), MAX_INSTALLER)
        .await
        .map_err(failed)?;
    // The installer closes the launcher: never in the middle of a join, which may have started during the download.
    // The next start updates.
    if app.state::<Sessions>().view().joining() {
        return Ok(State::Postponed { version });
    }
    // The offer may have run out during the download.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if let Err(detail) = offered_here(&found.signature, now) {
        return Ok(State::Failed { detail });
    }
    found.install(installer)?;
    Ok(State::Installing { version })
}

/// Whether an installer's signature (base64, as `launcher.json` carries it) names this launcher's channel and an expiry
/// after `now` (unix seconds). Read before the updater checks the signature, it can only refuse: a comment that passes
/// here still has to pass that check, which covers it.
fn offered_here(signature: &str, now: u64) -> Result<(), String> {
    use base64::Engine;
    let unreadable = || "the installer's signature can't be read".to_string();
    let text = base64::engine::general_purpose::STANDARD
        .decode(signature)
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .ok_or_else(unreadable)?;
    let signature = minisign_verify::Signature::decode(&text).map_err(|_| unreadable())?;
    let comment = signature.trusted_comment();
    if darqlinemp_manifest::comment_field(comment, "channel") != Some(update::CHANNEL) {
        return Err(format!(
            "the installer is not signed for the {} channel",
            update::CHANNEL
        ));
    }
    match darqlinemp_manifest::comment_field(comment, "expires").and_then(|e| e.parse::<u64>().ok()) {
        Some(expires) if now < expires => Ok(()),
        Some(_) => Err("the installer's offer has expired".into()),
        None => Err("the installer's signature names no expiry".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed(comment: &str) -> String {
        use base64::Engine;
        let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_unencrypted_keypair().expect("keypair");
        let signature = minisign::sign(Some(&pk), &sk, std::io::Cursor::new(b"installer"), Some(comment), None)
            .expect("sign")
            .to_string();
        base64::engine::general_purpose::STANDARD.encode(signature)
    }

    #[test]
    fn an_installer_is_taken_only_for_this_channel_until_it_expires() {
        let channel = update::CHANNEL;
        let ok = signed(&format!(
            "timestamp:1\tfile:setup.exe\tversion:1.0.0\tchannel:{channel}\texpires:100"
        ));
        assert!(offered_here(&ok, 99).is_ok());
        assert!(offered_here(&ok, 100).is_err(), "expired");
        let other = signed("timestamp:1\tfile:setup.exe\tversion:1.0.0\tchannel:another\texpires:100");
        assert!(offered_here(&other, 0).is_err(), "another channel");
        let old = signed("timestamp:1\tfile:setup.exe\tversion:1.0.0");
        assert!(offered_here(&old, 0).is_err(), "signed before channels and expiries");
        assert!(offered_here("not base64", 0).is_err());
    }
}
