//! The signed client manifest: which files make up one client version, their SHA-256, and which `SanAndreas.exe`
//! builds it supports. The launcher installs, checks and injects only what a manifest signed by a trusted key lists.
//! Format reference: `docs/client-manifest.md`. The server list, signed by the same key, is in `server_list`.

pub mod server_list;

use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The manifest format this code reads and writes; any other value is refused.
pub const FORMAT: u32 = 1;
/// Both live in the client version folder, next to the files they list.
pub const MANIFEST_FILE: &str = "client-manifest.json";
pub const SIGNATURE_FILE: &str = "client-manifest.json.minisig";

const MAX_PATH_BYTES: usize = 200;

/// The first field of a client manifest signature's trusted comment, before the version: `darqlinemp-client <version>`.
/// A manifest a channel offers adds `\tchannel:<name>\texpires:<unix seconds>`. The signature covers the comment, so a
/// server list's signature, one over another version, one for another channel or an expired one is not this manifest's.
pub const CLIENT_COMMENT: &str = "darqlinemp-client";

/// The trusted comment for the manifest of client `version`; `offer` names the channel that offers it and when that
/// offer expires (unix seconds).
pub fn client_comment(version: &str, offer: Option<(&str, u64)>) -> String {
    match offer {
        Some((channel, expires)) => format!("{CLIENT_COMMENT} {version}\tchannel:{channel}\texpires:{expires}"),
        None => format!("{CLIENT_COMMENT} {version}"),
    }
}

/// The value of the `name:` field among the tab-separated fields of a trusted comment.
pub fn comment_field<'a>(comment: &'a str, name: &str) -> Option<&'a str> {
    comment
        .split('\t')
        .find_map(|field| field.strip_prefix(name)?.strip_prefix(':'))
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    /// The client's SemVer.
    pub version: String,
    /// The wire revision the client speaks (`PROTOCOL_VERSION`).
    pub protocol: u16,
    /// The library loaded into the game process; one of `files`.
    pub entry: String,
    pub license: Document,
    pub privacy: Document,
    pub game_builds: Vec<GameBuild>,
    /// Base URLs the files are downloaded from, tried in order; a file's URL is the base plus its `sha256`. Mirrors
    /// need no trust: every file is checked against its hash. Absent means none.
    #[serde(default)]
    pub sources: Vec<String>,
    pub files: Vec<FileEntry>,
}

