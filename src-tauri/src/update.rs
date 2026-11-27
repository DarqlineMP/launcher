//! Client updates: the newest signed client version of the launcher's channel is downloaded file by file into
//! `client\<version>.partial\` and becomes `client\<version>\` only when every file matches its manifest. Layout and
//! rules: docs/client-manifest.md §Updates.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use darqlinemp_manifest::{self as manifest, FileEntry, MANIFEST_FILE, Manifest, SIGNATURE_FILE};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::AsyncWriteExt;

use crate::client::{self, Installed};
use crate::{Launcher, lock, win};

/// The release channel this launcher follows; set when the launcher is built.
pub const CHANNEL: &str = match option_env!("DARQLINEMP_CHANNEL") {
    Some(c) => c,
    None => "test",
};
pub const UPDATES_URL: &str = "https://updates.darqline.com/";
/// The oldest client version this launcher installs: a channel that offers an older one, signed long ago, is refused.
/// Raised when a released client must not be installed any more; `tools/release.py` checks a release against it.
pub const MIN_CLIENT_VERSION: &str = "0.1.0-alpha.13";
const PARTIAL: &str = ".partial";
/// Other names a version is staged under when `<version>.partial` is taken by a folder that is not the launcher's.
const STAGING_ALTERNATIVES: u32 = 8;
const OLD: &str = ".old";
/// A file in a folder the launcher created: the uninstaller removes `client\` whole only with it inside, so a folder of
/// that name that belongs to another program stays (windows/hooks.nsh). Every version folder the launcher makes holds
/// one too, and only such folders are ever removed.
pub const MARKER: &str = ".darqlinemp";
const MAX_MANIFEST: u64 = 1 << 20;
const MAX_SIGNATURE: u64 = 4096;
/// reqwest's default; a GitHub release asset takes one hop to its storage host.
const MAX_REDIRECTS: usize = 10;

/// What the Updates screen shows. One state at a time.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum State {
    /// Not checked since the launcher started.
    Idle,
    Checking,
    /// Unix milliseconds of the check.
    UpToDate {
        checked_at: u64,
    },
    /// `documents`: the license and the privacy notice of this version are downloaded and can be shown.
    Downloading {
        version: String,
        done: u64,
        total: u64,
        documents: bool,
    },
    /// Downloaded and checked; installed once the player agrees to its license.
    License {
        version: String,
        license: String,
    },
    Installing {
        version: String,
    },
    Failed {
        version: Option<String>,
        error: Error,
    },
    /// The player declined this version's license; the installed client keeps working.
    Declined {
        version: String,
        license: String,
    },
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum Error {
    /// No answer from the update service or any source.
    Network(String),
    /// The manifest isn't signed by a trusted key.
    Signature(String),
    /// A downloaded file didn't match the manifest from any source.
    File(String),
    Disk(String),
    /// Windows doesn't let the launcher write to its install folder, which holds the client: the folder.
    Access(String),
    /// SA DE is running from the version to repair.
    GameRunning,
}

/// Which installed version is in use: a launch keeps its version until its game ends, a repair until it is done. One
/// lock decides both, so a repair never replaces the folder a game is loaded from and a launch never takes one being
/// replaced. Taken after the session lock, never before it (session::claim_for_repair).
#[derive(Default)]
struct Usage {
    /// The version the launch under way, or its game, uses.
    game: Option<String>,
    repair: Option<String>,
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Disk(e.to_string())
    }
}

/// A refused write into the install folder names the folder: the player chose it and can install elsewhere.
fn folder_error(install_dir: &Path, e: io::Error) -> Error {
    match e.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            Error::Access(install_dir.display().to_string())
        }
        _ => Error::Disk(e.to_string()),
    }
}

/// A verified manifest and the exact bytes it was verified from.
#[derive(Clone)]
pub struct Offer {
    pub manifest: Manifest,
    bytes: Vec<u8>,
    signature: String,
    /// Until when a channel offers it (unix seconds); None for the installed version a repair downloads again.
    expires: Option<u64>,
}

/// A version that is downloaded, or being downloaded, next to the installed one.
#[derive(Clone)]
pub struct Staged {
    pub dir: PathBuf,
    pub manifest: Manifest,
    /// Every file is in place and matches.
    pub complete: bool,
    /// The offer's expiry, checked again before the install: a version that waited for the license past it is not
    /// installed. None for a repair.
    pub expires: Option<u64>,
}

impl Staged {
    pub fn as_installed(&self) -> Installed {
        Installed {
            dir: self.dir.clone(),
            manifest: self.manifest.clone(),
        }
    }
}

