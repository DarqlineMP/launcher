//! Server identity: the signed server query, the keys this computer remembers (`servers.json`) and the decision whether
//! to join. A server is joined only with a key the launcher expects (built in, listed or remembered); the client then
//! finds the same key in ServerHello. Wire format: https://github.com/DarqlineMP/server/blob/main/docs/protocol/connection.md#server-query

use std::fs;
use std::io;
use std::net::SocketAddrV4;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use darqlinemp_manifest::server_list::is_plain;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub type Key = [u8; 32];

const QUERY_ID: u8 = 0xFF;
const QUERY_MAGIC: &[u8; 4] = b"DQRY";
const QUERY_VERSION: u8 = 2;
// Long enough for the answer with the listing fields: an answer is never larger than its request.
const REQUEST_LEN: usize = 1024;
const CONTEXT: &[u8] = b"DarqlineMP query\0";
const NONCE_LEN: usize = 32;
const MAP_LEN: usize = 32;
const LANGUAGE_LEN: usize = 48;
const HEAD_LEN: usize = 6 + 32;
const SIGNED_HEAD_LEN: usize = HEAD_LEN + 64;
const ATTEMPTS: u32 = 3;
const ATTEMPT_WAIT: Duration = Duration::from_millis(500);
const PROBE_WAIT: Duration = Duration::from_secs(1);

/// What a server reports about itself, signed by `key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub key: Key,
    pub protocol: u16,
    pub server_version: String,
    pub minimum_client_version: String,
    pub name: String,
    pub mode: String,
    pub players: u16,
    pub max_players: u16,
    /// Joining needs the server password. False from a server that predates the flag: its refusal asks instead.
    pub password: bool,
    /// How the server says its identity came to `key`, oldest first; unchecked until `rotated_from`. Empty from a
    /// server that never rotated its key or predates rotation.
    pub rotations: Vec<Rotation>,
    /// The server's listing fields; empty when unset, broken, or from a server that predates them. The links are
    /// checked (`website_ok`, `discord_ok`), so the list may open them.
    pub map: String,
    pub language: String,
    pub website: String,
    pub discord: String,
    pub ping_ms: u32,
}

/// One step of a key rotation: the holder of `previous` signed the hand-over to the next key, which is the next
/// step's `previous` or, for the last step, the answering key (the server's protocol spec, §Key rotation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rotation {
    pub previous: Key,
    pub signature: [u8; 64],
}

/// What a rotation statement's signature covers before the two keys.
const ROTATION_CONTEXT: &[u8] = b"DarqlineMP rotation\0";
/// The most steps an answer carries.
const MAX_ROTATIONS: usize = 2;

impl Answer {
    /// Whether the holder of `old` handed this server's identity over to the answering key: a chain of statements from
    /// `old` to `key`, each signed by the key it moves away from.
    pub fn rotated_from(&self, old: &Key) -> bool {
        let Some(start) = self.rotations.iter().position(|r| r.previous == *old) else {
            return false;
        };
        let steps = &self.rotations[start..];
        steps.iter().enumerate().all(|(i, step)| {
            let next = steps.get(i + 1).map_or(&self.key, |following| &following.previous);
            let message = [ROTATION_CONTEXT, &step.previous, next].concat();
            VerifyingKey::from_bytes(&step.previous).is_ok_and(|key| {
                key.verify_strict(&message, &Signature::from_bytes(&step.signature))
                    .is_ok()
            })
        })
    }
}

pub fn request(nonce: &[u8; NONCE_LEN]) -> Vec<u8> {
    let mut r = Vec::with_capacity(REQUEST_LEN);
    r.push(QUERY_ID);
    r.extend_from_slice(QUERY_MAGIC);
    r.push(QUERY_VERSION);
    r.extend_from_slice(nonce);
    r.resize(REQUEST_LEN, 0);
    r
}