/// A legal text shipped with the client; `file` is one of `files`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub version: String,
    pub file: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GameBuild {
    /// What the player is told, e.g. `1.112`.
    pub name: String,
    /// SHA-256 of `SanAndreas.exe`, lowercase hex.
    pub sha256: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    /// Relative, `/`-separated, inside the version folder (see `check_path`).
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug)]
pub enum Error {
    /// No trusted key made this signature, or the bytes were changed after signing.
    Signature(String),
    Json(serde_json::Error),
    Invalid(String),
    Io(io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Signature(e) => write!(f, "signature: {e}"),
            Error::Json(e) => write!(f, "manifest: {e}"),
            Error::Invalid(e) => write!(f, "manifest: {e}"),
            Error::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

fn invalid(what: impl Into<String>) -> Error {
    Error::Invalid(what.into())
}

/// Checks the minisign signature over the exact manifest bytes against `trusted_keys` (minisign public keys in base64),
/// then parses and validates the manifest, and requires the signature's trusted comment to name it as the manifest of
/// its version (`CLIENT_COMMENT`). Nothing in the manifest is looked at before the signature passes.
pub fn verify(manifest: &[u8], signature: &str, trusted_keys: &[&str]) -> Result<Manifest, Error> {
    verify_signed(manifest, signature, trusted_keys).map(|(parsed, _)| parsed)
}

/// `verify` for the manifest a channel offers: its signature must also name `channel` and an expiry after `now` (unix
/// seconds), so an old signed manifest can't be offered forever or by another channel. Gives that expiry too: an offer
/// installed later is checked against it again.
pub fn verify_offer(
    manifest: &[u8],
    signature: &str,
    trusted_keys: &[&str],
    channel: &str,
    now: u64,
) -> Result<(Manifest, u64), Error> {
    let (parsed, comment) = verify_signed(manifest, signature, trusted_keys)?;
    if comment_field(&comment, "channel") != Some(channel) {
        return Err(invalid(format!("not signed for the {channel} channel")));
    }
    match comment_field(&comment, "expires").and_then(|e| e.parse::<u64>().ok()) {
        Some(expires) if now < expires => Ok((parsed, expires)),
        Some(_) => Err(invalid("the channel's manifest has expired")),
        None => Err(invalid("the channel's manifest names no expiry")),
    }
}

/// The verified manifest and the trusted comment of its signature.
fn verify_signed(manifest: &[u8], signature: &str, trusted_keys: &[&str]) -> Result<(Manifest, String), Error> {
    let comment = check_signature(manifest, signature, trusted_keys)?
        .trusted_comment()
        .to_string();
    let parsed: Manifest = serde_json::from_slice(manifest).map_err(Error::Json)?;
    parsed.validate()?;
    if comment.split('\t').next() != Some(format!("{CLIENT_COMMENT} {}", parsed.version).as_str()) {
        return Err(Error::Signature(
            "not signed as the manifest of this client version".into(),
        ));
    }
    Ok((parsed, comment))
}

/// The decoded signature once one of `trusted_keys` made it over exactly `data` (trusted comment included).
fn check_signature(data: &[u8], signature: &str, trusted_keys: &[&str]) -> Result<minisign_verify::Signature, Error> {
    let signature = minisign_verify::Signature::decode(signature).map_err(|e| Error::Signature(e.to_string()))?;
    let mut last = String::from("no trusted key");
    let signed = trusted_keys.iter().any(|key| {
        match minisign_verify::PublicKey::from_base64(key).and_then(|pk| pk.verify(data, &signature, false)) {
            Ok(()) => true,
            Err(e) => {
                last = e.to_string();
                false
            }
        }
    });
    if signed {
        Ok(signature)
    } else {
        Err(Error::Signature(last))
    }
}

/// Reads and verifies the manifest of the version folder `dir`.
pub fn read(dir: &Path, trusted_keys: &[&str]) -> Result<Manifest, Error> {
    let manifest = fs::read(dir.join(MANIFEST_FILE))?;
    let signature = fs::read_to_string(dir.join(SIGNATURE_FILE))?;
    verify(&manifest, &signature, trusted_keys)
}

impl Manifest {
    pub fn semver(&self) -> semver::Version {
        semver::Version::parse(&self.version).expect("validated")
    }

    /// The build named by the hash of a `SanAndreas.exe`, if this client supports it.
    pub fn game_build(&self, sha256: &str) -> Option<&GameBuild> {
        self.game_builds.iter().find(|b| b.sha256 == sha256)
    }

    pub fn validate(&self) -> Result<(), Error> {
        if self.format != FORMAT {
            return Err(invalid(format!("format {} is not {FORMAT}", self.format)));
        }
        semver::Version::parse(&self.version).map_err(|e| invalid(format!("version {:?}: {e}", self.version)))?;
        if self.game_builds.is_empty() {
            return Err(invalid("no supported game builds"));
        }
        for build in &self.game_builds {
            check_hex(&build.sha256).map_err(|e| invalid(format!("game build {:?}: {e}", build.name)))?;
        }
        for source in &self.sources {
            let web = source.starts_with("https://") || source.starts_with("http://");
            if !web || !source.ends_with('/') || source.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(invalid(format!(
                    "source {source:?} must be an http(s) URL ending with `/`"
                )));
            }
        }
        let mut seen = HashSet::new();
        for file in &self.files {
            check_path(&file.path).map_err(|e| invalid(format!("path {:?}: {e}", file.path)))?;
            check_hex(&file.sha256).map_err(|e| invalid(format!("{}: {e}", file.path)))?;
            // Windows paths compare without case: two entries must never name one file.
            if !seen.insert(file.path.to_lowercase()) {
                return Err(invalid(format!("{} is listed twice", file.path)));
            }
        }
        for (what, path) in [
            ("entry", &self.entry),
            ("license", &self.license.file),
            ("privacy", &self.privacy.file),
        ] {
            if !self.files.iter().any(|f| &f.path == path) {
                return Err(invalid(format!("{what} {path:?} is not among the files")));
            }
        }
        Ok(())
    }
}

/// A manifest path: relative, `/`-separated, no `.`/`..`, no drive or stream (`:`), no characters Windows rejects or
/// rewrites (trailing dots and spaces), no device names. So `dir.join(path)` always stays inside `dir`.
pub fn check_path(path: &str) -> Result<(), String> {
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        return Err("empty or too long".into());
    }
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err("empty, `.` or `..` component".into());
        }
        if part
            .chars()
            .any(|c| c < ' ' || c == '\u{7f}' || "<>:\"\\|?*".contains(c))
        {
            return Err("forbidden character".into());
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return Err("component ends with a dot or a space".into());
        }
        let stem = part.split('.').next().unwrap_or(part).trim_end().to_ascii_uppercase();
        let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.len() == 4
                && stem.as_bytes()[3].is_ascii_digit());
        if device {
            return Err("device name".into());
        }
    }
    Ok(())
}

