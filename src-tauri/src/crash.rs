//! Sessions that ended abnormally, from the files the client leaves (docs/crash-reports.md): a session marker that
//! outlived its process, and the report folder paired with it. Sending one is report.rs, and only with the player's
//! approval.

use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::lock;
use crate::report::Outgoing;

const MARKER_MAX: u64 = 4 * 1024;
const REPORT_MAX: u64 = 16 * 1024;
/// Report folders looked at; the client keeps 10.
const FOLDERS_MAX: usize = 64;
const MARKERS_MAX: usize = 256;
/// Seconds between 1601-01-01 and 1970-01-01: `FILETIME` to Unix time.
const FILETIME_UNIX: u64 = 11_644_473_600;

#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
struct Marker {
    format: u32,
    pid: u32,
    process_start: u64,
    client: String,
    #[serde(default)]
    build: Option<String>,
    log: String,
}

#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
struct Report {
    format: u32,
    kind: String,
    pid: u32,
    process_start: u64,
    session_seconds: u64,
    client: String,
    #[serde(default)]
    build: Option<String>,
    protocol: u32,
    windows: String,
    exception: Option<String>,
    module: String,
    offset: String,
    #[serde(default)]
    game_thread: bool,
    /// File names, null when the client couldn't write them.
    dump: Option<String>,
    log: Option<String>,
}

/// What the crash dialog shows. Every text comes from a file on disk and is checked before it gets here.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CrashView {
    /// crash, hang, or none: the session ended without a report.
    kind: &'static str,
    /// The launcher saw the game end; otherwise the leftovers were found later.
    live: bool,
    /// The server of the session the launcher ran, as the page names it.
    server: Option<String>,
    /// Unix seconds: when it ended, or for `none` when the log was last written (the start if unknown).
    time: u64,
    session_seconds: Option<u64>,
    exception: Option<String>,
    module: Option<String>,
    offset: Option<String>,
    client: String,
    protocol: Option<u32>,
    windows: Option<String>,
    /// The report folder's name in `Crashes`.
    report: Option<String>,
    /// The log's file name in `Logs`.
    log: String,
    /// The report folder holds a dump / the end of the log.
    dump_saved: bool,
    log_saved: bool,
    /// Other sessions found ended abnormally.
    earlier: usize,
    /// The report that can be sent, as it would be; null when sending isn't possible.
    pub outgoing: Option<Outgoing>,
}

/// What a report about the newest abnormal session is made of: the checked fields and the files to attach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// crash, hang or none, as in [`CrashView`].
    pub kind: &'static str,
    pub client: String,
    pub build: Option<String>,
    pub protocol: Option<u32>,
    pub windows: Option<String>,
    pub session_seconds: Option<u64>,
    pub exception: Option<String>,
    pub module: Option<String>,
    pub offset: Option<String>,
    pub game_thread: Option<bool>,
    /// The end of the log to send: the report's `client.log`, or the session log when no live session writes to it.
    pub log: Option<PathBuf>,
    pub dump: Option<PathBuf>,
}

/// One abnormal session: its marker, its file, and its report if the client wrote one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Found {
    marker: Marker,
    marker_path: PathBuf,
    report: Option<(String, Report)>,
    log_written: Option<u64>,
    /// No running session writes to the marker's log: it is this session's.
    log_free: bool,
}

/// The game the launcher's own watcher saw end, and the server it was on.
struct Ended {
    pid: u32,
    server: Option<String>,
}

pub struct Crashes {
    /// `%LOCALAPPDATA%\DarqlineMP`, where the client keeps `Logs` and `Crashes` whatever the launcher's data folder.
    dir: PathBuf,
    /// Games this launcher closed itself, by pid and creation time: without a report, not a crash.
    closed: Mutex<Vec<(u32, u64)>>,
    ended: Mutex<Option<Ended>>,
}

impl Crashes {
    pub fn new(dir: PathBuf) -> Crashes {
        Crashes {
            dir,
            closed: Mutex::new(Vec::new()),
            ended: Mutex::new(None),
        }
    }

    /// Called before the launcher ends the game process `pid` created at `start`.
    pub fn closing(&self, pid: u32, start: u64) {
        let mut closed = lock(&self.closed);
        if !closed.contains(&(pid, start)) {
            closed.push((pid, start));
        }
    }

    /// The watched game `pid` is gone; `server` names the server it was on, if any.
    pub fn ended(&self, pid: u32, server: Option<String>) {
        *lock(&self.ended) = Some(Ended { pid, server });
    }

