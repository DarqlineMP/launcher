//! Sending a crash report the player approved (docs/crash-reports.md §Sending). The report is built once, shown to the
//! player in full, and exactly that is sent; the memory dump goes only when the player ticks it for this report.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::crash::Source;
use crate::scrub::{self, Known};
use crate::settings::Settings;
use crate::{Launcher, commands, lock, servers, update};

pub const REPORTS_URL: &str = "https://api.darqline.com/v1/crash-reports";
/// The end of the log sent at most; the receiver refuses more.
const LOG_MAX: u64 = 1 << 20;
/// The receiver's limit on the whole `report` part, and what of it the JSON-escaped log may take.
const REPORT_MAX: usize = (LOG_MAX as usize) * 3 / 2;
const LOG_JSON_MAX: usize = REPORT_MAX - (64 << 10);
pub const DUMP_MAX: u64 = 32 << 20;
/// The first Privacy Notice that describes sending: until the player acknowledged it, nothing can be sent.
const PRIVACY_SENDING: (u32, u32) = (1, 1);

/// The `report` part, as docs/crash-reports.md §Sending describes it.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
struct Payload {
    format: u32,
    installation: String,
    launcher: &'static str,
    game: Option<String>,
    kind: &'static str,
    client: String,
    build: Option<String>,
    protocol: Option<u32>,
    windows: Option<String>,
    session_seconds: Option<u64>,
    exception: Option<String>,
    module: Option<String>,
    offset: Option<String>,
    game_thread: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    log: Option<String>,
}

/// What the crash dialog shows of a report before it is sent.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Outgoing {
    token: u64,
    /// The report's fields as they will be sent, without the log.
    report: String,
    /// The cleaned end of the log, as it will be sent.
    log: Option<String>,
    dump: Option<Dump>,
    /// The player chose to have reports sent without asking.
    auto: bool,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Dump {
    name: String,
    size: u64,
    /// Larger than the service takes: it can't be sent.
    too_large: bool,
}

struct Prepared {
    token: u64,
    payload: Payload,
    dump: Option<(PathBuf, u64)>,
}

#[derive(Default)]
pub struct Reports {
    prepared: Mutex<Option<Prepared>>,
    next: Mutex<u64>,
}

/// Where reports go. A Debug launcher can be pointed at a local receiver.
fn url() -> String {
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("DARQLINEMP_REPORTS_URL") {
        return url;
    }
    REPORTS_URL.to_string()
}

fn version_at_least(v: &str, min: (u32, u32)) -> bool {
    let mut parts = v.split('.').map(|p| p.parse::<u32>().ok());
    match (parts.next().flatten(), parts.next().flatten().or(Some(0))) {
        (Some(major), Some(minor)) => (major, minor) >= min,
        _ => false,
    }
}

/// Sending is possible once the player acknowledged a Privacy Notice that describes it.
pub fn available(settings: &Settings) -> bool {
    settings
        .acknowledged_privacy
        .as_deref()
        .is_some_and(|v| version_at_least(v, PRIVACY_SENDING))
}

pub fn new_installation_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The last `max` bytes of a file from the start of a line, as text.
fn tail(path: &Path, max: u64) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(max);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    // A cut line is dropped whole.
    let text = if start > 0 {
        text.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        &text
    };
    Some(keep_end(text.to_string(), max))
}

/// Drops whole lines from the start until `text` fits in `max` bytes: lossy decoding and placeholders can make the text
/// longer than the bytes read.
fn keep_end(mut text: String, max: u64) -> String {
    while text.len() as u64 > max {
        let cut = text.find('\n').map_or(text.len(), |i| i + 1);
        text.drain(..cut);
    }
    text
}

fn escaped_len(line: &str) -> usize {
    serde_json::to_string(line).map_or(usize::MAX / 2, |j| j.len() - 2)
}

