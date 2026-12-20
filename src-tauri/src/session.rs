//! The one SA DE session: starting the game, loading the client into it, the client channel, and the state the page
//! shows. Every change goes to the page whole as the `session` event; the page never keeps its own copy of the truth.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::sync::mpsc;

use crate::channel::{self, CHANNEL_VERSION, EndReason, FromClient, MAX_FRAME, RejectReason, Stage, ToClient};
use crate::client::Installed;
use crate::crash::Crashes;
use crate::credential::Budget;
use crate::discord::{About, Activity, Presence};
use crate::identity::{self, Decision, Expected, Key, OwnClient};
use crate::password::Secret;
use crate::update::{Repairing, Updates};
use crate::{Launcher, game, lock, nick, servers, win};

/// SA DE has this long to show its window after it, or its store, is asked to start it.
const GAME_START: Duration = Duration::from_secs(120);
/// A loaded client opens its pipe within seconds; longer means it stayed inert (unsupported build).
const CLIENT_START: Duration = Duration::from_secs(60);
/// After Quit, SA DE is closed by force if it is still running.
const QUIT_GRACE: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(250);
/// How long a process whose copy can't be checked may take to exit before it counts as another copy. Windows no longer
/// reports the image of a process that has exited, while its object still answers.
const EXIT_GRACE: Duration = Duration::from_secs(5);

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// No SA DE with DarqlineMP.
    Idle,
    /// Stages 0..=4 of joining: files, installation, starting SA DE, loading the client, waiting for SA DE.
    Launching,
    /// SA DE is open with DarqlineMP and on no server.
    Open,
    /// Stage 5: the handshake with the server; stage 6: the server's login resource decides.
    Connecting,
    Playing,
    Rejected,
    /// A stage failed; `problem` says why.
    Failed,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Server {
    pub host: String,
    pub port: u16,
    /// What the list calls it; null for a server known only by its address.
    pub name: Option<String>,
}

impl Server {
    /// The list's name, else `host:port`.
    pub fn display_name(&self) -> String {
        self.name
            .clone()
            .unwrap_or_else(|| format!("{}:{}", self.host, self.port))
    }
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    /// files_damaged, no_client, no_game, bad_build, already_running, start, game_not_started, store_not_running,
    /// handoff_timeout, wrong_copy, game_exited, inject, client_not_started, channel_version, address, not_connected.
    kind: &'static str,
    detail: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Reject {
    /// The channel's reason name, e.g. `name_taken`.
    reason: &'static str,
    text: String,
    /// A ban's time left, or the wait before the next password is checked (`password_attempts`).
    ban_seconds: u32,
    /// `wrong_password` for a remembered password: it was forgotten.
    remembered: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Ended {
    reason: &'static str,
    text: String,
}

/// What the Details of the joining dialog show.
#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Details {
    files: Option<usize>,
    game_build: Option<String>,
    pid: Option<u32>,
    client_version: Option<String>,
    protocol: Option<u16>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct View {
    phase: Phase,
    /// 0..=6 while launching or connecting.
    stage: u8,
    /// While connecting: the server is busy and the join waits for its turn, at most this many joins before it.
    queue_ahead: Option<u16>,
    server: Option<Server>,
    nick: String,
    problem: Option<Problem>,
    reject: Option<Reject>,
    /// How the last session ended, while SA DE stays open.
    ended: Option<Ended>,
    /// Unix milliseconds of the join, while playing.
    connected_at: Option<u64>,
    details: Details,
    /// Whether SA DE with DarqlineMP is running (also in Failed and Rejected).
    game_open: bool,
    /// While starting: the copy that was started exited, and its store is expected to start it again.
    handoff: bool,
}

struct Target {
    server: Server,
    addr: SocketAddrV4,
    /// The identity the client must find in ServerHello.
    key: Key,
    /// `key` is the built-in or server list's one: kept after the first join, for when the server leaves the list.
    listed: bool,
    /// The server password, empty for none. Never logged; kept for this join until it gets in or the server refuses the
    /// password, the launch fails or the game ends, then wiped.
    password: Secret,
    /// Remember `password` for this server once it got the player in.
    remember: bool,
    /// `password` came from the remembered ones.
    remembered: bool,
    /// What the Discord status says about this server: only for a listed one, whose name the list vouches for.
    about: About,
}

/// What `play` did. Anything but `Started` leaves the session as it was: the page asks the player or explains.
#[derive(Serialize, Clone, Debug)]
#[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum PlayOutcome {
    Started,
    /// A server this computer doesn't know: "Remember and connect" passes `key` back to `remember_server`.
    Ask {
        name: String,
        mode: String,
        players: u16,
        max_players: u16,
        ping_ms: u32,
        key: String,
        fingerprint: String,
    },
    /// The server presents another key than the one expected; `since` is when a remembered one was saved;
    /// `previously_listed`: it was saved while the server list vouched for the server.
    Changed {
        listed: bool,
        previously_listed: bool,
        since: Option<u64>,
        expected: String,
        presented: String,
    },
    /// The server presents another key, and the remembered key signed the move to it: "Accept the new key" passes
    /// `key` to `accept_rotation`.
    Rotated {
        previously_listed: bool,
        since: Option<u64>,
        expected: String,
        presented: String,
        key: String,
    },
    /// A server not known here didn't answer the query.
    NoAnswer,
    /// The server needs a password and none is remembered: `play` again with one.
    Password {
        name: Option<String>,
    },
    /// This address answers with the identity of the listed server at `host:port`: join that address instead.
    ListedElsewhere {
        host: String,
        port: u16,
    },
    Incompatible {
        server_newer: bool,
    },
    /// `servers.json` can't be read; `detail` names the file and the error.
    StoreBroken {
        detail: String,
    },
}

struct Inner {
    view: View,
    /// The SA DE process the client runs in.
    pid: Option<u32>,
    /// Commands for the current pipe connection; None while the launcher isn't connected to the client.
    tx: Option<mpsc::UnboundedSender<ToClient>>,
    /// The server the next or current Connect goes to.
    target: Option<Target>,
    /// A Connect was sent and its Connected or Rejected hasn't come yet: stage reports must not show SA DE as idle.
    awaiting: bool,
    /// Bumped by Cancel and by every new launch; a launch step that sees another value stops.
    launch_id: u64,
    /// The credential proofs the game process `pid` may still get, whichever pipe connection asks.
    proofs: Budget,
    /// What the Discord status says about the current session.
    about: About,
    /// The password of the move the player last agreed to, for the plays of that server until one sends Connect.
    moved: Option<Moved>,
    /// Numbers the moves (`Moved::offer`).
    offers: u64,
}

/// A move to another server the player agreed to in the game (the server's protocol spec, §Moving to another server).
struct Moved {
    host: String,
    port: u16,
    password: Secret,
    /// The session the move was offered in: the password goes with it.
    from: Leaving,
    /// Which move this is, so that a Play of an earlier one changes nothing of it.
    offer: u64,
    /// Where the listed server the move's target answered as is listed (`identity::address_key`): the window's Join of
    /// that address goes on with the move.
    listed_at: Option<String>,
}

/// The move a Play goes on with.
#[derive(Clone, Copy)]
struct OnMove {
    from: Leaving,
    offer: u64,
}

/// Why a move does not go on: the game left the session it was offered in.
const MOVE_DROPPED: &str = "The move was dropped: the game is no longer on the server that offered it.";

/// The session a move leaves, as the game process and the moment it joined (`connected_at`): a move joins only while
/// the game is still in that session, not in a later one on the same server.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Leaving {
    pid: u32,
    since: u64,
}

