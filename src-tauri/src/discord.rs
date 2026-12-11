//! Discord Rich Presence while the player is in a session: "Playing DarqlineMP" with the logo and the time since the
//! join. It goes through the desktop Discord's local IPC pipe without a sign-in; a missing or refusing Discord only
//! leaves the status unset. Between sessions the launcher keeps no connection open, and Discord drops the activity of a
//! connection that closes.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
use tokio::sync::watch;

/// The DarqlineMP application on Discord: its name is the activity's title.
const APPLICATION_ID: &str = "1568803666901860383";
/// The key of the logo among the application's Rich Presence art assets.
const LOGO: &str = "logo";
/// Discord listens on the first free of `discord-ipc-0` to `discord-ipc-9`.
const PIPE_PREFIX: &str = r"\\.\pipe\discord-ipc-";
/// Discord starting while the player is in a session gets the status within this time.
const RETRY: Duration = Duration::from_secs(15);
/// Discord answers the handshake at once; longer means it is hung.
const HANDSHAKE: Duration = Duration::from_secs(5);
/// Discord's frames are small JSON; a larger length means the stream is not Discord's.
const MAX_FRAME: usize = 64 * 1024;

const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;
const OP_CLOSE: u32 = 2;
const OP_PING: u32 = 3;
const OP_PONG: u32 = 4;

/// Discord's limit for the activity's text fields, in characters; shorter than 2 it refuses them.
const MAX_TEXT: usize = 128;

/// The activity the session wants shown, None while not playing.
pub struct Presence {
    want: watch::Sender<Option<Activity>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// The join, Unix milliseconds: the timer counts from it.
    pub since: u64,
    pub about: About,
}

/// What the status says about the session beyond the timer; empty when the player hides it or the server isn't listed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct About {
    pub server: Option<String>,
    pub mode: Option<String>,
}

impl Presence {
    /// Starts the task that keeps Discord in step. Must be called on the Tauri runtime.
    pub fn start() -> Self {
        let (want, wanted) = watch::channel(None);
        tauri::async_runtime::spawn(run(PIPE_PREFIX, wanted));
        Presence { want }
    }

    /// Shows `activity`, or takes it away for None.
    pub fn show(&self, activity: Option<Activity>) {
        self.want.send_if_modified(|now| {
            let changed = *now != activity;
            *now = activity;
            changed
        });
    }
}

async fn run(prefix: &str, mut wanted: watch::Receiver<Option<Activity>>) {
    let mut conn: Option<Conn> = None;
    let mut nonce = 0u64;
    loop {
        let activity = wanted.borrow_and_update().clone();
        match &activity {
            None => conn = None,
            Some(activity) => {
                if conn.is_none() {
                    conn = Conn::open(prefix).await;
                    // The session may have ended or changed during the handshake: show only what is wanted now.
                    if wanted.has_changed().unwrap_or(false) {
                        continue;
                    }
                }
                if let Some(c) = conn.as_mut() {
                    nonce += 1;
                    if c.send(OP_FRAME, &set_activity(activity, nonce)).await.is_err() {
                        conn = None;
                    }
                }
            }
        }
        // Until the next change: answers Discord's pings, and tries again while the activity is wanted and not shown.
        loop {
            let retry = activity.is_some() && conn.is_none();
            tokio::select! {
                changed = wanted.changed() => {
                    // The launcher is closing: the process exit closes the pipe.
                    if changed.is_err() {
                        return;
                    }
                    break;
                }
                () = tokio::time::sleep(RETRY), if retry => break,
                event = recv(conn.as_mut()) => {
                    let Some(c) = conn.as_mut() else { continue };
                    let alive = match event {
                        Some((OP_PING, body)) => c.send_raw(OP_PONG, &body).await.is_ok(),
                        // Discord closed or restarted: the status comes back with the next attempt.
                        Some((OP_CLOSE, _)) | None => false,
                        // A refused SET_ACTIVITY would leave the previous activity shown: closing the connection clears
                        // it, and the next attempt sends what is wanted then.
                        Some((OP_FRAME, body)) => !refused(&body),
                        Some(_) => true,
                    };
                    if !alive {
                        conn = None;
                    }
                }
            }
        }
    }
}

