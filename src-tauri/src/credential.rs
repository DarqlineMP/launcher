//! Server-scoped credentials: one Ed25519 key per server identity, so no two servers see the same key. A key's seed is
//! encrypted for the current Windows user (DPAPI) in `credentials.json` in the data folder and never leaves the
//! launcher: the client gets only the proof for one handshake (docs/client-channel.md §Credential). Losing the file
//! means a new credential, a new profile at every server.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ed25519_dalek::{Signer, SigningKey};
use serde::{Deserialize, Serialize};

use crate::channel::Proof;
use crate::dpapi;
use crate::identity::{self, Key};
use crate::password::{Wiped, write_atomic};

// Ties a blob to this use, apart from the remembered passwords.
const ENTROPY: &[u8] = b"DarqlineMP server credential";
/// What a credential proof covers besides the server key and the game connection's binding (the server's protocol spec,
/// §Handshake).
const CONTEXT: &[u8] = b"DarqlineMP credential\0";
const SEED_LEN: usize = 32;
// Proofs one game process may get: a handshake takes one, a control channel connection one; then one every 2 s.
const BUDGET_BURST: f32 = 4.0;
const BUDGET_EVERY: Duration = Duration::from_secs(2);

#[derive(Serialize, Deserialize, Default)]
struct File {
    /// Server key (hex) -> DPAPI blob of the credential seed (hex).
    credentials: BTreeMap<String, String>,
}

/// The credentials of this computer. Unlike the remembered passwords, a file that can't be read is not taken for an
/// empty one: overwriting it would lose every credential, so nothing is proven until it is fixed.
pub struct Vault {
    path: PathBuf,
    entries: BTreeMap<String, String>,
    broken: bool,
}

impl Vault {
    pub fn load(path: &Path) -> Vault {
        let (entries, broken) = match fs::read(path) {
            Ok(bytes) => match serde_json::from_slice::<File>(&bytes) {
                Ok(f) => (f.credentials, false),
                Err(_) => (BTreeMap::new(), true),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (BTreeMap::new(), false),
            Err(_) => (BTreeMap::new(), true),
        };
        Vault {
            path: path.to_path_buf(),
            entries,
            broken,
        }
    }

    /// The proof for the server with `server_key` over the `binding` of the client's game connection to it, with this
    /// computer's key for that server; a server's first proof creates the key and saves it first. None when the file is
    /// broken, Windows refuses the encryption or the save fails.
    pub fn prove(&mut self, server_key: &Key, binding: &[u8; 32]) -> Option<Proof> {
        let signer = self.signer(server_key)?;
        Some(sign(&signer, server_key, binding))
    }

    /// This computer's signature for the server with `server_key` over the `binding` of a secure control channel
    /// connection to it (the server's control channel spec, §Open): the same key as `prove`, under a context of its
    /// own, so neither signature passes for the other.
    pub fn prove_channel(&mut self, server_key: &Key, binding: &[u8; 32]) -> Option<[u8; 64]> {
        let signer = self.signer(server_key)?;
        Some(sign_channel(&signer, server_key, binding))
    }

    /// Gives the server's new key `to` the credential of its old key `from`, after a rotation the player accepted: the
    /// server goes on knowing this computer. A key that has its own credential keeps it. Fails when the file is broken or
    /// can't be saved.
    pub fn carry_over(&mut self, from: &Key, to: &Key) -> Result<(), String> {
        if self.broken {
            return Err("the credentials file can't be read".into());
        }
        let (from, to) = (identity::to_hex(from), identity::to_hex(to));
        let Some(sealed) = self.entries.get(&from).cloned() else {
            return Ok(());
        };
        if self.entries.contains_key(&to) {
            return Ok(());
        }
        let mut entries = self.entries.clone();
        entries.insert(to, sealed);
        let file = File { credentials: entries };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
        write_atomic(&self.path, &bytes).map_err(|e| e.to_string())?;
        self.entries = file.credentials;
        Ok(())
    }

    fn signer(&mut self, server_key: &Key) -> Option<SigningKey> {
        if self.broken {
            return None;
        }
        let name = identity::to_hex(server_key);
        if let Some(sealed) = self.entries.get(&name) {
            let seed = Wiped(dpapi::unprotect(&identity::from_hex_bytes(sealed)?, ENTROPY)?);
            let seed: &[u8; SEED_LEN] = seed.0.as_slice().try_into().ok()?;
            return Some(SigningKey::from_bytes(seed));
        }
        let mut seed = Wiped(vec![0u8; SEED_LEN]);
        getrandom::fill(&mut seed.0).ok()?;
        let sealed = dpapi::protect(&seed.0, ENTROPY);
        let signer = SigningKey::from_bytes(seed.0.as_slice().try_into().ok()?);
        drop(seed);
        let mut entries = self.entries.clone();
        entries.insert(name, identity::to_hex(&sealed?));
        let file = File { credentials: entries };
        write_atomic(&self.path, &serde_json::to_vec_pretty(&file).ok()?).ok()?;
        self.entries = file.credentials;
        Some(signer)
    }
}

fn sign(signer: &SigningKey, server_key: &Key, binding: &[u8; 32]) -> Proof {
    let message = [CONTEXT, server_key, binding].concat();
    Proof {
        key: signer.verifying_key().to_bytes(),
        signature: signer.sign(&message).to_bytes(),
    }
}

/// What a channel proof covers besides the server key and the connection's binding.
const CHANNEL_CONTEXT: &[u8] = b"DarqlineMP control\0";

fn sign_channel(signer: &SigningKey, server_key: &Key, binding: &[u8; 32]) -> [u8; 64] {
    signer.sign(&[CHANNEL_CONTEXT, server_key, binding].concat()).to_bytes()
}

/// The proofs one game process may still get: a cheat inside it can ask, so it gets no more than handshakes need.
pub struct Budget {
    left: f32,
    at: Instant,
}

impl Budget {
    pub fn new(now: Instant) -> Budget {
        Budget {
            left: BUDGET_BURST,
            at: now,
        }
    }

