//! Server addresses typed into Direct connect or opened from a `darqline://host:port` link.

use std::fmt;

use darqlinemp_manifest::server_list::is_plain;
use serde::{Deserialize, Serialize};
use tauri::Url;

/// A server's default game port, used when a link leaves the port out.
const DEFAULT_PORT: u16 = 23277;
const MAX_HOST_LEN: usize = 253;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ServerAddr {
    pub host: String,
    pub port: u16,
}

impl fmt::Display for ServerAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.host, self.port)
    }
}

/// `host:port` as typed by the player; the port is required here.
pub fn parse(text: &str) -> Option<ServerAddr> {
    let (host, port) = text.trim().rsplit_once(':')?;
    let port = parse_port(port)?;
    valid_host(host).then(|| ServerAddr {
        host: host.to_ascii_lowercase(),
        port,
    })
}

/// A `darqline://host[:port][/]` link. Anything else in it (user, path, query, fragment) rejects the whole link: a
/// link is untrusted input from a browser or a chat.
pub fn parse_link(url: &Url) -> Option<ServerAddr> {
    let clean = url.scheme() == "darqline"
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(url.path(), "" | "/")
        && url.query().is_none()
        && url.fragment().is_none();
    if !clean {
        return None;
    }
    let host = url.host_str()?;
    let port = url.port().unwrap_or(DEFAULT_PORT);
    (port != 0 && valid_host(host)).then(|| ServerAddr {
        host: host.to_ascii_lowercase(),
        port,
    })
}

/// The longest server name a command takes, in characters: a server's own name is at most 64 bytes and the signed
/// list's at most 48 characters.
const MAX_NAME_CHARS: usize = 64;

/// A server address the page hands to a command: a host as `parse` takes it and a port other than 0. The page is not
/// trusted with what reaches the network or the saved settings.
pub fn check(host: &str, port: u16) -> Result<(), String> {
    if port != 0 && valid_host(host) {
        Ok(())
    } else {
        Err("not a server address".into())
    }
}

/// A server name the page hands to a command: at most `MAX_NAME_CHARS` characters, no control or format characters.
pub fn check_name(name: Option<&str>) -> Result<(), String> {
    match name {
        Some(n) if n.chars().count() > MAX_NAME_CHARS || !is_plain(n) => Err("not a server name".into()),
        _ => Ok(()),
    }
}

fn parse_port(text: &str) -> Option<u16> {
    if text.is_empty() || text.len() > 5 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|&p| p != 0)
}

/// A DNS name or an IPv4 address: ASCII letters, digits, `-` and `.`, no empty labels.
fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= MAX_HOST_LEN
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_takes_only_an_address_and_a_name_the_page_could_have_parsed() {
        assert!(check("play.darqline.com", 23277).is_ok());
        assert!(check("203.0.113.7", 7777).is_ok());
        for (host, port) in [
            ("play.darqline.com", 0),
            ("", 23277),
            ("host/path", 23277),
            ("user@host", 23277),
            ("[::1]", 23277),
            ("a..b", 23277),
            ("-bad.com", 23277),
        ] {
            assert!(check(host, port).is_err(), "{host}:{port}");
        }
        assert!(check(&"a".repeat(254), 1).is_err());
        assert!(check_name(None).is_ok());
        assert!(check_name(Some("Freeroam")).is_ok());
        assert!(check_name(Some(&"x".repeat(65))).is_err());
        assert!(
            check_name(Some(&"Ж".repeat(48))).is_ok(),
            "a list name of 48 Cyrillic letters"
        );
        assert!(
            check_name(Some(
                "line
break"
            ))
            .is_err()
        );
        for spoof in ["Official\u{202E}revreS", "Free\u{200B}roam", "\u{2066}Freeroam\u{2069}"] {
            assert!(check_name(Some(spoof)).is_err(), "{spoof:?}");
        }
    }

    fn addr(host: &str, port: u16) -> Option<ServerAddr> {
        Some(ServerAddr {
            host: host.into(),
            port,
        })
    }

    #[test]
    fn typed_address_needs_a_host_and_a_port() {
        assert_eq!(parse("play.darqline.com:23277"), addr("play.darqline.com", 23277));
        assert_eq!(parse(" 185.12.44.9:7790 "), addr("185.12.44.9", 7790));
        assert_eq!(parse("Play.Example.NET:1"), addr("play.example.net", 1));
        for bad in [
            "play.darqline.com",
            ":7777",
            "host:0",
            "host:65536",
            "host:+77",
            "host:",
            "a b:7777",
            "-x.com:1",
            "x..y:1",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn link_takes_only_host_and_port() {
        let link = |s: &str| parse_link(&Url::parse(s).expect("url"));
        assert_eq!(
            link("darqline://play.darqline.com:7790"),
            addr("play.darqline.com", 7790)
        );
        assert_eq!(link("darqline://play.darqline.com/"), addr("play.darqline.com", 23277));
        for bad in [
            "darqline://user@host:7777",
            "darqline://host:7777/join",
            "darqline://host:7777?nick=x",
            "darqline://host:7777#x",
            "darqline://host:0",
            "https://host:7777",
            "darqline:host",
        ] {
            assert_eq!(link(bad), None, "{bad}");
        }
    }
}
