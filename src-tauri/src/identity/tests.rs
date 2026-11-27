use std::path::PathBuf;

use super::*;

const NONCE: [u8; 32] = [0x5A; 32];

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/fixtures/query")
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(fixtures().join(format!("{name}.bin"))).expect("fixture")
}

fn seed_key(seed: u8) -> Key {
    ed25519_dalek::SigningKey::from_bytes(&[seed; 32])
        .verifying_key()
        .to_bytes()
}

fn answer(key: Key, protocol: u16) -> Answer {
    Answer {
        key,
        protocol,
        server_version: "0.1.0-alpha.4".into(),
        minimum_client_version: String::new(),
        name: "Friends".into(),
        mode: String::new(),
        players: 2,
        max_players: 8,
        password: false,
        rotations: Vec::new(),
        ping_ms: 3,
    }
}

fn hand_over(from_seed: u8, to: &Key) -> Rotation {
    use ed25519_dalek::{Signer, SigningKey};
    let signer = SigningKey::from_bytes(&[from_seed; 32]);
    let previous = signer.verifying_key().to_bytes();
    Rotation {
        previous,
        signature: signer
            .sign(&[b"DarqlineMP rotation\0".as_slice(), &previous, to].concat())
            .to_bytes(),
    }
}

#[test]
fn the_server_s_rotated_answer_leads_from_both_of_its_earlier_keys() {
    // The server's fixture: its identity moved from the keys of seeds 0x40 and 0x41 to the one of 0x42.
    let a = parse_answer(&fixture("answer_rotated"), &NONCE).expect("answer");
    assert_eq!(a.key, seed_key(0x42));
    assert_eq!(a.rotations.len(), 2);
    assert!(a.rotated_from(&seed_key(0x40)));
    assert!(a.rotated_from(&seed_key(0x41)));
    assert!(!a.rotated_from(&seed_key(0x42)), "the key in use rotated from nowhere");
    assert!(!a.rotated_from(&seed_key(0x43)));
    assert!(a.password, "the fields before the rotations are the plain answer's");
}

#[test]
fn a_remembered_key_follows_a_rotation_its_own_key_signed_and_nothing_else() {
    let (a, b, c) = (seed_key(1), seed_key(2), seed_key(3));
    let ours = Some(client(140));
    let remembered = Expected::Remembered { key: a, since: 10 };
    let d = |e, a: &Answer| decide(Ok(e), Some(a), ours.as_ref(), &[]);
    let rotated = Decision::Rotated {
        expected: remembered,
        presented: c,
    };
    let changed = |expected| Decision::Changed { expected, presented: c };

    let mut two_steps = answer(c, 140);
    two_steps.rotations = vec![hand_over(1, &b), hand_over(2, &c)];
    assert_eq!(d(remembered, &two_steps), rotated, "a to b to c");
    assert_eq!(
        d(Expected::Remembered { key: b, since: 10 }, &two_steps),
        Decision::Rotated {
            expected: Expected::Remembered { key: b, since: 10 },
            presented: c
        },
        "from the middle of the chain"
    );
    assert_eq!(
        d(Expected::Listed(a), &two_steps),
        changed(Expected::Listed(a)),
        "the server list decides a listed key, not the server"
    );
    assert_eq!(
        d(Expected::PreviouslyListed { key: a, since: 10 }, &two_steps),
        Decision::Rotated {
            expected: Expected::PreviouslyListed { key: a, since: 10 },
            presented: c
        }
    );

    assert_eq!(d(remembered, &answer(c, 140)), changed(remembered), "no statement");
    let mut stranger = answer(c, 140);
    stranger.rotations = vec![hand_over(9, &c)];
    assert_eq!(d(remembered, &stranger), changed(remembered), "another key's statement");
    let mut forged = answer(c, 140);
    forged.rotations = vec![Rotation {
        previous: a,
        signature: hand_over(2, &c).signature,
    }];
    assert_eq!(
        d(remembered, &forged),
        changed(remembered),
        "not signed by the remembered key"
    );
    let mut elsewhere = answer(c, 140);
    elsewhere.rotations = vec![hand_over(1, &b)];
    assert_eq!(
        d(remembered, &elsewhere),
        changed(remembered),
        "a hand-over to another key"
    );
    let mut broken_link = answer(c, 140);
    broken_link.rotations = vec![hand_over(1, &b), hand_over(3, &c)];
    assert_eq!(
        d(remembered, &broken_link),
        changed(remembered),
        "the chain does not reach the key"
    );
}

fn client(protocol: u16) -> OwnClient {
    OwnClient {
        protocol,
        version: semver::Version::parse("0.1.0-alpha.4").expect("version"),
    }
}

#[test]
fn the_server_s_fixtures_are_the_ones_here() {
    // In the monorepo the server writes the canonical copy; the public launcher repository has only this one.
    let canonical = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../server/docs/fixtures/protocol");
    for (here, there) in [
        ("request", "query_request"),
        ("answer", "query_answer"),
        ("answer_rotated", "query_answer_rotated"),
    ] {
        if let Ok(bytes) = std::fs::read(canonical.join(format!("{there}.bin"))) {
            assert_eq!(
                fixture(here),
                bytes,
                "{here} is stale: copy it from the server's fixtures"
            );
        }
    }
}

