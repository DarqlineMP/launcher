//! Writes and checks signed client manifests, and signs the server list.
//!
//! ```text
//! darqlinemp-manifest keygen <secret-key-out> <public-key-out>
//! darqlinemp-manifest build  <client-folder> <template.json> <secret-key> [<channel> [valid-days]]
//! darqlinemp-manifest refresh <client-folder> <public-key> <secret-key> <channel> [valid-days]
//! darqlinemp-manifest check  <client-folder> <public-key>
//! darqlinemp-manifest publish <client-folder> <public-key> <out-folder>
//! darqlinemp-manifest sign-launcher <installer> <version> <url> <secret-key> <out-json> <channel> [valid-days]
//! darqlinemp-manifest sign-server-list <servers.json> <secret-key> [valid-days]
//! darqlinemp-manifest verify-server-list <servers.json> <public-key>
//! ```
//!
//! `keygen` makes a key without a password: it is for development keys only. The project key is password-protected
//! and kept offline; `build` asks for its password on the terminal when the key file is encrypted. `build` with a
//! channel and `sign-launcher` sign for that channel until `valid-days` (DEFAULT_OFFER_DAYS) from now; `refresh` signs
//! the same manifest again with a new expiry, so a channel that has no new version still offers a fresh one.

use std::fs;
use std::io::Cursor;
use std::path::Path;

use base64::Engine;
use std::process::ExitCode;

use darqlinemp_manifest::server_list::{DEFAULT_VALID_DAYS, LIST_COMMENT, parse_list, set_expires, verify_list};
use darqlinemp_manifest::{
    Document, FORMAT, FileEntry, GameBuild, MANIFEST_FILE, Manifest, SIGNATURE_FILE, check_folder, check_path,
    client_comment, hash_file, read, scan, verify,
};

/// How long a signed offer (a channel's manifest, a launcher installer) stays good: the channel signs it again before.
const DEFAULT_OFFER_DAYS: u64 = 90;
use serde::Deserialize;

/// Everything in a manifest except what `build` derives from the folder.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Template {
    version: String,
    protocol: u16,
    entry: String,
    license: Document,
    privacy: Document,
    game_builds: Vec<GameBuild>,
    #[serde(default)]
    sources: Vec<String>,
}

type Result<T = ()> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["keygen", secret, public] => keygen(Path::new(secret), Path::new(public)),
        ["build", folder, template, secret] => build(Path::new(folder), Path::new(template), Path::new(secret), None),
        ["build", folder, template, secret, channel, rest @ ..] => offer_days(rest).and_then(|days| {
            build(
                Path::new(folder),
                Path::new(template),
                Path::new(secret),
                Some((channel, days)),
            )
        }),
        ["refresh", folder, public, secret, channel, rest @ ..] => offer_days(rest)
            .and_then(|days| refresh(Path::new(folder), Path::new(public), Path::new(secret), channel, days)),
        ["check", folder, public] => check(Path::new(folder), Path::new(public)),
        ["publish", folder, public, out] => publish(Path::new(folder), Path::new(public), Path::new(out)),
        [
            "sign-launcher",
            installer,
            version,
            url,
            secret,
            out,
            channel,
            rest @ ..,
        ] => offer_days(rest).and_then(|days| {
            sign_launcher(
                Path::new(installer),
                version,
                url,
                Path::new(secret),
                Path::new(out),
                channel,
                days,
            )
        }),
        ["sign-server-list", list, secret] => sign_server_list(Path::new(list), Path::new(secret), DEFAULT_VALID_DAYS),
        ["sign-server-list", list, secret, days] => match days.parse::<u64>() {
            Ok(days) if (1..=365).contains(&days) => sign_server_list(Path::new(list), Path::new(secret), days),
            _ => Err("valid-days must be a number from 1 to 365".into()),
        },
        ["verify-server-list", list, public] => verify_server_list(Path::new(list), Path::new(public)),
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

const USAGE: &str = "usage: darqlinemp-manifest keygen <secret-out> <public-out> | build <folder> <template.json> <secret> [<channel> [valid-days]] | refresh <folder> <public> <secret> <channel> [valid-days] | check <folder> <public> | publish <folder> <public> <out> | sign-launcher <installer> <version> <url> <secret> <out-json> <channel> [valid-days] | sign-server-list <servers.json> <secret> [valid-days] | verify-server-list <servers.json> <public>";

fn keygen(secret: &Path, public: &Path) -> Result {
    if secret.exists() || public.exists() {
        return Err("refusing to overwrite an existing key".into());
    }
    let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_unencrypted_keypair().map_err(|e| e.to_string())?;
    let sk_box = sk
        .to_box(Some("DarqlineMP development key"))
        .map_err(|e| e.to_string())?;
    if let Some(dir) = secret.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::write(secret, sk_box.to_string()).map_err(|e| format!("{}: {e}", secret.display()))?;
    fs::write(public, format!("{}\n", pk.to_base64())).map_err(|e| format!("{}: {e}", public.display()))?;
    println!("public key: {}", pk.to_base64());
    Ok(())
}

