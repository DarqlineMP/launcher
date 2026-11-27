use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use darqlinemp_manifest::{Document, FORMAT, GameBuild, sha256_hex};

use super::*;

/// A minimal HTTP server on this computer: serves `files` by path, sends `redirects` on, and counts the requests per
/// path.
struct Server {
    base: String,
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    redirects: Arc<Mutex<HashMap<String, String>>>,
    hits: Arc<Mutex<HashMap<String, usize>>>,
}

impl Server {
    fn start() -> Server {
        Server::start_at("127.0.0.1")
    }

    fn start_at(ip: &str) -> Server {
        let listener = TcpListener::bind((ip, 0)).expect("bind");
        let base = format!("http://{ip}:{}/", listener.local_addr().expect("addr").port());
        let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
        let redirects: Arc<Mutex<HashMap<String, String>>> = Arc::default();
        let hits: Arc<Mutex<HashMap<String, usize>>> = Arc::default();
        let (f, r, h) = (files.clone(), redirects.clone(), hits.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                // The rest of the request head.
                let mut header = String::new();
                while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
                    header.clear();
                }
                let path = line
                    .split(' ')
                    .nth(1)
                    .unwrap_or("/")
                    .trim_start_matches('/')
                    .to_string();
                *lock(&h).entry(path.clone()).or_default() += 1;
                let mut out = stream;
                if let Some(to) = lock(&r).get(&path).cloned() {
                    let _ = out.write_all(
                        format!(
                            "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                        .as_bytes(),
                    );
                    continue;
                }
                let body = lock(&f).get(&path).cloned();
                let _ = match body {
                    Some(b) => out
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                b.len()
                            )
                            .as_bytes(),
                        )
                        .and_then(|_| out.write_all(&b)),
                    None => out.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
                };
            }
        });
        Server {
            base,
            files,
            redirects,
            hits,
        }
    }

    fn put(&self, path: &str, body: &[u8]) {
        lock(&self.files).insert(path.to_string(), body.to_vec());
    }

    fn redirect(&self, path: &str, to: &str) {
        lock(&self.redirects).insert(path.to_string(), to.to_string());
    }

    fn hits(&self, path: &str) -> usize {
        lock(&self.hits).get(path).copied().unwrap_or(0)
    }
}

struct Key {
    pk: minisign::PublicKey,
    sk: minisign::SecretKey,
}

impl Key {
    fn new() -> Key {
        let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_unencrypted_keypair().expect("keypair");
        Key { pk, sk }
    }

    fn public(&self) -> String {
        self.pk.to_base64()
    }

    /// A manifest is signed as this launcher's channel offers it, good for a long time.
    fn sign(&self, data: &[u8]) -> String {
        let version = serde_json::from_slice::<Manifest>(data)
            .map(|m| m.version)
            .unwrap_or_default();
        self.sign_with(data, &manifest::client_comment(&version, Some((CHANNEL, u64::MAX))))
    }

