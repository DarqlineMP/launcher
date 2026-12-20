//! The client channel's messages and framing (docs/client-channel.md). Pure codec: the pipe lives in `session.rs`.

use std::net::{Ipv4Addr, SocketAddrV4};

use crate::nick;
use crate::password::Secret;

pub const CHANNEL_VERSION: u16 = 6;
/// Largest value of a frame's length field.
pub const MAX_FRAME: usize = 1024;
const MAX_TEXT: usize = 64;
const MAX_NICK: usize = nick::MAX_BYTES;
/// The host a Redirect names: a DNS name or an IPv4 address.
const MAX_HOST: usize = 253;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Loading,
    Idle,
    Connecting,
    Playing,
    /// The server took the player and waits for its login resource to let them in.
    SigningIn,
    Other(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    InvalidName,
    NameTaken,
    ServerFull,
    TooManyConnections,
    Banned,
    Refused,
    NoAnswer,
    BadRequest,
    NetworkError,
    IdentityChanged,
    WrongPassword,
    PasswordAttempts,
    AuthUnavailable,
    /// The server did not accept the sign-in key the launcher made for it.
    InvalidCredential,
    Other(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    Left,
    Kicked,
    TimedOut,
    LinkLost,
    Other(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromClient {
    Hello {
        channel_version: u16,
        client_version: String,
        protocol_version: u16,
    },
    Stage(Stage),
    /// The client joined `server` at `joined_at` (Unix milliseconds), asking for the identity `key`; None when it took
    /// the one the server presented. Repeated to every new channel connection while the session lasts.
    Connected {
        server: SocketAddrV4,
        joined_at: u64,
        key: Option<[u8; 32]>,
    },
    Rejected {
        reason: RejectReason,
        text: String,
        ban_seconds: u32,
    },
    SessionEnded {
        reason: EndReason,
        text: String,
    },
    /// The client asks for the credential proof of its game connection to the server: that connection's `binding`.
    CredentialRequest {
        request: u32,
        binding: [u8; 32],
    },
    /// The client asks the credential to sign the `binding` of its secure control channel connection to the server.
    ChannelProofRequest {
        request: u32,
        binding: [u8; 32],
    },
    /// The server is busy and the join waits for its turn, with at most `ahead` joins before it.
    Queued {
        ahead: u16,
    },
    /// The player agreed in the game to the server's move to `host:port`; an empty `host` is the one the current server
    /// was joined by, an empty `password` none.
    Redirect {
        host: String,
        port: u16,
        password: Secret,
    },
}

/// A credential proof: the player's public key for the server and its signature (credential.rs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proof {
    pub key: [u8; 32],
    pub signature: [u8; 64],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToClient {
    /// `key`: the server identity the client must find in ServerHello. `password`: the server password, empty for none.
    Connect {
        server: SocketAddrV4,
        nick: String,
        key: [u8; 32],
        password: Secret,
    },
    Disconnect,
    Quit,
    /// The answer to the `CredentialRequest` with `request`; None joins without a credential.
    Credential {
        request: u32,
        proof: Option<Proof>,
    },
    /// The answer to the `ChannelProofRequest` with `request`; None when the launcher signs nothing.
    ChannelProof {
        request: u32,
        signature: Option<[u8; 64]>,
    },
}

/// A known message that breaks the format: the connection is closed.
#[derive(Debug, PartialEq, Eq)]
pub struct Malformed;

macro_rules! codes {
    ($t:ident { $($v:ident = $n:literal),* $(,)? }) => {
        impl $t {
            fn from_u8(n: u8) -> Self {
                match n { $($n => $t::$v,)* other => $t::Other(other) }
            }
            #[cfg(test)]
            fn to_u8(self) -> u8 {
                match self { $($t::$v => $n,)* $t::Other(n) => n }
            }
        }
    };
}

codes!(Stage { Loading = 1, Idle = 2, Connecting = 3, Playing = 4, SigningIn = 5 });
codes!(RejectReason {
    InvalidName = 1,
    NameTaken = 2,
    ServerFull = 3,
    TooManyConnections = 4,
    Banned = 5,
    Refused = 6,
    NoAnswer = 7,
    BadRequest = 8,
    NetworkError = 9,
    IdentityChanged = 10,
    WrongPassword = 11,
    PasswordAttempts = 12,
    AuthUnavailable = 13,
    InvalidCredential = 14,
});
codes!(EndReason { Left = 1, Kicked = 2, TimedOut = 3, LinkLost = 4 });

struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> {
        if self.rest.len() < n {
            return Err(Malformed);
        }
        let (head, tail) = self.rest.split_at(n);
        self.rest = tail;
        Ok(head)
    }
    fn u8(&mut self) -> Result<u8, Malformed> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, Malformed> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().expect("2 bytes")))
    }
    fn u64(&mut self) -> Result<u64, Malformed> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("8 bytes")))
    }
    fn u32(&mut self) -> Result<u32, Malformed> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4 bytes")))
    }
    fn ipv4(&mut self) -> Result<Ipv4Addr, Malformed> {
        let b = self.take(4)?;
        Ok(Ipv4Addr::new(b[0], b[1], b[2], b[3]))
    }
    fn str(&mut self, max: usize) -> Result<String, Malformed> {
        let n = self.u8()? as usize;
        if n > max {
            return Err(Malformed);
        }
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| Malformed)
    }
    fn end(self) -> Result<(), Malformed> {
        if self.rest.is_empty() { Ok(()) } else { Err(Malformed) }
    }
}