/// `offer`: the channel the manifest is signed for and the days it stays good; None for a version no channel offers
/// (a development staging).
fn build(folder: &Path, template: &Path, secret: &Path, offer: Option<(&str, u64)>) -> Result {
    let template: Template =
        serde_json::from_slice(&fs::read(template).map_err(|e| format!("{}: {e}", template.display()))?)
            .map_err(|e| format!("template: {e}"))?;
    let listing = scan(folder).map_err(|e| e.to_string())?;
    if !listing.links.is_empty() {
        return Err(format!(
            "links are not allowed in a client folder: {}",
            listing.links.join(", ")
        ));
    }
    let mut files = Vec::new();
    for path in listing
        .files
        .into_iter()
        .filter(|p| p != MANIFEST_FILE && p != SIGNATURE_FILE)
    {
        check_path(&path).map_err(|e| format!("{path}: {e}"))?;
        let full = folder.join(&path);
        let size = fs::metadata(&full).map_err(|e| e.to_string())?.len();
        let sha256 = hash_file(&full).map_err(|e| e.to_string())?;
        files.push(FileEntry { path, size, sha256 });
    }
    let manifest = Manifest {
        format: FORMAT,
        version: template.version,
        protocol: template.protocol,
        entry: template.entry,
        license: template.license,
        privacy: template.privacy,
        game_builds: template.game_builds,
        sources: template.sources,
        files,
    };
    manifest.validate().map_err(|e| e.to_string())?;
    let mut bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?;
    bytes.push(b'\n');

    let sk = secret_key(secret)?;
    let trusted = client_comment(
        &manifest.version,
        offer.map(|(channel, days)| (channel, expires_in(days))),
    );
    let signature = minisign::sign(None, &sk, Cursor::new(&bytes), Some(&trusted), None).map_err(|e| e.to_string())?;
    fs::write(folder.join(MANIFEST_FILE), &bytes).map_err(|e| e.to_string())?;
    fs::write(folder.join(SIGNATURE_FILE), signature.to_string()).map_err(|e| e.to_string())?;
    println!("{} files, client {}", manifest.files.len(), manifest.version);
    Ok(())
}

/// Signs the manifest of `folder` again for `channel`, valid for `days`: the bytes stay, only the signature changes. The
/// signature there must already verify with `public` (whatever its expiry): only a manifest the project signed is
/// renewed, never bytes changed since.
fn refresh(folder: &Path, public: &Path, secret: &Path, channel: &str, days: u64) -> Result {
    let key = fs::read_to_string(public).map_err(|e| format!("{}: {e}", public.display()))?;
    // Read once: the bytes signed are the bytes verified, whatever changes the file meanwhile.
    let bytes = fs::read(folder.join(MANIFEST_FILE)).map_err(|e| e.to_string())?;
    let old_signature = fs::read_to_string(folder.join(SIGNATURE_FILE)).map_err(|e| e.to_string())?;
    let manifest = verify(&bytes, &old_signature, &[key.trim()]).map_err(|e| e.to_string())?;
    let sk = secret_key(secret)?;
    let trusted = client_comment(&manifest.version, Some((channel, expires_in(days))));
    let signature = minisign::sign(None, &sk, Cursor::new(&bytes), Some(&trusted), None).map_err(|e| e.to_string())?;
    fs::write(folder.join(SIGNATURE_FILE), signature.to_string()).map_err(|e| e.to_string())?;
    println!("client {} signed for {channel} for {days} days", manifest.version);
    Ok(())
}

/// The days an offer is signed for, `DEFAULT_OFFER_DAYS` when none is given.
fn offer_days(rest: &[&str]) -> Result<u64> {
    match rest {
        [] => Ok(DEFAULT_OFFER_DAYS),
        [days] => match days.parse::<u64>() {
            Ok(days) if (1..=365).contains(&days) => Ok(days),
            _ => Err("valid-days must be a number from 1 to 365".into()),
        },
        _ => Err("too many arguments".into()),
    }
}

/// Unix seconds `days` from now.
fn expires_in(days: u64) -> u64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    now + days * 24 * 60 * 60
}

fn check(folder: &Path, public: &Path) -> Result {
    let key = fs::read_to_string(public).map_err(|e| format!("{}: {e}", public.display()))?;
    let manifest = read(folder, &[key.trim()]).map_err(|e| e.to_string())?;
    let report = check_folder(folder, &manifest).map_err(|e| e.to_string())?;
    if !report.is_clean() {
        return Err(format!("{report:?}"));
    }
    println!("client {}: {} files intact", manifest.version, manifest.files.len());
    Ok(())
}