#[test]
fn the_request_is_padded_like_the_fixture() {
    assert_eq!(request(&NONCE), fixture("request"));
}

#[test]
fn the_fixture_answer_parses_and_is_signed_by_its_key() {
    let a = parse_answer(&fixture("answer"), &NONCE).expect("answer");
    assert_eq!(a.key, seed_key(0x42));
    assert_eq!(a.name, "DarqlineMP");
    assert_eq!(a.mode, "Freeroam");
    assert_eq!(a.server_version, "0.1.0-alpha.4");
    assert_eq!(a.minimum_client_version, "");
    assert_eq!((a.players, a.max_players), (12, 100));
    assert!(a.password, "the fixture server needs a password");
}

#[test]
fn an_answer_of_an_older_server_ends_before_the_fields_it_did_not_have() {
    // The same answer without its last fields, signed again: the rotation count, then the flags before it.
    use ed25519_dalek::Signer;
    let signing = ed25519_dalek::SigningKey::from_bytes(&[0x42; 32]);
    let full = fixture("answer");
    let older = |cut: usize| {
        let head = &full[..HEAD_LEN];
        let body = &full[SIGNED_HEAD_LEN..full.len() - cut];
        let signature = signing.sign(&[CONTEXT, &NONCE[..], head, body].concat());
        let bytes = [head, &signature.to_bytes()[..], body].concat();
        parse_answer(&bytes, &NONCE).expect("an older answer still parses")
    };
    let before_rotation = older(1);
    assert!(before_rotation.password && before_rotation.rotations.is_empty());
    assert!(!older(2).password, "before the flag");
}

#[test]
fn an_answer_for_another_nonce_or_with_a_changed_byte_is_none() {
    let bytes = fixture("answer");
    assert!(parse_answer(&bytes, &[0; 32]).is_none(), "another nonce");
    for at in [0, 6, 40, 110, bytes.len() - 1] {
        let mut tampered = bytes.clone();
        tampered[at] ^= 0x01;
        assert!(parse_answer(&tampered, &NONCE).is_none(), "byte {at}");
    }
    assert!(parse_answer(&bytes[..bytes.len() - 1], &NONCE).is_none(), "short");
}

#[test]
fn fingerprint_and_hex() {
    let key = seed_key(0x42);
    let fp = fingerprint(&key);
    assert_eq!((fp.len(), fp.split(' ').count()), (19, 4));
    assert_eq!(from_hex(&to_hex(&key)), Some(key));
    assert_eq!(from_hex("zz"), None);
    assert_eq!(from_hex(&"g".repeat(64)), None);
    assert_eq!(from_hex(&"0".repeat(64)), None, "a small-order point is no key");
    assert_eq!(address_key("Play.Darqline.com", 23277), "play.darqline.com:23277");
}

// Every case of the trust model: built in or listed, remembered, previously listed, new, changed, no answer, versions,
// a broken store.
#[test]
fn decisions() {
    let (k, other) = (seed_key(1), seed_key(2));
    let ours = Some(client(140));
    let remembered = Expected::Remembered { key: k, since: 10 };
    let d = |e, a: Option<&Answer>| decide(Ok(e), a, ours.as_ref(), &[]);

    assert_eq!(
        d(Expected::Listed(k), Some(&answer(k, 140))),
        Decision::Join(k),
        "official"
    );
    assert_eq!(
        d(Expected::Listed(k), Some(&answer(other, 140))),
        Decision::Changed {
            expected: Expected::Listed(k),
            presented: other
        },
        "another server answers for the official name"
    );
    assert_eq!(
        d(Expected::Listed(k), None),
        Decision::Join(k),
        "query blocked: the handshake checks"
    );
    assert_eq!(
        d(Expected::Unknown, Some(&answer(other, 140))),
        Decision::Ask(answer(other, 140)),
        "a new server"
    );
    assert_eq!(d(remembered, Some(&answer(k, 140))), Decision::Join(k), "remembered");
    assert_eq!(
        d(remembered, Some(&answer(other, 140))),
        Decision::Changed {
            expected: remembered,
            presented: other
        },
        "reinstalled"
    );
    assert_eq!(d(Expected::Unknown, None), Decision::NoAnswer, "nothing to trust");
    assert_eq!(
        d(Expected::Unknown, Some(&answer(other, 141))),
        Decision::Incompatible { server_newer: true }
    );
    assert_eq!(
        d(remembered, Some(&answer(k, 139))),
        Decision::Incompatible { server_newer: false }
    );
    assert_eq!(
        d(remembered, Some(&answer(other, 141))),
        Decision::Changed {
            expected: remembered,
            presented: other
        },
        "identity before versions"
    );
    let mut needs_newer = answer(k, 140);
    needs_newer.minimum_client_version = "0.1.0-alpha.5".into();
    assert_eq!(
        d(remembered, Some(&needs_newer)),
        Decision::Incompatible { server_newer: true }
    );
    assert_eq!(
        decide(Err("broken".into()), Some(&answer(k, 140)), ours.as_ref(), &[]),
        Decision::StoreBroken("broken".into())
    );
    let official = [ListedEntry {
        host: "play.darqline.com".into(),
        port: 23277,
        key: k,
    }];
    assert_eq!(
        decide(Ok(Expected::Unknown), Some(&answer(k, 140)), ours.as_ref(), &official),
        Decision::ListedElsewhere {
            host: "play.darqline.com".into(),
            port: 23277
        },
        "another address with the official key: a relay, or the server's raw IP"
    );
    assert_eq!(
        decide(
            Ok(Expected::Unknown),
            Some(&answer(other, 140)),
            ours.as_ref(),
            &official
        ),
        Decision::Ask(answer(other, 140))
    );
    let previously = Expected::PreviouslyListed { key: k, since: 10 };
    assert_eq!(
        d(previously, Some(&answer(k, 140))),
        Decision::Join(k),
        "left the list, same key: joins (the panel warns)"
    );
    assert_eq!(d(previously, None), Decision::Join(k), "the handshake checks");
    assert_eq!(
        d(previously, Some(&answer(other, 140))),
        Decision::Changed {
            expected: previously,
            presented: other
        },
        "left the list and changed: nobody can confirm it"
    );
    assert_eq!(
        decide(Ok(remembered), Some(&answer(k, 140)), ours.as_ref(), &official),
        Decision::Join(k),
        "a remembered address isn't sent elsewhere"
    );
}