/// Drops whole lines from the start until `text`, JSON-escaped with its quotes, fits in `max` bytes: backslashes of
/// Windows paths and control characters grow when escaped.
fn fit_escaped(text: String, max: usize) -> String {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut total = 2 + lines.iter().map(|l| escaped_len(l)).sum::<usize>();
    let mut skip = 0;
    while total > max && skip < lines.len() {
        total -= escaped_len(lines[skip]);
        skip += 1;
    }
    lines[skip..].concat()
}

/// What the scrubber is told besides the log: the nickname and every server this launcher knows.
fn known(launcher: &Launcher, settings: &Settings) -> Known {
    let mut hosts: Vec<String> = settings
        .recent
        .iter()
        .chain(&settings.favorites)
        .map(|s| s.host.clone())
        .collect();
    hosts.extend(servers::all(launcher).into_iter().map(|s| s.host));
    Known {
        nicks: vec![settings.nick.clone()],
        hosts,
        user: std::env::var("USERNAME").ok(),
    }
}

/// The supported build of the chosen game, as the client manifest names it.
fn game_build(launcher: &Launcher, settings: &Settings) -> Option<String> {
    let exe = settings.game.as_ref()?.exe.clone();
    let sha256 = commands::game_hash(&exe).ok()?;
    let client = launcher.client().ok()?;
    client.manifest.game_build(&sha256).map(|b| b.name.clone())
}

fn build_payload(source: &Source, installation: String, game: Option<String>, known: &Known) -> Payload {
    Payload {
        format: 1,
        installation,
        launcher: env!("CARGO_PKG_VERSION"),
        game,
        kind: source.kind,
        client: source.client.clone(),
        build: source.build.clone(),
        protocol: source.protocol,
        windows: source.windows.clone(),
        session_seconds: source.session_seconds,
        exception: source.exception.clone(),
        module: source.module.clone(),
        offset: source.offset.clone(),
        game_thread: source.game_thread,
        log: source
            .log
            .as_deref()
            .and_then(|p| tail(p, LOG_MAX))
            .map(|l| fit_escaped(keep_end(scrub::scrub(&l, known), LOG_MAX), LOG_JSON_MAX))
            .filter(|l| !l.is_empty()),
    }
}

/// Builds the report about `source` and keeps it for `send`; None when sending isn't possible. Reads files and hashes
/// the game: not on the UI thread.
pub fn prepare(app: &AppHandle, source: &Source) -> Option<Outgoing> {
    let launcher = app.state::<Launcher>();
    let settings = launcher.settings();
    if !available(&settings) {
        return None;
    }
    // A new ID is kept only once a report goes with it.
    let installation = settings
        .installation_id
        .clone()
        .or_else(|| new_installation_id().ok())?;
    let payload = build_payload(
        source,
        installation,
        game_build(&launcher, &settings),
        &known(&launcher, &settings),
    );
    let dump = source
        .dump
        .as_ref()
        .and_then(|p| Some((p.clone(), fs::metadata(p).ok()?.len())));
    let reports = app.state::<Reports>();
    let token = {
        let mut next = lock(&reports.next);
        *next += 1;
        *next
    };
    let shown = Payload {
        log: None,
        ..payload.clone()
    };
    let outgoing = Outgoing {
        token,
        report: serde_json::to_string_pretty(&shown).ok()?,
        log: payload.log.clone(),
        dump: dump.as_ref().map(|(p, size)| Dump {
            name: p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            size: *size,
            too_large: *size > DUMP_MAX,
        }),
        auto: settings.send_reports,
    };
    *lock(&reports.prepared) = Some(Prepared { token, payload, dump });
    Some(outgoing)
}