    fn sign_with(&self, data: &[u8], comment: &str) -> String {
        minisign::sign(
            Some(&self.pk),
            &self.sk,
            std::io::Cursor::new(data),
            Some(comment),
            None,
        )
        .expect("sign")
        .to_string()
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("darqlinemp-update-test-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("dir");
    dir
}

/// A client version of `files`; the server holds each file under its hash in `files/`.
fn release(server: &Server, version: &str, files: &[(&str, &[u8])], sources: Vec<String>) -> Manifest {
    let entries = files
        .iter()
        .map(|(path, data)| {
            server.put(&format!("files/{}", sha256_hex(data)), data);
            FileEntry {
                path: path.to_string(),
                size: data.len() as u64,
                sha256: sha256_hex(data),
            }
        })
        .collect();
    Manifest {
        format: FORMAT,
        version: version.into(),
        protocol: 139,
        entry: "client.dll".into(),
        license: Document {
            version: "0.3".into(),
            file: "legal/license.md".into(),
        },
        privacy: Document {
            version: "0.3".into(),
            file: "legal/privacy.md".into(),
        },
        game_builds: vec![GameBuild {
            name: "1.112".into(),
            sha256: "a".repeat(64),
        }],
        sources,
        files: entries,
    }
}

fn offer(key: &Key, manifest: &Manifest) -> Offer {
    let bytes = serde_json::to_vec(manifest).expect("json");
    Offer {
        signature: key.sign(&bytes),
        manifest: manifest.clone(),
        bytes,
        expires: Some(u64::MAX),
    }
}

const FILES: &[(&str, &[u8])] = &[
    ("client.dll", b"MZ the client"),
    ("cef/libcef.dll", b"MZ the browser"),
    ("legal/license.md", b"# License"),
    ("legal/privacy.md", b"# Privacy"),
];

fn run<T>(f: impl std::future::Future<Output = T>) -> T {
    tauri::async_runtime::block_on(f)
}

#[test]
fn a_redirect_is_held_to_the_url_rule() {
    let server = Server::start();
    let http = http().expect("client");
    server.put("real", b"body");
    server.redirect("moved", &format!("{}real", server.base));
    assert_eq!(
        run(get_small(&http, &format!("{}moved", server.base), 16)).expect("followed"),
        b"body"
    );

    // A plain-http address a Debug launcher doesn't allow either: the redirect is refused before it is followed.
    let other = Server::start_at("127.0.0.2");
    other.put("real", b"body");
    server.redirect("downgrade", &format!("{}real", other.base));
    let refused = run(get_small(&http, &format!("{}downgrade", server.base), 16));
    assert!(matches!(refused, Err(Error::Network(_))), "{refused:?}");
    assert_eq!(other.hits("real"), 0);
}

#[test]
fn downloads_a_version_documents_first_and_resumes_by_file() {
    let server = Server::start();
    let data = temp_dir("fresh");
    let m = release(&server, "0.1.0", FILES, vec![format!("{}files/", server.base)]);
    let offer = offer(&Key::new(), &m);
    let http = http().expect("client");

    let mut seen = Vec::new();
    let dir = run(stage(&http, &data, &offer, None, &mut |p| seen.push(p))).expect("staged");
    assert_eq!(dir, partial_dir(&data, "0.1.0"));
    let total: u64 = FILES.iter().map(|(_, d)| d.len() as u64).sum();
    assert_eq!(
        seen.last(),
        Some(&Progress {
            done: total,
            total,
            documents: true
        })
    );
    // The documents are there before the first other file is.
    let docs = (b"# License".len() + b"# Privacy".len()) as u64;
    assert!(seen.iter().any(|p| p.documents && p.done == docs));
    assert!(!seen.iter().any(|p| p.documents && p.done < docs));

    // A second run finds every file in place and asks for none.
    fs::write(dir.join("stray.dll"), b"MZ planted").expect("write");
    run(stage(&http, &data, &offer, None, &mut |_| {})).expect("staged again");
    for (_, d) in FILES {
        assert_eq!(server.hits(&format!("files/{}", sha256_hex(d))), 1);
    }
    assert!(!dir.join("stray.dll").exists(), "an unlisted file is removed");

    let installed = install(&data, &partial_dir(&data, "0.1.0"), "0.1.0").expect("install");
    assert!(installed.join("client.dll").is_file());
    assert!(!partial_dir(&data, "0.1.0").exists());
    fs::remove_dir_all(&data).expect("cleanup");
}

#[test]
fn copies_unchanged_files_from_the_installed_version() {
    let server = Server::start();
    let data = temp_dir("delta");
    let key = Key::new();
    let sources = vec![format!("{}files/", server.base)];
    let old = release(&server, "0.1.0", FILES, sources.clone());
    run(stage(
        &http().expect("client"),
        &data,
        &offer(&key, &old),
        None,
        &mut |_| {},
    ))
    .expect("old");
    let old_dir = install(&data, &partial_dir(&data, "0.1.0"), "0.1.0").expect("install");

    let mut files = FILES.to_vec();
    files[0] = ("client.dll", b"MZ the client, fixed");
    let new = release(&server, "0.1.1", &files, sources);
    let installed = Installed {
        dir: old_dir,
        manifest: old,
    };
    let mut last = None;
    run(stage(
        &http().expect("client"),
        &data,
        &offer(&key, &new),
        Some(&installed),
        &mut |p| last = Some(p),
    ))
    .expect("new");
    let changed = b"MZ the client, fixed".len() as u64;
    assert_eq!(
        last,
        Some(Progress {
            done: changed,
            total: changed,
            documents: true
        })
    );
    assert_eq!(
        server.hits(&format!("files/{}", sha256_hex(FILES[1].1))),
        1,
        "libcef is copied, not fetched again"
    );
    fs::remove_dir_all(&data).expect("cleanup");
}

#[test]
fn a_bad_mirror_is_skipped_and_bad_files_never_land() {
    let server = Server::start();
    let data = temp_dir("mirror");
    let m = release(
        &server,
        "0.1.0",
        FILES,
        vec![format!("{}bad/", server.base), format!("{}files/", server.base)],
    );
    for (_, d) in FILES {
        server.put(&format!("bad/{}", sha256_hex(d)), b"MZ tampered");
    }
    run(stage(
        &http().expect("client"),
        &data,
        &offer(&Key::new(), &m),
        None,
        &mut |_| {},
    ))
    .expect("second source");

    // Only a bad source: nothing is put in place, and the error names the file.
    let data2 = temp_dir("mirror-only-bad");
    let only_bad = Manifest {
        sources: vec![format!("{}bad/", server.base)],
        ..m.clone()
    };
    let got = run(stage(
        &http().expect("client"),
        &data2,
        &offer(&Key::new(), &only_bad),
        None,
        &mut |_| {},
    ));
    assert!(matches!(got, Err(Error::File(_))), "{got:?}");
    assert!(!partial_dir(&data2, "0.1.0").join("legal/license.md").exists());

    // Longer than listed is cut off, not written in full.
    server.put(&format!("bad/{}", sha256_hex(FILES[2].1)), &vec![b'x'; 4096]);
    let got = run(stage(
        &http().expect("client"),
        &data2,
        &offer(&Key::new(), &only_bad),
        None,
        &mut |_| {},
    ));
    assert!(matches!(got, Err(Error::File(_))), "{got:?}");
    fs::remove_dir_all(&data).expect("cleanup");
    fs::remove_dir_all(&data2).expect("cleanup");
}

#[test]
fn the_manifest_must_carry_a_trusted_signature() {
    let server = Server::start();
    let key = Key::new();
    let m = release(&server, "0.1.0", FILES, vec![]);
    let o = offer(&key, &m);
    server.put("test/client-manifest.json", &o.bytes);
    server.put("test/client-manifest.json.minisig", o.signature.as_bytes());
    let base = format!("{}test/", server.base);
    let http = http().expect("client");

    let got = run(fetch_offer(&http, &base, &[key.public()])).expect("verified");
    assert_eq!(got.manifest, m);
    let other = Key::new();
    assert!(matches!(
        run(fetch_offer(&http, &base, &[other.public()])),
        Err(Error::Signature(_))
    ));
    server.put("test/client-manifest.json", b"{}");
    assert!(matches!(
        run(fetch_offer(&http, &base, &[key.public()])),
        Err(Error::Signature(_))
    ));
    assert!(matches!(
        run(fetch_offer(&http, &format!("{}missing/", server.base), &[key.public()])),
        Err(Error::Network(_))
    ));
}

#[test]
fn a_channel_offer_must_be_for_this_channel_fresh_and_not_too_old() {
    let server = Server::start();
    let key = Key::new();
    let http = http().expect("client");
    let base = format!("{}test/", server.base);
    let publish = |m: &Manifest, comment: &str| {
        let bytes = serde_json::to_vec(m).expect("json");
        server.put("test/client-manifest.json", &bytes);
        server.put(
            "test/client-manifest.json.minisig",
            key.sign_with(&bytes, comment).as_bytes(),
        );
    };
    let m = release(&server, "0.1.0", FILES, vec![]);
    for (comment, why) in [
        (
            manifest::client_comment("0.1.0", Some(("another", u64::MAX))),
            "another channel",
        ),
        (manifest::client_comment("0.1.0", Some((CHANNEL, 1))), "expired"),
        (manifest::client_comment("0.1.0", None), "no channel and expiry"),
    ] {
        publish(&m, &comment);
        assert!(
            matches!(
                run(fetch_offer(&http, &base, &[key.public()])),
                Err(Error::Signature(_))
            ),
            "{why}"
        );
    }
    // Signed for this channel and still good, yet older than the oldest client this launcher installs.
    let old = release(&server, "0.0.9", FILES, vec![]);
    publish(&old, &manifest::client_comment("0.0.9", Some((CHANNEL, u64::MAX))));
    assert!(matches!(
        run(fetch_offer(&http, &base, &[key.public()])),
        Err(Error::Signature(_))
    ));
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A junction at `link` to `target`: Windows makes one without the right to create symbolic links.
fn junction(link: &Path, target: &Path) {
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("mklink");
    assert!(made.status.success(), "{made:?}");
}

#[test]
fn only_the_launchers_older_versions_go_after_a_join() {
    let data = temp_dir("others");
    // Another program's `client\` in the folder the player chose: the launcher's folders in it have the marker.
    let client = data.join("client");
    fs::create_dir_all(&client).expect("dir");
    for own in ["0.0.9", "0.1.0", "0.1.0.old", "0.1.1", "0.1.2", "0.1.3.partial"] {
        claim(&client.join(own)).expect("claim");
    }
    for foreign in ["0.0.8", "0.0.7.old", "notes"] {
        fs::create_dir_all(client.join(foreign)).expect("dir");
        fs::write(client.join(foreign).join("keep.txt"), b"theirs").expect("write");
    }
    fs::write(client.join("readme.txt"), b"theirs").expect("write");

    // 0.0.9 is the one a running game was loaded from; 0.1.2 was installed while the removal waited.
    remove_older(&data, &semver::Version::new(0, 1, 1), Some("0.0.9"));
    assert_eq!(
        names_in(&client),
        [
            "0.0.7.old",
            "0.0.8",
            "0.0.9",
            "0.1.1",
            "0.1.2",
            "0.1.3.partial",
            "notes",
            "readme.txt"
        ]
    );

    fs::create_dir_all(client.join("0.2.0.partial")).expect("dir");
    remove_stale_partials(&data, None);
    assert!(!client.join("0.1.3.partial").exists());
    assert!(client.join("0.2.0.partial").is_dir(), "not the launcher's");
    assert_eq!(
        fs::read(client.join("0.0.8").join("keep.txt")).expect("read"),
        b"theirs"
    );
    fs::remove_dir_all(&data).expect("cleanup");
}

#[test]
fn an_update_into_a_shared_client_folder_leaves_the_rest_of_it() {
    let server = Server::start();
    let data = temp_dir("shared");
    let client = data.join("client");
    fs::create_dir_all(client.join("cache")).expect("dir");
    fs::write(client.join("cache").join("theirs.bin"), b"theirs").expect("write");
    let http = http().expect("client");
    for version in ["0.1.0", "0.1.1"] {
        let m = release(&server, version, FILES, vec![format!("{}files/", server.base)]);
        run(stage(&http, &data, &offer(&Key::new(), &m), None, &mut |_| {})).expect("staged");
        let installed = install(&data, &partial_dir(&data, version), version).expect("install");
        assert!(
            installed.join(MARKER).is_file(),
            "the folder of a version is the launcher's"
        );
    }
    remove_older(&data, &semver::Version::new(0, 1, 1), None);
    assert_eq!(names_in(&client), ["0.1.1", "cache"]);
    assert_eq!(
        fs::read(client.join("cache").join("theirs.bin")).expect("read"),
        b"theirs"
    );
    assert!(
        !client.join(MARKER).exists(),
        "the shared folder itself is never the launcher's"
    );
    fs::remove_dir_all(&data).expect("cleanup");
}

#[test]
fn staging_folders_of_a_version_are_told_apart() {
    assert!(stages("0.1.0.partial", "0.1.0"));
    assert!(stages("0.1.0.3.partial", "0.1.0"));
    assert!(!stages("0.1.0.partial", "0.1.1"));
    assert!(!stages("0.1.0-alpha.1.partial", "0.1.0"));
    assert!(!stages("0.1.0..partial", "0.1.0"));
    assert!(!stages("0.1.0.x.partial", "0.1.0"));
}

#[test]
fn a_partial_folder_that_is_not_the_launchers_or_leads_elsewhere_is_never_written_into() {
    let server = Server::start();
    let http = http().expect("client");
    let m = release(&server, "0.1.0", FILES, vec![format!("{}files/", server.base)]);
    let offer = offer(&Key::new(), &m);
    let outside = temp_dir("outside");
    let empty = |dir: &Path| fs::read_dir(dir).expect("read").next().is_none();

    // A folder of that name without the marker, as a launcher before the marker left it: it stays as it is, and the
    // version is staged beside it and installs from there.
    let data = temp_dir("foreign-partial");
    let foreign = data.join("client").join("0.1.0.partial");
    fs::create_dir_all(&foreign).expect("dir");
    let staged = run(stage(&http, &data, &offer, None, &mut |_| {})).expect("staged beside it");
    assert_eq!(staged, data.join("client").join("0.1.0.1.partial"));
    assert!(empty(&foreign));
    install(&data, &staged, "0.1.0").expect("installs");
    assert!(data.join("client").join("0.1.0").join(MANIFEST_FILE).is_file());
    assert!(empty(&foreign));
    fs::remove_dir_all(&data).expect("cleanup");

    // The foreign folder is gone by the time the player agrees: the version installs from where it was staged.
    let data = temp_dir("foreign-partial-gone");
    let foreign = data.join("client").join("0.1.0.partial");
    fs::create_dir_all(&foreign).expect("dir");
    let staged = run(stage(&http, &data, &offer, None, &mut |_| {})).expect("staged beside it");
    fs::remove_dir(&foreign).expect("player removes it");
    install(&data, &staged, "0.1.0").expect("installs from the staged folder");
    assert!(data.join("client").join("0.1.0").join(MANIFEST_FILE).is_file());
    assert!(!staged.exists());
    // A folder that does not stage this version is never installed.
    assert!(install(&data, &data.join("client").join("0.1.0"), "0.2.0").is_err());
    fs::remove_dir_all(&data).expect("cleanup");

    // The staging folder is a junction to another folder: nothing goes through it.
    let data = temp_dir("junction-root");
    fs::create_dir_all(data.join("client")).expect("dir");
    junction(&data.join("client").join("0.1.0.partial"), &outside);
    run(stage(&http, &data, &offer, None, &mut |_| {})).expect("staged beside it");
    assert!(empty(&outside));
    fs::remove_dir_all(&data).expect("cleanup");

    // A folder inside the launcher's staging folder is a junction.
    let hits_before: Vec<usize> = FILES
        .iter()
        .map(|(_, d)| server.hits(&format!("files/{}", sha256_hex(d))))
        .collect();
    let data = temp_dir("junction-inside");
    create_client_dir(&data).expect("client");
    claim(&partial_dir(&data, "0.1.0")).expect("claim");
    junction(&partial_dir(&data, "0.1.0").join("cef"), &outside);
    let refused = run(stage(&http, &data, &offer, None, &mut |_| {}));
    assert!(matches!(refused, Err(Error::Disk(_))), "{refused:?}");
    assert!(empty(&outside));
    assert!(!partial_dir(&data, "0.1.0").join(MANIFEST_FILE).exists());
    for ((_, d), before) in FILES.iter().zip(hits_before) {
        assert_eq!(
            server.hits(&format!("files/{}", sha256_hex(d))),
            before,
            "nothing downloaded"
        );
    }
    fs::remove_dir_all(&data).expect("cleanup");

    // `client\` itself is a junction.
    let data = temp_dir("junction-client");
    junction(&data.join("client"), &outside);
    let refused = run(stage(&http, &data, &offer, None, &mut |_| {}));
    assert!(matches!(refused, Err(Error::Disk(_))), "{refused:?}");
    assert!(empty(&outside));
    fs::remove_dir_all(&data).expect("cleanup");
    fs::remove_dir_all(&outside).expect("cleanup");
}

#[test]
fn version_folders_of_older_launchers_are_adopted_by_their_signed_manifest() {
    let server = Server::start();
    let key = Key::new();
    let data = temp_dir("adopt");
    let client = data.join("client");
    let signed = |dir: &Path, version: &str| {
        let o = offer(&key, &release(&server, version, FILES, vec![]));
        fs::create_dir_all(dir).expect("dir");
        fs::write(dir.join(MANIFEST_FILE), &o.bytes).expect("manifest");
        fs::write(dir.join(SIGNATURE_FILE), &o.signature).expect("sig");
    };
    signed(&client.join("0.1.0"), "0.1.0");
    signed(&client.join("0.1.1.partial"), "0.1.1");
    signed(&client.join("0.0.9.old"), "0.0.9");
    signed(&client.join("0.2.0"), "0.1.0"); // a signed old version under a newer name
    fs::create_dir_all(client.join("0.3.0")).expect("unsigned");
    adopt_old_versions(&data, &[key.public()]);
    for adopted in ["0.1.0", "0.1.1.partial", "0.0.9.old"] {
        assert!(client.join(adopted).join(MARKER).is_file(), "{adopted}");
    }
    for left in ["0.2.0", "0.3.0"] {
        assert!(!client.join(left).join(MARKER).exists(), "{left}");
    }
    fs::remove_dir_all(&data).expect("cleanup");
}

#[test]
fn a_repair_and_a_launch_never_share_a_version() {
    let updates = Updates::new();
    assert!(updates.use_for_game("0.1.0"));
    assert!(
        updates.claim_repair("0.1.0").is_none(),
        "a launch or its game uses a version"
    );
    updates.release_game();
    {
        let _repairing = updates.claim_repair("0.1.0").expect("free");
        assert!(updates.claim_repair("0.1.1").is_none(), "one repair at a time");
        assert!(!updates.use_for_game("0.1.0"), "the version being repaired");
        assert!(updates.repairing("0.1.0"));
    }
    assert!(!updates.repairing("0.1.0"), "given back when the repair ends");
    assert!(updates.use_for_game("0.1.0"));
}

#[test]
fn a_folder_being_written_into_cannot_be_swapped_for_a_link() {
    let data = temp_dir("held");
    let root = data.join("0.1.0.partial");
    let outside = temp_dir("held-outside");
    fs::create_dir_all(&root).expect("dir");
    let mut held = HeldDirs::new(&root).expect("hold");
    held.ensure(&root.join("cef").join("locales")).expect("made and held");
    // Moving a held folder away, the first step of putting a junction in its place, is refused.
    assert!(fs::rename(root.join("cef"), data.join("moved")).is_err());
    assert!(fs::remove_dir_all(root.join("cef")).is_err());
    assert!(root.join("cef").join("locales").is_dir());
    // A junction that is there already is refused, not followed.
    junction(&root.join("ui"), &outside);
    assert!(held.ensure(&root.join("ui").join("js")).is_err());
    assert!(fs::read_dir(&outside).expect("read").next().is_none());
    drop(held);
    fs::rename(root.join("cef"), data.join("moved")).expect("free once let go");
    fs::remove_dir_all(&data).expect("cleanup");
    fs::remove_dir_all(&outside).expect("cleanup");
}

#[test]
fn a_staged_version_name_is_not_a_version_to_remove() {
    assert_eq!(
        version_of("0.1.0-alpha.1"),
        semver::Version::parse("0.1.0-alpha.1").ok()
    );
    assert_eq!(
        version_of("0.1.0-alpha.1.old"),
        semver::Version::parse("0.1.0-alpha.1").ok()
    );
    assert_eq!(version_of("0.1.0-alpha.1.partial"), None);
    assert_eq!(version_of("notes"), None);
}

#[test]
fn files_with_the_same_content_are_fetched_once() {
    let server = Server::start();
    let data = temp_dir("twins");
    let mut files = FILES.to_vec();
    files.push(("locales/en-US.pak", b"MZ the browser"));
    files.push(("locales/en-GB.pak", b"MZ the browser"));
    let m = release(&server, "0.1.0", &files, vec![format!("{}files/", server.base)]);
    let dir = run(stage(
        &http().expect("client"),
        &data,
        &offer(&Key::new(), &m),
        None,
        &mut |_| {},
    ))
    .expect("staged");
    assert_eq!(server.hits(&format!("files/{}", sha256_hex(b"MZ the browser"))), 1);
    assert_eq!(
        fs::read(dir.join("locales/en-GB.pak")).expect("twin"),
        b"MZ the browser"
    );
    fs::remove_dir_all(&data).expect("cleanup");
}

#[test]
fn a_repaired_version_replaces_the_installed_folder() {
    let data = temp_dir("replace");
    let client = data.join("client");
    create_client_dir(&data).expect("client");
    claim(&client.join("0.1.0")).expect("claim");
    fs::write(client.join("0.1.0").join("client.dll"), b"damaged").expect("write");
    claim(&partial_dir(&data, "0.1.0")).expect("claim");
    fs::write(partial_dir(&data, "0.1.0").join("client.dll"), b"repaired").expect("write");
    install(&data, &partial_dir(&data, "0.1.0"), "0.1.0").expect("install");
    assert_eq!(
        fs::read(client.join("0.1.0").join("client.dll")).expect("read"),
        b"repaired"
    );
    assert!(!client.join("0.1.0.old").exists());
    assert!(!partial_dir(&data, "0.1.0").exists());

    // Nothing staged: the installed folder stays.
    assert!(install(&data, &partial_dir(&data, "0.1.0"), "0.1.0").is_err());
    assert_eq!(
        fs::read(client.join("0.1.0").join("client.dll")).expect("read"),
        b"repaired"
    );

    // A folder of the version's name that is not the launcher's is never set aside or replaced.
    fs::create_dir_all(client.join("0.2.0")).expect("dir");
    claim(&partial_dir(&data, "0.2.0")).expect("claim");
    assert!(install(&data, &partial_dir(&data, "0.2.0"), "0.2.0").is_err());
    assert!(partial_dir(&data, "0.2.0").is_dir());
    assert!(!client.join("0.2.0.old").exists());
    fs::remove_dir_all(&data).expect("cleanup");
}

#[test]
fn a_refused_write_names_the_install_folder() {
    let folder = Path::new(r"C:\Program Files\DarqlineMP");
    let refused = folder_error(folder, io::Error::from(io::ErrorKind::PermissionDenied));
    assert_eq!(refused, Error::Access(folder.display().to_string()));
    let full = folder_error(folder, io::Error::from(io::ErrorKind::StorageFull));
    assert!(matches!(full, Error::Disk(_)), "{full:?}");
}

#[test]
fn only_a_client_folder_the_launcher_makes_gets_the_marker() {
    let fresh = std::env::temp_dir().join(format!("dlmp-marker-fresh-{}", std::process::id()));
    let _ = fs::remove_dir_all(&fresh);
    create_client_dir(&fresh).expect("create");
    assert!(fresh.join("client").join(MARKER).is_file());

    // Another program's `client\` in the folder the player chose is used, but never marked for removal.
    let shared = std::env::temp_dir().join(format!("dlmp-marker-shared-{}", std::process::id()));
    let _ = fs::remove_dir_all(&shared);
    fs::create_dir_all(shared.join("client")).expect("dir");
    create_client_dir(&shared).expect("create");
    assert!(!shared.join("client").join(MARKER).exists());

    // The folder in %LOCALAPPDATA% is DarqlineMP's own, so an unmarked one from an older launcher is marked.
    mark_own_client_dir(&shared);
    assert!(shared.join("client").join(MARKER).is_file());

    fs::remove_dir_all(&fresh).expect("cleanup");
    fs::remove_dir_all(&shared).expect("cleanup");
}