#[test]
fn a_saved_key_is_previously_listed_only_if_the_list_vouched_for_it() {
    let k = seed_key(1);
    let saved = |listed| {
        Some(Saved {
            key: k,
            since: 5,
            listed,
        })
    };
    assert_eq!(
        Expected::from_saved(saved(true)),
        Expected::PreviouslyListed { key: k, since: 5 }
    );
    assert_eq!(
        Expected::from_saved(saved(false)),
        Expected::Remembered { key: k, since: 5 }
    );
    assert_eq!(Expected::from_saved(None), Expected::Unknown);
}

fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("darqlinemp-identity-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    dir.join("servers.json")
}

#[test]
fn remembered_keys_survive_a_reload_and_forget_removes_one() {
    let path = temp("roundtrip");
    let mut store = Store::load(&path);
    assert!(store.broken().is_none(), "no file is an empty list");
    let saved = |seed, since| Saved {
        key: seed_key(seed),
        since,
        listed: false,
    };
    store.remember("a:1", saved(1, 100)).expect("remember");
    store.remember("b:2", saved(2, 200)).expect("remember");
    store.remember("a:1", saved(3, 300)).expect("replace");
    let mut again = Store::load(&path);
    assert_eq!(again.get("a:1"), Some(saved(3, 300)));
    assert_eq!(again.get("b:2"), Some(saved(2, 200)));
    again.forget("a:1").expect("forget");
    assert_eq!(Store::load(&path).get("a:1"), None);
}

#[test]
fn a_listed_key_is_kept_from_the_first_join_and_replaced_by_the_list_s() {
    let path = temp("listed");
    let mut store = Store::load(&path);
    store
        .remember(
            "a:1",
            Saved {
                key: seed_key(1),
                since: 50,
                listed: false,
            },
        )
        .expect("tofu");
    store.remember_listed("a:1", &seed_key(2), 100).expect("listed now");
    store.remember_listed("a:1", &seed_key(2), 200).expect("joined again");
    let got = Store::load(&path).get("a:1");
    assert_eq!(
        got,
        Some(Saved {
            key: seed_key(2),
            since: 100,
            listed: true
        }),
        "the list's key over the remembered one, dated from the first join under it"
    );
    store
        .remember_listed("a:1", &seed_key(3), 300)
        .expect("back with another key");
    assert_eq!(
        Store::load(&path).get("a:1").map(|s| (s.key, s.since)),
        Some((seed_key(3), 300))
    );
}

#[test]
fn files_written_before_the_list_read_as_remembered() {
    let path = temp("older");
    let key = to_hex(&seed_key(1));
    std::fs::write(
        &path,
        format!(r#"{{"servers":[{{"address":"a:1","key":"{key}","since":7}}]}}"#),
    )
    .expect("write");
    assert_eq!(Store::load(&path).get("a:1").map(|s| s.listed), Some(false));
}

#[test]
fn a_damaged_file_stays_broken_and_is_not_overwritten() {
    for bad in [
        &b"{ not json"[..],
        br#"{"servers":[{"address":"a:1","key":"00","since":1}]}"#,
    ] {
        let path = temp("damaged");
        std::fs::write(&path, bad).expect("write");
        let mut store = Store::load(&path);
        assert!(store.broken().is_some());
        assert_eq!(store.get("a:1"), None);
        let saved = Saved {
            key: seed_key(1),
            since: 1,
            listed: false,
        };
        assert!(store.remember("a:1", saved).is_err());
        assert!(store.forget("a:1").is_err());
        assert_eq!(std::fs::read(&path).expect("file"), bad, "left for the player to fix");
    }
}