/// Sends the report shown as `token`, with the memory dump if `with_dump`. `always` turns on sending without asking.
pub async fn send(app: &AppHandle, token: u64, with_dump: bool, always: bool) -> Result<(), String> {
    let launcher = app.state::<Launcher>();
    if !available(&launcher.settings()) {
        return Err("sending reports isn't available yet".into());
    }
    let reports = app.state::<Reports>();
    let (payload, dump) = {
        let prepared = lock(&reports.prepared);
        match prepared.as_ref() {
            Some(p) if p.token == token => (p.payload.clone(), p.dump.clone()),
            _ => return Err("this report is no longer available".into()),
        }
    };
    if launcher
        .settings()
        .installation_id
        .is_some_and(|id| id != payload.installation)
    {
        return Err("the installation ID changed since the report was shown".into());
    }
    let dump = match (with_dump, dump) {
        (true, Some((path, size))) => Some(
            tauri::async_runtime::spawn_blocking(move || read_dump(&path, size))
                .await
                .map_err(|e| e.to_string())??,
        ),
        (true, None) => return Err("this report has no memory dump".into()),
        (false, _) => None,
    };
    upload(&url(), &payload, dump).await?;
    *lock(&reports.prepared) = None;
    // Only a report that went keeps its ID and the choice made with it.
    launcher.update_settings(|s| {
        s.installation_id.get_or_insert(payload.installation);
        if always {
            s.send_reports = true;
        }
    })
}

/// Forgets the installation ID; the next report sent gets a new one. A report shown with the old ID is dropped.
pub fn reset_installation(app: &AppHandle) -> Result<(), String> {
    let reports = app.state::<Reports>();
    *lock(&reports.prepared) = None;
    app.state::<Launcher>().update_settings(|s| s.installation_id = None)
}

fn read_dump(path: &Path, shown: u64) -> Result<Vec<u8>, String> {
    if shown > DUMP_MAX {
        return Err("the memory dump is too large to send".into());
    }
    let bytes = fs::read(path).map_err(|e| format!("couldn't read the memory dump: {e}"))?;
    if bytes.len() as u64 != shown || !bytes.starts_with(b"MDMP") {
        return Err("the memory dump changed since it was shown".into());
    }
    Ok(bytes)
}

