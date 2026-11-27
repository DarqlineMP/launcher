//! Server passwords: the rule a server applies to one (the server's protocol spec, §Handshake) and the ones the player
//! chose to remember. A remembered password is encrypted for the current Windows user (DPAPI) and kept by the server's
//! identity key in `passwords.json` in the data folder; it is saved only once it got the player in.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::dpapi;
use crate::identity::{self, Key};

/// The longest server password, bytes of UTF-8.
pub const MAX_BYTES: usize = 64;
// Ties a blob to this use: another program of the same user that calls DPAPI without it can't open one.
const ENTROPY: &[u8] = b"DarqlineMP server password";

/// Whether a server could take `password`: 1..=64 bytes of text without control characters.
pub fn valid(password: &str) -> bool {
    !password.is_empty() && password.len() <= MAX_BYTES && !password.chars().any(char::is_control)
}

/// A server password the launcher holds for one join: its whole buffer is zeroed on drop, Debug shows nothing. Moved,
/// not copied; a clone is zeroed the same way.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: String) -> Secret {
        Secret(text)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut std::mem::take(&mut self.0).into_bytes());
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

#[cfg(test)]
impl From<&str> for Secret {
    fn from(text: &str) -> Secret {
        Secret(text.to_owned())
    }
}

/// Bytes that may hold a password (a `Connect` frame), wiped on drop: also when the task holding them is aborted at an
/// `.await`.
pub struct Wiped(pub Vec<u8>);

impl Drop for Wiped {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Zeroes all of `bytes`, spare capacity included, and empties it. Volatile writes: the compiler may not drop them as
/// dead stores.
pub fn wipe(bytes: &mut Vec<u8>) {
    bytes.clear();
    for slot in bytes.spare_capacity_mut() {
        // SAFETY: `slot` is a byte of the vector's own allocation.
        unsafe { std::ptr::write_volatile(slot.as_mut_ptr(), 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

#[derive(Serialize, Deserialize, Default)]
struct File {
    /// Server key (hex) -> DPAPI blob (hex).
    passwords: BTreeMap<String, String>,
}

/// The remembered passwords. A file that can't be read is treated as empty: a password is a convenience, and the next
/// one remembered replaces the file.
pub struct Store {
    path: PathBuf,
    entries: BTreeMap<String, String>,
}

impl Store {
    pub fn load(path: &Path) -> Store {
        let entries = fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<File>(&bytes).ok())
            .map(|f| f.passwords)
            .unwrap_or_default();
        Store {
            path: path.to_path_buf(),
            entries,
        }
    }

    /// Whether a password is remembered for the server with `key`.
    pub fn has(&self, key: &Key) -> bool {
        self.entries.contains_key(&identity::to_hex(key))
    }

    /// The remembered password, None when there is none or it can't be decrypted (another Windows user, a broken blob).
    pub fn get(&self, key: &Key) -> Option<Secret> {
        let blob = identity::from_hex_bytes(self.entries.get(&identity::to_hex(key))?)?;
        match String::from_utf8(dpapi::unprotect(&blob, ENTROPY)?) {
            Ok(text) => Some(Secret::new(text)).filter(|p| valid(p.as_str())),
            Err(e) => {
                wipe(&mut e.into_bytes());
                None
            }
        }
    }

    pub fn remember(&mut self, key: &Key, password: &str) -> Result<(), String> {
        let blob = dpapi::protect(password.as_bytes(), ENTROPY).ok_or("Windows couldn't encrypt the password")?;
        let mut entries = self.entries.clone();
        entries.insert(identity::to_hex(key), identity::to_hex(&blob));
        self.save(entries)
    }

    /// Gives the server's new key `to` the password remembered for its old key `from`, after a rotation the player
    /// accepted. A key that has its own keeps it.
    pub fn carry_over(&mut self, from: &Key, to: &Key) -> Result<(), String> {
        let (from, to) = (identity::to_hex(from), identity::to_hex(to));
        match self.entries.get(&from) {
            Some(blob) if !self.entries.contains_key(&to) => {
                let mut entries = self.entries.clone();
                entries.insert(to, blob.clone());
                self.save(entries)
            }
            _ => Ok(()),
        }
    }

    pub fn forget(&mut self, key: &Key) -> Result<(), String> {
        let mut entries = self.entries.clone();
        if entries.remove(&identity::to_hex(key)).is_none() {
            return Ok(());
        }
        self.save(entries)
    }

    fn save(&mut self, entries: BTreeMap<String, String>) -> Result<(), String> {
        let file = File { passwords: entries };
        write_atomic(
            &self.path,
            &serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("couldn't save {}: {e}", self.path.display()))?;
        self.entries = file.passwords;
        Ok(())
    }
}

/// Writes `bytes` to `path` through a temporary file, so a crash leaves the old file or the new one.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    let tmp = path.with_file_name(name);
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rule_matches_the_server() {
        assert!(valid("пароль с пробелом"));
        assert!(valid(&"x".repeat(MAX_BYTES)));
        assert!(!valid(""));
        assert!(!valid(&"x".repeat(MAX_BYTES + 1)));
        assert!(!valid("tab\there"));
    }

    #[test]
    fn a_remembered_password_is_encrypted_and_comes_back() {
        let dir = std::env::temp_dir().join(format!("dlmp-passwords-{}", std::process::id()));
        let path = dir.join("passwords.json");
        let key = [7u8; 32];
        let mut store = Store::load(&path);
        assert!(!store.has(&key) && store.get(&key).is_none());
        store.remember(&key, "пароль").expect("saved");
        let text = fs::read_to_string(&path).expect("file");
        assert!(!text.contains("пароль") && !text.contains(&identity::to_hex(b"\xD0\xBF")));
        let again = Store::load(&path);
        assert_eq!(again.get(&key).as_ref().map(Secret::as_str), Some("пароль"));
        assert!(again.get(&[8u8; 32]).is_none());
        let mut again = again;
        again.forget(&key).expect("forgotten");
        assert!(!Store::load(&path).has(&key));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_rotated_key_keeps_the_remembered_password() {
        let dir = std::env::temp_dir().join(format!("dlmp-passwords-rotation-{}", std::process::id()));
        let path = dir.join("passwords.json");
        let (old, new) = ([1u8; 32], [2u8; 32]);
        let mut store = Store::load(&path);
        store.remember(&old, "secret pass").expect("saved");
        store.carry_over(&old, &new).expect("carried");
        assert_eq!(
            Store::load(&path).get(&new).as_ref().map(Secret::as_str),
            Some("secret pass")
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_wipe_zeroes_the_spare_capacity_too() {
        let mut bytes = Vec::with_capacity(16);
        bytes.extend_from_slice(b"secret");
        let at = bytes.as_ptr();
        wipe(&mut bytes);
        assert!(bytes.is_empty() && bytes.as_ptr() == at, "the same allocation, emptied");
        assert!(
            bytes.spare_capacity_mut()[..6]
                .iter()
                .all(|b| unsafe { b.assume_init() } == 0)
        );
        assert_eq!(format!("{:?}", Secret::from("пароль")), "Secret(..)");
    }

    #[test]
    fn an_unreadable_file_is_empty() {
        let dir = std::env::temp_dir().join(format!("dlmp-passwords-bad-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("passwords.json");
        fs::write(&path, b"not json").expect("write");
        assert!(!Store::load(&path).has(&[1; 32]));
        fs::remove_dir_all(&dir).ok();
    }
}