impl Leaving {
    fn current(inner: &Inner) -> Option<Leaving> {
        let pid = inner.pid?;
        let since = inner.view.connected_at.filter(|_| inner.view.phase == Phase::Playing)?;
        Some(Leaving { pid, since })
    }
}

pub struct Sessions {
    inner: Mutex<Inner>,
    /// Held while a change goes out. Taken before `inner` is let go; what runs under it never takes `inner`.
    publishing: Mutex<()>,
}

impl Sessions {
    pub fn new() -> Self {
        Sessions {
            inner: Mutex::new(Inner {
                view: View {
                    phase: Phase::Idle,
                    stage: 0,
                    queue_ahead: None,
                    server: None,
                    nick: String::new(),
                    problem: None,
                    reject: None,
                    ended: None,
                    connected_at: None,
                    details: Details::default(),
                    game_open: false,
                    handoff: false,
                },
                pid: None,
                tx: None,
                target: None,
                awaiting: false,
                launch_id: 0,
                proofs: Budget::new(Instant::now()),
                about: About::default(),
                moved: None,
                offers: 0,
            }),
            publishing: Mutex::new(()),
        }
    }

    pub fn view(&self) -> View {
        lock(&self.inner).view.clone()
    }
}

impl View {
    /// SA DE is starting or a handshake is in progress.
    pub fn joining(&self) -> bool {
        matches!(self.phase, Phase::Launching | Phase::Connecting)
    }
}

fn update(app: &AppHandle, change: impl FnOnce(&mut Inner)) {
    let sessions = app.state::<Sessions>();
    let mut inner = lock(&sessions.inner);
    // Read under the session lock: a `republish` after the setting changed publishes after this change.
    let show_server = !app.state::<Launcher>().settings().discord_hide_server;
    let was = (inner.view.phase, inner.view.game_open);
    change(&mut inner);
    inner.view.game_open = inner.pid.is_some();
    // A launch that ended, was cancelled or never started a game no longer keeps its client version from a repair.
    if inner.pid.is_none() && inner.view.phase != Phase::Launching {
        app.state::<Updates>().release_game();
    }
    let view = inner.view.clone();
    let activity = view.connected_at.map(|since| Activity {
        since,
        about: if show_server {
            inner.about.clone()
        } else {
            About::default()
        },
    });
    // Taken before the state is let go: the page and the window see the changes in the order they were made.
    let _publishing = lock(&sessions.publishing);
    drop(inner);
    window_follows(app, was, &view);
    app.state::<Presence>().show(activity);
    let _ = app.emit("session", view);
}

/// Sends the session to the page and Discord again, e.g. after a setting that changes what Discord shows.
pub fn republish(app: &AppHandle) {
    update(app, |_| {});
}

/// The icon names the server played on; the window comes back when the player has to act (a refusal, a failure: without
/// taking the focus from the game) or SA DE closed.
fn window_follows(app: &AppHandle, (was_phase, was_open): (Phase, bool), now: &View) {
    let playing = (now.phase == Phase::Playing)
        .then(|| now.server.as_ref().map(Server::display_name))
        .flatten();
    crate::tray::set_playing(app, playing);
    if matches!(now.phase, Phase::Rejected | Phase::Failed) && now.phase != was_phase {
        crate::tray::show(app, false);
    } else if was_open && !now.game_open && now.phase != Phase::Launching {
        crate::tray::show(app, true);
    }
}

/// Takes `version` for a repair while no launch is under way and no SA DE runs, also one still closing or one the
/// launcher didn't start. Under the session lock, so no launch begins in between.
pub fn claim_for_repair<'a>(app: &'a AppHandle, version: &str) -> Option<Repairing<'a>> {
    let running = !win::game_pids().is_empty();
    let sessions = app.state::<Sessions>();
    let inner = lock(&sessions.inner);
    if running || inner.pid.is_some() || inner.view.phase == Phase::Launching {
        return None;
    }
    app.state::<Updates>().inner().claim_repair(version)
}

/// Holds the client DLL from its check until it is in the game. A link on its way or a size other than listed is refused
/// before the file is read.
fn hold_entry(client: &Installed) -> Result<game::Held, String> {
    let listed = client
        .manifest
        .files
        .iter()
        .find(|f| f.path == client.manifest.entry)
        .ok_or("the entry is not listed")?;
    let real = |path: &std::path::Path| match std::fs::symlink_metadata(path) {
        Ok(meta) if darqlinemp_manifest::is_link(&meta) => Err(format!("{} is a link", path.display())),
        Ok(meta) => Ok(meta),
        Err(e) => Err(format!("{}: {e}", path.display())),
    };
    let mut path = client.dir.clone();
    if let Some(root) = path.parent() {
        real(root)?;
    }
    real(&path)?;
    for part in listed.path.split('/') {
        path.push(part);
        real(&path)?;
    }
    if real(&path)?.len() != listed.size {
        return Err(format!("{} differs from the manifest", listed.path));
    }
    let held = game::hold(&path)?;
    if held.sha256 != listed.sha256 {
        return Err(format!("{} differs from the manifest", listed.path));
    }
    Ok(held)
}

/// Hides the window unless a cancel, refusal or exit of this launch came first. The check and the hide share the session
/// lock, so the show such a change makes after its update cannot be overtaken.
fn hide_for_game(app: &AppHandle, pid: u32, launch_id: u64) {
    let sessions = app.state::<Sessions>();
    let inner = lock(&sessions.inner);
    if inner.pid == Some(pid)
        && inner.launch_id == launch_id
        && matches!(inner.view.phase, Phase::Launching | Phase::Playing)
    {
        crate::tray::hide(app);
    }
}

fn fail(inner: &mut Inner, kind: &'static str, detail: impl Into<String>) {
    if let Some(t) = inner.target.as_mut() {
        t.password = Secret::default();
    }
    inner.view.phase = Phase::Failed;
    inner.view.problem = Some(Problem {
        kind,
        detail: detail.into(),
    });
    inner.awaiting = false;
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Resolves the host to the IPv4 address the client joins (the client takes no names).
pub async fn resolve(host: &str, port: u16) -> Option<SocketAddrV4> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Some(SocketAddrV4::new(ip, port));
    }
    tokio::net::lookup_host((host, port)).await.ok()?.find_map(|a| match a {
        std::net::SocketAddr::V4(v4) => Some(v4),
        std::net::SocketAddr::V6(_) => None,
    })
}

/// The key `server` must present, from the built-in list, the server list or this computer's memory.
pub fn expected(app: &AppHandle, host: &str, port: u16) -> Result<Expected, String> {
    let launcher = app.state::<Launcher>();
    if let Some(key) = servers::listed_key(&launcher, host, port) {
        return Ok(Expected::Listed(key));
    }
    let store = lock(&launcher.identities);
    if let Some(why) = store.broken() {
        return Err(why.to_string());
    }
    Ok(Expected::from_saved(store.get(&identity::address_key(host, port))))
}