async fn upload(url: &str, payload: &Payload, dump: Option<Vec<u8>>) -> Result<(), String> {
    if !update::allowed(url) {
        return Err(format!("{url} is not https"));
    }
    let http = update::http().map_err(|e| format!("{e:?}"))?;
    let json = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
    let part = |bytes: Vec<u8>, mime: &str| reqwest::multipart::Part::bytes(bytes).mime_str(mime);
    let mut form =
        reqwest::multipart::Form::new().part("report", part(json, "application/json").map_err(|e| e.to_string())?);
    if let Some(d) = dump {
        form = form.part(
            "dump",
            part(d, "application/octet-stream")
                .map_err(|e| e.to_string())?
                .file_name("crash.dmp"),
        );
    }
    let response = http
        .post(url)
        .multipart(form)
        .send()
        .await
        .map_err(|e| format!("couldn't reach the report service: {}", e.without_url()))?;
    match response.status().as_u16() {
        200..=299 => Ok(()),
        429 => Err("too many reports were sent from this network or installation; try again later".into()),
        503 => Err("the report service is busy; try again later".into()),
        413 => Err("the report is larger than the service takes".into()),
        code => Err(format!("the report service refused the report ({code})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("darqlinemp-report-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("dir");
        dir
    }

    fn source(dir: &Path) -> Source {
        Source {
            kind: "crash",
            client: "0.1.0-alpha.9".into(),
            build: Some("dev".into()),
            protocol: Some(142),
            windows: Some("10.0.26200".into()),
            session_seconds: Some(51),
            exception: Some("0xC0000005".into()),
            module: Some("darqlinemp_client.dll".into()),
            offset: Some("0x16F47E".into()),
            game_thread: Some(true),
            log: Some(dir.join("client.log")),
            dump: Some(dir.join("crash.dmp")),
        }
    }

    #[test]
    fn versions_and_tails() {
        assert!(version_at_least("1.1", (1, 1)) && version_at_least("2", (1, 1)) && version_at_least("1.10", (1, 1)));
        assert!(!version_at_least("1.0", (1, 1)) && !version_at_least("x", (1, 1)));
        let dir = temp("tail");
        let path = dir.join("a.log");
        fs::write(&path, "first line\nsecond\nthird\n").expect("w");
        assert_eq!(tail(&path, 100).as_deref(), Some("first line\nsecond\nthird\n"));
        assert_eq!(tail(&path, 10).as_deref(), Some("third\n"), "a cut line is dropped");
        assert_eq!(tail(&dir.join("missing"), 10), None);
        assert_eq!(keep_end("<nick> joined\nok\n".into(), 5), "ok\n");
        // `a\b⏎` escapes to 6 bytes, `c⏎` to 3, the quotes add 2.
        assert_eq!(fit_escaped("a\\b\nc\n".into(), 11), "a\\b\nc\n");
        assert_eq!(fit_escaped("a\\b\nc\n".into(), 10), "c\n");
        let paths = "C:\\x\\y\\z\n".repeat(200_000);
        let fitted = fit_escaped(keep_end(paths, LOG_MAX), LOG_JSON_MAX);
        assert!(serde_json::to_string(&fitted).expect("json").len() <= LOG_JSON_MAX);
        assert_eq!(new_installation_id().expect("id").len(), 32);
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    /// The launcher's upload against the real receiver: the stored report is what was built, cleaned.
    #[tokio::test]
    async fn upload_reaches_the_receiver() {
        let dir = temp("upload");
        fs::write(
            dir.join("client.log"),
            "[13:38:59] [INFO] [CFG] C:\\Users\\someone\\x.cfg -> nick='Player1' server=10.1.2.3:23277\n",
        )
        .expect("log");
        fs::write(dir.join("crash.dmp"), b"MDMP\x93\xa7\x00\x00").expect("dump");
        let known = Known::default();
        let payload = build_payload(
            &source(&dir),
            "0123456789abcdef0123456789abcdef".into(),
            Some("1.112".into()),
            &known,
        );
        let log = payload.log.clone().expect("log");
        assert!(
            !log.contains("Player1") && !log.contains("10.1.2.3") && !log.contains("someone"),
            "{log}"
        );

        let store_dir = dir.join("store");
        let store = Arc::new(darqlinemp_reports::store::Store::open(store_dir.clone(), 1 << 20).expect("store"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!(
            "http://{}{}",
            listener.local_addr().expect("addr"),
            darqlinemp_reports::PATH
        );
        tokio::spawn(darqlinemp_reports::serve(
            listener,
            store.clone(),
            std::future::pending(),
        ));

        let dump = read_dump(&dir.join("crash.dmp"), 8).expect("dump");
        upload(&url, &payload, Some(dump)).await.expect("upload");
        let day = fs::read_dir(&store_dir)
            .expect("store")
            .flatten()
            .find(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .expect("day")
            .path();
        let folder = fs::read_dir(day).expect("day").flatten().next().expect("report").path();
        let stored: serde_json::Value =
            serde_json::from_slice(&fs::read(folder.join("report.json")).expect("read")).expect("json");
        assert_eq!(stored["log"], log.as_str());
        assert_eq!(
            (stored["kind"].as_str(), stored["game"].as_str()),
            (Some("crash"), Some("1.112"))
        );
        assert_eq!(
            fs::read(folder.join("crash.dmp")).expect("dump"),
            b"MDMP\x93\xa7\x00\x00"
        );

        assert!(
            read_dump(&dir.join("crash.dmp"), 9).is_err(),
            "a changed dump is refused"
        );
        let mut bad = payload.clone();
        bad.installation = "nope".into();
        assert!(upload(&url, &bad, None).await.is_err());
        fs::remove_dir_all(&dir).expect("cleanup");
    }
}