/// The answer to the query that carried `nonce`, or None for anything that isn't one: a wrong signature, another
/// nonce, a broken body. Fields past the ones this version knows are ignored: the format only grows at the end.
pub fn parse_answer(buf: &[u8], nonce: &[u8; NONCE_LEN]) -> Option<Answer> {
    if buf.len() < SIGNED_HEAD_LEN || buf[0] != QUERY_ID || &buf[1..5] != QUERY_MAGIC {
        return None;
    }
    let key: Key = buf[6..HEAD_LEN].try_into().ok()?;
    let signature = Signature::from_slice(&buf[HEAD_LEN..SIGNED_HEAD_LEN]).ok()?;
    let body = &buf[SIGNED_HEAD_LEN..];
    let message = [CONTEXT, nonce, &buf[..HEAD_LEN], body].concat();
    VerifyingKey::from_bytes(&key)
        .ok()?
        .verify_strict(&message, &signature)
        .ok()?;
    let mut r = Body { rest: body };
    let protocol = r.u16()?;
    let server_version = r.str()?;
    let minimum_client_version = r.str()?;
    let name = r.str()?;
    let mode = r.str()?;
    let players = r.u16()?;
    let max_players = r.u16()?;
    let flags = r.take(1).map_or(0, |b| b[0]);
    let rotations = r.rotations();
    // The listing fields follow the rotations; each one that is missing, too long or not what it should be stays empty,
    // and so do those after it.
    let mut field = |ok: fn(&str) -> bool| {
        rotations.as_ref()?;
        r.str().filter(|s| s.is_empty() || ok(s))
    };
    let map = field(|s| s.len() <= MAP_LEN);
    let language = map.as_ref().and_then(|_| field(|s| s.len() <= LANGUAGE_LEN));
    let website = language.as_ref().and_then(|_| field(website_ok));
    let discord = website.as_ref().and_then(|_| field(discord_ok));
    Some(Answer {
        key,
        protocol,
        server_version,
        minimum_client_version,
        name,
        mode,
        players,
        max_players,
        password: flags & 1 != 0,
        rotations: rotations.unwrap_or_default(),
        map: map.unwrap_or_default(),
        language: language.unwrap_or_default(),
        website: website.unwrap_or_default(),
        discord: discord.unwrap_or_default(),
        ping_ms: 0,
    })
}

/// A website link the list may open: `https://` and a DNS name, an optional port and path, at most 128 bytes of URL
/// characters; no IP address and no credentials. The server applies the same rules to its config.
pub fn website_ok(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if url.len() > 128 {
        return false;
    }
    let (authority, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let port_ok = port.is_none_or(|p| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n > 0));
    let labels: Vec<&str> = host.split('.').collect();
    let label_ok = |l: &&str| {
        (1..=63).contains(&l.len())
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    let dns_name = labels.len() >= 2
        && labels.iter().all(label_ok)
        && labels
            .last()
            .is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_alphabetic()));
    let p = path.as_bytes();
    let path_ok = p.iter().enumerate().all(|(i, &c)| match c {
        b'%' => p.get(i + 1..i + 3).is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit)),
        _ => c.is_ascii_alphanumeric() || b"-._~:/?#[]@!$&'()*+,;=".contains(&c),
    });
    dns_name && port_ok && path_ok
}

/// A Discord invite the list may open: `https://discord.gg/<code>` or `https://discord.com/invite/<code>`, a code of
/// 2 to 32 letters, digits and hyphens.
pub fn discord_ok(url: &str) -> bool {
    let code = url
        .strip_prefix("https://discord.gg/")
        .or_else(|| url.strip_prefix("https://discord.com/invite/"));
    code.is_some_and(|c| (2..=32).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

struct Body<'a> {
    rest: &'a [u8],
}

impl Body<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        if self.rest.len() < n {
            return None;
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Some(head)
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    // The rotation steps after `flags`; None when the answer ends before them or they don't fit their count.
    fn rotations(&mut self) -> Option<Vec<Rotation>> {
        let count = usize::from(*self.take(1)?.first()?);
        if count > MAX_ROTATIONS {
            return None;
        }
        (0..count)
            .map(|_| {
                Some(Rotation {
                    previous: self.take(32)?.try_into().ok()?,
                    signature: self.take(64)?.try_into().ok()?,
                })
            })
            .collect()
    }
    fn str(&mut self) -> Option<String> {
        let n = *self.take(1)?.first()? as usize;
        let s = String::from_utf8(self.take(n)?.to_vec()).ok()?;
        // Shown to the player: no control or format characters from a server that hasn't been trusted yet.
        is_plain(&s).then_some(s)
    }
}

/// Asks `addr` who it is before joining: a few attempts, each with a fresh nonce. None when nothing signed came back.
pub async fn query(addr: SocketAddrV4) -> Option<Answer> {
    query_with(addr, ATTEMPTS, ATTEMPT_WAIT).await
}

/// One attempt, for the list: a server that misses it shows as not responding until the next refresh.
pub async fn probe(addr: SocketAddrV4) -> Option<Answer> {
    query_with(addr, 1, PROBE_WAIT).await
}

async fn query_with(addr: SocketAddrV4, attempts: u32, wait: Duration) -> Option<Answer> {
    let socket = tokio::net::UdpSocket::bind(("0.0.0.0", 0)).await.ok()?;
    socket.connect(addr).await.ok()?;
    let mut buf = [0u8; 1500];
    for _ in 0..attempts {
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).ok()?;
        let sent = Instant::now();
        socket.send(&request(&nonce)).await.ok()?;
        let deadline = sent + wait;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            let Ok(Ok(n)) = tokio::time::timeout(left, socket.recv(&mut buf)).await else {
                break;
            };
            if let Some(mut answer) = parse_answer(&buf[..n], &nonce) {
                answer.ping_ms = u32::try_from(sent.elapsed().as_millis()).unwrap_or(u32::MAX);
                return Some(answer);
            }
        }
    }
    None
}