/// "Accept the new key": replaces the key remembered for `host:port` with `key`, the one the server rotated to. The
/// server is asked again, and the remembered key must still have signed the move to exactly this key: what the page
/// passes is checked, not trusted.
pub async fn accept_rotation(app: &AppHandle, host: &str, port: u16, key: &str) -> Result<(), String> {
    let key = identity::from_hex(key).ok_or("not a server key")?;
    let addr = resolve(host, port).await.ok_or("the address doesn't resolve")?;
    let answer = identity::query(addr).await.ok_or("the server didn't answer")?;
    let remembered = match expected(app, host, port)? {
        Expected::Remembered { key, .. } | Expected::PreviouslyListed { key, .. } => key,
        Expected::Listed(_) => return Err("this server's key comes from DarqlineMP".into()),
        Expected::Unknown => return Err("no key is remembered for this server".into()),
    };
    if answer.key != key || !answer.rotated_from(&remembered) {
        return Err("the server no longer shows a rotation to this key".into());
    }
    let saved = identity::Saved {
        key,
        since: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        listed: false,
    };
    let launcher = app.state::<Launcher>();
    // The identity moved, not the server: it goes on knowing this computer, and a remembered password still applies.
    lock(&launcher.credentials).carry_over(&remembered, &key)?;
    lock(&launcher.passwords).carry_over(&remembered, &key)?;
    lock(&launcher.identities).remember(&identity::address_key(host, port), saved)
}

/// Joins `server` once its identity is the expected one: through the running client's channel, or by starting SA DE
/// first.
/// `password`: what the player typed after `PlayOutcome::Password`, or for a server that refused the last one; None
/// takes the remembered one when the server says it needs one. `remember`: keep the typed one once it got the player in.
pub async fn play(
    app: AppHandle,
    server: Server,
    password: Option<String>,
    remember: bool,
) -> Result<PlayOutcome, String> {
    join(app, server, password, remember, None).await
}

/// `play` of the server a move the player agreed to in the game goes to, from the window's dialogs of that move: the
/// move's password goes with it, and it joins only while the game is still in the session the move came from.
pub async fn play_move(
    app: AppHandle,
    server: Server,
    password: Option<String>,
    remember: bool,
) -> Result<PlayOutcome, String> {
    let on_move = {
        let sessions = app.state::<Sessions>();
        let inner = lock(&sessions.inner);
        let now = Leaving::current(&inner);
        inner
            .moved
            .as_ref()
            .filter(|m| moves_to(m, &server) && now == Some(m.from))
            .map(|m| OnMove {
                from: m.from,
                offer: m.offer,
            })
    };
    let Some(on_move) = on_move else {
        return Err(MOVE_DROPPED.into());
    };
    join(app, server, password, remember, Some(on_move)).await
}

/// `play`, or with `on_move` the Play of a move: it ends no session but the one it leaves, and starts no game.
async fn join(
    app: AppHandle,
    server: Server,
    password: Option<String>,
    remember: bool,
    on_move: Option<OnMove>,
) -> Result<PlayOutcome, String> {
    let leaving = on_move.map(|m| m.from);
    // The move's password is for the move: a Play the player starts from the list goes without it.
    let password = password
        .map(Secret::new)
        .or_else(|| on_move.and_then(|m| moved_password(&app, &server, m.offer)));
    let nick = app.state::<Launcher>().settings().nick;
    if !nick::check(&nick).is_empty() {
        return Err("invalid nickname".into());
    }
    if password.as_ref().is_some_and(|p| !crate::password::valid(p.as_str())) {
        return Err("invalid password".into());
    }
    {
        let sessions = app.state::<Sessions>();
        let inner = lock(&sessions.inner);
        if matches!(inner.view.phase, Phase::Launching | Phase::Connecting) {
            return Err("already joining".into());
        }
    }
    let Some(addr) = resolve(&server.host, server.port).await else {
        if leaving.is_some() {
            return Err(format!("The server address {} wasn't found.", server.host));
        }
        update(&app, |i| {
            i.view.server = Some(server.clone());
            fail(i, "address", server.host.clone());
        });
        return Ok(PlayOutcome::Started);
    };
    let expected = expected(&app, &server.host, server.port);
    let listed = matches!(expected, Ok(Expected::Listed(_)));
    let answer = identity::query(addr).await;
    let about = if listed {
        About {
            server: servers::find(&app.state::<Launcher>(), &server.host, server.port).map(|s| s.name),
            mode: answer.as_ref().map(|a| a.mode.clone()),
        }
    } else {
        About::default()
    };
    let client = app.state::<Launcher>().client().ok().map(|c| OwnClient {
        protocol: c.manifest.protocol,
        version: c.manifest.semver(),
    });
    let entries = servers::listed_entries(&app.state::<Launcher>());
    let key = match identity::decide(expected, answer.as_ref(), client.as_ref(), &entries) {
        Decision::Join(key) => key,
        Decision::Ask(a) => {
            return Ok(PlayOutcome::Ask {
                name: a.name,
                mode: a.mode,
                players: a.players,
                max_players: a.max_players,
                ping_ms: a.ping_ms,
                key: identity::to_hex(&a.key),
                fingerprint: identity::fingerprint(&a.key),
            });
        }
        Decision::Changed { expected, presented } => {
            let (listed, previously_listed, since, key) = match expected {
                Expected::Listed(key) => (true, false, None, key),
                Expected::Remembered { key, since } => (false, false, Some(since), key),
                Expected::PreviouslyListed { key, since } => (false, true, Some(since), key),
                Expected::Unknown => unreachable!("only a known key can change"),
            };
            return Ok(PlayOutcome::Changed {
                listed,
                previously_listed,
                since,
                expected: identity::fingerprint(&key),
                presented: identity::fingerprint(&presented),
            });
        }
        Decision::Rotated { expected, presented } => {
            let (previously_listed, since, key) = match expected {
                Expected::Remembered { key, since } => (false, Some(since), key),
                Expected::PreviouslyListed { key, since } => (true, Some(since), key),
                Expected::Listed(_) | Expected::Unknown => unreachable!("only a remembered key rotates"),
            };
            return Ok(PlayOutcome::Rotated {
                previously_listed,
                since,
                expected: identity::fingerprint(&key),
                presented: identity::fingerprint(&presented),
                key: identity::to_hex(&presented),
            });
        }
        Decision::NoAnswer => return Ok(PlayOutcome::NoAnswer),
        Decision::ListedElsewhere { host, port } => {
            if let Some(m) = on_move {
                move_listed_at(&app, m.offer, &host, port);
            }
            return Ok(PlayOutcome::ListedElsewhere { host, port });
        }
        Decision::Incompatible { server_newer } => return Ok(PlayOutcome::Incompatible { server_newer }),
        Decision::StoreBroken(detail) => return Ok(PlayOutcome::StoreBroken { detail }),
    };
    let required = answer.as_ref().is_some_and(|a| a.password);
    let (password, remembered) = match password {
        Some(typed) => (typed, false),
        None if required => match lock(&app.state::<Launcher>().passwords).get(&key) {
            Some(saved) => (saved, true),
            None => {
                return Ok(PlayOutcome::Password {
                    name: answer.map(|a| a.name),
                });
            }
        },
        None => (Secret::default(), false),
    };
    let target = Target {
        server,
        addr,
        key,
        listed,
        remember: remember && !password.is_empty(),
        password,
        remembered,
        about,
    };
    let running = {
        let sessions = app.state::<Sessions>();
        let mut inner = lock(&sessions.inner);
        if leaving.is_some_and(|l| Leaving::current(&inner) != Some(l)) {
            return Err(MOVE_DROPPED.into());
        }
        inner.view.nick = nick.clone();
        inner.pid.is_some()
    };
    if running {
        if !connect(&app, target, nick, leaving) {
            return Err(MOVE_DROPPED.into());
        }
    } else {
        let id = {
            let sessions = app.state::<Sessions>();
            let mut inner = lock(&sessions.inner);
            inner.launch_id += 1;
            inner.launch_id
        };
        update(&app, |i| {
            i.view.server = Some(target.server.clone());
            i.target = Some(target);
            i.view.phase = Phase::Launching;
            i.view.stage = 0;
            i.view.problem = None;
            i.view.reject = None;
            i.view.ended = None;
            i.view.details = Details::default();
            i.view.handoff = false;
        });
        launch(app, id).await;
    }
    Ok(PlayOutcome::Started)
}

