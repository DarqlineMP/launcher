use std::io::Cursor;

use super::*;

struct Key {
    pk: minisign::PublicKey,
    sk: minisign::SecretKey,
}

impl Key {
    fn new() -> Self {
        let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_unencrypted_keypair().expect("keypair");
        Key { pk, sk }
    }

    fn public(&self) -> String {
        self.pk.to_base64()
    }

    /// Signed as the manifest of its version when `data` is one, else with minisign's default comment.
    fn sign(&self, data: &[u8]) -> String {
        match serde_json::from_slice::<Manifest>(data) {
            Ok(m) => self.sign_with(data, Some(&client_comment(&m.version, None))),
            Err(_) => self.sign_with(data, None),
        }
    }

    fn sign_with(&self, data: &[u8], trusted_comment: Option<&str>) -> String {
        minisign::sign(Some(&self.pk), &self.sk, Cursor::new(data), trusted_comment, None)
            .expect("sign")
            .to_string()
    }
}

const HASH_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn entry(path: &str, sha256: &str) -> FileEntry {
    FileEntry {
        path: path.into(),
        size: 1,
        sha256: sha256.into(),
    }
}

fn sample() -> Manifest {
    Manifest {
        format: FORMAT,
        version: "0.1.0-alpha.1".into(),
        protocol: 139,
        entry: "client.dll".into(),
        license: Document {
            version: "0.3".into(),
            file: "legal/license.txt".into(),
        },
        privacy: Document {
            version: "0.3".into(),
            file: "legal/privacy.txt".into(),
        },
        game_builds: vec![GameBuild {
            name: "1.112".into(),
            sha256: HASH_A.into(),
        }],
        sources: vec!["https://example.com/client/".into()],
        files: vec![
            entry("client.dll", HASH_A),
            entry("legal/license.txt", HASH_A),
            entry("legal/privacy.txt", HASH_A),
        ],
    }
}

#[test]
fn signed_manifest_verifies_with_its_key_only() {
    let key = Key::new();
    let other = Key::new();
    let bytes = serde_json::to_vec(&sample()).expect("json");
    let sig = key.sign(&bytes);

    let public = key.public();
    let other_public = other.public();
    assert_eq!(
        verify(&bytes, &sig, &[&other_public, &public]).expect("verifies"),
        sample()
    );
    assert!(matches!(
        verify(&bytes, &sig, &[&other_public]),
        Err(Error::Signature(_))
    ));
    assert!(matches!(verify(&bytes, &sig, &[]), Err(Error::Signature(_))));

    let mut tampered = bytes.clone();
    let at = tampered
        .iter()
        .position(|&b| b == b'9')
        .expect("a digit of the protocol");
    tampered[at] = b'8';
    assert!(matches!(verify(&tampered, &sig, &[&public]), Err(Error::Signature(_))));
}

#[test]
fn a_signature_names_its_role_and_version() {
    let key = Key::new();
    let public = key.public();
    let bytes = serde_json::to_vec(&sample()).expect("json");
    let version = sample().version;
    for (comment, why) in [
        (
            format!("{} serial:7", server_list::LIST_COMMENT),
            "a server list's signature",
        ),
        (client_comment("9.9.9", None), "another version's"),
        (
            "timestamp:1\tfile:setup.exe\tversion:1.0.0".to_string(),
            "a launcher installer's",
        ),
    ] {
        let sig = key.sign_with(&bytes, Some(&comment));
        assert!(
            matches!(verify(&bytes, &sig, &[&public]), Err(Error::Signature(_))),
            "{why}"
        );
    }
    let sig = key.sign_with(&bytes, Some(&client_comment(&version, Some(("test", 100)))));
    assert!(
        verify(&bytes, &sig, &[&public]).is_ok(),
        "an offer is still the manifest of its version"
    );
}