    pub fn take(&mut self, now: Instant) -> bool {
        let refill = now.saturating_duration_since(self.at).as_secs_f32() / BUDGET_EVERY.as_secs_f32();
        self.left = (self.left + refill).min(BUDGET_BURST);
        self.at = now;
        if self.left < 1.0 {
            return false;
        }
        self.left -= 1.0;
        true
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The game connection binding of the server's `client_hello` fixture.
    pub(crate) const GOLDEN_GAME_BINDING: [u8; 32] = [0x5A; 32];
    pub(crate) const GOLDEN_BINDING: [u8; 32] = [0x6B; 32];

    /// The channel proof of the same credential and server as `golden_proof`, over `GOLDEN_BINDING`.
    pub(crate) fn golden_channel_proof() -> [u8; 64] {
        let server = SigningKey::from_bytes(&[0x42; 32]).verifying_key().to_bytes();
        sign_channel(&SigningKey::from_bytes(&[0x33; 32]), &server, &GOLDEN_BINDING)
    }

    #[test]
    fn a_rotated_key_keeps_this_computers_credential() {
        let dir = std::env::temp_dir().join(format!("dlmp-credentials-rotation-{}", std::process::id()));
        let path = dir.join("credentials.json");
        let (old, new) = ([1u8; 32], [2u8; 32]);
        let mut vault = Vault::load(&path);
        let before = vault.prove(&old, &[0; 32]).expect("a proof").key;
        vault.carry_over(&old, &new).expect("carried");
        let after = Vault::load(&path).prove(&new, &[0; 32]).expect("a proof").key;
        assert_eq!(before, after, "the same credential under the new key");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_channel_proof_verifies_under_its_own_context_only() {
        use ed25519_dalek::{Signature, Verifier};
        let signer = SigningKey::from_bytes(&[0x33; 32]);
        let server = SigningKey::from_bytes(&[0x42; 32]).verifying_key().to_bytes();
        let signature = Signature::from_bytes(&golden_channel_proof());
        let channel = [b"DarqlineMP control\0".as_slice(), &server, &GOLDEN_BINDING].concat();
        assert!(signer.verifying_key().verify(&channel, &signature).is_ok());
        let handshake = [CONTEXT, &server, &GOLDEN_BINDING].concat();
        assert!(signer.verifying_key().verify(&handshake, &signature).is_err());
    }

    /// The server's `client_hello` fixture carries this proof: credential seed 0x33×32, server key from seed 0x42×32.
    pub(crate) fn golden_proof() -> Proof {
        let server = SigningKey::from_bytes(&[0x42; 32]).verifying_key().to_bytes();
        sign(&SigningKey::from_bytes(&[0x33; 32]), &server, &GOLDEN_GAME_BINDING)
    }

    #[test]
    fn the_proof_is_the_one_the_server_checks() {
        // In the monorepo the server writes the canonical Hello; the public launcher repository has only the channel's
        // `credential` fixture, which carries the same proof.
        let canonical =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../server/docs/fixtures/protocol/client_hello.bin");
        if let Ok(hello) = fs::read(canonical) {
            assert_eq!(hello.len(), 195);
            let proof = golden_proof();
            assert_eq!(hello[99..131], proof.key);
            assert_eq!(hello[131..195], proof.signature);
        }
    }

    #[test]
    fn one_key_per_server_kept_encrypted_and_the_same_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("dlmp-credentials-{}", std::process::id()));
        let path = dir.join("credentials.json");
        let (a, b) = ([7u8; 32], [8u8; 32]);
        let mut vault = Vault::load(&path);
        let first = vault.prove(&a, &[1; 32]).expect("proof");
        let text = fs::read_to_string(&path).expect("saved before the proof is given");
        assert!(text.contains(&identity::to_hex(&a)));
        let other = vault.prove(&b, &[1; 32]).expect("proof");
        assert_ne!(first.key, other.key, "another server, another key");
        let again = Vault::load(&path).prove(&a, &[2; 32]).expect("proof");
        assert_eq!(again.key, first.key, "the same key after a restart");
        assert_ne!(again.signature, first.signature, "for another connection");
        let key = ed25519_dalek::VerifyingKey::from_bytes(&again.key).expect("key");
        let message = [CONTEXT, &a[..], &[2; 32]].concat();
        let signature = ed25519_dalek::Signature::from_bytes(&again.signature);
        assert!(key.verify_strict(&message, &signature).is_ok());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_broken_file_proves_nothing_and_stays_as_it_was() {
        let dir = std::env::temp_dir().join(format!("dlmp-credentials-bad-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("credentials.json");
        fs::write(&path, b"not json").expect("write");
        assert!(Vault::load(&path).prove(&[7; 32], &[1; 32]).is_none());
        assert_eq!(fs::read(&path).expect("file"), b"not json");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_budget_gives_four_then_one_every_two_seconds() {
        let t0 = Instant::now();
        let mut budget = Budget::new(t0);
        assert!((0..4).all(|_| budget.take(t0)));
        assert!(!budget.take(t0));
        assert!(!budget.take(t0 + Duration::from_secs(1)));
        assert!(budget.take(t0 + Duration::from_secs(2)));
        assert!(!budget.take(t0 + Duration::from_secs(2)));
    }
}
