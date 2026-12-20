// No console window in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod acl;
mod address;
mod channel;
mod client;
mod commands;
mod crash;
mod credential;
mod discord;
mod dpapi;
mod game;
mod identity;
mod nick;
mod password;
mod report;
mod scrub;
mod selfupdate;
mod server_list;
mod servers;
mod session;
mod settings;
mod tray;
mod update;
mod vdf;
mod win;

use std::path::PathBuf;
use std::sync::Mutex;

use tauri::{AppHandle, Emitter, Manager, Url};
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_window_state::StateFlags;

use address::ServerAddr;
use settings::Settings;

pub struct Launcher {
    /// The folder the player installed the launcher into: client versions (`client\`), the heavy data, go on the disk
    /// they chose. See docs/client-manifest.md.
    install_dir: PathBuf,
    /// `%LOCALAPPDATA%\DarqlineMP`: settings and, in a Debug build, the development key.
    data_dir: PathBuf,
    settings_path: PathBuf,
    settings: Mutex<Settings>,
    /// The last `darqline://` link not yet taken by the UI: one may arrive before the page has loaded.
    link: Mutex<Option<ServerAddr>>,
    /// The server keys remembered on this computer (`servers.json` in the data folder).
    identities: Mutex<identity::Store>,
    /// The server passwords the player chose to remember (`passwords.json`, encrypted for the Windows user).
    passwords: Mutex<password::Store>,
    /// This computer's key for each server (`credentials.json`, encrypted for the Windows user).
    credentials: Mutex<credential::Vault>,
    /// The server list in hand and what the list screen says about it.
    list: Mutex<server_list::Current>,
    /// Held by the one list fetch in progress.
    list_busy: tokio::sync::Mutex<()>,
}

/// A poisoned lock still holds consistent data here: every writer replaces the value whole.
pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Keeps the newest valid link and tells the page to take it; invalid links are dropped silently.
fn on_links(app: &AppHandle, urls: &[Url]) {
    let Some(addr) = urls.iter().rev().find_map(address::parse_link) else {
        return;
    };
    *lock(&app.state::<Launcher>().link) = Some(addr);
    let _ = app.emit("link", ());
}

fn focus_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

fn main() {
    tauri::Builder::default()
        // Must be the first plugin: a second launch exits before anything else starts.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| focus_main(app)))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(StateFlags::SIZE | StateFlags::MAXIMIZED)
                .build(),
        )
        .setup(|app| {
            let local_dir = app.path().local_data_dir()?.join("DarqlineMP");
            // A Debug launcher runs from the build folder: it keeps everything in one folder, a scratch one for a first
            // start or an update.
            #[cfg(debug_assertions)]
            let (data_dir, install_dir) = {
                let dir = std::env::var_os("DARQLINEMP_DATA_DIR").map_or_else(|| local_dir.clone(), PathBuf::from);
                (dir.clone(), dir)
            };
            #[cfg(not(debug_assertions))]
            let (data_dir, install_dir) = {
                let exe = std::env::current_exe()?;
                let install_dir = exe.parent().ok_or("the launcher has no folder")?.to_path_buf();
                (local_dir.clone(), install_dir)
            };
            update::mark_own_client_dir(&data_dir);
            update::adopt_old_versions(&install_dir, &client::trusted_keys(&data_dir));
            let settings_path = data_dir.join("launcher.json");
            let identities = identity::Store::load(&data_dir.join("servers.json"));
            let passwords = password::Store::load(&data_dir.join("passwords.json"));
            let credentials = credential::Vault::load(&data_dir.join("credentials.json"));
            let list = server_list::Current::load(&data_dir);
            app.manage(Launcher {
                settings: Mutex::new(settings::load(&settings_path)),
                settings_path,
                install_dir,
                data_dir,
                link: Mutex::new(None),
                identities: Mutex::new(identities),
                passwords: Mutex::new(passwords),
                credentials: Mutex::new(credentials),
                list: Mutex::new(list),
                list_busy: tokio::sync::Mutex::new(()),
            });
            app.manage(session::Sessions::new());
            app.manage(discord::Presence::start());
            app.manage(crash::Crashes::new(local_dir));
            app.manage(report::Reports::default());
            app.manage(update::Updates::new());
            app.manage(selfupdate::SelfUpdate::new());
            tray::setup(app)?;
            session::attach_running(app.handle());
            selfupdate::check(app.handle());
            update::check(app.handle());
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move { server_list::refresh(&handle).await });

            // An installed launcher gets the scheme from the installer; a dev build registers itself.
            #[cfg(debug_assertions)]
            app.deep_link().register_all()?;
            let handle = app.handle().clone();
            app.deep_link()
                .on_open_url(move |event| on_links(&handle, &event.urls()));
            if let Some(urls) = app.deep_link().get_current()? {
                on_links(app.handle(), &urls);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                tray::close_requested(window, api);
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::launcher_state,
            commands::check_nick,
            commands::set_nick,
            commands::set_close_to_tray,
            commands::set_discord_server,
            commands::parse_address,
            commands::take_link,
            commands::documents,
            commands::accept_documents,
            commands::save_document,
            commands::game_installs,
            commands::choose_game_folder,
            commands::set_game,
            commands::session_view,
            commands::play,
            commands::play_move,
            commands::retry_nick,
            commands::retry_password,
            commands::forget_password,
            commands::leave_server,
            commands::cancel_join,
            commands::dismiss_problem,
            commands::close_game,
            commands::close_plain_game,
            commands::server_list,
            commands::refresh_server_list,
            commands::query_servers,
            commands::open_server_link,
            commands::saved_servers,
            commands::set_favorite,
            commands::server_identity,
            commands::remember_server,
            commands::accept_rotation,
            commands::forget_server,
            commands::update_state,
            commands::check_updates,
            commands::decline_update,
            commands::repair_client,
            commands::launcher_update_state,
            commands::take_crash,
            commands::send_crash_report,
            commands::set_send_reports,
            commands::reset_installation_id,
            commands::open_folder,
        ])
        .run(tauri::generate_context!())
        .expect("error while running the launcher");
}