#[test]
fn a_channel_offers_only_a_manifest_signed_for_it_and_not_expired() {
    let key = Key::new();
    let public = key.public();
    let bytes = serde_json::to_vec(&sample()).expect("json");
    let version = sample().version;
    let offer = key.sign_with(&bytes, Some(&client_comment(&version, Some(("test", 1000)))));
    assert!(verify_offer(&bytes, &offer, &[&public], "test", 999).is_ok());
    assert!(
        matches!(
            verify_offer(&bytes, &offer, &[&public], "test", 1000),
            Err(Error::Invalid(_))
        ),
        "expired"
    );
    assert!(
        matches!(
            verify_offer(&bytes, &offer, &[&public], "stable", 999),
            Err(Error::Invalid(_))
        ),
        "another channel"
    );
    let plain = key.sign(&bytes);
    assert!(
        matches!(
            verify_offer(&bytes, &plain, &[&public], "test", 0),
            Err(Error::Invalid(_))
        ),
        "no channel or expiry"
    );
    let forged = key.sign_with(
        &bytes,
        Some(&format!("{}\tchannel:test", client_comment(&version, None))),
    );
    assert!(
        matches!(
            verify_offer(&bytes, &forged, &[&public], "test", 0),
            Err(Error::Invalid(_))
        ),
        "no expiry"
    );
}

#[test]
fn signature_comes_before_parsing() {
    let key = Key::new();
    let garbage = b"not a manifest";
    let sig = key.sign(garbage);
    let public = key.public();
    assert!(matches!(verify(garbage, &sig, &[&public]), Err(Error::Json(_))));
    assert!(matches!(
        verify(garbage, "not a signature", &[&public]),
        Err(Error::Signature(_))
    ));
}

#[test]
fn validation_rejects_inconsistent_manifests() {
    type Change = Box<dyn Fn(&mut Manifest)>;
    let broken: Vec<(&str, Change)> = vec![
        ("format", Box::new(|m| m.format = 2)),
        ("version", Box::new(|m| m.version = "1.0".into())),
        ("no builds", Box::new(|m| m.game_builds.clear())),
        (
            "build hash",
            Box::new(|m| m.game_builds[0].sha256 = HASH_A.to_uppercase()),
        ),
        ("file hash", Box::new(|m| m.files[0].sha256 = "abc".into())),
        ("entry", Box::new(|m| m.entry = "other.dll".into())),
        ("license", Box::new(|m| m.license.file = "LICENSE".into())),
        ("duplicate", Box::new(|m| m.files.push(entry("CLIENT.DLL", HASH_A)))),
        ("path", Box::new(|m| m.files.push(entry("../x.dll", HASH_A)))),
        (
            "source scheme",
            Box::new(|m| m.sources.push("file:///C:/client/".into())),
        ),
        (
            "source slash",
            Box::new(|m| m.sources.push("https://example.com/x".into())),
        ),
    ];
    assert!(sample().validate().is_ok());
    for (what, change) in broken {
        let mut m = sample();
        change(&mut m);
        assert!(m.validate().is_err(), "{what}");
    }
}

#[test]
fn sources_may_be_absent() {
    let mut value = serde_json::to_value(sample()).expect("json");
    value.as_object_mut().expect("object").remove("sources");
    let parsed: Manifest = serde_json::from_value(value).expect("parses");
    assert!(parsed.sources.is_empty());
}

#[test]
fn unknown_fields_are_refused() {
    let mut value = serde_json::to_value(sample()).expect("json");
    value["extra"] = serde_json::json!(1);
    assert!(serde_json::from_value::<Manifest>(value).is_err());
}

