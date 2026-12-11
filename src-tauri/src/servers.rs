//! The servers the launcher lists: the built-in ones (the official server, and in a Debug build a local one) and those
//! of the signed server list.

use serde::Serialize;

use crate::identity::{self, Key};
use crate::{Launcher, lock};

/// The official server's identity key (hex), as its log prints it at start. The placeholder of zeros is no key (a Debug
/// build then treats the official server as new); tools/release.py refuses a release with it.
const OFFICIAL_KEY: &str = "e9a69592b5211e6f99b4bfac0d8701d3e0da8f1a1577a986a82e7ed1d3f726a6";

/// Where a listed server's key comes from.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum KeySource {
    /// Built into this launcher: the server list can't replace it.
    Builtin,
    /// The signed server list.
    List,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ListedServer {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub official: bool,
    pub language: String,
    /// None for a server remembered on first join.
    pub key_source: Option<KeySource>,
    #[serde(skip)]
    pub key: Option<Key>,
}

pub fn builtin() -> Vec<ListedServer> {
    let mut servers = vec![ListedServer {
        name: "DarqlineMP".into(),
        host: "play.darqline.com".into(),
        port: 23277,
        official: true,
        language: String::new(),
        key_source: None,
        key: identity::from_hex(OFFICIAL_KEY),
    }];
    if cfg!(debug_assertions) {
        servers.push(ListedServer {
            name: "Local server".into(),
            host: "127.0.0.1".into(),
            port: 23277,
            official: false,
            language: String::new(),
            key_source: None,
            key: None,
        });
    }
    for s in &mut servers {
        s.key_source = s.key.map(|_| KeySource::Builtin);
    }
    servers
}

/// The built-in servers merged with the list's: a built-in server keeps its key, the list gives its name and language.
/// An entry whose key is no usable Ed25519 key is left out. A list that has expired at `now` (Unix seconds) only names
/// its servers: their keys are vouched for by nothing but what this computer remembers.
pub fn merge(
    builtin: Vec<ListedServer>,
    list: Option<&darqlinemp_manifest::server_list::ServerList>,
    now: u64,
) -> Vec<ListedServer> {
    let mut out: Vec<ListedServer> = Vec::new();
    let mut rest = builtin;
    let current = list.is_some_and(|l| l.is_current(now));
    for entry in list.map_or(&[][..], |l| &l.servers[..]) {
        let Some(key) = identity::from_hex(&entry.key) else {
            continue;
        };
        let key = current.then_some(key);
        let address = identity::address_key(&entry.host, entry.port);
        let from_list = ListedServer {
            name: entry.name.clone(),
            host: entry.host.clone(),
            port: entry.port,
            official: entry.official,
            language: entry.language.clone(),
            key_source: key.map(|_| KeySource::List),
            key,
        };
        match rest
            .iter()
            .position(|b| identity::address_key(&b.host, b.port) == address)
        {
            Some(i) => {
                let b = rest.remove(i);
                out.push(ListedServer {
                    official: b.official || from_list.official,
                    key_source: b.key_source.or(from_list.key_source),
                    key: b.key.or(from_list.key),
                    ..from_list
                });
            }
            None => out.push(from_list),
        }
    }
    // Built-in servers the list doesn't name: the official one first, so it leads even without a list.
    let official: Vec<_> = rest.iter().filter(|s| s.official).cloned().collect();
    rest.retain(|s| !s.official);
    official.into_iter().rev().for_each(|s| out.insert(0, s));
    out.extend(rest);
    out
}

pub fn all(launcher: &Launcher) -> Vec<ListedServer> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    merge(builtin(), lock(&launcher.list).list.as_ref(), now)
}

pub fn find(launcher: &Launcher, host: &str, port: u16) -> Option<ListedServer> {
    let address = identity::address_key(host, port);
    all(launcher)
        .into_iter()
        .find(|s| identity::address_key(&s.host, s.port) == address)
}

/// The listed server at `port` with the identity `key`: the one a client that joined with that key is on, whatever
/// address its host resolved to.
pub fn find_by_key(launcher: &Launcher, key: &Key, port: u16) -> Option<ListedServer> {
    all(launcher)
        .into_iter()
        .find(|s| s.port == port && s.key.as_ref() == Some(key))
}