/// Whether `server` is where the move `m` goes.
fn moves_to(m: &Moved, server: &Server) -> bool {
    let to = identity::address_key(&server.host, server.port);
    to == identity::address_key(&m.host, m.port) || m.listed_at.as_ref() == Some(&to)
}

/// Lets move `offer`, if it is still the one the player agreed to last, go on at `host:port`, where the server that
/// answered for it is listed.
fn move_listed_at(app: &AppHandle, offer: u64, host: &str, port: u16) {
    let sessions = app.state::<Sessions>();
    let mut inner = lock(&sessions.inner);
    if let Some(m) = inner.moved.as_mut().filter(|m| m.offer == offer) {
        m.listed_at = Some(identity::address_key(host, port));
    }
}

/// The password of move `offer`, if it is still the one the player agreed to last, `server` is where it goes, and the
/// game is still in the session the move came from.
fn moved_password(app: &AppHandle, server: &Server, offer: u64) -> Option<Secret> {
    let sessions = app.state::<Sessions>();
    let inner = lock(&sessions.inner);
    let now = Leaving::current(&inner);
    let m = inner
        .moved
        .as_ref()
        .filter(|m| m.offer == offer && moves_to(m, server) && now == Some(m.from))?;
    (!m.password.is_empty()).then(|| m.password.clone())
}

/// What the page shows of a move the player agreed to in the game when it needs them: the outcome of its Play, or why
/// it could not start.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct RedirectView {
    server: Server,
    outcome: Option<PlayOutcome>,
    problem: Option<String>,
}

/// A move to another server the player agreed to in the game (the server's protocol spec, §Moving to another server):
/// a Play of that server, with every identity check of one; what needs the player comes up in the window without
/// taking the focus from the game.
/// Only from the client in a session: an empty `host` is the host that session was joined by.
fn redirect(app: &AppHandle, pid: u32, host: String, port: u16, password: Secret) {
    let (server, on_move) = {
        let sessions = app.state::<Sessions>();
        let mut inner = lock(&sessions.inner);
        let current = inner.view.server.clone();
        let from = Leaving::current(&inner).filter(|l| l.pid == pid);
        let (Some(current), Some(from)) = (current, from) else {
            return;
        };
        let host = if host.is_empty() {
            current.host.clone()
        } else {
            host.to_ascii_lowercase()
        };
        inner.offers += 1;
        let offer = inner.offers;
        inner.moved = Some(Moved {
            host: host.clone(),
            port,
            password,
            from,
            offer,
            listed_at: None,
        });
        (host, OnMove { from, offer })
    };
    let name = servers::find(&app.state::<Launcher>(), &server, port).map(|s| s.name);
    let server = Server {
        host: server,
        port,
        name,
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let view = match join(app.clone(), server.clone(), None, false, Some(on_move)).await {
            Ok(PlayOutcome::Started) => return,
            Ok(outcome) => RedirectView {
                server,
                outcome: Some(outcome),
                problem: None,
            },
            Err(problem) => RedirectView {
                server,
                outcome: None,
                problem: Some(problem),
            },
        };
        let _ = app.emit("redirect", view);
        crate::tray::show(&app, false);
    });
}

/// Sends Connect to the running client (switching servers if it is on one). With `leaving`, only while the game is
/// still in that session: checked under the same lock as the send, so no other join slips in between. False when the
/// game left that session.
fn connect(app: &AppHandle, target: Target, nick: String, leaving: Option<Leaving>) -> bool {
    let mut left = false;
    update(app, |i| {
        if leaving.is_some_and(|l| Leaving::current(i) != Some(l)) {
            left = true;
            return;
        }
        i.moved = None; // a move's password is for the plays before this Connect
        i.view.server = Some(target.server.clone());
        i.view.problem = None;
        i.view.reject = None;
        i.view.ended = None;
        i.view.phase = Phase::Connecting;
        i.view.stage = 5;
        let sent = i.tx.as_ref().is_some_and(|tx| {
            tx.send(ToClient::Connect {
                server: target.addr,
                nick,
                key: target.key,
                password: target.password.clone(),
            })
            .is_ok()
        });
        i.target = Some(target);
        if sent {
            i.awaiting = true;
            // The client leaves the current server for this one: whatever the channel delivers next, that session is
            // over.
            i.view.connected_at = None;
        } else {
            fail(i, "not_connected", "");
        }
    });
    !left
}

/// The same server again with a new nickname, after `name_taken` or `invalid_name`; SA DE stays open.
pub fn retry(app: &AppHandle, nick: String) -> Result<(), String> {
    if !nick::check(&nick).is_empty() {
        return Err("invalid nickname".into());
    }
    app.state::<Launcher>().update_settings(|s| s.nick = nick.clone())?;
    let target = {
        let sessions = app.state::<Sessions>();
        let mut inner = lock(&sessions.inner);
        inner.view.nick = nick.clone();
        inner.target.take()
    };
    let target = target.ok_or("no server to retry")?;
    connect(app, target, nick, None);
    Ok(())
}

/// The same server again with another password, after `wrong_password` or `password_attempts`; SA DE stays open.
pub fn retry_password(app: &AppHandle, password: String, remember: bool) -> Result<(), String> {
    let password = Secret::new(password);
    if !crate::password::valid(password.as_str()) {
        return Err("invalid password".into());
    }
    let (target, nick) = {
        let sessions = app.state::<Sessions>();
        let mut inner = lock(&sessions.inner);
        (inner.target.take(), inner.view.nick.clone())
    };
    let mut target = target.ok_or("no server to retry")?;
    target.password = password;
    target.remember = remember;
    target.remembered = false;
    connect(app, target, nick, None);
    Ok(())
}

/// Forgets the password remembered for the server at `host:port`.
pub fn forget_password(app: &AppHandle, host: &str, port: u16) -> Result<(), String> {
    let Some(key) = expected(app, host, port)?.key() else {
        return Ok(()); // a server without a known key has no password remembered here
    };
    lock(&app.state::<Launcher>().passwords).forget(&key)
}

/// Whether a password is remembered for the server that answered with `key`.
pub fn password_remembered(app: &AppHandle, key: &Key) -> bool {
    lock(&app.state::<Launcher>().passwords).has(key)
}

/// Leaves the server; SA DE stays open on its connect screen.
pub fn leave(app: &AppHandle) {
    update(app, |i| {
        i.awaiting = false;
        if let Some(tx) = &i.tx {
            let _ = tx.send(ToClient::Disconnect);
        }
        if i.pid.is_some() {
            i.view.phase = Phase::Open;
            i.view.problem = None;
            i.view.reject = None;
        }
    });
}

/// Back from a failure to whatever is true now (SA DE open or not).
pub fn dismiss(app: &AppHandle) {
    update(app, |i| {
        i.view.problem = None;
        i.view.reject = None;
        if matches!(i.view.phase, Phase::Failed | Phase::Rejected) {
            i.view.phase = if i.pid.is_some() { Phase::Open } else { Phase::Idle };
        }
    });
}

/// Cancels joining. Before SA DE starts nothing is closed; after, SA DE is closed too.
pub fn cancel(app: &AppHandle) {
    let mut close = None;
    update(app, |i| {
        if i.view.phase != Phase::Launching {
            return;
        }
        i.launch_id += 1;
        close = i.pid.take();
        i.tx = None;
        i.view.phase = Phase::Idle;
        i.view.problem = None;
    });
    if let Some(pid) = close {
        terminate(app, pid);
    }
}

