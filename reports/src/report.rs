//! The `report` part of an upload (docs/crash-reports.md §Sending): every field is checked before anything is stored, and
//! a field this version doesn't know refuses the report, so nothing unexpected is kept.

use serde::{Deserialize, Serialize};

/// The end of the client log the launcher sends at most.
pub const LOG_MAX: usize = 1 << 20;
/// The whole `report` part: the log plus the fields, JSON-escaped.
pub const REPORT_MAX: usize = LOG_MAX * 3 / 2;
/// The minidump, when the player ticked it.
pub const DUMP_MAX: usize = 32 << 20;

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub format: u32,
    /// Random per installation, reset by the player: it groups reports and lets a player have theirs deleted.
    pub installation: String,
    pub launcher: String,
    /// The supported game build the launcher verified, null when it couldn't tell.
    pub game: Option<String>,
    /// crash, hang, or none: the session ended without a report from the client.
    pub kind: String,
    pub client: String,
    pub build: Option<String>,
    pub protocol: Option<u32>,
    pub windows: Option<String>,
    pub session_seconds: Option<u64>,
    pub exception: Option<String>,
    pub module: Option<String>,
    pub offset: Option<String>,
    pub game_thread: Option<bool>,
    /// The end of the client log, cleaned by the launcher.
    pub log: Option<String>,
}

fn short_text(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_graphic())
}

fn hex(s: &str) -> bool {
    s.len() > 2 && s.len() <= 18 && s.starts_with("0x") && s[2..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn file_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars().count() <= 64
        && !s.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
        && s != "."
        && s != ".."
}

pub fn installation(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The report, or why it is refused.
pub fn parse(bytes: &[u8]) -> Result<Report, &'static str> {
    let r: Report = serde_json::from_slice(bytes).map_err(|_| "not a report")?;
    let opt = |v: &Option<String>, ok: &dyn Fn(&str) -> bool| v.as_deref().is_none_or(ok);
    if r.format != 1 {
        return Err("unknown format");
    }
    if !installation(&r.installation) {
        return Err("bad installation");
    }
    if !short_text(&r.launcher, 32) || !short_text(&r.client, 32) {
        return Err("bad version");
    }
    if !opt(&r.game, &|s| short_text(s, 32))
        || !opt(&r.build, &|s| short_text(s, 64))
        || !opt(&r.windows, &|s| short_text(s, 32))
    {
        return Err("bad version");
    }
    // An empty module: no module holds the address, and `offset` is the address.
    if !opt(&r.module, &|m| m.is_empty() || file_name(m)) || !opt(&r.offset, &hex) || !opt(&r.exception, &hex) {
        return Err("bad crash details");
    }
    if r.log.as_ref().is_some_and(|l| l.len() > LOG_MAX) {
        return Err("log too long");
    }
    // A client report carries every one of these; only `exception` depends on the kind.
    let details = r.offset.is_some()
        && r.module.is_some()
        && r.game_thread.is_some()
        && r.session_seconds.is_some()
        && r.protocol.is_some()
        && r.windows.is_some();
    let ok = match r.kind.as_str() {
        "crash" => details && r.exception.is_some(),
        "hang" => details && r.exception.is_none(),
        // Only the marker's `client` and `build` are known.
        "none" => {
            r.offset.is_none()
                && r.module.is_none()
                && r.exception.is_none()
                && r.game_thread.is_none()
                && r.session_seconds.is_none()
                && r.protocol.is_none()
                && r.windows.is_none()
        }
        _ => false,
    };
    ok.then_some(r).ok_or("bad kind")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn sample() -> serde_json::Value {
        serde_json::json!({
            "format": 1,
            "installation": "0123456789abcdef0123456789abcdef",
            "launcher": "0.1.0-alpha.6",
            "game": "1.112",
            "kind": "crash",
            "client": "0.1.0-alpha.9",
            "build": "dev",
            "protocol": 142,
            "windows": "10.0.26200",
            "session_seconds": 51,
            "exception": "0xC0000005",
            "module": "darqlinemp_client.dll",
            "offset": "0x16F47E",
            "game_thread": true,
            "log": "[13:38:59] [INFO] line\n"
        })
    }

    fn with(change: impl FnOnce(&mut serde_json::Value)) -> Result<Report, &'static str> {
        let mut v = sample();
        change(&mut v);
        parse(&serde_json::to_vec(&v).expect("json"))
    }

    #[test]
    fn a_full_report_parses() {
        assert!(with(|_| {}).is_ok());
        assert!(with(|v| v["module"] = "".into()).is_ok(), "outside any module");
        assert!(
            with(|v| {
                v["kind"] = "hang".into();
                v["exception"] = serde_json::Value::Null;
            })
            .is_ok()
        );
        assert!(
            with(|v| {
                for k in [
                    "exception",
                    "module",
                    "offset",
                    "game_thread",
                    "session_seconds",
                    "protocol",
                    "windows",
                ] {
                    v[k] = serde_json::Value::Null;
                }
                v["kind"] = "none".into();
            })
            .is_ok()
        );
    }

    #[test]
    fn bad_fields_are_refused() {
        assert_eq!(with(|v| v["format"] = 2.into()), Err("unknown format"));
        assert_eq!(with(|v| v["installation"] = "0123".into()), Err("bad installation"));
        assert_eq!(
            with(|v| v["installation"] = "0123456789ABCDEF0123456789ABCDEF".into()),
            Err("bad installation")
        );
        assert_eq!(with(|v| v["client"] = "a b".into()), Err("bad version"));
        assert_eq!(with(|v| v["module"] = "..\\x.dll".into()), Err("bad crash details"));
        assert_eq!(with(|v| v["offset"] = "16F4".into()), Err("bad crash details"));
        assert_eq!(with(|v| v["kind"] = "other".into()), Err("bad kind"));
        assert_eq!(with(|v| v["exception"] = serde_json::Value::Null), Err("bad kind"));
        assert_eq!(with(|v| v["kind"] = "none".into()), Err("bad kind"));
        for field in [
            "protocol",
            "windows",
            "session_seconds",
            "game_thread",
            "module",
            "offset",
        ] {
            assert_eq!(
                with(|v| v[field] = serde_json::Value::Null),
                Err("bad kind"),
                "a crash without {field}"
            );
        }
        assert_eq!(
            with(|v| {
                for k in ["exception", "module", "offset", "game_thread", "protocol", "windows"] {
                    v[k] = serde_json::Value::Null;
                }
                v["kind"] = "none".into();
            }),
            Err("bad kind"),
            "session_seconds is a crash field"
        );
        assert_eq!(with(|v| v["log"] = "x".repeat(LOG_MAX + 1).into()), Err("log too long"));
        assert_eq!(
            with(|v| v["nick"] = "someone".into()),
            Err("not a report"),
            "unknown fields are refused"
        );
        assert_eq!(parse(b"{"), Err("not a report"));
    }
}
