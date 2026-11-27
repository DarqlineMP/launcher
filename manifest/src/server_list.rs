//! The signed server list: the servers the launcher lists and the identity key each must present. Format reference:
//! `docs/server-list.md`.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{Error, check_signature, invalid};

/// The list format this code reads and writes; any other value is refused.
pub const LIST_FORMAT: u32 = 1;
pub const LIST_FILE: &str = "servers.json";
pub const LIST_SIGNATURE_FILE: &str = "servers.json.minisig";
/// The trusted comment of a list signature starts with it: a client manifest signed by the same key is never a list.
pub const LIST_COMMENT: &str = "darqlinemp-server-list";
pub const MAX_LIST_BYTES: u64 = 256 << 10;
pub const MAX_SERVERS: usize = 500;
const MAX_TEXT_CHARS: usize = 48;
const MAX_HOST_BYTES: usize = 253;

/// Fields a launcher doesn't know are ignored, so a list can grow without leaving older launchers behind; a change they
/// would misread takes a new `format`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ServerList {
    pub format: u32,
    /// Grows with every published list: a launcher never takes a list older than the one it has.
    pub serial: u64,
    /// Unix seconds after which the list no longer vouches for any key: an old list, replayed or kept, can't keep a
    /// server verified for ever. `sign-server-list` sets it.
    pub expires: u64,
    pub servers: Vec<ListEntry>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ListEntry {
    pub name: String,
    /// A DNS name or an IPv4 address, lowercase.
    pub host: String,
    pub port: u16,
    /// The server's identity key as its log prints it at start: 64 lowercase hex digits.
    pub key: String,
    /// The languages spoken on the server, as the player reads them, e.g. `English, Russian`.
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub official: bool,
}

/// Checks the signature over the exact list bytes and its trusted comment, then parses and validates the list.
pub fn verify_list(list: &[u8], signature: &str, trusted_keys: &[&str]) -> Result<ServerList, Error> {
    let signature = check_signature(list, signature, trusted_keys)?;
    if signature.trusted_comment().split(' ').next() != Some(LIST_COMMENT) {
        return Err(Error::Signature("not a server list signature".into()));
    }
    parse_list(list)
}

/// Parses and validates a list without its signature: for the tool that signs it.
pub fn parse_list(list: &[u8]) -> Result<ServerList, Error> {
    // The launcher downloads no more: a larger list would be signed and then never fetched.
    if list.len() as u64 > MAX_LIST_BYTES {
        return Err(invalid(format!("larger than {MAX_LIST_BYTES} bytes")));
    }
    let parsed: ServerList = serde_json::from_slice(list).map_err(Error::Json)?;
    parsed.validate()?;
    Ok(parsed)
}

/// How long a list signed now vouches for its keys, unless the signer asks for another span.
pub const DEFAULT_VALID_DAYS: u64 = 30;

impl ServerList {
    /// Whether the list still vouches for its keys at `now` (Unix seconds). An expired list only names servers.
    pub fn is_current(&self, now: u64) -> bool {
        now < self.expires
    }

    pub fn validate(&self) -> Result<(), Error> {
        if self.format != LIST_FORMAT {
            return Err(invalid(format!("format {} is not {LIST_FORMAT}", self.format)));
        }
        if self.expires == 0 {
            return Err(invalid("no expiry"));
        }
        if self.servers.len() > MAX_SERVERS {
            return Err(invalid(format!("more than {MAX_SERVERS} servers")));
        }
        let mut addresses = HashSet::new();
        let mut keys = HashSet::new();
        for s in &self.servers {
            let at = |e: &str| invalid(format!("server {}:{}: {e}", s.host, s.port));
            check_text(&s.name, false).map_err(|e| at(&format!("name {e}")))?;
            check_text(&s.language, true).map_err(|e| at(&format!("language {e}")))?;
            check_host(&s.host).map_err(|e| at(&e))?;
            if s.port == 0 {
                return Err(at("port 0"));
            }
            let hex = s.key.len() == 64 && s.key.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            if !hex {
                return Err(at("key must be 64 lowercase hex digits"));
            }
            if s.key.bytes().all(|b| b == b'0') {
                return Err(at("key is the placeholder of zeros, not the server's"));
            }
            if !addresses.insert((s.host.as_str(), s.port)) {
                return Err(at("listed twice"));
            }
            // One key under two addresses would make the launcher send a player from one to the other.
            if !keys.insert(s.key.as_str()) {
                return Err(at("its key is another entry's"));
            }
        }
        Ok(())
    }
}

/// The list text with its `"expires"` value replaced, everything else byte for byte: the signer sets the expiry without
/// reformatting what the operator wrote.
pub fn set_expires(text: &str, expires: u64) -> Result<String, Error> {
    const FIELD: &str = "\"expires\"";
    let at = text.find(FIELD).ok_or_else(|| invalid("no \"expires\" field to set"))?;
    let after = &text[at + FIELD.len()..];
    let colon = after.len() - after.trim_start().len();
    let rest = after
        .trim_start()
        .strip_prefix(':')
        .ok_or_else(|| invalid("\"expires\" without a value"))?;
    let space = rest.len() - rest.trim_start().len();
    let digits = rest.trim_start().bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return Err(invalid("\"expires\" is not a number"));
    }
    let start = at + FIELD.len() + colon + 1 + space;
    Ok(format!("{}{expires}{}", &text[..start], &text[start + digits..]))
}

/// Text the launcher shows as it is: no control or format characters, no spaces at the ends.
pub fn is_plain(text: &str) -> bool {
    text.chars().all(|c| !c.is_control() && !is_format(c))
}

// Unicode format characters (category Cf): bidi overrides, zero-width joiners, tags and the like, which make a name
// render as something else than it is. The same set as the server's chat and nickname policy.
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

fn check_text(text: &str, may_be_empty: bool) -> Result<(), String> {
    if text.is_empty() {
        return if may_be_empty { Ok(()) } else { Err("is empty".into()) };
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        return Err(format!("is longer than {MAX_TEXT_CHARS} characters"));
    }
    if !is_plain(text) || text.trim() != text {
        return Err("has control characters or spaces at the ends".into());
    }
    Ok(())
}

/// Lowercase letters, digits, `-` and `.`, as a DNS name or an IPv4 address is written; the launcher compares
/// addresses by these exact bytes.
fn check_host(host: &str) -> Result<(), String> {
    let ok = !host.is_empty()
        && host.len() <= MAX_HOST_BYTES
        && host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        && host
            .split('.')
            .all(|label| !label.is_empty() && !label.starts_with('-') && !label.ends_with('-'));
    if ok {
        Ok(())
    } else {
        Err(format!("host {host:?} is not a lowercase DNS name or IPv4 address"))
    }
}