/// The next frame on `conn`, None when it closed or broke; never ready without a connection.
async fn recv(conn: Option<&mut Conn>) -> Option<(u32, Vec<u8>)> {
    match conn {
        Some(c) => c.recv().await,
        None => std::future::pending().await,
    }
}

fn set_activity(activity: &Activity, nonce: u64) -> Value {
    let mut shown = json!({
        "type": 0,
        "timestamps": { "start": activity.since / 1000 },
        "assets": { "large_image": LOGO, "large_text": "DarqlineMP" },
    });
    if let Some(server) = activity.about.server.as_deref().and_then(text) {
        shown["details"] = server.into();
    }
    if let Some(mode) = activity.about.mode.as_deref().and_then(text) {
        shown["state"] = mode.into();
    }
    json!({
        "cmd": "SET_ACTIVITY",
        "args": { "pid": std::process::id(), "activity": shown },
        "nonce": nonce.to_string(),
    })
}

/// Discord's answer is an ERROR event.
fn refused(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body).is_ok_and(|answer| answer["evt"] == "ERROR")
}

/// `s` as Discord takes a text field: without control characters and outer spaces, cut to its limit; None if too short.
fn text(s: &str) -> Option<String> {
    let clean: String = s.chars().filter(|c| !c.is_control()).collect();
    let cut: String = clean.trim().chars().take(MAX_TEXT).collect();
    let cut = cut.trim_end();
    (cut.chars().count() >= 2).then(|| cut.to_string())
}

struct Conn {
    pipe: NamedPipeClient,
    /// Bytes read and not yet a whole frame: `recv` runs in a select, and a partly read frame survives its cancel.
    buf: Vec<u8>,
}

impl Conn {
    /// The first Discord pipe that completes the handshake, None if none does.
    async fn open(prefix: &str) -> Option<Conn> {
        for i in 0..10 {
            let Ok(pipe) = ClientOptions::new().open(format!("{prefix}{i}")) else {
                continue;
            };
            let mut conn = Conn { pipe, buf: Vec::new() };
            if tokio::time::timeout(HANDSHAKE, conn.handshake()).await.unwrap_or(false) {
                return Some(conn);
            }
        }
        None
    }

    async fn handshake(&mut self) -> bool {
        let hello = json!({ "v": 1, "client_id": APPLICATION_ID });
        if self.send(OP_HANDSHAKE, &hello).await.is_err() {
            return false;
        }
        let Some((OP_FRAME, ready)) = self.recv().await else {
            return false;
        };
        serde_json::from_slice::<Value>(&ready).is_ok_and(|ready| ready["evt"] == "READY")
    }

    async fn send(&mut self, op: u32, body: &Value) -> std::io::Result<()> {
        self.send_raw(op, body.to_string().as_bytes()).await
    }

    async fn send_raw(&mut self, op: u32, body: &[u8]) -> std::io::Result<()> {
        self.pipe.write_all(&frame(op, body)).await
    }

    /// The next frame with its body as sent: a PONG echoes a PING byte for byte, and only some bodies are JSON.
    async fn recv(&mut self) -> Option<(u32, Vec<u8>)> {
        loop {
            if let Some(len) = self.buf.get(4..8) {
                let len = u32::from_le_bytes(len.try_into().ok()?) as usize;
                if len > MAX_FRAME {
                    return None;
                }
                if self.buf.len() >= 8 + len {
                    let op = u32::from_le_bytes(self.buf[..4].try_into().ok()?);
                    let body = self.buf[8..8 + len].to_vec();
                    self.buf.drain(..8 + len);
                    return Some((op, body));
                }
            }
            let mut chunk = [0u8; 4096];
            match self.pipe.read(&mut chunk).await {
                Ok(0) | Err(_) => return None,
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
            }
        }
    }
}