/// Closes SA DE: Quit through the channel, by force after a grace period or without a channel.
pub fn close_game(app: &AppHandle) {
    let (pid, asked) = {
        let sessions = app.state::<Sessions>();
        let inner = lock(&sessions.inner);
        let asked = inner.tx.as_ref().is_some_and(|tx| tx.send(ToClient::Quit).is_ok());
        (inner.pid, asked)
    };
    let Some(pid) = pid else { return };
    if !asked {
        terminate(app, pid);
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let deadline = Instant::now() + QUIT_GRACE;
        while win::is_alive(pid) && Instant::now() < deadline {
            tokio::time::sleep(POLL).await;
        }
        if win::is_alive(pid) {
            terminate(&app, pid);
        }
    });
}

/// Closes an SA DE that runs without DarqlineMP, so it can be started with it.
pub fn close_plain_game(app: &AppHandle) {
    for pid in win::game_pids() {
        if !pipe_exists(pid) {
            terminate(app, pid);
        }
    }
}

/// Ends a game process; the session marker it leaves is then not taken for a crash (docs/crash-reports.md).
fn terminate(app: &AppHandle, pid: u32) {
    if let Some(start) = win::running_since(pid) {
        app.state::<Crashes>().closing(pid, start);
    }
    win::terminate(pid);
}

fn pipe_exists(pid: u32) -> bool {
    win::pipe_exists(pid)
}

/// Steps of `play` while SA DE isn't running. Every step checks `id`: a Cancel or a newer launch stops it.
async fn launch(app: AppHandle, id: u64) {
    let current = |app: &AppHandle| lock(&app.state::<Sessions>().inner).launch_id == id;
    let step = |app: &AppHandle, stage: u8| {
        update(app, |i| {
            if i.launch_id == id {
                i.view.stage = stage;
            }
        })
    };
    let failed = |app: &AppHandle, kind: &'static str, detail: String| {
        update(app, |i| {
            if i.launch_id == id {
                fail(i, kind, detail);
            }
        })
    };
    let set_handoff = |app: &AppHandle, waiting: bool| {
        update(app, |i| {
            if i.launch_id == id {
                i.view.handoff = waiting;
            }
        })
    };

    // 0: the client files, every one against the signed manifest. The version stays this launch's until its game ends:
    // a repair does not replace it meanwhile, and an older one's removal never touches it.
    let launcher = app.state::<Launcher>();
    let client = match launcher.client() {
        Ok(c) => c,
        Err(e) => return failed(&app, "no_client", e),
    };
    // Taken under the session lock, so that a cancel or a repair cannot come in between.
    let mut taken = None;
    update(&app, |i| {
        if i.launch_id == id {
            taken = Some(app.state::<Updates>().use_for_game(&client.manifest.version));
        }
    });
    match taken {
        None => return,
        Some(false) => return failed(&app, "repairing", client.manifest.version.clone()),
        Some(true) => {}
    }
    let dll = client.dir.join(&client.manifest.entry);
    let entry = Installed {
        dir: client.dir.clone(),
        manifest: client.manifest.clone(),
    };
    let held_dll = match tauri::async_runtime::spawn_blocking(move || hold_entry(&entry)).await {
        Ok(Ok(h)) => h,
        Ok(Err(e)) => return failed(&app, "files_damaged", e),
        Err(e) => return failed(&app, "files_damaged", e.to_string()),
    };
    let dir = client.dir.clone();
    let manifest = client.manifest.clone();
    let check = tauri::async_runtime::spawn_blocking(move || darqlinemp_manifest::check_folder(&dir, &manifest)).await;
    match check {
        Ok(Ok(report)) if report.is_clean() => {
            update(&app, |i| i.view.details.files = Some(client.manifest.files.len()));
        }
        Ok(Ok(report)) => {
            let bad = report.damaged.len() + report.extra_executables.len() + report.links.len();
            return failed(&app, "files_damaged", bad.to_string());
        }
        Ok(Err(e)) => return failed(&app, "files_damaged", e.to_string()),
        Err(e) => return failed(&app, "files_damaged", e.to_string()),
    }
    if !current(&app) {
        return;
    }

    // 1: the chosen SA DE installation, by the hash of SanAndreas.exe.
    step(&app, 1);
    let Some(install) = launcher.settings().game else {
        return failed(&app, "no_game", String::new());
    };
    // Held until the client is in the copy that shows a window: a store can't update or swap the file in between.
    let exe = install.exe.clone();
    let hash = tauri::async_runtime::spawn_blocking(move || game::hold(&exe)).await;
    let held = match hash {
        Ok(Ok(h)) => h,
        Ok(Err(e)) => return failed(&app, "no_game", e),
        Err(e) => return failed(&app, "no_game", e.to_string()),
    };
    let Some(build) = client.manifest.game_build(&held.sha256) else {
        return failed(&app, "bad_build", held.sha256);
    };
    update(&app, |i| i.view.details.game_build = Some(build.name.clone()));
    if !current(&app) {
        return;
    }
    // A running SA DE: ours (its pipe exists) is taken over, a plain one has to be closed first.
    if let Some(pid) = win::game_pids().into_iter().next() {
        if pipe_exists(pid) {
            start_channel(&app, pid, Some(Instant::now() + CLIENT_START));
            return;
        }
        return failed(&app, "already_running", String::new());
    }

    // 2: the Steam copy starts through Steam, every other copy directly. SA DE is the new SanAndreas.exe that shows a
    // window: a copy may hand over to a fresh process of itself started by its store, so a process that exits is
    // replaced by the next new one.
    // 3: the client goes into each new process as soon as it exists, from the checked folder. Loaded after the window,
    // it lost the race to the game's own start on a fast machine: the title menu stayed over the session.
    step(&app, 2);
    let before = win::game_pids();
    let started = match install.source {
        game::Source::Steam => win::open_url(&format!("steam://rungameid/{}", game::STEAM_APP_ID)),
        game::Source::Rgl | game::Source::Epic | game::Source::Folder => win::start_process(&install.exe).map(|_| ()),
    };
    if let Err(e) = started {
        return failed(&app, "start", e);
    }
    let deadline = Instant::now() + GAME_START;
    let mut seen = before.clone();
    let mut pid = None;
    loop {
        if !current(&app) {
            return;
        }
        if pid.is_none_or(|p| !win::is_alive(p)) {
            if pid.take().is_some() {
                set_handoff(&app, true);
            }
            if let Some(new) = win::game_pids().into_iter().find(|p| !seen.contains(p)) {
                seen.push(new);
                set_handoff(&app, false);
                // Never load the client into a copy other than the one checked.
                let image = win::image_path(new);
                if !image.as_deref().is_some_and(|p| same_file(p, &install.exe)) {
                    // One that exits as it is checked (a store handing over) can't be read: the next new one counts.
                    if image.is_none() && exits_soon(new).await {
                        set_handoff(&app, true);
                        continue;
                    }
                    let shown = image.map(|p| p.display().to_string()).unwrap_or_default();
                    return failed(&app, "wrong_copy", shown);
                }
                own_game(&app, new);
                step(&app, 3);
                let path = dll.clone();
                match tauri::async_runtime::spawn_blocking(move || win::inject(new, &path)).await {
                    Ok(Ok(())) => pid = Some(new),
                    // A process that handed over and exited: the next new one gets the client.
                    Ok(Err(_)) if !win::is_alive(new) => set_handoff(&app, true),
                    Ok(Err(e)) => {
                        // A load that timed out may still read the file: it stays held until the process ends.
                        tauri::async_runtime::spawn(async move {
                            while win::is_alive(new) {
                                tokio::time::sleep(POLL).await;
                            }
                            drop(held_dll);
                        });
                        return failed(&app, "inject", e);
                    }
                    Err(e) => return failed(&app, "inject", e.to_string()),
                }
                if !current(&app) {
                    return;
                }
            }
        }
        if let Some(p) = pid
            && win::has_window(p)
        {
            break;
        }
        if Instant::now() >= deadline {
            let store = game::store_running(install.source);
            return failed(&app, start_timeout(pid.is_some(), store), String::new());
        }
        tokio::time::sleep(POLL).await;
    }
    let pid = pid.expect("found above");
    drop(held);
    drop(held_dll);

    // 4: the client opens its pipe; the channel takes over from here.
    step(&app, 4);
    start_channel(&app, pid, Some(Instant::now() + CLIENT_START));
}