fn secret_key(path: &Path) -> Result<minisign::SecretKey> {
    let sk_box = minisign::SecretKeyBox::from_string(&fs::read_to_string(path).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    match sk_box.clone().into_unencrypted_secret_key() {
        Ok(sk) => Ok(sk),
        // minisign prompts for the password without echoing it.
        Err(_) => sk_box.into_secret_key(None).map_err(|e| e.to_string()),
    }
}

/// Lays out a checked client version for upload: the manifest and its signature at the top of `out` (they go to
/// `updates.darqline.com/<channel>/`), and every file once under `files/<sha256>` (they go to each of `sources`).
fn publish(folder: &Path, public: &Path, out: &Path) -> Result {
    let key = fs::read_to_string(public).map_err(|e| format!("{}: {e}", public.display()))?;
    let manifest = read(folder, &[key.trim()]).map_err(|e| e.to_string())?;
    if manifest.sources.is_empty() {
        return Err("the manifest lists no sources to download its files from".into());
    }
    let report = check_folder(folder, &manifest).map_err(|e| e.to_string())?;
    if !report.is_clean() {
        return Err(format!("{report:?}"));
    }
    let files = out.join("files");
    fs::create_dir_all(&files).map_err(|e| format!("{}: {e}", files.display()))?;
    for file in &manifest.files {
        let target = files.join(&file.sha256);
        if !target.exists() {
            fs::copy(folder.join(&file.path), &target).map_err(|e| format!("{}: {e}", file.path))?;
        }
    }
    for name in [MANIFEST_FILE, SIGNATURE_FILE] {
        fs::copy(folder.join(name), out.join(name)).map_err(|e| format!("{name}: {e}"))?;
    }
    println!(
        "client {}: {} files in {}",
        manifest.version,
        manifest.files.len(),
        out.display()
    );
    Ok(())
}

/// Signs a launcher installer the way the Tauri updater checks it (a minisign signature, base64 encoded, whose trusted
/// comment names the version) and writes the updater's answer for it.
fn sign_launcher(
    installer: &Path,
    version: &str,
    url: &str,
    secret: &Path,
    out: &Path,
    channel: &str,
    days: u64,
) -> Result {
    semver::Version::parse(version).map_err(|e| format!("version {version:?}: {e}"))?;
    if !url.starts_with("https://") {
        return Err("the installer URL must be https".into());
    }
    let bytes = fs::read(installer).map_err(|e| format!("{}: {e}", installer.display()))?;
    let name = installer
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    // The updater reads `version`; the launcher also requires `channel` and an `expires` still ahead (selfupdate.rs).
    let expires = expires_in(days);
    let trusted =
        format!("timestamp:{timestamp}\tfile:{name}\tversion:{version}\tchannel:{channel}\texpires:{expires}");
    let sk = secret_key(secret)?;
    let signature = minisign::sign(None, &sk, Cursor::new(&bytes), Some(&trusted), None).map_err(|e| e.to_string())?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(signature.to_string());
    let answer = serde_json::json!({
        "version": version,
        "platforms": { "windows-x86_64": { "signature": encoded, "url": url } },
    });
    let mut text = serde_json::to_vec_pretty(&answer).map_err(|e| e.to_string())?;
    text.push(b'\n');
    fs::write(out, text).map_err(|e| format!("{}: {e}", out.display()))?;
    println!("launcher {version}: {}", out.display());
    Ok(())
}

fn now_secs() -> Result<u64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs())
}

/// Sets the list's expiry to `days` from now, checks it and signs it as it then is on disk: the signature goes next to
/// it as `<list>.minisig`.
fn sign_server_list(list: &Path, secret: &Path, days: u64) -> Result {
    let text = fs::read_to_string(list).map_err(|e| format!("{}: {e}", list.display()))?;
    let text = set_expires(&text, now_secs()? + days * 86_400).map_err(|e| e.to_string())?;
    let bytes = text.into_bytes();
    let parsed = parse_list(&bytes).map_err(|e| e.to_string())?;
    let sk = secret_key(secret)?;
    let trusted = format!("{LIST_COMMENT} serial:{}", parsed.serial);
    let signature = minisign::sign(None, &sk, Cursor::new(&bytes), Some(&trusted), None).map_err(|e| e.to_string())?;
    fs::write(list, &bytes).map_err(|e| format!("{}: {e}", list.display()))?;
    let mut out = list.as_os_str().to_os_string();
    out.push(".minisig");
    fs::write(&out, signature.to_string()).map_err(|e| e.to_string())?;
    println!(
        "server list {}: {} servers, vouches for {days} days",
        parsed.serial,
        parsed.servers.len()
    );
    Ok(())
}

/// Checks the list and `<list>.minisig` beside it as the launcher does: what the deploy runs before it publishes them.
fn verify_server_list(list: &Path, public: &Path) -> Result {
    let key = fs::read_to_string(public).map_err(|e| format!("{}: {e}", public.display()))?;
    let bytes = fs::read(list).map_err(|e| format!("{}: {e}", list.display()))?;
    let mut sig = list.as_os_str().to_os_string();
    sig.push(".minisig");
    let signature = fs::read_to_string(&sig).map_err(|e| format!("{}: {e}", Path::new(&sig).display()))?;
    let parsed = verify_list(&bytes, &signature, &[key.trim()]).map_err(|e| e.to_string())?;
    let now = now_secs()?;
    if !parsed.is_current(now) {
        return Err(format!("server list {} has expired: sign it again", parsed.serial));
    }
    println!(
        "server list {}: {} servers, signature good, vouches for {} more days",
        parsed.serial,
        parsed.servers.len(),
        (parsed.expires - now) / 86_400
    );
    Ok(())
}