    /// The newest abnormal session, if any, with the others counted, and what a report about it is made of. Every
    /// marker it looked at as ended is deleted: each session is reported once. `alive` tells a running process by pid
    /// and creation time.
    pub fn take(&self, alive: impl Fn(u32, u64) -> bool) -> Option<(CrashView, Source)> {
        let ended = lock(&self.ended).take();
        let mut found: Vec<Found> = Vec::new();
        for f in scan(&self.dir, &alive) {
            let id = (f.marker.pid, f.marker.process_start);
            let mut closed = lock(&self.closed);
            let by_us = closed.contains(&id);
            closed.retain(|c| *c != id);
            drop(closed);
            // A game the launcher closed left its marker; only a report (a hang) makes it worth showing.
            if f.report.is_none() && by_us {
                let _ = fs::remove_file(&f.marker_path);
                continue;
            }
            found.push(f);
        }
        found.sort_by_key(|f| std::cmp::Reverse(f.marker.process_start));
        for f in &found {
            let _ = fs::remove_file(&f.marker_path);
        }
        let newest = found.first()?;
        let live = ended.as_ref().is_some_and(|e| e.pid == newest.marker.pid);
        let server = ended.filter(|_| live).and_then(|e| e.server);
        Some((view(newest, live, server, found.len() - 1), self.source(newest)))
    }

    fn source(&self, f: &Found) -> Source {
        let session_log = (f.log_free && f.log_written.is_some()).then(|| self.dir.join("Logs").join(&f.marker.log));
        match &f.report {
            Some((name, r)) => {
                let folder = self.dir.join("Crashes").join(name);
                Source {
                    kind: if r.kind == "hang" { "hang" } else { "crash" },
                    client: r.client.clone(),
                    build: r.build.clone(),
                    protocol: Some(r.protocol),
                    windows: Some(r.windows.clone()),
                    session_seconds: Some(r.session_seconds),
                    exception: r.exception.clone(),
                    module: Some(r.module.clone()),
                    offset: Some(r.offset.clone()),
                    game_thread: Some(r.game_thread),
                    log: r.log.as_ref().map(|l| folder.join(l)).or(session_log),
                    dump: r.dump.as_ref().map(|d| folder.join(d)),
                }
            }
            None => Source {
                kind: "none",
                client: f.marker.client.clone(),
                build: f.marker.build.clone(),
                protocol: None,
                windows: None,
                session_seconds: None,
                exception: None,
                module: None,
                offset: None,
                game_thread: None,
                log: session_log,
                dump: None,
            },
        }
    }

    /// `Crashes` or `Logs`, or one report folder in `Crashes`; created if missing, so it always opens.
    pub fn folder(&self, kind: &str, report: Option<&str>) -> Result<PathBuf, String> {
        let dir = match (kind, report) {
            ("crashes", None) => self.dir.join("Crashes"),
            ("crashes", Some(name)) if is_report_name(name) => self.dir.join("Crashes").join(name),
            ("logs", None) => self.dir.join("Logs"),
            _ => return Err("unknown folder".into()),
        };
        if report.is_none() {
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        } else if !dir.is_dir() {
            return Err("the report folder is gone".into());
        }
        Ok(dir)
    }
}

fn filetime_to_unix(ft: u64) -> u64 {
    (ft / 10_000_000).saturating_sub(FILETIME_UNIX)
}

fn view(f: &Found, live: bool, server: Option<String>, earlier: usize) -> CrashView {
    let start = filetime_to_unix(f.marker.process_start);
    match &f.report {
        Some((name, r)) => CrashView {
            kind: if r.kind == "hang" { "hang" } else { "crash" },
            live,
            server,
            time: start + r.session_seconds,
            session_seconds: Some(r.session_seconds),
            exception: r.exception.clone(),
            module: Some(r.module.clone()),
            offset: Some(r.offset.clone()),
            client: r.client.clone(),
            protocol: Some(r.protocol),
            windows: Some(r.windows.clone()),
            report: Some(name.clone()),
            log: f.marker.log.clone(),
            dump_saved: r.dump.is_some(),
            log_saved: r.log.is_some(),
            earlier,
            outgoing: None,
        },
        None => CrashView {
            kind: "none",
            live,
            server,
            time: f.log_written.unwrap_or(start),
            session_seconds: None,
            exception: None,
            module: None,
            offset: None,
            client: f.marker.client.clone(),
            protocol: None,
            windows: None,
            report: None,
            log: f.marker.log.clone(),
            dump_saved: false,
            log_saved: f.log_written.is_some(),
            earlier,
            outgoing: None,
        },
    }
}