/// Decodes one frame body (type + payload, without the length field). `Ok(None)` for a type this version doesn't know.
pub fn decode_from_client(body: &[u8]) -> Result<Option<FromClient>, Malformed> {
    let (&kind, payload) = body.split_first().ok_or(Malformed)?;
    let mut r = Reader { rest: payload };
    let msg = match kind {
        0x01 => FromClient::Hello {
            channel_version: r.u16()?,
            client_version: r.str(MAX_TEXT)?,
            protocol_version: r.u16()?,
        },
        0x02 => FromClient::Stage(Stage::from_u8(r.u8()?)),
        0x03 => {
            let ip = r.ipv4()?;
            let server = SocketAddrV4::new(ip, r.u16()?);
            let joined_at = r.u64()?;
            let key = match r.u8()? {
                0 => None,
                32 => Some(r.take(32)?.try_into().expect("32 bytes")),
                _ => return Err(Malformed),
            };
            FromClient::Connected { server, joined_at, key }
        }
        0x04 => FromClient::Rejected {
            reason: RejectReason::from_u8(r.u8()?),
            text: r.str(MAX_TEXT)?,
            ban_seconds: r.u32()?,
        },
        0x05 => FromClient::SessionEnded {
            reason: EndReason::from_u8(r.u8()?),
            text: r.str(MAX_TEXT)?,
        },
        0x06 => FromClient::CredentialRequest {
            request: r.u32()?,
            binding: r.take(32)?.try_into().expect("32 bytes"),
        },
        0x07 => FromClient::ChannelProofRequest {
            request: r.u32()?,
            binding: r.take(32)?.try_into().expect("32 bytes"),
        },
        0x08 => FromClient::Queued { ahead: r.u16()? },
        0x09 => {
            let host = r.str(MAX_HOST)?;
            let port = r.u16()?;
            let password = Secret::new(r.str(crate::password::MAX_BYTES)?);
            let host_ok = host.is_empty() || crate::address::check(&host, port).is_ok();
            let password_ok = password.is_empty() || crate::password::valid(password.as_str());
            if !host_ok || port == 0 || !password_ok {
                return Err(Malformed);
            }
            FromClient::Redirect { host, port, password }
        }
        _ => return Ok(None),
    };
    r.end()?;
    Ok(Some(msg))
}

