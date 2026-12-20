//! Commands of the setup and Settings screens. The page's mirror of these types is ui/src/api.ts.

use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

use crate::address::{self, ServerAddr};
use crate::client::{self, Installed};
use crate::crash::{CrashView, Crashes};
use crate::game::{self, Install, Source};
use crate::identity::{self, Expected, OwnClient, Saved};
use crate::nick::{self, NickError};
use crate::report;
use crate::server_list::Status;
use crate::servers::{self, KeySource, ListedServer};
use crate::session::{self, Server, Sessions, View};
use crate::settings::{self, SavedServer, Settings};
use crate::update::{self, Updates};
use crate::{Launcher, lock, win};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherState {
    launcher_version: &'static str,
    channel: &'static str,
    updates_url: String,
    nick: String,
    client: Option<ClientInfo>,
    /// Why no client can be used, when `client` is null.
    client_error: Option<String>,
    license_accepted: bool,
    privacy_acknowledged: bool,
    game: Option<Install>,
    /// What closing the window does; null until the player chose (the first close asks).
    close_to_tray: Option<bool>,
    /// Crash reports can be sent: the player acknowledged a Privacy Notice that describes it.
    reports_available: bool,
    send_reports: bool,
    installation_id: Option<String>,
    /// The Discord status names the server and its mode.
    discord_server: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientInfo {
    version: String,
    protocol: u16,
    license_version: String,
    privacy_version: String,
    /// Names of the supported `SanAndreas.exe` builds, e.g. `1.112`.
    game_builds: Vec<String>,
}

#[derive(Serialize)]
pub struct NickCheck {
    chars: usize,
    max: usize,
    errors: Vec<NickError>,
}

#[derive(Serialize)]
pub struct Documents {
    license: Doc,
    privacy: Doc,
}

#[derive(Serialize)]
pub struct Doc {
    version: String,
    text: String,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct InstallStatus {
    source: Source,
    exe: PathBuf,
    /// The supported build this `SanAndreas.exe` is, or null when its hash is not in the client manifest.
    build: Option<String>,
    sha256: String,
}

impl Launcher {
    pub fn client(&self) -> Result<Installed, String> {
        client::newest(&self.install_dir, &client::trusted_keys(&self.data_dir))
    }

    /// The version whose documents and supported builds setup shows: the installed one, or on a first run the one
    /// being downloaded.
    fn setup_client(&self, updates: &Updates) -> Result<Installed, String> {
        self.client()
            .or_else(|e| updates.staged().map(|s| s.as_installed()).ok_or(e))
    }

    /// `update`: the version waiting to be installed rather than the installed one.
    fn documents_of(&self, updates: &Updates, update: bool) -> Result<Installed, String> {
        if update {
            updates
                .staged()
                .map(|s| s.as_installed())
                .ok_or_else(|| "no update is waiting".to_string())
        } else {
            self.setup_client(updates)
        }
    }

    pub fn settings(&self) -> Settings {
        lock(&self.settings).clone()
    }

    pub fn update_settings(&self, change: impl FnOnce(&mut Settings)) -> Result<(), String> {
        let mut settings = lock(&self.settings);
        let mut next = settings.clone();
        change(&mut next);
        settings::save(&self.settings_path, &next).map_err(|e| format!("couldn't save settings: {e}"))?;
        *settings = next;
        Ok(())
    }

    fn install_status(&self, install: Install, client: Option<&Installed>) -> Result<InstallStatus, String> {
        let sha256 = game_hash(&install.exe)?;
        let build = client
            .and_then(|c| c.manifest.game_build(&sha256))
            .map(|b| b.name.clone());
        Ok(InstallStatus {
            source: install.source,
            exe: install.exe,
            build,
            sha256,
        })
    }
}

/// SHA-256 of a game executable, read in full every time: size and modification time can be kept by a swapped file,
/// and the launch check must be fail-closed.
pub fn game_hash(exe: &Path) -> Result<String, String> {
    darqlinemp_manifest::hash_file(exe).map_err(|e| format!("{}: {e}", exe.display()))
}

#[tauri::command]
pub fn launcher_state(launcher: State<'_, Launcher>, updates: State<'_, Updates>) -> LauncherState {
    let settings = launcher.settings();
    let reports_available = report::available(&settings);
    let (client, client_error) = match launcher.client() {
        Ok(c) => (Some(c), None),
        Err(e) => (None, Some(e)),
    };
    // On a first run setup agrees to the documents of the version being downloaded.
    let setup = launcher.setup_client(&updates).ok();
    let accepted = |given: &Option<String>, current: &str| given.as_deref() == Some(current);
    LauncherState {
        launcher_version: env!("CARGO_PKG_VERSION"),
        channel: update::CHANNEL,
        updates_url: update::channel_url(),
        license_accepted: setup
            .as_ref()
            .is_some_and(|c| accepted(&settings.accepted_license, &c.manifest.license.version)),
        privacy_acknowledged: setup
            .as_ref()
            .is_some_and(|c| accepted(&settings.acknowledged_privacy, &c.manifest.privacy.version)),
        client: client.map(|c| ClientInfo {
            version: c.manifest.version.clone(),
            protocol: c.manifest.protocol,
            license_version: c.manifest.license.version.clone(),
            privacy_version: c.manifest.privacy.version.clone(),
            game_builds: c.manifest.game_builds.iter().map(|b| b.name.clone()).collect(),
        }),
        client_error,
        nick: settings.nick,
        // As the installation list spells it, so the page finds the saved one there.
        game: settings.game.map(|g| Install {
            exe: game::canonical(&g.exe).unwrap_or(g.exe),
            source: g.source,
        }),
        close_to_tray: settings.close_to_tray,
        reports_available,
        send_reports: settings.send_reports,
        installation_id: settings.installation_id,
        discord_server: !settings.discord_hide_server,
    }
}

/// Whether closing the window keeps the launcher in the notification area.
#[tauri::command]
pub fn set_close_to_tray(launcher: State<'_, Launcher>, on: bool) -> Result<(), String> {
    launcher.update_settings(|s| s.close_to_tray = Some(on))
}

/// Whether the Discord status names the server and its mode; a session in progress shows the change at once.
// Async so it runs off the main thread: publishing a session can wait on the main thread for the tray.
#[tauri::command]
pub async fn set_discord_server(app: AppHandle, on: bool) -> Result<(), String> {
    app.state::<Launcher>()
        .update_settings(|s| s.discord_hide_server = !on)?;
    session::republish(&app);
    Ok(())
}

#[tauri::command]
pub fn check_nick(nick: &str) -> NickCheck {
    NickCheck {
        chars: nick.chars().count(),
        max: nick::MAX_CHARS,
        errors: nick::check(nick),
    }
}

#[tauri::command]
pub fn set_nick(launcher: State<'_, Launcher>, nick: String) -> Result<(), String> {
    if !nick::check(&nick).is_empty() {
        return Err("invalid nickname".into());
    }
    launcher.update_settings(|s| s.nick = nick)
}

#[tauri::command]
pub fn parse_address(text: &str) -> Option<ServerAddr> {
    address::parse(text)
}

#[tauri::command]
pub fn take_link(launcher: State<'_, Launcher>) -> Option<ServerAddr> {
    lock(&launcher.link).take()
}

#[tauri::command]
pub fn documents(
    launcher: State<'_, Launcher>,
    updates: State<'_, Updates>,
    update: bool,
) -> Result<Documents, String> {
    let c = launcher.documents_of(&updates, update)?;
    Ok(Documents {
        license: Doc {
            version: c.manifest.license.version.clone(),
            text: c.document(&c.manifest.license.file)?,
        },
        privacy: Doc {
            version: c.manifest.privacy.version.clone(),
            text: c.document(&c.manifest.privacy.file)?,
        },
    })
}

/// Records consent to the versions the player was shown; a version that is no longer current is refused. A waiting
/// update is installed then.
#[tauri::command]
pub fn accept_documents(
    app: AppHandle,
    launcher: State<'_, Launcher>,
    updates: State<'_, Updates>,
    license: String,
    privacy: String,
    update: bool,
) -> Result<(), String> {
    let c = launcher.documents_of(&updates, update)?;
    if license != c.manifest.license.version || privacy != c.manifest.privacy.version {
        return Err("the license changed while it was open".into());
    }
    launcher.update_settings(|s| {
        s.accepted_license = Some(license);
        s.acknowledged_privacy = Some(privacy);
        s.declined_license = None;
    })?;
    update::agreed(&app);
    Ok(())
}

/// Saves a copy of the license or the Privacy Notice where the player chooses. False when the dialog was cancelled.
#[tauri::command]
pub async fn save_document(
    app: AppHandle,
    launcher: State<'_, Launcher>,
    updates: State<'_, Updates>,
    which: String,
    update: bool,
) -> Result<bool, String> {
    let c = launcher.documents_of(&updates, update)?;
    let (doc, name) = match which.as_str() {
        "license" => (&c.manifest.license, "DarqlineMP Client License"),
        "privacy" => (&c.manifest.privacy, "DarqlineMP Privacy Notice"),
        _ => return Err("unknown document".into()),
    };
    let text = c.document(&doc.file)?;
    let picked = app
        .dialog()
        .file()
        .set_file_name(format!("{name} {}.md", doc.version))
        .add_filter("Markdown", &["md"])
        .blocking_save_file();
    let Some(path) = picked else { return Ok(false) };
    let path = path.into_path().map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(true)
}

/// The installations the stores know of plus the saved one, each with its build. Hashing takes a moment: never on the
/// UI thread.
#[tauri::command]
pub async fn game_installs(
    launcher: State<'_, Launcher>,
    updates: State<'_, Updates>,
) -> Result<Vec<InstallStatus>, String> {
    let client = launcher.setup_client(&updates).ok();
    let installs = game::merge(game::detected().into_iter().chain(launcher.settings().game));
    installs
        .into_iter()
        .map(|i| launcher.install_status(i, client.as_ref()))
        .collect()
}

/// Lets the player pick the game folder by hand; null when the dialog was cancelled.
#[tauri::command]
pub async fn choose_game_folder(
    app: AppHandle,
    launcher: State<'_, Launcher>,
    updates: State<'_, Updates>,
) -> Result<Option<InstallStatus>, String> {
    let Some(folder) = app
        .dialog()
        .file()
        .set_title("Choose the game folder")
        .blocking_pick_folder()
    else {
        return Ok(None);
    };
    let folder = folder.into_path().map_err(|e| e.to_string())?;
    let exe = game::exe_in_folder(&folder)
        .and_then(|e| game::canonical(&e))
        .ok_or("This folder doesn't contain the game.")?;
    // A folder a store knows keeps that store: its name and its start problems are told apart.
    let source = game::detected()
        .into_iter()
        .find(|i| game::same_path(&i.exe, &exe))
        .map_or(Source::Folder, |i| i.source);
    let client = launcher.setup_client(&updates).ok();
    launcher
        .install_status(Install { source, exe }, client.as_ref())
        .map(Some)
}

/// Saves the installation to play with; only a supported build is accepted.
#[tauri::command]
pub async fn set_game(
    launcher: State<'_, Launcher>,
    updates: State<'_, Updates>,
    source: Source,
    exe: PathBuf,
) -> Result<(), String> {
    let exe = game::canonical(&exe).ok_or("not SanAndreas.exe")?;
    let client = launcher.setup_client(&updates)?;
    let status = launcher.install_status(Install { source, exe }, Some(&client))?;
    if status.build.is_none() {
        return Err("This game version isn't supported.".into());
    }
    launcher.update_settings(|s| {
        s.game = Some(Install {
            source: status.source,
            exe: status.exe,
        })
    })
}

#[tauri::command]
pub fn session_view(sessions: State<'_, Sessions>) -> View {
    sessions.view()
}

#[tauri::command]
pub async fn play(
    app: AppHandle,
    host: String,
    port: u16,
    name: Option<String>,
    password: Option<String>,
    remember: Option<bool>,
) -> Result<session::PlayOutcome, String> {
    address::check(&host, port)?;
    address::check_name(name.as_deref())?;
    session::play(app, Server { host, port, name }, password, remember.unwrap_or(false)).await
}

/// `play` from the dialogs of a move the server offered in the game (`session::play_move`).
#[tauri::command]
pub async fn play_move(
    app: AppHandle,
    host: String,
    port: u16,
    name: Option<String>,
    password: Option<String>,
    remember: Option<bool>,
) -> Result<session::PlayOutcome, String> {
    address::check(&host, port)?;
    address::check_name(name.as_deref())?;
    session::play_move(app, Server { host, port, name }, password, remember.unwrap_or(false)).await
}

#[tauri::command]
pub fn retry_password(app: AppHandle, password: String, remember: bool) -> Result<(), String> {
    session::retry_password(&app, password, remember)
}

/// Forgets the password remembered for this server.
#[tauri::command]
pub fn forget_password(app: AppHandle, host: String, port: u16) -> Result<(), String> {
    address::check(&host, port)?;
    session::forget_password(&app, &host, port)
}

#[tauri::command]
pub fn retry_nick(app: AppHandle, nick: String) -> Result<(), String> {
    session::retry(&app, nick)
}

#[tauri::command]
pub fn leave_server(app: AppHandle) {
    session::leave(&app)
}

#[tauri::command]
pub fn cancel_join(app: AppHandle) {
    session::cancel(&app)
}

#[tauri::command]
pub fn dismiss_problem(app: AppHandle) {
    session::dismiss(&app)
}

#[tauri::command]
pub fn close_game(app: AppHandle) {
    session::close_game(&app)
}

#[tauri::command]
pub fn close_plain_game(app: AppHandle) {
    session::close_plain_game(&app)
}

#[tauri::command]
pub fn update_state(updates: State<'_, Updates>) -> update::State {
    updates.state()
}

#[tauri::command]
pub fn launcher_update_state(self_update: State<'_, crate::selfupdate::SelfUpdate>) -> crate::selfupdate::State {
    self_update.state()
}

/// The newest session that ended abnormally since the last call, if any, with the report that can be sent about it;
/// see docs/crash-reports.md.
#[tauri::command]
pub async fn take_crash(app: AppHandle) -> Option<CrashView> {
    let (mut view, source) = app
        .state::<Crashes>()
        .take(|pid, start| win::running_since(pid) == Some(start))?;
    // Reading the log and hashing the game take a moment.
    let handle = app.clone();
    view.outgoing = tauri::async_runtime::spawn_blocking(move || report::prepare(&handle, &source))
        .await
        .ok()
        .flatten();
    Some(view)
}

/// Sends the report the crash dialog showed as `token`; `dump` adds the memory dump, `always` turns on sending without
/// asking.
#[tauri::command]
pub async fn send_crash_report(app: AppHandle, token: u64, dump: bool, always: bool) -> Result<(), String> {
    report::send(&app, token, dump, always).await
}

/// Sending reports without asking; turning it off withdraws that consent.
#[tauri::command]
pub fn set_send_reports(launcher: State<'_, Launcher>, on: bool) -> Result<(), String> {
    launcher.update_settings(|s| s.send_reports = on)
}

#[tauri::command]
pub fn reset_installation_id(app: AppHandle) -> Result<(), String> {
    report::reset_installation(&app)
}

/// `kind`: crashes or logs; `report` names one report folder in `Crashes`. Never an arbitrary path.
#[tauri::command]
pub fn open_folder(crashes: State<'_, Crashes>, kind: String, report: Option<String>) -> Result<(), String> {
    win::open_folder(&crashes.folder(&kind, report.as_deref())?)
}

#[tauri::command]
pub fn check_updates(app: AppHandle) {
    update::check(&app)
}

#[tauri::command]
pub fn decline_update(app: AppHandle) -> Result<(), String> {
    update::decline(&app)
}

#[tauri::command]
pub fn repair_client(app: AppHandle) {
    update::repair(&app)
}

#[derive(Serialize)]
pub struct ListView {
    status: Status,
    /// Unix seconds the list in hand stops vouching for its keys; null without a list.
    expires: Option<u64>,
    servers: Vec<ListedServer>,
}

/// The servers to list: the built-in ones and the server list's.
#[tauri::command]
pub fn server_list(launcher: State<'_, Launcher>) -> ListView {
    // Its own statement: a guard taken inside the struct literal would live until `servers::all` locks the list again.
    let (status, expires) = {
        let current = lock(&launcher.list);
        (current.status.clone(), current.list.as_ref().map(|l| l.expires))
    };
    ListView {
        status,
        expires,
        servers: servers::all(&launcher),
    }
}

/// Fetches the server list again; the `server_list` event tells the page when it is settled.
#[tauri::command]
pub async fn refresh_server_list(app: AppHandle) {
    crate::server_list::refresh(&app).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Probe {
    host: String,
    port: u16,
    /// None: no signed answer within the wait.
    answer: Option<ProbeAnswer>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeAnswer {
    name: String,
    mode: String,
    players: u16,
    max_players: u16,
    ping_ms: u32,
    protocol: u16,
    /// ok, older (the server runs an older revision), newer (it needs a newer client), unknown (no client yet).
    compat: &'static str,
    /// ok (the expected key), changed, new (no key expected), broken (`servers.json` can't be read).
    identity: &'static str,
    fingerprint: String,
    /// Joining needs the server password.
    password: bool,
    /// A password is remembered for this server's key.
    password_remembered: bool,
    /// The server's listing fields, empty when unset; the links are checked.
    map: String,
    language: String,
    website: String,
    discord: String,
}

/// Queries every server once, all at a time: what the list shows as players, ping and compatibility.
#[tauri::command]
pub async fn query_servers(app: AppHandle, servers: Vec<ServerAddr>) -> Vec<Probe> {
    let client = app.state::<Launcher>().client().ok().map(|c| OwnClient {
        protocol: c.manifest.protocol,
        version: c.manifest.semver(),
    });
    let mut tasks = tokio::task::JoinSet::new();
    let valid = servers.into_iter().filter(|s| address::check(&s.host, s.port).is_ok());
    for (i, s) in valid.take(crate::settings::MAX_PROBES).enumerate() {
        tasks.spawn(async move {
            let answer = match session::resolve(&s.host, s.port).await {
                Some(addr) => identity::probe(addr).await,
                None => None,
            };
            (i, s, answer)
        });
    }
    let mut done = Vec::new();
    while let Some(Ok(result)) = tasks.join_next().await {
        done.push(result);
    }
    done.sort_by_key(|(i, ..)| *i);
    done.into_iter()
        .map(|(_, s, answer)| {
            let answer = answer.map(|a| {
                let compat = match client.as_ref().map(|c| identity::incompatible(&a, c)) {
                    None => "unknown",
                    Some(None) => "ok",
                    Some(Some(true)) => "newer",
                    Some(Some(false)) => "older",
                };
                let identity = match session::expected(&app, &s.host, s.port) {
                    Err(_) => "broken",
                    Ok(e) => match e.key() {
                        None => "new",
                        Some(key) if key == a.key => "ok",
                        Some(_) => "changed",
                    },
                };
                ProbeAnswer {
                    password: a.password,
                    password_remembered: session::password_remembered(&app, &a.key),
                    fingerprint: identity::fingerprint(&a.key),
                    name: a.name,
                    mode: a.mode,
                    map: a.map,
                    language: a.language,
                    website: a.website,
                    discord: a.discord,
                    players: a.players,
                    max_players: a.max_players,
                    ping_ms: a.ping_ms,
                    protocol: a.protocol,
                    compat,
                    identity,
                }
            });
            Probe {
                host: s.host,
                port: s.port,
                answer,
            }
        })
        .collect()
}

/// Opens a server's website or Discord invite in the browser: only a link the query answer would show.
#[tauri::command]
pub fn open_server_link(url: String) -> Result<(), String> {
    if !identity::website_ok(&url) && !identity::discord_ok(&url) {
        return Err("not a server link".into());
    }
    win::open_link(&url)
}

#[derive(Serialize)]
pub struct SavedServers {
    favorites: Vec<SavedServer>,
    recent: Vec<SavedServer>,
}

#[tauri::command]
pub fn saved_servers(launcher: State<'_, Launcher>) -> SavedServers {
    let s = launcher.settings();
    SavedServers {
        favorites: s.favorites,
        recent: s.recent,
    }
}

/// Stars or unstars a server.
#[tauri::command]
pub fn set_favorite(
    launcher: State<'_, Launcher>,
    host: String,
    port: u16,
    name: Option<String>,
    on: bool,
) -> Result<(), String> {
    address::check(&host, port)?;
    address::check_name(name.as_deref())?;
    let mut full = false;
    launcher.update_settings(|s| full = !s.set_favorite(&host, port, name, on, now_secs()))?;
    if full {
        return Err(format!("you can keep up to {} favorites", settings::MAX_FAVORITES));
    }
    Ok(())
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityLine {
    /// builtin (the launcher's own key), list (the server list's), remembered, previously_listed (saved while it was
    /// in the server list), unknown, broken (`servers.json` can't be read).
    status: &'static str,
    /// Unix seconds when a remembered key was saved.
    since: Option<u64>,
    fingerprint: Option<String>,
}

/// What this computer knows about a server's identity, without asking the server.
#[tauri::command]
pub fn server_identity(app: AppHandle, host: String, port: u16) -> IdentityLine {
    let source = servers::find(&app.state::<Launcher>(), &host, port).and_then(|s| s.key_source);
    let (status, since, key) = match session::expected(&app, &host, port) {
        Ok(Expected::Listed(key)) => (
            if source == Some(KeySource::List) {
                "list"
            } else {
                "builtin"
            },
            None,
            Some(key),
        ),
        Ok(Expected::Remembered { key, since }) => ("remembered", Some(since), Some(key)),
        Ok(Expected::PreviouslyListed { key, since }) => ("previously_listed", Some(since), Some(key)),
        Ok(Expected::Unknown) => ("unknown", None, None),
        Err(_) => ("broken", None, None),
    };
    IdentityLine {
        status,
        since,
        fingerprint: key.as_ref().map(identity::fingerprint),
    }
}

/// "Remember and connect": saves the key the player was shown. A listed server's key can't be replaced.
#[tauri::command]
pub fn remember_server(launcher: State<'_, Launcher>, host: String, port: u16, key: String) -> Result<(), String> {
    address::check(&host, port)?;
    if servers::listed_key(&launcher, &host, port).is_some() {
        return Err("this server's key comes from DarqlineMP".into());
    }
    let key = identity::from_hex(&key).ok_or("not a server key")?;
    let saved = Saved {
        key,
        since: now_secs(),
        listed: false,
    };
    lock(&launcher.identities).remember(&identity::address_key(&host, port), saved)
}

/// "Accept the new key": follows a server to the key its remembered key handed the identity over to.
#[tauri::command]
pub async fn accept_rotation(app: AppHandle, host: String, port: u16, key: String) -> Result<(), String> {
    address::check(&host, port)?;
    session::accept_rotation(&app, &host, port, &key).await
}

/// Forgets a remembered key: the next join treats the server as new.
#[tauri::command]
pub fn forget_server(launcher: State<'_, Launcher>, host: String, port: u16) -> Result<(), String> {
    address::check(&host, port)?;
    if servers::listed_key(&launcher, &host, port).is_some() {
        return Err("this server's key comes from DarqlineMP".into());
    }
    lock(&launcher.identities).forget(&identity::address_key(&host, port))
}