/// Markers of processes that are gone, each with its report if one matches.
fn scan(dir: &Path, alive: &impl Fn(u32, u64) -> bool) -> Vec<Found> {
    let logs = dir.join("Logs");
    let Ok(entries) = fs::read_dir(&logs) else {
        return Vec::new();
    };
    let mut reports: Option<Vec<(String, Report)>> = None;
    let mut found = Vec::new();
    // Logs that running sessions write to: the default name is shared by every session started without the launcher.
    let mut busy_logs = HashSet::new();
    for entry in entries.flatten().take(MARKERS_MAX) {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !is_marker_name(name) {
            continue;
        }
        let path = entry.path();
        let Some(marker) = read_limited(&path, MARKER_MAX).and_then(|b| parse_marker(&b)) else {
            continue;
        };
        if alive(marker.pid, marker.process_start) {
            busy_logs.insert(marker.log.to_ascii_lowercase());
            continue;
        }
        let reports = reports.get_or_insert_with(|| read_reports(&dir.join("Crashes")));
        let report = reports
            .iter()
            .find(|(_, r)| r.pid == marker.pid && r.process_start == marker.process_start)
            .cloned();
        let log_written = fs::metadata(logs.join(&marker.log))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        found.push(Found {
            marker,
            marker_path: path,
            report,
            log_written,
            log_free: true,
        });
    }
    for f in &mut found {
        f.log_free = !busy_logs.contains(&f.marker.log.to_ascii_lowercase());
    }
    found
}

fn read_reports(crashes: &Path) -> Vec<(String, Report)> {
    let Ok(entries) = fs::read_dir(crashes) else {
        return Vec::new();
    };
    entries
        .flatten()
        .take(FOLDERS_MAX)
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            if !is_report_name(&name) {
                return None;
            }
            let report = parse_report(&read_limited(&e.path().join("report.json"), REPORT_MAX)?)?;
            Some((name, report))
        })
        .collect()
}

fn read_limited(path: &Path, max: u64) -> Option<Vec<u8>> {
    let file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > max {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= max).then_some(bytes)
}

/// `session-<pid>-<start>.json`, digits only.
fn is_marker_name(name: &str) -> bool {
    let Some(mid) = name.strip_prefix("session-").and_then(|s| s.strip_suffix(".json")) else {
        return false;
    };
    let mut parts = mid.split('-');
    let digits =
        |s: Option<&str>| s.is_some_and(|s| !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit()));
    digits(parts.next()) && digits(parts.next()) && parts.next().is_none()
}

/// A report folder name: letters, digits, `-` and `_` only, so it can't leave `Crashes`.
fn is_report_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A plain file name for the page: no path, no control characters.
fn is_file_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars().count() <= 64
        && !s.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
        && s != "."
        && s != ".."
}

fn is_hex(s: &str) -> bool {
    s.len() > 2 && s.len() <= 18 && s.starts_with("0x") && s[2..].bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_short_text(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_graphic())
}

fn parse_marker(bytes: &[u8]) -> Option<Marker> {
    let m: Marker = serde_json::from_slice(bytes).ok()?;
    let build_ok = m.build.as_deref().is_none_or(|b| is_short_text(b, 64));
    (m.format == 1 && is_short_text(&m.client, 32) && build_ok && is_file_name(&m.log)).then_some(m)
}