/// The whole frame, length field included. The nick and the password must already be valid (nick.rs, password.rs): at
/// most 64 bytes each. Built in one buffer sized up front, so a Connect's password is in no reallocated copy; the caller
/// wipes the frame (`password::wipe`) once it is written.
pub fn encode_to_client(msg: &ToClient) -> Vec<u8> {
    let mut body = Vec::with_capacity(2 + 1 + 4 + 2 + 1 + MAX_NICK + 1 + 32 + 1 + crate::password::MAX_BYTES);
    body.extend_from_slice(&[0, 0]); // the length, below
    match msg {
        ToClient::Connect {
            server,
            nick,
            key,
            password,
        } => {
            debug_assert!(nick.len() <= MAX_NICK && password.as_str().len() <= crate::password::MAX_BYTES);
            body.push(0x81);
            body.extend_from_slice(&server.ip().octets());
            body.extend_from_slice(&server.port().to_le_bytes());
            body.push(nick.len() as u8);
            body.extend_from_slice(nick.as_bytes());
            body.push(key.len() as u8);
            body.extend_from_slice(key);
            body.push(password.as_str().len() as u8);
            body.extend_from_slice(password.as_str().as_bytes());
        }
        ToClient::Disconnect => body.push(0x82),
        ToClient::Quit => body.push(0x83),
        ToClient::Credential { request, proof } => {
            body.push(0x84);
            body.extend_from_slice(&request.to_le_bytes());
            match proof {
                Some(p) => {
                    body.push(p.key.len() as u8);
                    body.extend_from_slice(&p.key);
                    body.extend_from_slice(&p.signature);
                }
                None => body.push(0),
            }
        }
        ToClient::ChannelProof { request, signature } => {
            body.push(0x85);
            body.extend_from_slice(&request.to_le_bytes());
            match signature {
                Some(signature) => {
                    body.push(signature.len() as u8);
                    body.extend_from_slice(signature);
                }
                None => body.push(0),
            }
        }
    }
    let len = (body.len() - 2) as u16;
    body[..2].copy_from_slice(&len.to_le_bytes());
    body
}

#[cfg(test)]
fn frame(body: Vec<u8>) -> Vec<u8> {
    let mut out = (body.len() as u16).to_le_bytes().to_vec();
    out.extend(body);
    out
}