pub struct Updates {
    state: Mutex<State>,
    staged: Mutex<Option<Staged>>,
    /// Held by the one check, download, install, repair or removal of old versions in progress.
    busy: tokio::sync::Mutex<()>,
    usage: Mutex<Usage>,
}

impl Updates {
    pub fn new() -> Self {
        Updates {
            state: Mutex::new(State::Idle),
            staged: Mutex::new(None),
            busy: tokio::sync::Mutex::new(()),
            usage: Mutex::new(Usage::default()),
        }
    }

    pub fn state(&self) -> State {
        lock(&self.state).clone()
    }

    pub fn staged(&self) -> Option<Staged> {
        lock(&self.staged).clone()
    }

    /// Keeps `version` for the launch under way and its game until `release_game`; false while that version is
    /// repaired. Under the session lock.
    pub fn use_for_game(&self, version: &str) -> bool {
        let mut usage = lock(&self.usage);
        if usage.repair.as_deref() == Some(version) {
            return false;
        }
        usage.game = Some(version.to_string());
        true
    }

    /// No launch is under way and no game runs. Under the session lock.
    pub fn release_game(&self) {
        lock(&self.usage).game = None;
    }

    /// Takes `version` for a repair; none while a launch or a game uses a version or another repair runs. Under the
    /// session lock.
    pub fn claim_repair(&self, version: &str) -> Option<Repairing<'_>> {
        let mut usage = lock(&self.usage);
        if usage.game.is_some() || usage.repair.is_some() {
            return None;
        }
        usage.repair = Some(version.to_string());
        Some(Repairing(self))
    }

    fn repairing(&self, version: &str) -> bool {
        lock(&self.usage).repair.as_deref() == Some(version)
    }
}

/// A repair's hold on its version, given back when the repair ends however it ends.
pub struct Repairing<'a>(&'a Updates);

impl Drop for Repairing<'_> {
    fn drop(&mut self) {
        lock(&self.0.usage).repair = None;
    }
}