fn parse_report(bytes: &[u8]) -> Option<Report> {
    let r: Report = serde_json::from_slice(bytes).ok()?;
    let ok = r.format == 1
        && matches!(r.kind.as_str(), "crash" | "hang")
        && is_short_text(&r.client, 32)
        && is_short_text(&r.windows, 32)
        && r.build.as_deref().is_none_or(|b| is_short_text(b, 64))
        && (r.module.is_empty() || is_file_name(&r.module))
        && is_hex(&r.offset)
        && r.dump.as_deref().is_none_or(|d| d == "crash.dmp")
        && r.log.as_deref().is_none_or(|l| l == "client.log")
        && match r.kind.as_str() {
            "crash" => r.exception.as_deref().is_some_and(is_hex),
            _ => r.exception.is_none(),
        };
    ok.then_some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("darqlinemp-crash-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("Logs")).expect("logs");
        fs::create_dir_all(dir.join("Crashes")).expect("crashes");
        dir
    }

    /// 2026-11-07 15:00:00 UTC as a FILETIME.
    const START: u64 = (1_794_063_600 + FILETIME_UNIX) * 10_000_000;

    fn marker(dir: &Path, pid: u32, start: u64) -> PathBuf {
        let path = dir.join("Logs").join(format!("session-{pid}-{start}.json"));
        fs::write(
            &path,
            format!(
                r#"{{"format":1,"pid":{pid},"process_start":{start},"client":"0.1.0-alpha.3","build":"dev","log":"darqlinemp_{pid}.log"}}"#
            ),
        )
        .expect("marker");
        path
    }

    fn report(dir: &Path, folder: &str, pid: u32, start: u64, kind: &str) {
        let d = dir.join("Crashes").join(folder);
        fs::create_dir_all(&d).expect("folder");
        let exception = if kind == "crash" { r#""0xC0000005""# } else { "null" };
        fs::write(
            d.join("report.json"),
            format!(
                r#"{{"format":1,"kind":"{kind}","time":"2026-11-07T15:00:51Z","pid":{pid},"process_start":{start},"session_seconds":51,"client":"0.1.0-alpha.3","build":"dev","protocol":140,"windows":"10.0.26200","exception":{exception},"module":"darqlinemp_client.dll","offset":"0x16F47E","game_thread":true,"dump":"crash.dmp","log":null,"extra":1}}"#
            ),
        )
        .expect("report");
    }

    #[test]
    fn pairs_a_dead_marker_with_its_report_and_skips_live_ones() {
        let dir = temp_dir("pair");
        let dead = marker(&dir, 100, START);
        let live = marker(&dir, 200, START + 1);
        report(&dir, "2026-11-07_15-00-51-100", 100, START, "crash");
        // Same pid, another process: not this session's report.
        report(&dir, "2026-11-07_14-00-00-100", 100, START - 1, "hang");
        let c = Crashes::new(dir.clone());
        let (v, src) = c.take(|pid, start| pid == 200 && start == START + 1).expect("found");
        assert_eq!(v.kind, "crash");
        assert_eq!(v.report.as_deref(), Some("2026-11-07_15-00-51-100"));
        assert_eq!(v.exception.as_deref(), Some("0xC0000005"));
        assert_eq!(v.time, 1_794_063_600 + 51);
        assert_eq!((v.earlier, v.live), (0, false));
        assert!(v.dump_saved && !v.log_saved);
        let folder = dir.join("Crashes/2026-11-07_15-00-51-100");
        assert_eq!(
            (src.kind, src.game_thread, src.build.as_deref()),
            ("crash", Some(true), Some("dev"))
        );
        assert_eq!((src.dump, src.log), (Some(folder.join("crash.dmp")), None));
        assert!(!dead.exists(), "a shown marker is deleted");
        assert!(live.exists(), "a live session stays");
        assert!(dir.join("Crashes/2026-11-07_15-00-51-100").exists(), "reports stay");
        assert_eq!(c.take(|pid, _| pid == 200), None, "nothing twice");
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn newest_first_and_others_counted() {
        let dir = temp_dir("newest");
        marker(&dir, 1, START);
        marker(&dir, 2, START + 10);
        marker(&dir, 3, START + 5);
        let c = Crashes::new(dir.clone());
        c.ended(2, Some("Local Freeroam".into()));
        let (v, src) = c.take(|_, _| false).expect("found");
        assert_eq!((v.kind, v.earlier, v.live), ("none", 2, true));
        assert_eq!(v.log, "darqlinemp_2.log");
        assert_eq!(v.server.as_deref(), Some("Local Freeroam"));
        assert_eq!(
            (src.kind, src.build.as_deref(), src.log, src.dump),
            ("none", Some("dev"), None, None)
        );
        assert_eq!(c.take(|_, _| false), None);
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn the_session_log_goes_only_when_no_live_session_writes_to_it() {
        let dir = temp_dir("busylog");
        let logs = dir.join("Logs");
        fs::write(logs.join("darqlinemp_1.log"), b"one").expect("log");
        fs::write(logs.join("darqlinemp_2.log"), b"two").expect("log");
        marker(&dir, 1, START);
        let c = Crashes::new(dir.clone());
        let (_, src) = c.take(|_, _| false).expect("found");
        assert_eq!(src.log, Some(logs.join("darqlinemp_1.log")));
        // A dead session and a live one with the same log name: the file is the live one's now.
        marker(&dir, 2, START + 1);
        fs::write(
            logs.join(format!("session-3-{}.json", START + 2)),
            format!(
                r#"{{"format":1,"pid":3,"process_start":{},"client":"c","log":"DARQLINEMP_2.log"}}"#,
                START + 2
            ),
        )
        .expect("live");
        let (v, src) = c.take(|pid, _| pid == 3).expect("found");
        assert!(v.log_saved);
        assert_eq!(src.log, None);
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn a_game_the_launcher_closed_is_not_a_crash_unless_it_left_a_report() {
        let dir = temp_dir("closed");
        let quiet = marker(&dir, 7, START);
        marker(&dir, 8, START + 1);
        report(&dir, "hang-8", 8, START + 1, "hang");
        let c = Crashes::new(dir.clone());
        c.closing(7, START);
        c.closing(7, START + 1); // the same pid later: another process
        c.closing(8, START + 1);
        let (v, _) = c.take(|_, _| false).expect("the hang");
        assert_eq!((v.kind, v.earlier), ("hang", 0));
        assert_eq!(v.exception, None);
        assert!(!quiet.exists(), "the closed game's marker is dropped");
        assert_eq!(*lock(&c.closed), vec![(7, START + 1)], "matched entries are retired");
        // The pid comes back as a game killed from outside: that is a crash.
        marker(&dir, 7, START + 2);
        assert_eq!(c.take(|_, _| false).map(|(v, _)| v.kind), Some("none"));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn bad_files_are_skipped() {
        let dir = temp_dir("bad");
        let logs = dir.join("Logs");
        fs::write(logs.join("session-1-2.json"), b"{not json").expect("w");
        fs::write(
            logs.join("session-3-4.json"),
            br#"{"format":2,"pid":3,"process_start":4,"client":"x","log":"a.log"}"#,
        )
        .expect("w");
        fs::write(
            logs.join("session-5-6.json"),
            br#"{"format":1,"pid":5,"process_start":6,"client":"x","log":"..\\a"}"#,
        )
        .expect("w");
        fs::write(logs.join("session-7-8.json"), vec![b' '; 5000]).expect("w");
        fs::write(
            logs.join("session-x-8.json"),
            br#"{"format":1,"pid":9,"process_start":8,"client":"x","log":"a.log"}"#,
        )
        .expect("w");
        assert_eq!(Crashes::new(dir.clone()).take(|_, _| false), None);
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn a_report_with_bad_fields_counts_as_none() {
        let dir = temp_dir("badreport");
        marker(&dir, 1, START);
        let d = dir.join("Crashes/r1");
        fs::create_dir_all(&d).expect("dir");
        fs::write(
            d.join("report.json"),
            format!(
                r#"{{"format":1,"kind":"crash","pid":1,"process_start":{START},"session_seconds":1,"client":"c","protocol":140,"windows":"10","exception":"<b>","module":"a.dll","offset":"0x1"}}"#
            ),
        )
        .expect("w");
        let (v, _) = Crashes::new(dir.clone()).take(|_, _| false).expect("found");
        assert_eq!((v.kind, v.report), ("none", None));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn folders_stay_inside_the_data_folder() {
        let dir = temp_dir("folders");
        let c = Crashes::new(dir.clone());
        assert_eq!(c.folder("logs", None), Ok(dir.join("Logs")));
        assert!(c.folder("crashes", Some("..")).is_err());
        assert!(c.folder("crashes", Some("a\\b")).is_err());
        assert!(c.folder("crashes", Some("missing")).is_err());
        assert!(c.folder("other", None).is_err());
        fs::create_dir_all(dir.join("Crashes/r1")).expect("dir");
        assert_eq!(c.folder("crashes", Some("r1")), Ok(dir.join("Crashes/r1")));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn names() {
        assert!(is_marker_name("session-9552-134385372737298457.json"));
        assert!(!is_marker_name("session-9552.json"));
        assert!(!is_marker_name("session-1-2-3.json"));
        assert!(!is_marker_name("session--2.json"));
        assert!(is_report_name("2026-11-07_15-02-05-9552-2"));
        assert!(!is_report_name("."));
        assert!(is_hex("0x16F47E") && !is_hex("0x") && !is_hex("16F4"));
    }
}