#[cfg(test)]
fn encode_from_client(msg: &FromClient) -> Vec<u8> {
    fn str(body: &mut Vec<u8>, s: &str) {
        body.push(s.len() as u8);
        body.extend_from_slice(s.as_bytes());
    }
    let mut b = Vec::new();
    match msg {
        FromClient::Hello {
            channel_version,
            client_version,
            protocol_version,
        } => {
            b.push(0x01);
            b.extend_from_slice(&channel_version.to_le_bytes());
            str(&mut b, client_version);
            b.extend_from_slice(&protocol_version.to_le_bytes());
        }
        FromClient::Stage(s) => b.extend_from_slice(&[0x02, s.to_u8()]),
        FromClient::Connected { server, joined_at, key } => {
            b.push(0x03);
            b.extend_from_slice(&server.ip().octets());
            b.extend_from_slice(&server.port().to_le_bytes());
            b.extend_from_slice(&joined_at.to_le_bytes());
            match key {
                Some(key) => {
                    b.push(32);
                    b.extend_from_slice(key);
                }
                None => b.push(0),
            }
        }
        FromClient::Rejected {
            reason,
            text,
            ban_seconds,
        } => {
            b.extend_from_slice(&[0x04, reason.to_u8()]);
            str(&mut b, text);
            b.extend_from_slice(&ban_seconds.to_le_bytes());
        }
        FromClient::SessionEnded { reason, text } => {
            b.extend_from_slice(&[0x05, reason.to_u8()]);
            str(&mut b, text);
        }
        FromClient::CredentialRequest { request, binding } => {
            b.push(0x06);
            b.extend_from_slice(&request.to_le_bytes());
            b.extend_from_slice(binding);
        }
        FromClient::ChannelProofRequest { request, binding } => {
            b.push(0x07);
            b.extend_from_slice(&request.to_le_bytes());
            b.extend_from_slice(binding);
        }
        FromClient::Queued { ahead } => {
            b.push(0x08);
            b.extend_from_slice(&ahead.to_le_bytes());
        }
        FromClient::Redirect { host, port, password } => {
            b.push(0x09);
            str(&mut b, host);
            b.extend_from_slice(&port.to_le_bytes());
            str(&mut b, password.as_str());
        }
    }
    frame(b)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const SERVER: SocketAddrV4 = SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 40), 7777);
    const JOINED_AT: u64 = 1_800_000_000_123;

    fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../docs/fixtures/channel")
    }

    fn from_client_cases() -> Vec<(&'static str, FromClient)> {
        vec![
            (
                "hello",
                FromClient::Hello {
                    channel_version: CHANNEL_VERSION,
                    client_version: "0.1.0-alpha.1".into(),
                    protocol_version: 145,
                },
            ),
            ("stage", FromClient::Stage(Stage::Connecting)),
            (
                "connected",
                FromClient::Connected {
                    server: SERVER,
                    joined_at: JOINED_AT,
                    key: Some([0x22; 32]),
                },
            ),
            (
                "rejected",
                FromClient::Rejected {
                    reason: RejectReason::Banned,
                    text: "cheating".into(),
                    ban_seconds: 187_200,
                },
            ),
            (
                "session_ended",
                FromClient::SessionEnded {
                    reason: EndReason::Kicked,
                    text: "afk".into(),
                },
            ),
            (
                "credential_request",
                FromClient::CredentialRequest {
                    request: 7,
                    binding: crate::credential::tests::GOLDEN_GAME_BINDING,
                },
            ),
            (
                "channel_proof_request",
                FromClient::ChannelProofRequest {
                    request: 8,
                    binding: crate::credential::tests::GOLDEN_BINDING,
                },
            ),
            ("queued", FromClient::Queued { ahead: 0x0123 }),
            (
                "redirect",
                FromClient::Redirect {
                    host: "play.example.net".into(),
                    port: 7778,
                    password: "пароль".into(),
                },
            ),
        ]
    }

    fn to_client_cases() -> Vec<(&'static str, ToClient)> {
        vec![
            (
                "connect",
                ToClient::Connect {
                    server: SERVER,
                    nick: "Владислав_K".into(),
                    key: [0x11; 32],
                    password: "пароль".into(),
                },
            ),
            ("disconnect", ToClient::Disconnect),
            ("quit", ToClient::Quit),
            (
                "credential",
                ToClient::Credential {
                    request: 7,
                    proof: Some(crate::credential::tests::golden_proof()),
                },
            ),
            (
                "channel_proof",
                ToClient::ChannelProof {
                    request: 8,
                    signature: Some(crate::credential::tests::golden_channel_proof()),
                },
            ),
        ]
    }

    /// Writes the fixtures; run by hand after a deliberate format change.
    #[test]
    #[ignore]
    fn gen_fixtures() {
        std::fs::create_dir_all(fixtures()).expect("dir");
        for (name, msg) in from_client_cases() {
            std::fs::write(fixtures().join(format!("{name}.bin")), encode_from_client(&msg)).expect("write");
        }
        for (name, msg) in to_client_cases() {
            std::fs::write(fixtures().join(format!("{name}.bin")), encode_to_client(&msg)).expect("write");
        }
    }

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(fixtures().join(format!("{name}.bin"))).expect("fixture")
    }

    #[test]
    fn client_messages_decode_from_the_fixtures() {
        for (name, msg) in from_client_cases() {
            let bytes = fixture(name);
            let len = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
            assert_eq!(len, bytes.len() - 2, "{name}");
            assert_eq!(decode_from_client(&bytes[2..]), Ok(Some(msg.clone())), "{name}");
            assert_eq!(encode_from_client(&msg), bytes, "{name}");
        }
    }

    #[test]
    fn launcher_messages_encode_to_the_fixtures() {
        for (name, msg) in to_client_cases() {
            assert_eq!(encode_to_client(&msg), fixture(name), "{name}");
        }
        assert_eq!(fixture("connect")[2..8], [0x81, 203, 0, 113, 40, 0x61]);
        let refused = encode_to_client(&ToClient::Credential {
            request: 7,
            proof: None,
        });
        assert_eq!(refused, [6, 0, 0x84, 7, 0, 0, 0, 0]);
    }

    #[test]
    fn a_redirect_names_an_address_and_a_password_the_client_could_have_checked() {
        let redirect = |host: &str, port: u16, password: &str| {
            let mut b = vec![0x09, host.len() as u8];
            b.extend_from_slice(host.as_bytes());
            b.extend_from_slice(&port.to_le_bytes());
            b.push(password.len() as u8);
            b.extend_from_slice(password.as_bytes());
            decode_from_client(&b)
        };
        assert_eq!(
            redirect("", 7777, ""),
            Ok(Some(FromClient::Redirect {
                host: String::new(),
                port: 7777,
                password: Secret::default(),
            })),
            "the host of the current server"
        );
        assert!(matches!(redirect("203.0.113.7", 7777, "pw"), Ok(Some(_))));
        assert_eq!(redirect("a..b", 7777, ""), Err(Malformed));
        assert_eq!(redirect("host/path", 7777, ""), Err(Malformed));
        assert_eq!(redirect("a", 0, ""), Err(Malformed), "port 0");
        assert_eq!(redirect("a", 1, "a\tb"), Err(Malformed), "a control character");
        assert_eq!(
            redirect(&"a".repeat(65), 1, ""),
            Err(Malformed),
            "a label over 63 bytes"
        );
        assert_eq!(
            redirect("a", 1, &"p".repeat(65)),
            Err(Malformed),
            "a password over 64 bytes"
        );
    }

    #[test]
    fn malformed_and_unknown_frames() {
        assert_eq!(decode_from_client(&[]), Err(Malformed));
        assert_eq!(decode_from_client(&[0x02]), Err(Malformed));
        assert_eq!(decode_from_client(&[0x02, 1, 0]), Err(Malformed), "trailing byte");
        assert_eq!(
            decode_from_client(&[0x05, 2, 2, 0xff, 0xfe]),
            Err(Malformed),
            "not UTF-8"
        );
        let mut long = vec![0x05, 2, 65];
        long.extend([b'a'; 65]);
        assert_eq!(decode_from_client(&long), Err(Malformed), "text over 64 bytes");
        assert_eq!(
            decode_from_client(&[0x7f, 1, 2, 3]),
            Ok(None),
            "unknown type is skipped"
        );
        assert_eq!(
            decode_from_client(&[0x02, 9]),
            Ok(Some(FromClient::Stage(Stage::Other(9))))
        );
        let mut connected = vec![0x03, 203, 0, 113, 40, 0x61, 0x1e];
        connected.extend(JOINED_AT.to_le_bytes());
        assert_eq!(
            decode_from_client(&[connected.as_slice(), &[0]].concat()),
            Ok(Some(FromClient::Connected {
                server: SERVER,
                joined_at: JOINED_AT,
                key: None
            })),
            "joined without asking for a key"
        );
        connected.push(16);
        connected.extend([0; 16]);
        assert_eq!(decode_from_client(&connected), Err(Malformed), "a key is 0 or 32 bytes");
        let mut short = vec![0x06];
        short.extend([0; 43]);
        assert_eq!(
            decode_from_client(&short),
            Err(Malformed),
            "a credential request is 44 bytes"
        );
    }
}