/// Why no window came in time. A copy that runs without one is slow or stuck; with none running, a store that restarts
/// its copies either isn't running or didn't restart it.
fn start_timeout(game_running: bool, store_running: Option<bool>) -> &'static str {
    match store_running {
        Some(true) if !game_running => "handoff_timeout",
        Some(false) if !game_running => "store_not_running",
        _ => "game_not_started",
    }
}

/// The same file on disk, whatever path or case names it (a directory may be case-sensitive).
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    matches!((win::file_id(a), win::file_id(b)), (Some(x), Some(y)) if x == y)
}

/// Takes over a SA DE that already runs DarqlineMP, when the launcher starts.
pub fn attach_running(app: &AppHandle) {
    if let Some(pid) = win::game_pids().into_iter().find(|&p| pipe_exists(p)) {
        update(app, |i| i.view.phase = Phase::Open);
        start_channel(app, pid, None);
    }
}

/// Runs the channel to the client in `pid` until SA DE exits. `first_by` bounds the wait for the first pipe while
/// joining; without it (or after the first connection) the launcher keeps reconnecting while SA DE runs.
fn start_channel(app: &AppHandle, pid: u32, first_by: Option<Instant>) {
    // A process that fails the check never becomes the session's game: the next Play starts or finds the right one. One
    // that exits as it is checked just ends.
    if let Err(shown) = trusted_game(app, pid) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            if !exits_soon(pid).await {
                update(&app, |i| fail(i, "wrong_copy", shown));
            }
        });
        return;
    }
    own_game(app, pid);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let mut first_by = first_by;
        loop {
            if !win::is_alive(pid) {
                break;
            }
            // Checked before every connection: the pipe's name is no proof, and a password or a credential proof goes
            // only to the chosen copy of SA DE running as this Windows user.
            if let Err(shown) = trusted_game(&app, pid) {
                // The game closing: its channel ended and the process is on its way out. `own_game` ends the session.
                if exits_soon(pid).await {
                    break;
                }
                update(&app, |i| fail(i, "wrong_copy", shown));
                return;
            }
            match open_pipe(pid).await {
                Some(pipe) => {
                    first_by = None;
                    if !serve(&app, pid, pipe).await {
                        return; // a client this launcher can't talk to: stay failed, no retry
                    }
                }
                None => {
                    if first_by.is_some_and(|by| Instant::now() >= by) {
                        update(&app, |i| fail(i, "client_not_started", String::new()));
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
        }
    });
}