/// The key the server at `host:port` must present by the built-in list or the server list, if either names it.
pub fn listed_key(launcher: &Launcher, host: &str, port: u16) -> Option<Key> {
    find(launcher, host, port).and_then(|s| s.key)
}

/// The listed servers that have a key.
pub fn listed_entries(launcher: &Launcher) -> Vec<identity::ListedEntry> {
    all(launcher)
        .into_iter()
        .filter_map(|s| {
            s.key.map(|key| identity::ListedEntry {
                host: s.host,
                port: s.port,
                key,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use darqlinemp_manifest::server_list::{LIST_FORMAT, ListEntry, ServerList};

    use super::*;

    const KEY_A: &str = "f035c826b3016634e3cf2a95c478cc1c924241df1a1d534223ab6edf603ae49a";
    const KEY_B: &str = "2c7a6c992266947398ec229107e66a95f00303fb167824abab9325e8b6c65ddf";
    const NOW: u64 = 1_800_000_000;

    fn entry(name: &str, host: &str, key: &str) -> ListEntry {
        ListEntry {
            name: name.into(),
            host: host.into(),
            port: 23277,
            key: key.into(),
            language: "English".into(),
            official: false,
        }
    }

    fn list(servers: Vec<ListEntry>) -> ServerList {
        ServerList {
            format: LIST_FORMAT,
            serial: 1,
            expires: NOW + 1,
            servers,
        }
    }

    fn official(key: Option<Key>) -> ListedServer {
        ListedServer {
            name: "DarqlineMP".into(),
            host: "play.darqline.com".into(),
            port: 23277,
            official: true,
            language: String::new(),
            key_source: key.map(|_| KeySource::Builtin),
            key,
        }
    }

    #[test]
    fn without_a_list_the_built_in_servers_stay() {
        let merged = merge(vec![official(identity::from_hex(KEY_A))], None, NOW);
        assert_eq!(merged, vec![official(identity::from_hex(KEY_A))]);
    }

    #[test]
    fn the_list_names_a_built_in_server_but_never_replaces_its_key() {
        let mut named = entry("DarqlineMP Showcase", "play.darqline.com", KEY_B);
        named.language = "English, Russian".into();
        let merged = merge(
            vec![official(identity::from_hex(KEY_A))],
            Some(&list(vec![entry("Race", "race.example.com", KEY_B), named])),
            NOW,
        );
        assert_eq!(merged[0].name, "Race");
        assert_eq!(merged[1].name, "DarqlineMP Showcase");
        assert_eq!(merged[1].language, "English, Russian");
        assert_eq!(merged[1].key, identity::from_hex(KEY_A), "the built-in key stays");
        assert_eq!(merged[1].key_source, Some(KeySource::Builtin));
        assert!(merged[1].official);
        assert_eq!(merged[0].key_source, Some(KeySource::List));
    }

    #[test]
    fn a_built_in_server_without_a_key_takes_the_list_s() {
        let merged = merge(
            vec![official(None)],
            Some(&list(vec![entry("DarqlineMP", "play.darqline.com", KEY_B)])),
            NOW,
        );
        assert_eq!(merged[0].key, identity::from_hex(KEY_B));
        assert_eq!(merged[0].key_source, Some(KeySource::List));
    }

    #[test]
    fn unusable_keys_are_left_out_and_the_official_server_leads_without_its_entry() {
        let merged = merge(
            vec![official(identity::from_hex(KEY_A))],
            Some(&list(vec![entry("Weak", "weak.example.com", &"0".repeat(64))])),
            NOW,
        );
        assert_eq!(merged, vec![official(identity::from_hex(KEY_A))]);
    }

    #[test]
    fn an_expired_list_names_its_servers_but_vouches_for_no_key() {
        let l = list(vec![entry("Race", "race.example.com", KEY_B)]);
        let merged = merge(vec![official(identity::from_hex(KEY_A))], Some(&l), l.expires);
        assert_eq!(merged[1].name, "Race");
        assert_eq!((merged[1].key, merged[1].key_source), (None, None));
        assert_eq!(
            merged[0].key,
            identity::from_hex(KEY_A),
            "a built-in key doesn't expire"
        );
    }

    #[test]
    fn the_official_key_is_a_placeholder_or_a_usable_key() {
        let key = identity::from_hex(OFFICIAL_KEY);
        assert!(key.is_some() || OFFICIAL_KEY.bytes().all(|b| b == b'0'));
    }
}