#[test]
fn paths_stay_inside_the_version_folder() {
    for ok in ["client.dll", "locales/en-US.pak", "ui/fonts/exo2.ttf", "a b/c.d"] {
        assert_eq!(check_path(ok), Ok(()), "{ok}");
    }
    for bad in [
        "",
        "/abs.dll",
        "a//b",
        "./a",
        "a/../b",
        "..",
        "C:/x.dll",
        "C:x.dll",
        "x.dll:stream",
        "a\\b.dll",
        "x.dll.",
        "x.dll ",
        "nul",
        "NUL.txt",
        "dir/com1.dll",
        "lpt9",
        "a\u{1}b",
        "q?.txt",
    ] {
        assert!(check_path(bad).is_err(), "{bad:?}");
    }
    assert!(check_path("com10.dll").is_ok());
    assert!(check_path(&"a".repeat(MAX_PATH_BYTES + 1)).is_err());
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("darqlinemp-manifest-test-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn put(dir: &Path, rel: &str, data: &[u8]) -> FileEntry {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    fs::write(&path, data).expect("write");
    FileEntry {
        path: rel.into(),
        size: data.len() as u64,
        sha256: hash_file(&path).expect("hash"),
    }
}

#[test]
fn hashes_are_lowercase_sha256() {
    let dir = temp_dir("hash");
    let e = put(&dir, "abc.txt", b"abc");
    assert_eq!(
        e.sha256,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    fs::remove_dir_all(&dir).expect("cleanup");
}

#[test]
fn folder_check_finds_damage_and_planted_executables() {
    let dir = temp_dir("folder");
    let mut m = sample();
    m.files = vec![
        put(&dir, "client.dll", b"MZ client"),
        put(&dir, "legal/license.txt", b"license"),
        put(&dir, "legal/privacy.txt", b"privacy"),
        put(&dir, "ui/app.js", b"js"),
    ];
    // The manifest and its signature sit in the folder without being listed.
    fs::write(dir.join(MANIFEST_FILE), b"{}").expect("manifest");
    fs::write(dir.join(SIGNATURE_FILE), b"sig").expect("sig");
    fs::write(dir.join("ui/notes.txt"), b"harmless").expect("txt");
    assert_eq!(check_folder(&dir, &m).expect("check"), FolderReport::default());

    fs::write(dir.join("ui/app.js"), b"JS").expect("same size, other bytes");
    fs::remove_file(dir.join("legal/privacy.txt")).expect("remove");
    fs::write(dir.join("version.dll"), b"x").expect("planted dll");
    fs::write(dir.join("ui/update.dat"), b"MZ\x90\x00").expect("PE under another name");
    let report = check_folder(&dir, &m).expect("check");
    assert_eq!(
        report.damaged,
        vec!["legal/privacy.txt".to_string(), "ui/app.js".to_string()]
    );
    assert_eq!(
        report.extra_executables,
        vec!["ui/update.dat".to_string(), "version.dll".to_string()]
    );
    assert!(!report.is_clean());
    fs::remove_dir_all(&dir).expect("cleanup");
}

/// A junction at `link` to `target`: Windows makes one without the right to create symbolic links.
#[cfg(windows)]
pub(crate) fn junction(link: &Path, target: &Path) {
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("mklink");
    assert!(made.status.success(), "{made:?}");
}

#[cfg(windows)]
#[test]
fn a_folder_that_is_a_junction_is_a_link_itself() {
    let outside = temp_dir("junction-target");
    let mut m = sample();
    m.files = vec![put(&outside, "client.dll", b"MZ client")];
    let base = temp_dir("junction");
    let dir = base.join("0.1.0");
    junction(&dir, &outside);
    let report = check_folder(&dir, &m).expect("check");
    assert_eq!(report.links, vec![".".to_string()]);
    assert!(!report.is_clean());

    // One inside the folder is found where it is.
    let inner = temp_dir("junction-inner");
    m.files = vec![put(&inner, "client.dll", b"MZ client")];
    junction(&inner.join("ui"), &outside);
    assert_eq!(check_folder(&inner, &m).expect("check").links, vec!["ui".to_string()]);
    for d in [&base, &inner, &outside] {
        fs::remove_dir_all(d).expect("cleanup");
    }
}

#[test]
fn read_verifies_the_files_in_a_folder() {
    let dir = temp_dir("read");
    let key = Key::new();
    let bytes = serde_json::to_vec(&sample()).expect("json");
    fs::write(dir.join(MANIFEST_FILE), &bytes).expect("manifest");
    fs::write(dir.join(SIGNATURE_FILE), key.sign(&bytes)).expect("sig");
    let public = key.public();
    assert_eq!(read(&dir, &[&public]).expect("read").version, "0.1.0-alpha.1");
    fs::remove_dir_all(&dir).expect("cleanup");
}

mod lists {
    use super::*;
    use crate::server_list::*;

    const KEY_A: &str = "f035c826b3016634e3cf2a95c478cc1c924241df1a1d534223ab6edf603ae49a";
    const KEY_B: &str = "2c7a6c992266947398ec229107e66a95f00303fb167824abab9325e8b6c65ddf";

    fn server(host: &str, key: &str) -> ListEntry {
        ListEntry {
            name: "Freeroam".into(),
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
            serial: 7,
            expires: 2_000_000_000,
            servers,
        }
    }

    #[test]
    fn a_list_verifies_with_its_key_and_its_own_kind_of_signature_only() {
        let key = Key::new();
        let bytes = serde_json::to_vec(&list(vec![server("play.example.com", KEY_A)])).expect("json");
        let public = key.public();
        let signed = key.sign_with(&bytes, Some(&format!("{LIST_COMMENT} serial:7")));
        assert_eq!(verify_list(&bytes, &signed, &[&public]).expect("verify").serial, 7);

        let other = Key::new().public();
        assert!(matches!(
            verify_list(&bytes, &signed, &[&other]),
            Err(Error::Signature(_))
        ));
        let mut changed = bytes.clone();
        changed[10] ^= 1;
        assert!(matches!(
            verify_list(&changed, &signed, &[&public]),
            Err(Error::Signature(_))
        ));
        // The same key signs client manifests: their signatures don't make a list.
        let as_manifest = key.sign_with(&bytes, Some("darqlinemp-client 0.1.0-alpha.1"));
        assert!(matches!(
            verify_list(&bytes, &as_manifest, &[&public]),
            Err(Error::Signature(_))
        ));
        assert!(matches!(
            verify_list(&bytes, &key.sign(&bytes), &[&public]),
            Err(Error::Signature(_))
        ));
    }

    #[test]
    fn validation_rejects_what_the_launcher_could_misread() {
        let ok = list(vec![server("play.example.com", KEY_A), server("10.0.0.1", KEY_B)]);
        assert!(ok.validate().is_ok());
        type Break = Box<dyn Fn(&mut ServerList)>;
        let cases: Vec<(&str, Break)> = vec![
            ("format", Box::new(|l| l.format = 2)),
            ("empty name", Box::new(|l| l.servers[0].name.clear())),
            ("long name", Box::new(|l| l.servers[0].name = "x".repeat(49))),
            ("control in name", Box::new(|l| l.servers[0].name = "a\u{7}b".into())),
            (
                "format char in name",
                Box::new(|l| l.servers[0].name = "a\u{202E}b".into()),
            ),
            (
                "space at the end",
                Box::new(|l| l.servers[0].language = "English ".into()),
            ),
            (
                "uppercase host",
                Box::new(|l| l.servers[0].host = "Play.example.com".into()),
            ),
            (
                "host with a port",
                Box::new(|l| l.servers[0].host = "play.example.com:1".into()),
            ),
            ("empty label", Box::new(|l| l.servers[0].host = "play..com".into())),
            ("port 0", Box::new(|l| l.servers[0].port = 0)),
            ("uppercase key", Box::new(|l| l.servers[0].key = KEY_A.to_uppercase())),
            ("short key", Box::new(|l| l.servers[0].key.truncate(62))),
            ("placeholder key", Box::new(|l| l.servers[0].key = "0".repeat(64))),
            (
                "same address twice",
                Box::new(|l| l.servers[1].host = "play.example.com".into()),
            ),
            ("same key twice", Box::new(|l| l.servers[1].key = KEY_A.into())),
            (
                "too many",
                Box::new(|l| {
                    l.servers = (0..=MAX_SERVERS)
                        .map(|i| server(&format!("s{i}.example.com"), &format!("{i:064x}")))
                        .collect()
                }),
            ),
        ];
        for (what, break_it) in cases {
            let mut l = ok.clone();
            break_it(&mut l);
            assert!(l.validate().is_err(), "{what}");
        }
    }

    #[test]
    fn every_format_character_range_is_refused_and_ordinary_text_passes() {
        for c in [
            '\u{00AD}',
            '\u{0600}',
            '\u{0605}',
            '\u{061C}',
            '\u{06DD}',
            '\u{070F}',
            '\u{0890}',
            '\u{08E2}',
            '\u{180E}',
            '\u{200B}',
            '\u{200F}',
            '\u{202A}',
            '\u{202E}',
            '\u{2060}',
            '\u{2064}',
            '\u{2066}',
            '\u{206F}',
            '\u{FEFF}',
            '\u{FFF9}',
            '\u{FFFB}',
            '\u{110BD}',
            '\u{110CD}',
            '\u{13430}',
            '\u{1343F}',
            '\u{1BCA0}',
            '\u{1BCA3}',
            '\u{1D173}',
            '\u{1D17A}',
            '\u{E0001}',
            '\u{E0020}',
            '\u{E007F}',
        ] {
            assert!(!is_plain(&format!("a{c}b")), "U+{:04X}", c as u32);
        }
        for ok in ["Freeroam", "Фрироам · TDM", "東京 Drift", "Café — 24/7"] {
            assert!(is_plain(ok), "{ok}");
        }
    }

    #[test]
    fn a_list_larger_than_the_launcher_downloads_is_refused() {
        let mut l = list(vec![server("play.example.com", KEY_A)]);
        l.servers[0].name = "x".repeat(48);
        let mut bytes = serde_json::to_vec(&l).expect("json");
        assert!(parse_list(&bytes).is_ok());
        bytes.extend(std::iter::repeat_n(b' ', MAX_LIST_BYTES as usize));
        assert!(matches!(parse_list(&bytes), Err(Error::Invalid(_))));
    }

    #[test]
    fn a_list_vouches_until_it_expires_and_needs_an_expiry() {
        let l = list(vec![server("play.example.com", KEY_A)]);
        assert!(l.is_current(l.expires - 1));
        assert!(!l.is_current(l.expires));
        let mut none = l.clone();
        none.expires = 0;
        assert!(none.validate().is_err());
        let text = br#"{"format":1,"serial":3,"servers":[]}"#;
        assert!(matches!(parse_list(text), Err(Error::Json(_))), "expires is required");
    }

    #[test]
    fn the_signer_sets_the_expiry_and_leaves_the_rest_as_written() {
        let text = "{\n  \"format\": 1,\n  \"expires\":  0 ,\n  \"servers\": []\n}\n";
        assert_eq!(
            set_expires(text, 1_800_000_000).expect("set"),
            "{\n  \"format\": 1,\n  \"expires\":  1800000000 ,\n  \"servers\": []\n}\n"
        );
        assert!(set_expires("{\"format\": 1}", 5).is_err(), "no field");
        assert!(set_expires("{\"expires\": \"x\"}", 5).is_err(), "not a number");
    }

    #[test]
    fn unknown_fields_are_ignored_and_optional_ones_default() {
        let text = format!(
            r#"{{"format":1,"serial":3,"expires":9,"motd":"later","servers":[{{"name":"A","host":"a.example","port":1,"key":"{KEY_A}","tags":[]}}]}}"#
        );
        let l = parse_list(text.as_bytes()).expect("parse");
        assert_eq!(l.servers[0].language, "");
        assert!(!l.servers[0].official);
    }

    #[test]
    fn the_documented_example_is_a_valid_list() {
        let l = parse_list(include_bytes!("../../docs/fixtures/server-list/servers.json")).expect("example");
        assert!(l.servers.iter().any(|s| s.official));
    }
}
