//! Installed client versions: `client\<version>\` folders in the data folder, each with a manifest signed by a
//! trusted key. Layout and rules: docs/client-manifest.md.

use std::fs;
use std::path::{Path, PathBuf};

use darqlinemp_manifest::Manifest;

/// The project's minisign public keys, which sign the code: client manifests and the launcher's installer. The secret
/// key is kept offline. A Debug launcher also trusts the development key.
const PROJECT_KEYS: &[&str] = &[
    // Key id A4BBCAD31DBCA46A.
    "RWRqpLwd08q7pLgX9ahLFW6lhFohMXCfzLAgo23LJ75qTaforf2W1U6b",
];

/// The server list's own minisign public keys. The list is signed again far more often than the code, so its key sits
/// where it is signed, and it signs nothing else: a manifest signed with it is refused.
const LIST_KEYS: &[&str] = &[
    // Key id 34E0D43DA72F8623.
    "RWQjhi+nPdTgNB9tbkhA+Xi5kFNSqOciWsK0opbBFXZCaWCq0PEm+ut7",
];

pub struct Installed {
    pub dir: PathBuf,
    pub manifest: Manifest,
}

/// Keys a manifest may be signed with. A Debug build adds the development key from `dev\manifest-dev.pub`, which lives
/// outside the source tree; a Release build never reads it.
pub fn trusted_keys(data_dir: &Path) -> Vec<String> {
    PROJECT_KEYS
        .iter()
        .map(|k| k.to_string())
        .chain(dev_key(data_dir))
        .collect()
}

/// Keys the server list may be signed with: the list keys alone, so a list signed with the code key is refused. A Debug
/// build adds the development key.
pub fn list_keys(data_dir: &Path) -> Vec<String> {
    LIST_KEYS
        .iter()
        .map(|k| k.to_string())
        .chain(dev_key(data_dir))
        .collect()
}

#[cfg(debug_assertions)]
fn dev_key(data_dir: &Path) -> Option<String> {
    fs::read_to_string(data_dir.join("dev").join("manifest-dev.pub"))
        .ok()
        .map(|k| k.trim().to_string())
}

#[cfg(not(debug_assertions))]
fn dev_key(_: &Path) -> Option<String> {
    None
}

/// The newest version whose manifest verifies. A folder named differently from its manifest's version is skipped,
/// so a signed old version cannot pose as a newer one.
pub fn newest(install_dir: &Path, keys: &[String]) -> Result<Installed, String> {
    let entries = fs::read_dir(install_dir.join("client")).map_err(|_| "no client is installed".to_string())?;
    let mut best: Option<Installed> = None;
    let mut last_error = String::from("no client is installed");
    for entry in entries.flatten() {
        let dir = entry.path();
        match candidate(&dir, keys) {
            Some(Ok(manifest)) => {
                if best.as_ref().is_none_or(|b| manifest.semver() > b.manifest.semver()) {
                    best = Some(Installed { dir, manifest });
                }
            }
            Some(Err(e)) => last_error = e,
            None => {}
        }
    }
    best.ok_or(last_error)
}

/// Whether [`newest`] may pick the client in `dir`.
pub fn loadable(dir: &Path, keys: &[String]) -> bool {
    matches!(candidate(dir, keys), Some(Ok(_)))
}

/// The manifest of the version in `dir`, which must verify and name the folder's version; None for what is no version
/// folder at all: a file, a link (nothing is loaded through one), or a version still downloading or being replaced.
fn candidate(dir: &Path, keys: &[String]) -> Option<Result<Manifest, String>> {
    let meta = fs::symlink_metadata(dir).ok()?;
    if !meta.is_dir() || darqlinemp_manifest::is_link(&meta) {
        return None;
    }
    let name = dir.file_name()?.to_string_lossy().into_owned();
    if name.ends_with(".partial") || name.ends_with(".old") {
        return None;
    }
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    Some(match darqlinemp_manifest::read(dir, &keys) {
        Ok(manifest) if manifest.version == name => Ok(manifest),
        Ok(manifest) => Err(format!("{name}: holds client {}", manifest.version)),
        Err(e) => Err(format!("{name}: {e}")),
    })
}

impl Installed {
    /// A legal text of this version, only if it is the signed one: the player agrees to exactly what was signed.
    pub fn document(&self, file: &str) -> Result<String, String> {
        let entry = self
            .manifest
            .files
            .iter()
            .find(|f| f.path == file)
            .ok_or(format!("{file} is not listed"))?;
        let bytes = fs::read(self.dir.join(file)).map_err(|e| format!("{file}: {e}"))?;
        if darqlinemp_manifest::sha256_hex(&bytes) != entry.sha256 {
            return Err(format!("{file} doesn't match the manifest"));
        }
        String::from_utf8(bytes).map_err(|_| format!("{file} is not UTF-8"))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn project_and_list_keys_parse() {
        for key in super::PROJECT_KEYS.iter().chain(super::LIST_KEYS) {
            assert!(minisign_verify::PublicKey::from_base64(key).is_ok(), "{key}");
        }
    }

    /// A list key signs no manifest, and the project key signs no list.
    #[test]
    fn a_list_key_is_trusted_for_the_list_alone() {
        let dir = std::env::temp_dir().join("darqlinemp-no-dev-key");
        let code = super::trusted_keys(&dir);
        let list = super::list_keys(&dir);
        for key in super::LIST_KEYS {
            assert!(!code.iter().any(|k| k == key), "{key} signs manifests");
            assert!(list.iter().any(|k| k == key), "{key} does not sign the list");
        }
        for key in super::PROJECT_KEYS {
            assert!(!list.iter().any(|k| k == key), "{key} signs the list");
        }
    }

    /// The updater checks the launcher's own updates with the same project key.
    #[test]
    fn updater_trusts_the_project_key() {
        use base64::Engine;
        let config: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).expect("config");
        let encoded = config["plugins"]["updater"]["pubkey"].as_str().expect("pubkey");
        let text = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .expect("base64");
        let text = String::from_utf8(text).expect("utf-8");
        assert_eq!(text.lines().nth(1), Some(super::PROJECT_KEYS[0]));
        assert_eq!(config["plugins"]["updater"]["requireSignedVersion"], true);
    }
}