/// The short form players compare: the first 8 bytes of SHA-256 of the key, in groups of four hex digits.
pub fn fingerprint(key: &Key) -> String {
    let digest = Sha256::digest(key);
    digest[..8]
        .chunks(2)
        .map(|p| format!("{:02X}{:02X}", p[0], p[1]))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Bytes from lowercase or uppercase hex, None for an odd length or a non-hex digit.
pub fn from_hex_bytes(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

/// A key from its hex, or None for anything but a usable Ed25519 key: a small-order point (zeros among them) would let
/// anyone's signature pass a cofactored check.
pub fn from_hex(text: &str) -> Option<Key> {
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut key = [0u8; 32];
    for (i, b) in key.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    VerifyingKey::from_bytes(&key)
        .is_ok_and(|k| !k.is_weak())
        .then_some(key)
}

/// A server is remembered under its address as listed or typed: a name and its port, never the IP it resolves to.
pub fn address_key(host: &str, port: u16) -> String {
    format!("{}:{port}", host.to_ascii_lowercase())
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Pin {
    pub address: String,
    /// Hex of the 32-byte key.
    pub key: String,
    /// Unix seconds of "Remember and connect", or of the first join while the server list vouched for it.
    pub since: u64,
    /// Saved from the server list: once the server leaves the list, it is "previously verified".
    #[serde(default)]
    pub listed: bool,
}

/// A key this computer remembers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Saved {
    pub key: Key,
    pub since: u64,
    pub listed: bool,
}

#[derive(Serialize, Deserialize, Default)]
struct File {
    servers: Vec<Pin>,
}

/// The remembered keys. A file that exists but can't be read stays broken until the player fixes or removes it:
/// starting from an empty list would quietly turn every remembered server into a new one.
pub struct Store {
    path: PathBuf,
    pins: Result<Vec<Pin>, String>,
}

impl Store {
    pub fn load(path: &Path) -> Store {
        let pins = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<File>(&bytes)
                .map_err(|e| format!("{}: {e}", path.display()))
                .and_then(|f| {
                    f.servers
                        .iter()
                        .all(|p| from_hex(&p.key).is_some())
                        .then_some(f.servers)
                        .ok_or_else(|| format!("{}: a key is not 64 hex digits", path.display()))
                }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        };
        Store {
            path: path.to_path_buf(),
            pins,
        }
    }

    pub fn broken(&self) -> Option<&str> {
        self.pins.as_ref().err().map(String::as_str)
    }

    pub fn get(&self, address: &str) -> Option<Saved> {
        let pins = self.pins.as_ref().ok()?;
        let pin = pins.iter().find(|p| p.address == address)?;
        Some(Saved {
            key: from_hex(&pin.key)?,
            since: pin.since,
            listed: pin.listed,
        })
    }

    /// The one host this computer remembers `key` under on `port`; None for none or several.
    pub fn host_of(&self, key: &Key, port: u16) -> Option<String> {
        let pins = self.pins.as_ref().ok()?;
        let suffix = format!(":{port}");
        let mut hosts = pins
            .iter()
            .filter(|p| from_hex(&p.key).as_ref() == Some(key))
            .filter_map(|p| p.address.strip_suffix(&suffix));
        let host = hosts.next()?;
        hosts.next().is_none().then(|| host.to_string())
    }

    pub fn remember(&mut self, address: &str, saved: Saved) -> Result<(), String> {
        let mut pins = self.pins.clone()?;
        pins.retain(|p| p.address != address);
        pins.push(Pin {
            address: address.to_string(),
            key: to_hex(&saved.key),
            since: saved.since,
            listed: saved.listed,
        });
        self.save(pins)
    }

    /// Keeps the key the server list vouches for, from the first join on; a server that comes back to the list with
    /// another key gets the list's key over the old one.
    pub fn remember_listed(&mut self, address: &str, key: &Key, now: u64) -> Result<(), String> {
        if self.get(address).is_some_and(|s| s.listed && s.key == *key) {
            return Ok(());
        }
        self.remember(
            address,
            Saved {
                key: *key,
                since: now,
                listed: true,
            },
        )
    }

    pub fn forget(&mut self, address: &str) -> Result<(), String> {
        let mut pins = self.pins.clone()?;
        pins.retain(|p| p.address != address);
        self.save(pins)
    }

    fn save(&mut self, pins: Vec<Pin>) -> Result<(), String> {
        let file = File { servers: pins };
        write_atomic(
            &self.path,
            &serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("couldn't save {}: {e}", self.path.display()))?;
        self.pins = Ok(file.servers);
        Ok(())
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

/// Where the expected key of a server comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expected {
    /// Built into this launcher or in the server list: it can't be forgotten here.
    Listed(Key),
    Remembered {
        key: Key,
        since: u64,
    },
    /// Saved while the server list vouched for it; the server has left the list since.
    PreviouslyListed {
        key: Key,
        since: u64,
    },
    Unknown,
}

impl Expected {
    pub fn key(&self) -> Option<Key> {
        match *self {
            Expected::Listed(key) | Expected::Remembered { key, .. } | Expected::PreviouslyListed { key, .. } => {
                Some(key)
            }
            Expected::Unknown => None,
        }
    }

    pub fn from_saved(saved: Option<Saved>) -> Expected {
        match saved {
            Some(Saved {
                key,
                since,
                listed: true,
            }) => Expected::PreviouslyListed { key, since },
            Some(Saved { key, since, .. }) => Expected::Remembered { key, since },
            None => Expected::Unknown,
        }
    }
}

/// The client the launcher would join with: its wire revision and version.
#[derive(Debug, Clone)]
pub struct OwnClient {
    pub protocol: u16,
    pub version: semver::Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Join(Key),
    /// Not known yet: "Remember and connect" or Cancel.
    Ask(Answer),
    Changed {
        expected: Expected,
        presented: Key,
    },
    /// The server presents another key than the remembered one, and the remembered key signed the move to it: the
    /// player confirms the new key or cancels. Never for a key the server list vouches for: the list decides that one.
    Rotated {
        expected: Expected,
        presented: Key,
    },
    /// An unknown server that didn't answer: there is no key to trust.
    NoAnswer,
    /// An address this computer doesn't know answers with the key of a built-in server: a relay may sit in between, so
    /// the player is sent to the server's own address instead of trusting this one.
    ListedElsewhere {
        host: String,
        port: u16,
    },
    /// `server_newer`: the server needs a newer client; else it runs an older revision.
    Incompatible {
        server_newer: bool,
    },
    StoreBroken(String),
}

/// None when `client` can join the server that gave `answer`; else whether the server needs a newer client.
pub fn incompatible(answer: &Answer, client: &OwnClient) -> Option<bool> {
    if answer.protocol != client.protocol {
        return Some(answer.protocol > client.protocol);
    }
    semver::Version::parse(&answer.minimum_client_version)
        .is_ok_and(|minimum| client.version < minimum)
        .then_some(true)
}

/// A built-in or listed server: its address and the key it must present.
pub struct ListedEntry {
    pub host: String,
    pub port: u16,
    pub key: Key,
}

/// Identity first: a server that presents another key gets no say about versions.
pub fn decide(
    expected: Result<Expected, String>,
    answer: Option<&Answer>,
    client: Option<&OwnClient>,
    listed: &[ListedEntry],
) -> Decision {
    let expected = match expected {
        Ok(e) => e,
        Err(why) => return Decision::StoreBroken(why),
    };
    let known = expected.key();
    let Some(answer) = answer else {
        // A firewalled query port proves nothing either way; the handshake checks the key.
        return known.map_or(Decision::NoAnswer, Decision::Join);
    };
    if let Some(key) = known
        && key != answer.key
    {
        if !matches!(expected, Expected::Listed(_)) && answer.rotated_from(&key) {
            return Decision::Rotated {
                expected,
                presented: answer.key,
            };
        }
        return Decision::Changed {
            expected,
            presented: answer.key,
        };
    }
    if let Some(server_newer) = client.and_then(|c| incompatible(answer, c)) {
        return Decision::Incompatible { server_newer };
    }
    if known.is_none()
        && let Some(entry) = listed.iter().find(|e| e.key == answer.key)
    {
        return Decision::ListedElsewhere {
            host: entry.host.clone(),
            port: entry.port,
        };
    }
    match known {
        Some(key) => Decision::Join(key),
        None => Decision::Ask(answer.clone()),
    }
}

#[cfg(test)]
mod tests;