fn set(app: &AppHandle, state: State) {
    *lock(&app.state::<Updates>().state) = state.clone();
    let _ = app.emit("update", state);
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Where the channel's manifest lives. A Debug launcher can be pointed at a local test server.
pub fn channel_url() -> String {
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("DARQLINEMP_UPDATE_URL") {
        return if url.ends_with('/') { url } else { format!("{url}/") };
    }
    format!("{UPDATES_URL}{CHANNEL}/")
}

/// A Release launcher downloads only over HTTPS; a Debug one also from this computer.
pub fn allowed(url: &str) -> bool {
    url.starts_with("https://")
        || (cfg!(debug_assertions) && (url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost")))
}

pub fn http() -> Result<reqwest::Client, Error> {
    // The updater plugin's provider; installing fails only when one is in place already.
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .user_agent(concat!("DarqlineMP-Launcher/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        // A redirect is held to the same rule as the first URL, so HTTPS can't be downgraded on the way.
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if !allowed(attempt.url().as_str()) {
                attempt.error("redirect is not https")
            } else if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|e| Error::Network(e.to_string()))
}

pub async fn get_small(http: &reqwest::Client, url: &str, limit: u64) -> Result<Vec<u8>, Error> {
    if !allowed(url) {
        return Err(Error::Network(format!("{url} is not https")));
    }
    let net = |e: reqwest::Error| Error::Network(e.without_url().to_string());
    let mut response = http
        .get(url)
        .send()
        .await
        .map_err(net)?
        .error_for_status()
        .map_err(net)?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(net)? {
        body.extend_from_slice(&chunk);
        if body.len() as u64 > limit {
            return Err(Error::Network(format!("{url} is too large")));
        }
    }
    Ok(body)
}

/// The channel's current manifest, checked against the trusted keys before anything in it is read: signed for this
/// launcher's channel (`CHANNEL`), not expired, and of a version no older than `MIN_CLIENT_VERSION`.
pub async fn fetch_offer(http: &reqwest::Client, base: &str, keys: &[String]) -> Result<Offer, Error> {
    let bytes = get_small(http, &format!("{base}{MANIFEST_FILE}"), MAX_MANIFEST).await?;
    let signature = get_small(http, &format!("{base}{SIGNATURE_FILE}"), MAX_SIGNATURE).await?;
    let signature = String::from_utf8(signature).map_err(|_| Error::Signature("not text".into()))?;
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    let (manifest, expires) =
        manifest::verify_offer(&bytes, &signature, &keys, CHANNEL, now_secs()).map_err(|e| match e {
            manifest::Error::Signature(e) => Error::Signature(e),
            e => Error::Signature(e.to_string()),
        })?;
    if manifest.semver() < min_client_version() {
        return Err(Error::Signature(format!(
            "the channel offers client {}, older than {MIN_CLIENT_VERSION}, the oldest this launcher installs",
            manifest.version
        )));
    }
    Ok(Offer {
        manifest,
        bytes,
        signature,
        expires: Some(expires),
    })
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The offer of an installed version, from its own folder: what Repair downloads again.
pub fn offer_of(installed: &Installed, keys: &[String]) -> Result<Offer, Error> {
    let bytes = fs::read(installed.dir.join(MANIFEST_FILE))?;
    let signature = fs::read_to_string(installed.dir.join(SIGNATURE_FILE))?;
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    let manifest = manifest::verify(&bytes, &signature, &keys).map_err(|e| Error::Signature(e.to_string()))?;
    Ok(Offer {
        manifest,
        bytes,
        signature,
        expires: None,
    })
}

fn min_client_version() -> semver::Version {
    semver::Version::parse(MIN_CLIENT_VERSION).expect("a SemVer constant")
}

fn refused(path: &Path, why: &str) -> io::Error {
    io::Error::other(format!("{}: {why}", path.display()))
}

/// Creates `client\` with the marker; a `client\` that is already there is used as it is and gets no marker. A link
/// in its place is refused: what the launcher writes stays in the install folder.
pub fn create_client_dir(install_dir: &Path) -> io::Result<()> {
    let dir = install_dir.join("client");
    match fs::symlink_metadata(&dir) {
        Ok(meta) if manifest::is_link(&meta) => return Err(refused(&dir, "is a link")),
        Ok(meta) if meta.is_dir() => return Ok(()),
        Ok(_) => return Err(refused(&dir, "is not a folder")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    fs::create_dir_all(&dir)?;
    write_new(&dir.join(MARKER), b"")
}

/// `client\` when it is a folder and no link: nothing is enumerated, marked or removed through a link.
fn client_root(install_dir: &Path) -> Option<PathBuf> {
    let dir = install_dir.join("client");
    fs::symlink_metadata(&dir)
        .is_ok_and(|m| m.is_dir() && !manifest::is_link(&m))
        .then_some(dir)
}

/// A folder the launcher made: no link, with the marker in it. The operations after this check go by path: whoever could
/// swap the folder meanwhile writes to `client\` already, which the install folder's access list keeps to the player,
/// and `remove_dir_all` removes a link, never what it leads to.
fn owned(dir: &Path) -> bool {
    fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && !manifest::is_link(&m))
        && fs::symlink_metadata(dir.join(MARKER)).is_ok_and(|m| m.is_file())
}

/// Makes `dir` the launcher's: a new folder gets the marker first, an existing one must have it. Another program's
/// folder, a link or a file of that name is refused before anything is written into it.
fn claim(dir: &Path) -> io::Result<()> {
    match fs::create_dir(dir) {
        // A folder left without the marker would be another program's on the next try.
        Ok(()) => write_new(&dir.join(MARKER), b"").inspect_err(|_| {
            let _ = fs::remove_dir(dir);
        }),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && owned(dir) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(refused(dir, "is not a folder the launcher made")),
        Err(e) => Err(e),
    }
}

/// A new file at `path`, never through what was there: a file or a link of that name goes first.
fn fresh_file(path: &Path) -> io::Result<fs::File> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    fs::OpenOptions::new().write(true).create_new(true).open(path)
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fresh_file(path)?.write_all(bytes)
}

/// The version a client folder's name holds: `<version>` or `<version>.old`; none for `.partial` (`partial` would parse
/// as one more pre-release identifier) or anything else.
fn version_of(name: &str) -> Option<semver::Version> {
    if name.ends_with(PARTIAL) {
        return None;
    }
    semver::Version::parse(name.strip_suffix(OLD).unwrap_or(name)).ok()
}

/// Folders of a version being staged, held open without the right for others to delete or rename them: none can be
/// swapped for a link while files are written into it. A folder that is a link already is refused.
struct HeldDirs {
    root: PathBuf,
    held: HashMap<PathBuf, fs::File>,
}

impl HeldDirs {
    fn new(root: &Path) -> io::Result<Self> {
        let mut held = HashMap::new();
        held.insert(root.to_path_buf(), hold_dir(root)?);
        Ok(HeldDirs {
            root: root.to_path_buf(),
            held,
        })
    }

    /// Makes `dir` under the root where it is missing, a folder at a time, and holds each.
    fn ensure(&mut self, dir: &Path) -> io::Result<()> {
        let rel = dir
            .strip_prefix(&self.root)
            .map_err(|_| refused(dir, "is outside the version folder"))?;
        let mut at = self.root.clone();
        for part in rel.components() {
            at.push(part);
            if self.held.contains_key(&at) {
                continue;
            }
            match fs::create_dir(&at) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
            self.held.insert(at.clone(), hold_dir(&at)?);
        }
        Ok(())
    }
}

/// Opens the folder itself, never what a link at its path leads to, so that a link is seen as one.
fn hold_dir(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    // Listing access, not only attributes: a handle with attribute access alone takes no part in the sharing check, so
    // it would not keep others from deleting the folder.
    const FILE_LIST_DIRECTORY: u32 = 0x1;
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const SHARE_READ_WRITE: u32 = 0x1 | 0x2;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let dir = fs::OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
        .share_mode(SHARE_READ_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = dir.metadata()?;
    if !meta.is_dir() || manifest::is_link(&meta) {
        return Err(refused(path, "is a link"));
    }
    Ok(dir)
}

/// Marks the version folders that launchers before the marker made: a folder named for a version (also `.partial`,
/// `.old`) whose manifest verifies and names that version. Only DarqlineMP's signed releases carry such a manifest.
pub fn adopt_old_versions(install_dir: &Path, keys: &[String]) {
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    let Some(Ok(entries)) = client_root(install_dir).map(fs::read_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let version = name
            .strip_suffix(PARTIAL)
            .or_else(|| name.strip_suffix(OLD))
            .unwrap_or(&name);
        let real = fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir() && !manifest::is_link(&m));
        if !real || owned(&dir) {
            continue;
        }
        // The evidence is the folder's own: a manifest reached through a link proves nothing about it.
        let own_file =
            |name: &str| fs::symlink_metadata(dir.join(name)).is_ok_and(|m| m.is_file() && !manifest::is_link(&m));
        if own_file(MANIFEST_FILE)
            && own_file(SIGNATURE_FILE)
            && manifest::read(&dir, &keys).is_ok_and(|m| m.version == version)
        {
            let _ = write_new(&dir.join(MARKER), b"");
        }
    }
}

/// Marks a `client\` in `%LOCALAPPDATA%\DarqlineMP`: only DarqlineMP writes there, and launchers up to 0.1.0-alpha.2
/// made the folder without the marker.
pub fn mark_own_client_dir(data_dir: &Path) {
    let dir = data_dir.join("client");
    if dir.is_dir() && !dir.join(MARKER).exists() {
        let _ = fs::write(dir.join(MARKER), b"");
    }
}

/// The folder `version` is staged in: `<version>.partial`, or when a folder of that name is not the launcher's (a launcher
/// before the marker stopped before marking it) `<version>.<n>.partial`, the first free or own one. The foreign folder is
/// left as it is.
pub fn partial_dir(install_dir: &Path, version: &str) -> PathBuf {
    let client = install_dir.join("client");
    let mut dir = client.join(format!("{version}{PARTIAL}"));
    for n in 1..=STAGING_ALTERNATIVES {
        if fs::symlink_metadata(&dir).is_err() || owned(&dir) {
            break;
        }
        dir = client.join(format!("{version}.{n}{PARTIAL}"));
    }
    dir
}

/// Whether `name` is a staging folder of `version`: `<version>.partial` or `<version>.<n>.partial`.
fn stages(name: &str, version: &str) -> bool {
    name.strip_prefix(version)
        .and_then(|rest| rest.strip_suffix(PARTIAL))
        .is_some_and(|n| {
            n.is_empty()
                || n.strip_prefix('.')
                    .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        })
}

/// The listed file is in place with its size and hash.
fn intact(path: &Path, file: &FileEntry) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() == file.size => Ok(manifest::hash_file(path)? == file.sha256),
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn temp_of(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".download");
    path.with_file_name(name)
}

/// Copies a file with the listed content into place; false when the copy doesn't match.
fn copy_checked(source: &Path, target: &Path, file: &FileEntry) -> Result<bool, Error> {
    let tmp = temp_of(target);
    let copied = fs::File::open(source).and_then(|mut from| io::copy(&mut from, &mut fresh_file(&tmp)?));
    if copied.is_ok() && intact(&tmp, file)? {
        put_in_place(&tmp, target)?;
        return Ok(true);
    }
    let _ = fs::remove_file(&tmp);
    Ok(false)
}

/// Replaces `target` with the finished `tmp`.
fn put_in_place(tmp: &Path, target: &Path) -> io::Result<()> {
    match fs::remove_file(target) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    fs::rename(tmp, target)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    pub documents: bool,
}

/// Downloads one file to `tmp`, at most `size` bytes; `on_bytes` gets every chunk's length.
async fn download_to(
    http: &reqwest::Client,
    url: &str,
    tmp: &Path,
    size: u64,
    on_bytes: &mut (dyn FnMut(u64) + Send),
) -> Result<(), Error> {
    let net = |e: reqwest::Error| Error::Network(e.without_url().to_string());
    let mut response = http
        .get(url)
        .send()
        .await
        .map_err(net)?
        .error_for_status()
        .map_err(net)?;
    let mut out = tokio::fs::File::from_std(fresh_file(tmp)?);
    let mut have = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(net)? {
        have += chunk.len() as u64;
        if have > size {
            return Err(Error::File(format!("{url} is larger than listed")));
        }
        out.write_all(&chunk).await?;
        on_bytes(chunk.len() as u64);
    }
    out.flush().await?;
    Ok(())
}

/// Fetches one listed file into `target`, trying each source in turn; the file is in place only when its hash matches.
async fn fetch_file(
    http: &reqwest::Client,
    sources: &[String],
    file: &FileEntry,
    target: &Path,
    done: &mut u64,
    report: &mut (dyn FnMut(u64) + Send),
) -> Result<(), Error> {
    let tmp = temp_of(target);
    let start = *done;
    let mut last = Error::Network("the manifest lists no sources".into());
    for source in sources.iter().filter(|s| allowed(s)) {
        *done = start;
        report(*done);
        let url = format!("{source}{}", file.sha256);
        let got = download_to(http, &url, &tmp, file.size, &mut |n| {
            *done += n;
            report(*done);
        })
        .await;
        let checked = match got {
            Ok(()) if manifest::hash_file(&tmp)? == file.sha256 => {
                put_in_place(&tmp, target)?;
                return Ok(());
            }
            Ok(()) => Error::File(format!("{} doesn't match the manifest", file.path)),
            Err(e) => e,
        };
        let _ = fs::remove_file(&tmp);
        last = checked;
    }
    *done = start + file.size;
    Err(last)
}

/// Brings `client\<version>.partial\` to exactly the files of `offer`: files already there and intact are kept, files
/// with the same hash in this version or in `reuse` are copied, the rest is downloaded once per hash; the license and
/// the privacy notice come first. Anything unlisted is removed. Returns the folder once a full check passes.
pub async fn stage(
    http: &reqwest::Client,
    install_dir: &Path,
    offer: &Offer,
    reuse: Option<&Installed>,
    progress: &mut (dyn FnMut(Progress) + Send),
) -> Result<PathBuf, Error> {
    let m = &offer.manifest;
    let dir = partial_dir(install_dir, &m.version);
    // The first writes into the install folder on every update and repair: a folder the player may no longer write to
    // shows here, named.
    let not_writable = |e| folder_error(install_dir, e);
    create_client_dir(install_dir).map_err(not_writable)?;
    claim(&dir).map_err(not_writable)?;
    // `client\` and every folder written into are held until the end, so none becomes a link meanwhile; a link anywhere
    // in the version folder fails the stage before the first write.
    let _client = hold_dir(&install_dir.join("client"))?;
    let mut held = HeldDirs::new(&dir)?;
    let found = manifest::scan(&dir)?;
    if !found.links.is_empty() {
        return Err(Error::Disk(format!(
            "links in {}: {}",
            dir.display(),
            found.links.join(", ")
        )));
    }
    write_new(&dir.join(MANIFEST_FILE), &offer.bytes).map_err(not_writable)?;
    write_new(&dir.join(SIGNATURE_FILE), offer.signature.as_bytes()).map_err(not_writable)?;

    let is_doc = |f: &FileEntry| f.path == m.license.file || f.path == m.privacy.file;
    let mut files: Vec<&FileEntry> = m.files.iter().collect();
    files.sort_by_key(|f| !is_doc(f));

    // Files in place in this version by hash: one copy serves every path with the same content.
    let mut placed: HashMap<&str, PathBuf> = HashMap::new();
    let mut todo = Vec::new();
    let mut twins = Vec::new();
    for file in files {
        let target = dir.join(&file.path);
        if intact(&target, file)? {
            placed.entry(&file.sha256).or_insert(target);
            continue;
        }
        if let Some(parent) = target.parent() {
            held.ensure(parent)?;
        }
        let same = placed.get(file.sha256.as_str()).cloned().or_else(|| {
            reuse.and_then(|r| {
                r.manifest
                    .files
                    .iter()
                    .find(|f| f.sha256 == file.sha256)
                    .map(|f| r.dir.join(&f.path))
            })
        });
        if let Some(source) = same
            && copy_checked(&source, &target, file)?
        {
            placed.entry(&file.sha256).or_insert(target);
            continue;
        }
        if todo.iter().any(|f: &&FileEntry| f.sha256 == file.sha256) {
            twins.push(file);
        } else {
            todo.push(file);
        }
    }

    let total = todo.iter().map(|f| f.size).sum();
    let mut docs_left = todo.iter().filter(|f| is_doc(f)).count();
    let mut done = 0u64;
    progress(Progress {
        done,
        total,
        documents: docs_left == 0,
    });
    for file in todo {
        let documents = docs_left == 0;
        fetch_file(http, &m.sources, file, &dir.join(&file.path), &mut done, &mut |d| {
            progress(Progress {
                done: d,
                total,
                documents,
            })
        })
        .await?;
        if is_doc(file) {
            docs_left -= 1;
        }
        placed.entry(&file.sha256).or_insert(dir.join(&file.path));
        progress(Progress {
            done,
            total,
            documents: docs_left == 0,
        });
    }
    for file in twins {
        let source = &placed[file.sha256.as_str()];
        if !copy_checked(source, &dir.join(&file.path), file)? {
            return Err(Error::Disk(format!("{} couldn't be copied", file.path)));
        }
    }

    let listed: HashSet<String> = m.files.iter().map(|f| f.path.to_lowercase()).collect();
    let scan = manifest::scan(&dir)?;
    if !scan.links.is_empty() {
        return Err(Error::Disk(format!(
            "links in {}: {}",
            dir.display(),
            scan.links.join(", ")
        )));
    }
    for rel in scan.files {
        if rel != MANIFEST_FILE && rel != SIGNATURE_FILE && rel != MARKER && !listed.contains(&rel.to_lowercase()) {
            fs::remove_file(dir.join(&rel))?;
        }
    }
    let report = manifest::check_folder(&dir, m)?;
    if !report.is_clean() {
        return Err(Error::File(format!("{report:?}")));
    }
    Ok(dir)
}

/// Makes a fully staged version the installed one: `staged` is the folder `stage` returned, which may no longer be the
/// one `partial_dir` would pick. A folder already named so (a version being repaired) is replaced.
pub fn install(install_dir: &Path, staged: &Path, version: &str) -> Result<PathBuf, Error> {
    if client_root(install_dir).is_none() {
        return Err(refused(&install_dir.join("client"), "is not a folder").into());
    }
    let client = install_dir.join("client");
    let target = client.join(version);
    let is_stage = staged.parent() == Some(client.as_path())
        && staged
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| stages(n, version));
    if !is_stage || !owned(staged) {
        return Err(refused(staged, "is not a folder the launcher made").into());
    }
    if fs::symlink_metadata(&target).is_err() {
        fs::rename(staged, &target)?;
        return Ok(target);
    }
    if !owned(&target) {
        return Err(refused(&target, "is not a folder the launcher made").into());
    }
    // The installed folder is kept aside until the new one is in place, and comes back if that fails.
    let old = install_dir.join("client").join(format!("{version}{OLD}"));
    if fs::symlink_metadata(&old).is_ok() {
        if !owned(&old) {
            return Err(refused(&old, "is not a folder the launcher made").into());
        }
        fs::remove_dir_all(&old)?;
    }
    fs::rename(&target, &old)?;
    if let Err(e) = fs::rename(staged, &target) {
        let _ = fs::rename(&old, &target);
        return Err(e.into());
    }
    let _ = fs::remove_dir_all(&old);
    Ok(target)
}

/// Removes the launcher's folders of versions older than `keep`, and their `.old` copies, except `in_use`: after the
/// first join with `keep`. Newer versions and staged ones stay, and so does any folder without the marker. A folder
/// SA DE still holds open stays until the next time.
pub fn remove_older(install_dir: &Path, keep: &semver::Version, in_use: Option<&str>) {
    let Some(Ok(entries)) = client_root(install_dir).map(fs::read_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let older = version_of(&name).is_some_and(|v| v < *keep);
        let used = in_use.is_some_and(|u| name.strip_suffix(OLD).unwrap_or(&name) == u);
        if older && !used && owned(&entry.path()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// After the first join with `version`: removes the launcher's folders of older versions once no check, download,
/// install or repair runs, so none of them races the removal.
pub fn retire_older(app: &AppHandle, version: String) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Ok(keep) = semver::Version::parse(&version) else {
            return;
        };
        let updates = app.state::<Updates>();
        let _busy = updates.busy.lock().await;
        let install_dir = app.state::<Launcher>().install_dir.clone();
        let in_use = lock(&updates.usage).game.clone();
        let _ =
            tauri::async_runtime::spawn_blocking(move || remove_older(&install_dir, &keep, in_use.as_deref())).await;
    });
}

/// Removes the launcher's staged folders other than `keep`: versions the channel no longer offers.
fn remove_stale_partials(install_dir: &Path, keep: Option<&str>) {
    let Some(Ok(entries)) = client_root(install_dir).map(fs::read_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(PARTIAL) && !keep.is_some_and(|v| stages(&name, v)) && owned(&entry.path()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// The player agreed to these documents already, or declined this license.
fn consent(app: &AppHandle, m: &Manifest) -> (bool, bool) {
    let s = app.state::<Launcher>().settings();
    let agreed = s.accepted_license.as_deref() == Some(m.license.version.as_str())
        && s.acknowledged_privacy.as_deref() == Some(m.privacy.version.as_str());
    let declined = s.declined_license.as_deref() == Some(m.license.version.as_str());
    (agreed, declined)
}

/// Before an update or a repair writes there: the install folder holds the client the game loads, so no other Windows
/// account may change it. Only the launcher the installer put in place checks: a Debug launcher, which keeps its data in
/// a scratch folder, or a copy run from elsewhere leaves permissions as they are.
async fn secure_install_dir(install_dir: &Path, keys: Vec<String>) -> Result<(), Error> {
    if cfg!(debug_assertions) || !crate::selfupdate::installed() {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| Error::Disk(e.to_string()))?;
    let name = exe
        .file_name()
        .ok_or_else(|| Error::Disk("the launcher has no file name".into()))?
        .to_owned();
    let dir = install_dir.to_path_buf();
    tauri::async_runtime::spawn_blocking(move || {
        crate::acl::secure_install_dir(&dir, &name, &|d: &Path| client::loadable(d, &keys))
    })
    .await
    .map_err(|e| Error::Disk(e.to_string()))?
    .map(|_| ())
    .map_err(Error::Disk)
}

/// Checks the channel and downloads a newer client; installs it when its license is already agreed to.
pub fn check(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let updates = app.state::<Updates>();
        // After a removal of old versions or another run: a request is never dropped.
        let _busy = updates.busy.lock().await;
        run_check(&app).await;
    });
}

async fn run_check(app: &AppHandle) {
    set(app, State::Checking);
    let launcher = app.state::<Launcher>();
    let install_dir = launcher.install_dir.clone();
    let keys = client::trusted_keys(&launcher.data_dir);
    let installed = launcher.client().ok();
    if let Err(error) = secure_install_dir(&install_dir, keys.clone()).await {
        return set(app, State::Failed { version: None, error });
    }
    let fetched = async {
        let http = http()?;
        let offer = fetch_offer(&http, &channel_url(), &keys).await?;
        Ok::<_, Error>((http, offer))
    }
    .await;
    let (http, offer) = match fetched {
        Ok(f) => f,
        Err(error) => return set(app, State::Failed { version: None, error }),
    };
    let version = offer.manifest.version.clone();
    // Never back: a channel offering this version or an older one has nothing for this launcher.
    if installed
        .as_ref()
        .is_some_and(|i| offer.manifest.semver() <= i.manifest.semver())
    {
        remove_stale_partials(&install_dir, None);
        *lock(&app.state::<Updates>().staged) = None;
        return set(app, State::UpToDate { checked_at: now_ms() });
    }
    remove_stale_partials(&install_dir, Some(&version));
    download(app, &http, &offer, installed.as_ref()).await;
}

/// Stages `offer` and installs it if the player agreed to its documents.
async fn download(app: &AppHandle, http: &reqwest::Client, offer: &Offer, reuse: Option<&Installed>) {
    let install_dir = app.state::<Launcher>().install_dir.clone();
    let version = offer.manifest.version.clone();
    let dir = partial_dir(&install_dir, &version);
    *lock(&app.state::<Updates>().staged) = Some(Staged {
        dir: dir.clone(),
        manifest: offer.manifest.clone(),
        complete: false,
        expires: offer.expires,
    });
    let mut last = None;
    let staged = stage(http, &install_dir, offer, reuse, &mut |p| {
        // A chunk at a time is too often for the page; whole percents and the documents' arrival are enough.
        let step = (p.done * 100).checked_div(p.total).unwrap_or(100);
        if last != Some((step, p.documents)) {
            last = Some((step, p.documents));
            set(
                app,
                State::Downloading {
                    version: version.clone(),
                    done: p.done,
                    total: p.total,
                    documents: p.documents,
                },
            );
        }
    })
    .await;
    let dir = match staged {
        Ok(dir) => dir,
        Err(error) => {
            return set(
                app,
                State::Failed {
                    version: Some(version),
                    error,
                },
            );
        }
    };
    if let Some(s) = lock(&app.state::<Updates>().staged).as_mut() {
        s.dir = dir.clone();
        s.complete = true;
    }
    settle(app, &offer.manifest, offer.expires, &dir);
}

/// After a full download: install, or wait for the license. A channel's offer that expired meanwhile is not installed:
/// the next check fetches what the channel offers now.
fn settle(app: &AppHandle, m: &Manifest, expires: Option<u64>, staged: &Path) {
    let (agreed, declined) = consent(app, m);
    let version = m.version.clone();
    let license = m.license.version.clone();
    if agreed && expires.is_some_and(|e| now_secs() >= e) {
        set(
            app,
            State::Failed {
                version: Some(version),
                error: Error::Signature("the channel's offer has expired".into()),
            },
        );
    } else if agreed {
        finish_install(app, &version, staged);
    } else if declined {
        set(app, State::Declined { version, license });
    } else {
        set(app, State::License { version, license });
    }
}

fn finish_install(app: &AppHandle, version: &str, staged: &Path) {
    set(
        app,
        State::Installing {
            version: version.to_string(),
        },
    );
    let install_dir = app.state::<Launcher>().install_dir.clone();
    // Replacing an installed version, also one whose repair waited for the license, needs it free of launches.
    let replacing = fs::symlink_metadata(install_dir.join("client").join(version)).is_ok();
    let updates = app.state::<Updates>();
    let claim = (replacing && !updates.repairing(version)).then(|| crate::session::claim_for_repair(app, version));
    if matches!(claim, Some(None)) || (replacing && !win::game_pids().is_empty()) {
        return set(
            app,
            State::Failed {
                version: Some(version.to_string()),
                error: Error::GameRunning,
            },
        );
    }
    match install(&install_dir, staged, version) {
        Ok(_) => {
            *lock(&app.state::<Updates>().staged) = None;
            set(app, State::UpToDate { checked_at: now_ms() });
        }
        Err(error) => set(
            app,
            State::Failed {
                version: Some(version.to_string()),
                error,
            },
        ),
    }
}

/// The player agreed to the staged version's documents: install it if it is fully downloaded.
pub fn agreed(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let updates = app.state::<Updates>();
        // After a download, removal or repair in progress; a download that ends installs by itself, and then nothing
        // is staged here any more.
        let _busy = updates.busy.lock().await;
        if let Some(staged) = updates.staged().filter(|s| s.complete) {
            settle(&app, &staged.manifest, staged.expires, &staged.dir);
        }
    });
}

pub fn decline(app: &AppHandle) -> Result<(), String> {
    let staged = app.state::<Updates>().staged().ok_or("no update is waiting")?;
    let license = staged.manifest.license.version.clone();
    app.state::<Launcher>()
        .update_settings(|s| s.declined_license = Some(license.clone()))?;
    set(
        app,
        State::Declined {
            version: staged.manifest.version,
            license,
        },
    );
    Ok(())
}

/// Downloads the damaged files of the installed version again. Not while SA DE runs: it holds the files open.
pub fn repair(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let updates = app.state::<Updates>();
        let _busy = updates.busy.lock().await;
        let launcher = app.state::<Launcher>();
        if let Err(error) = secure_install_dir(&launcher.install_dir, client::trusted_keys(&launcher.data_dir)).await {
            return set(&app, State::Failed { version: None, error });
        }
        let keys = client::trusted_keys(&launcher.data_dir);
        // Only the manifest is checked here; its files are what gets repaired.
        let installed = match client::newest(&launcher.install_dir, &keys) {
            Ok(i) => i,
            Err(e) => {
                return set(
                    &app,
                    State::Failed {
                        version: None,
                        error: Error::Disk(e),
                    },
                );
            }
        };
        // A launch that chose a version, or a game that runs (also one the launcher found running), keeps its files.
        let Some(_repairing) = crate::session::claim_for_repair(&app, &installed.manifest.version) else {
            return set(
                &app,
                State::Failed {
                    version: None,
                    error: Error::GameRunning,
                },
            );
        };
        let prepared = http().and_then(|h| offer_of(&installed, &keys).map(|o| (h, o)));
        let (http, offer) = match prepared {
            Ok(p) => p,
            Err(error) => return set(&app, State::Failed { version: None, error }),
        };
        remove_stale_partials(&launcher.install_dir, Some(&offer.manifest.version));
        download(&app, &http, &offer, Some(&installed)).await;
    });
}

#[cfg(test)]
mod tests;