/// Whether `pid` exits within [`EXIT_GRACE`].
async fn exits_soon(pid: u32) -> bool {
    let until = Instant::now() + EXIT_GRACE;
    loop {
        if !win::is_alive(pid) {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Makes `pid` the session's SA DE and watches it: whatever stops it (Close SA DE, a crash, the player), the session
/// ends with it. One watcher per process, whether or not the client channel ever opened.
fn own_game(app: &AppHandle, pid: u32) {
    let mut first = false;
    update(app, |i| {
        first = i.pid != Some(pid);
        if first {
            i.proofs = Budget::new(Instant::now());
        }
        i.pid = Some(pid);
        i.view.details.pid = Some(pid);
    });
    if !first {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        while win::is_alive(pid) {
            tokio::time::sleep(POLL).await;
        }
        let mut server = None;
        update(&app, |i| {
            if i.pid != Some(pid) {
                return;
            }
            if matches!(i.view.phase, Phase::Playing | Phase::Connecting) {
                server = i.view.server.as_ref().map(Server::display_name);
            }
            i.pid = None;
            i.tx = None;
            i.awaiting = false;
            i.view.connected_at = None;
            i.view.ended = None;
            i.view.details.pid = None;
            // A launch decides for itself: the copy it started may hand over to a new process, which still needs the
            // server and its password for its Connect. Otherwise the server goes with the game: the next game asks
            // for one again.
            if i.view.phase != Phase::Launching {
                i.target = None;
            }
            if !matches!(i.view.phase, Phase::Failed | Phase::Launching) {
                i.view.details = Details::default();
                i.view.phase = Phase::Idle;
            }
        });
        // The client has finished with its files once its process is gone; the page asks `take_crash`.
        app.state::<Crashes>().ended(pid, server);
        let _ = app.emit("game_ended", ());
    });
}

/// Whether `pid` runs the SA DE copy chosen in the settings as this Windows user; else the path it runs, for the player.
fn trusted_game(app: &AppHandle, pid: u32) -> Result<(), String> {
    let image = win::image_path(pid);
    let chosen = app.state::<Launcher>().settings().game.map(|g| g.exe);
    if trusted(image.as_deref(), chosen.as_deref(), || win::same_user(pid)) {
        return Ok(());
    }
    Err(image.map(|p| p.display().to_string()).unwrap_or_default())
}

/// A process that runs `image` is the chosen copy `chosen`, and `same_user` says it runs as this Windows user.
fn trusted(
    image: Option<&std::path::Path>,
    chosen: Option<&std::path::Path>,
    same_user: impl FnOnce() -> bool,
) -> bool {
    matches!((image, chosen), (Some(image), Some(exe)) if same_file(image, exe)) && same_user()
}

/// Opens the client's pipe and checks that the game process made it.
async fn open_pipe(pid: u32) -> Option<NamedPipeClient> {
    let pipe = ClientOptions::new().open(win::pipe_name(pid)).ok()?;
    use std::os::windows::io::AsRawHandle;
    (win::pipe_server_pid(pipe.as_raw_handle()) == Some(pid)).then_some(pipe)
}

/// One pipe connection. False when the client speaks another channel version.
async fn serve(app: &AppHandle, pid: u32, pipe: NamedPipeClient) -> bool {
    let (mut reader, mut writer) = tokio::io::split(pipe);
    let (tx, mut rx) = mpsc::unbounded_channel::<ToClient>();
    let writer_task = tauri::async_runtime::spawn(async move {
        while let Some(msg) = rx.recv().await {
            let frame = crate::password::Wiped(channel::encode_to_client(&msg));
            drop(msg); // a Connect's password copy is wiped here, the frame's when it drops, abort included
            if writer.write_all(&frame.0).await.is_err() {
                break;
            }
        }
    });
    update(app, |i| i.tx = Some(tx));
    let mut compatible = true;
    loop {
        let mut len = [0u8; 2];
        if reader.read_exact(&mut len).await.is_err() {
            break;
        }
        let len = u16::from_le_bytes(len) as usize;
        if len == 0 || len > MAX_FRAME {
            break;
        }
        let mut body = vec![0u8; len];
        if reader.read_exact(&mut body).await.is_err() {
            break;
        }
        match channel::decode_from_client(&body) {
            Ok(Some(FromClient::CredentialRequest { request, binding })) => {
                answer_credential(app, pid, request, &binding);
            }
            Ok(Some(FromClient::ChannelProofRequest { request, binding })) => {
                answer_channel_proof(app, pid, request, &binding);
            }
            Ok(Some(FromClient::Redirect { host, port, password })) => redirect(app, pid, host, port, password),
            Ok(Some(msg)) => {
                if !on_message(app, pid, msg) {
                    compatible = false;
                    break;
                }
            }
            Ok(None) => {}
            Err(channel::Malformed) => break,
        }
    }
    writer_task.abort();
    update(app, |i| i.tx = None);
    compatible
}

/// Answers the client's request for a credential proof with this computer's key for the server of the launcher's own
/// Connect, never one the client names; no target, an empty budget or a vault failure answer with none.
fn answer_credential(app: &AppHandle, pid: u32, request: u32, binding: &[u8; 32]) {
    let (server_key, tx) = {
        let sessions = app.state::<Sessions>();
        let mut inner = lock(&sessions.inner);
        if inner.pid != Some(pid) {
            return;
        }
        let key = inner.target.as_ref().map(|t| t.key);
        let key = key.filter(|_| inner.proofs.take(Instant::now()));
        (key, inner.tx.clone())
    };
    let Some(tx) = tx else {
        return;
    };
    let proof = server_key.and_then(|key| lock(&app.state::<Launcher>().credentials).prove(&key, binding));
    let _ = tx.send(ToClient::Credential { request, proof });
}

/// Answers the client's request to sign a control channel connection, under the same rules as
/// `answer_credential`: the server of the launcher's own Connect, and the same budget of proofs.
fn answer_channel_proof(app: &AppHandle, pid: u32, request: u32, binding: &[u8; 32]) {
    let (server_key, tx) = {
        let sessions = app.state::<Sessions>();
        let mut inner = lock(&sessions.inner);
        if inner.pid != Some(pid) {
            return;
        }
        let key = inner.target.as_ref().map(|t| t.key);
        let key = key.filter(|_| inner.proofs.take(Instant::now()));
        (key, inner.tx.clone())
    };
    let Some(tx) = tx else {
        return;
    };
    let signature = server_key.and_then(|key| lock(&app.state::<Launcher>().credentials).prove_channel(&key, binding));
    let _ = tx.send(ToClient::ChannelProof { request, signature });
}

/// Adds the mode to the status of the session that began at `since` on the listed server with `key`, once the server at
/// `addr` answers with that key.
fn ask_mode(app: AppHandle, addr: SocketAddrV4, key: Key, since: u64) {
    tauri::async_runtime::spawn(async move {
        let Some(answer) = identity::query(addr).await.filter(|a| a.key == key) else {
            return;
        };
        update(&app, |i| {
            if i.view.phase == Phase::Playing && i.view.connected_at == Some(since) {
                i.about.mode = Some(answer.mode);
            }
        });
    });
}

/// False when the connection must end for good.
fn on_message(app: &AppHandle, pid: u32, msg: FromClient) -> bool {
    let mut keep = true;
    let mut joined_with = None;
    let mut joined = None;
    let mut keep_password: Option<(Key, Secret)> = None;
    let mut forget_password_of: Option<Key> = None;
    let mut game_started = None;
    let mut mode_of = None;
    // Looked up before the session lock: the list of a session this launcher didn't start (it restarted mid-session),
    // or the host this computer trusts its key under, which a move to "the same host" goes to.
    let (listed, remembered_host) = match &msg {
        FromClient::Connected {
            server, key: Some(key), ..
        } => {
            let launcher = app.state::<Launcher>();
            let listed = servers::find_by_key(&launcher, key, server.port());
            let host = lock(&launcher.identities).host_of(key, server.port());
            (listed, host)
        }
        _ => (None, None),
    };
    update(app, |i| {
        if i.pid != Some(pid) {
            return;
        }
        match msg {
            FromClient::Hello {
                channel_version,
                client_version,
                protocol_version,
            } => {
                if channel_version != CHANNEL_VERSION {
                    fail(i, "channel_version", client_version);
                    keep = false;
                    return;
                }
                i.view.details.client_version = Some(client_version);
                i.view.details.protocol = Some(protocol_version);
                // A launch that got this far sends its server now; the client keeps it until SA DE is ready.
                if i.view.phase == Phase::Launching
                    && let (Some(target), Some(tx)) = (&i.target, &i.tx)
                    && tx
                        .send(ToClient::Connect {
                            server: target.addr,
                            nick: i.view.nick.clone(),
                            key: target.key,
                            password: target.password.clone(),
                        })
                        .is_ok()
                {
                    i.awaiting = true;
                    game_started = Some(i.launch_id);
                }
            }
            FromClient::Stage(stage) => {
                // The client tells the place in line after each stage: a new stage leaves the line behind.
                i.view.queue_ahead = None;
                match stage {
                    Stage::Loading if i.view.phase == Phase::Launching => i.view.stage = 4,
                    Stage::Idle if !i.awaiting && !matches!(i.view.phase, Phase::Failed | Phase::Rejected) => {
                        i.view.phase = Phase::Open;
                        i.view.connected_at = None;
                    }
                    Stage::Connecting if i.awaiting => {
                        i.view.phase = Phase::Connecting;
                        i.view.stage = 5;
                    }
                    Stage::SigningIn if i.awaiting => {
                        i.view.phase = Phase::Connecting;
                        i.view.stage = 6;
                    }
                    // A join the launcher didn't ask for (SessionEnded may have been lost with the channel): the previous
                    // session is over, and the next Connected starts a new timer.
                    Stage::Connecting | Stage::SigningIn => i.view.connected_at = None,
                    _ => {}
                }
            }
            FromClient::Connected {
                server: addr,
                joined_at,
                key,
            } => {
                // The client's own join time, the same in the Connected it repeats to every new channel connection.
                let since = joined_at.min(now_ms());
                let same_session = i.view.phase == Phase::Playing && i.view.connected_at == Some(since);
                i.view.connected_at = Some(since);
                joined_with = i.view.details.client_version.clone();
                i.awaiting = false;
                i.view.queue_ahead = None;
                i.view.phase = Phase::Playing;
                i.view.problem = None;
                i.view.reject = None;
                i.view.ended = None;
                if let Some(t) = i.target.as_mut().filter(|t| t.addr == addr) {
                    i.about = t.about.clone();
                    joined = Some((t.server.clone(), t.key, t.listed));
                    // The password is no longer needed after the client confirms the join.
                    let password = std::mem::take(&mut t.password);
                    if t.remember {
                        keep_password = Some((t.key, password));
                    }
                } else if let (Some(listed), Some(key)) = (listed, key) {
                    // The client joined with the listed server's key, so the list vouches for its name; the mode
                    // follows from the server's answer. The same session (the same frame, so the same key) repeated to a
                    // new channel connection keeps the mode it already has.
                    let mode = std::mem::take(&mut i.about.mode).filter(|_| same_session);
                    if mode.is_none() {
                        mode_of = Some((addr, key, since));
                    }
                    i.view.server = Some(Server {
                        host: listed.host,
                        port: listed.port,
                        name: Some(listed.name.clone()),
                    });
                    i.about = About {
                        server: Some(listed.name),
                        mode,
                    };
                } else {
                    i.about = About::default();
                    i.view.server = Some(Server {
                        host: remembered_host.unwrap_or_else(|| addr.ip().to_string()),
                        port: addr.port(),
                        name: None,
                    });
                }
            }
            FromClient::Rejected {
                reason,
                text,
                ban_seconds,
            } => {
                i.awaiting = false;
                i.view.queue_ahead = None;
                i.view.phase = Phase::Rejected;
                // A remembered password the server no longer takes is forgotten: the next Play asks.
                let remembered = reason == RejectReason::WrongPassword
                    && i.target.as_ref().is_some_and(|t| {
                        if t.remembered {
                            forget_password_of = Some(t.key);
                        }
                        t.remembered
                    });
                // A refused password is done with: a retry brings another.
                if matches!(reason, RejectReason::WrongPassword | RejectReason::PasswordAttempts)
                    && let Some(t) = i.target.as_mut()
                {
                    t.password = Secret::default();
                }
                i.view.reject = Some(Reject {
                    reason: reject_name(reason),
                    text,
                    ban_seconds,
                    remembered,
                });
            }
            FromClient::Queued { ahead } => {
                if i.awaiting && i.view.phase == Phase::Connecting {
                    i.view.queue_ahead = Some(ahead);
                }
            }
            // Handled by `serve`.
            FromClient::CredentialRequest { .. }
            | FromClient::ChannelProofRequest { .. }
            | FromClient::Redirect { .. } => {}
            FromClient::SessionEnded { reason, text } => {
                i.view.connected_at = None;
                // Leaving for another server: the next Connected or Rejected settles it.
                if !i.awaiting {
                    i.view.phase = Phase::Open;
                    i.view.ended = Some(Ended {
                        reason: end_name(reason),
                        text,
                    });
                }
            }
        }
    });
    if let Some((server, key, listed)) = joined {
        remember_join(app, server, key, listed);
    }
    if let Some((addr, key, since)) = mode_of {
        ask_mode(app.clone(), addr, key, since);
    }
    // Saving the password is the player's convenience: a failed write keeps the join and asks again next time.
    if let Some((key, password)) = keep_password {
        let _ = lock(&app.state::<Launcher>().passwords).remember(&key, password.as_str());
    }
    if let Some(key) = forget_password_of {
        let _ = lock(&app.state::<Launcher>().passwords).forget(&key);
    }
    // SA DE with DarqlineMP is up: the launcher waits in the notification area whatever the close button does.
    if let Some(launch_id) = game_started {
        hide_for_game(app, pid, launch_id);
    }
    // The first join with the newest version retires the older ones; SA DE runs only this one.
    if let Some(version) = joined_with
        && app
            .state::<Launcher>()
            .client()
            .is_ok_and(|c| c.manifest.version == version)
    {
        crate::update::retire_older(app, version);
    }
    keep
}

/// After a join: the server goes to the top of Recent, and a listed server's key is kept for when it leaves the list.
fn remember_join(app: &AppHandle, server: Server, key: Key, listed: bool) {
    let launcher = app.state::<Launcher>();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if listed {
        // A store that can't be read or written keeps its error for the next join; joining isn't held up by it.
        let _ =
            lock(&launcher.identities).remember_listed(&identity::address_key(&server.host, server.port), &key, now);
    }
    if launcher
        .update_settings(|s| s.add_recent(&server.host, server.port, server.name.clone(), now))
        .is_ok()
    {
        let _ = app.emit("saved_servers", ());
    }
}

fn reject_name(r: RejectReason) -> &'static str {
    match r {
        RejectReason::InvalidName => "invalid_name",
        RejectReason::NameTaken => "name_taken",
        RejectReason::ServerFull => "server_full",
        RejectReason::TooManyConnections => "too_many_connections",
        RejectReason::Banned => "banned",
        RejectReason::Refused => "refused",
        RejectReason::NoAnswer => "no_answer",
        RejectReason::BadRequest => "bad_request",
        RejectReason::NetworkError => "network_error",
        RejectReason::IdentityChanged => "identity_changed",
        RejectReason::WrongPassword => "wrong_password",
        RejectReason::PasswordAttempts => "password_attempts",
        RejectReason::AuthUnavailable => "auth_unavailable",
        RejectReason::InvalidCredential => "invalid_credential",
        RejectReason::Other(_) => "other",
    }
}

fn end_name(r: EndReason) -> &'static str {
    match r {
        EndReason::Left => "left",
        EndReason::Kicked => "kicked",
        EndReason::TimedOut => "timed_out",
        EndReason::LinkLost => "link_lost",
        EndReason::Other(_) => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_chosen_copy_as_this_user_gets_the_channel() {
        let dir = std::env::temp_dir().join(format!("dlmp-trusted-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let chosen = dir.join("SanAndreas.exe");
        let other = dir.join("other").join("SanAndreas.exe");
        std::fs::write(&chosen, b"game").expect("file");
        assert!(trusted(Some(&chosen), Some(&chosen), || true));
        assert!(
            !trusted(Some(&other), Some(&chosen), || true),
            "another copy with the pipe"
        );
        assert!(
            !trusted(Some(&chosen), Some(&chosen), || false),
            "another Windows user's process"
        );
        assert!(
            !trusted(None, Some(&chosen), || true),
            "a process whose image can't be read"
        );
        assert!(!trusted(Some(&chosen), None, || true), "no copy chosen");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_move_goes_to_its_address_and_to_where_the_server_that_answered_for_it_is_listed() {
        let server = |host: &str, port| Server {
            host: host.into(),
            port,
            name: None,
        };
        let mut m = Moved {
            host: "play.example.org".into(),
            port: 7777,
            password: Secret::default(),
            from: Leaving { pid: 1, since: 2 },
            offer: 1,
            listed_at: None,
        };
        assert!(moves_to(&m, &server("PLAY.example.org", 7777)));
        assert!(!moves_to(&m, &server("play.example.org", 7778)));
        assert!(!moves_to(&m, &server("listed.example.org", 7777)));
        m.listed_at = Some(identity::address_key("listed.example.org", 7777));
        assert!(moves_to(&m, &server("Listed.example.org", 7777)));
        assert!(moves_to(&m, &server("play.example.org", 7777)), "its own address still");
    }

    #[test]
    fn this_process_runs_as_this_user_and_the_system_process_does_not() {
        assert!(win::same_user(std::process::id()));
        assert!(!win::same_user(4), "System");
    }

    #[test]
    fn start_timeout_names_the_store_only_when_no_copy_runs() {
        assert_eq!(start_timeout(false, Some(true)), "handoff_timeout");
        assert_eq!(start_timeout(false, Some(false)), "store_not_running");
        assert_eq!(start_timeout(true, Some(true)), "game_not_started");
        assert_eq!(start_timeout(true, Some(false)), "game_not_started");
        assert_eq!(start_timeout(false, None), "game_not_started");
    }

    #[test]
    fn only_the_checked_executable_is_the_same_copy() {
        let dir = std::env::temp_dir().join(format!("darqlinemp-launcher-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for copy in ["Checked", "Other"] {
            std::fs::create_dir_all(dir.join(copy)).expect("dir");
            std::fs::write(dir.join(copy).join("SanAndreas.exe"), "MZ").expect("exe");
        }
        let checked = dir.join("Checked").join("SanAndreas.exe");
        let roundabout = dir.join("Other").join("..").join("CHECKED").join("SanAndreas.exe");

        assert!(same_file(&roundabout, &checked));
        assert!(!same_file(&dir.join("Other").join("SanAndreas.exe"), &checked));
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}