fn frame(op: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&op.to_le_bytes());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

    /// A stand-in for Discord on pipe `{prefix}0`.
    struct FakeDiscord {
        pipe: NamedPipeServer,
    }

    impl FakeDiscord {
        async fn read_raw(&mut self) -> Option<(u32, Vec<u8>)> {
            let mut head = [0u8; 8];
            self.pipe.read_exact(&mut head).await.ok()?;
            let op = u32::from_le_bytes(head[..4].try_into().unwrap());
            let len = u32::from_le_bytes(head[4..].try_into().unwrap()) as usize;
            let mut body = vec![0u8; len];
            self.pipe.read_exact(&mut body).await.ok()?;
            Some((op, body))
        }

        async fn read(&mut self) -> Option<(u32, Value)> {
            let (op, body) = self.read_raw().await?;
            Some((op, serde_json::from_slice(&body).unwrap()))
        }

        async fn write_raw(&mut self, op: u32, body: &[u8]) {
            self.pipe.write_all(&frame(op, body)).await.unwrap();
        }

        async fn write(&mut self, op: u32, body: &Value) {
            self.write_raw(op, body.to_string().as_bytes()).await;
        }

        /// Takes the next connection and answers its handshake.
        async fn accept(prefix: &str, server: &mut Option<NamedPipeServer>) -> FakeDiscord {
            let pipe = server.take().unwrap();
            pipe.connect().await.unwrap();
            *server = Some(ServerOptions::new().create(format!("{prefix}0")).unwrap());
            let mut discord = FakeDiscord { pipe };
            let (op, hello) = discord.read().await.unwrap();
            assert_eq!(op, OP_HANDSHAKE);
            assert_eq!(hello["client_id"], APPLICATION_ID);
            discord
                .write(OP_FRAME, &json!({ "cmd": "DISPATCH", "evt": "READY", "data": {} }))
                .await;
            discord
        }

        async fn activity(&mut self) -> Value {
            let (op, body) = self.read().await.unwrap();
            assert_eq!(op, OP_FRAME);
            assert_eq!(body["cmd"], "SET_ACTIVITY");
            body["args"]["activity"].clone()
        }
    }

    fn at(since: u64) -> Activity {
        Activity {
            since,
            about: About::default(),
        }
    }

    fn prefix() -> String {
        format!(r"\\.\pipe\darqlinemp-test-discord-{}-", std::process::id())
    }

    async fn within<T>(f: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(5), f)
            .await
            .expect("timed out")
    }

    #[tokio::test]
    async fn shows_the_session_and_drops_it_when_it_ends() {
        let prefix: &'static str = Box::leak(prefix().into_boxed_str());
        let mut server = Some(
            ServerOptions::new()
                .first_pipe_instance(true)
                .create(format!("{prefix}0"))
                .unwrap(),
        );
        let (want, wanted) = watch::channel(None);
        let presence = Presence { want };
        tokio::spawn(run(prefix, wanted));

        presence.show(Some(at(1_700_000_000_123)));
        let mut discord = within(FakeDiscord::accept(prefix, &mut server)).await;
        let activity = within(discord.activity()).await;
        assert_eq!(activity["type"], 0);
        assert_eq!(activity["timestamps"]["start"], 1_700_000_000);
        assert_eq!(activity["assets"]["large_image"], LOGO);

        // A ping is answered with its own body, byte for byte, an empty or non-JSON one too.
        for ping in [&br#"{"n": 7}"#[..], b"", b"\x01not json"] {
            discord.write_raw(OP_PING, ping).await;
            let (op, body) = within(discord.read_raw()).await.unwrap();
            assert_eq!((op, body.as_slice()), (OP_PONG, ping));
        }

        // A new join shows a new timer on the same connection.
        presence.show(Some(at(1_700_000_100_000)));
        assert_eq!(within(discord.activity()).await["timestamps"]["start"], 1_700_000_100);

        // The session ends: the connection closes, which takes the activity away.
        presence.show(None);
        assert!(within(discord.read()).await.is_none());

        // The next session connects again.
        presence.show(Some(at(1_700_000_200_000)));
        let mut discord = within(FakeDiscord::accept(prefix, &mut server)).await;
        assert_eq!(within(discord.activity()).await["timestamps"]["start"], 1_700_000_200);
    }

    #[tokio::test]
    async fn a_session_that_ends_during_the_handshake_is_not_shown() {
        let prefix: &'static str = Box::leak(format!("{}late-", prefix()).into_boxed_str());
        let server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(format!("{prefix}0"))
            .unwrap();
        let (want, wanted) = watch::channel(None);
        let presence = Presence { want };
        tokio::spawn(run(prefix, wanted));

        presence.show(Some(at(1_700_000_000_000)));
        within(server.connect()).await.unwrap();
        let mut discord = FakeDiscord { pipe: server };
        assert_eq!(within(discord.read()).await.unwrap().0, OP_HANDSHAKE);
        // The session ends before Discord answers: the launcher closes the pipe without setting the activity.
        presence.show(None);
        discord
            .write(OP_FRAME, &json!({ "cmd": "DISPATCH", "evt": "READY", "data": {} }))
            .await;
        assert!(within(discord.read()).await.is_none());
    }

    #[tokio::test]
    async fn a_refused_activity_closes_the_connection() {
        let prefix: &'static str = Box::leak(format!("{}refused-", prefix()).into_boxed_str());
        let mut server = Some(
            ServerOptions::new()
                .first_pipe_instance(true)
                .create(format!("{prefix}0"))
                .unwrap(),
        );
        let (want, wanted) = watch::channel(None);
        let presence = Presence { want };
        tokio::spawn(run(prefix, wanted));

        presence.show(Some(at(1_700_000_000_000)));
        let mut discord = within(FakeDiscord::accept(prefix, &mut server)).await;
        within(discord.activity()).await;
        discord
            .write(
                OP_FRAME,
                &json!({ "cmd": "SET_ACTIVITY", "evt": "ERROR", "data": { "code": 4000, "message": "refused" } }),
            )
            .await;
        // The previous activity must not stay: the launcher closes the pipe, which takes it away.
        assert!(within(discord.read()).await.is_none());
    }

    #[tokio::test]
    async fn no_discord_leaves_the_status_unset() {
        let prefix: &'static str = Box::leak(format!("{}absent-", prefix()).into_boxed_str());
        assert!(Conn::open(prefix).await.is_none());
    }

    /// Needs the desktop Discord running: it must take the activity without an error. The activity stays for 30 s so it
    /// can be seen in the profile.
    #[tokio::test]
    #[ignore = "needs the desktop Discord"]
    async fn real_discord_takes_the_activity() {
        let mut conn = within(Conn::open(PIPE_PREFIX)).await.expect("no Discord answered");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        conn.send(
            OP_FRAME,
            &set_activity(
                &Activity {
                    since: now,
                    about: About {
                        server: Some("DarqlineMP".into()),
                        mode: Some("Freeroam".into()),
                    },
                },
                1,
            ),
        )
        .await
        .unwrap();
        let (op, answer) = within(conn.recv()).await.unwrap();
        assert_eq!(op, OP_FRAME);
        let answer: Value = serde_json::from_slice(&answer).unwrap();
        assert_ne!(answer["evt"], "ERROR", "{answer}");
        println!("{answer}");
        tokio::time::sleep(Duration::from_secs(30)).await;
    }

    #[test]
    fn the_server_and_mode_are_details_and_state_cleaned_to_discords_limits() {
        let about = About {
            server: Some(format!("  Grove\u{7}{}  ", "x".repeat(200))),
            mode: Some(" a ".into()),
        };
        let sent = set_activity(&Activity { since: 5_000, about }, 1);
        let shown = &sent["args"]["activity"];
        let details = shown["details"].as_str().unwrap();
        assert!(details.starts_with("Grovexx"));
        assert_eq!(details.chars().count(), MAX_TEXT);
        assert!(shown.get("state").is_none(), "one character is too short for Discord");
        assert_eq!(shown["timestamps"]["start"], 5);

        let hidden = set_activity(&at(5_000), 1);
        assert!(hidden["args"]["activity"].get("details").is_none());
        assert!(hidden["args"]["activity"].get("state").is_none());
    }

    #[test]
    fn frames_are_little_endian_with_the_body_length() {
        let bytes = frame(OP_PONG, b"{}");
        assert_eq!(bytes, [4, 0, 0, 0, 2, 0, 0, 0, b'{', b'}']);
    }
}