fn check_hex(sha256: &str) -> Result<(), String> {
    let ok = sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if ok {
        Ok(())
    } else {
        Err("SHA-256 must be 64 lowercase hex digits".into())
    }
}

/// SHA-256 of a file in lowercase hex.
pub fn hash_file(path: &Path) -> io::Result<String> {
    hash_reader(&mut File::open(path)?)
}

/// SHA-256 of everything `file` reads, in lowercase hex.
pub fn hash_reader(file: &mut impl Read) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

/// SHA-256 of bytes in lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// What a full check of a version folder found; the folder may be used only when `is_clean`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FolderReport {
    /// Listed files that are absent or differ in size or SHA-256.
    pub damaged: Vec<String>,
    /// Unlisted files that Windows could load or run (a planted DLL next to the client is loaded by it).
    pub extra_executables: Vec<String>,
    /// Symbolic links, junctions and other reparse points: a listed path must not lead out of the folder.
    pub links: Vec<String>,
}

impl FolderReport {
    pub fn is_clean(&self) -> bool {
        self.damaged.is_empty() && self.extra_executables.is_empty() && self.links.is_empty()
    }
}

/// The regular files under a folder and the links in it, as `/`-separated relative paths.
#[derive(Debug, Default)]
pub struct Scan {
    pub files: Vec<String>,
    /// Symbolic links, junctions and other reparse points; never followed. The folder itself, when it is one, is `.`.
    pub links: Vec<String>,
}

pub fn scan(dir: &Path) -> io::Result<Scan> {
    let mut scan = Scan::default();
    if is_link(&fs::symlink_metadata(dir)?) {
        scan.links.push(".".into());
        return Ok(scan);
    }
    walk(dir, dir, &mut scan.files, &mut scan.links)?;
    scan.files.sort();
    scan.links.sort();
    Ok(scan)
}

/// Hashes every listed file and walks the folder for unlisted executables and links.
pub fn check_folder(dir: &Path, manifest: &Manifest) -> io::Result<FolderReport> {
    let listed: HashSet<String> = manifest.files.iter().map(|f| f.path.to_lowercase()).collect();
    let Scan { files: found, links } = scan(dir)?;
    let leads_elsewhere = links.iter().any(|l| l == ".");
    let mut report = FolderReport {
        links,
        ..FolderReport::default()
    };
    // Nothing is read through a folder that is a link.
    if leads_elsewhere {
        return Ok(report);
    }
    for rel in found {
        if !listed.contains(&rel.to_lowercase()) && is_executable(&dir.join(&rel))? {
            report.extra_executables.push(rel);
        }
    }
    for file in &manifest.files {
        let path = dir.join(&file.path);
        let intact = match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && meta.len() == file.size && !is_link(&meta) => {
                hash_file(&path)? == file.sha256
            }
            Ok(_) => false,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        if !intact {
            report.damaged.push(file.path.clone());
        }
    }
    Ok(report)
}

/// Collects the `/`-separated relative paths of regular files under `dir`; links are reported, never followed.
fn walk(root: &Path, dir: &Path, files: &mut Vec<String>, links: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        let rel = relative(root, &path);
        if is_link(&meta) {
            links.push(rel);
        } else if meta.is_dir() {
            walk(root, &path, files, links)?;
        } else {
            files.push(rel);
        }
    }
    Ok(())
}

fn relative(root: &Path, path: &Path) -> String {
    let rel: PathBuf = path.strip_prefix(root).unwrap_or(path).to_path_buf();
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// A symbolic link, junction or other reparse point, by the metadata of the path itself (`fs::symlink_metadata`).
pub fn is_link(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink() || is_reparse_point(meta)
}

#[cfg(windows)]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_meta: &fs::Metadata) -> bool {
    false
}

/// By extension or by a PE header, whatever the name says.
fn is_executable(path: &Path) -> io::Result<bool> {
    const EXTENSIONS: &[&str] = &[
        "exe", "dll", "sys", "com", "scr", "cpl", "ocx", "drv", "efi", "bat", "cmd", "ps1", "vbs", "msi",
    ];
    let by_name = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|e| EXTENSIONS.contains(&e.as_str()));
    if by_name {
        return Ok(true);
    }
    let mut head = [0u8; 2];
    let mut file = File::open(path)?;
    Ok(file.read(&mut head)? == 2 && &head == b"MZ")
}

#[cfg(test)]
mod tests;
