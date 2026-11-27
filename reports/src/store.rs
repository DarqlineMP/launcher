//! Reports on disk: `<dir>/<YYYY-MM-DD>/<id>/report.json` and `crash.dmp`, the date being the UTC day of receipt. A
//! report is written under `.incoming` and renamed into place, so the sweep and `delete` never see half of one. Nothing
//! about the sender's connection is stored.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;

use crate::report::{self, Report};

/// Days a report is kept, and its minidump: the Privacy Notice promises both.
pub const KEEP_DAYS: i64 = 90;
pub const KEEP_DUMP_DAYS: i64 = 30;
const INCOMING: &str = ".incoming";
const REPORT_FILE: &str = "report.json";
const DUMP_FILE: &str = "crash.dmp";

#[derive(Debug, PartialEq, Eq)]
pub enum SaveError {
    /// Storing it would pass the quota.
    Full,
    Io(String),
}

#[derive(Serialize)]
struct Stored<'a> {
    /// UTC, ISO 8601.
    received: String,
    dump: bool,
    #[serde(flatten)]
    report: &'a Report,
}

pub struct Store {
    dir: PathBuf,
    quota: u64,
    /// Bytes under `dir`; held while a report is written, so two uploads can't both pass the quota.
    used: Mutex<u64>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Store {
    /// Creates `dir` if needed.
    pub fn open(dir: PathBuf, quota: u64) -> io::Result<Store> {
        fs::create_dir_all(&dir)?;
        let used = size_of(&dir);
        Ok(Store {
            dir,
            quota,
            used: Mutex::new(used),
        })
    }

    /// Drops what an interrupted write left in `.incoming`: only before serving, as a running receiver writes there.
    pub fn drop_incoming(&self) -> io::Result<()> {
        let incoming = self.dir.join(INCOMING);
        if incoming.exists() {
            fs::remove_dir_all(&incoming)?;
        }
        *lock(&self.used) = size_of(&self.dir);
        Ok(())
    }

    pub fn used(&self) -> u64 {
        *lock(&self.used)
    }

    /// Stores a checked report and returns its id.
    pub fn save(&self, report: &Report, dump: Option<&[u8]>, now: u64) -> Result<String, SaveError> {
        let io = |e: io::Error| SaveError::Io(e.to_string());
        let json = serde_json::to_vec_pretty(&Stored {
            received: iso_time(now),
            dump: dump.is_some(),
            report,
        })
        .map_err(|e| SaveError::Io(e.to_string()))?;
        let size = json.len() as u64 + dump.map_or(0, |d| d.len() as u64);
        let mut used = lock(&self.used);
        if *used + size > self.quota {
            return Err(SaveError::Full);
        }
        let id = random_id().map_err(SaveError::Io)?;
        let tmp = self.dir.join(INCOMING).join(&id);
        let write = || -> io::Result<()> {
            fs::create_dir_all(&tmp)?;
            fs::write(tmp.join(REPORT_FILE), &json)?;
            if let Some(d) = dump {
                fs::write(tmp.join(DUMP_FILE), d)?;
            }
            let day = self.dir.join(date_name(now));
            fs::create_dir_all(&day)?;
            fs::rename(&tmp, day.join(&id))
        };
        if let Err(e) = write() {
            let _ = fs::remove_dir_all(&tmp);
            return Err(io(e));
        }
        *used += size;
        Ok(id)
    }

    /// Removes reports older than [`KEEP_DAYS`] and minidumps older than [`KEEP_DUMP_DAYS`]: (reports, dumps) removed.
    pub fn sweep(&self, now: u64) -> io::Result<(usize, usize)> {
        let today = (now / 86_400) as i64;
        let mut used = lock(&self.used);
        let (mut reports, mut dumps) = (0, 0);
        for (day, path) in self.days()? {
            if day + KEEP_DAYS < today {
                reports += report_dirs(&path).len();
                fs::remove_dir_all(&path)?;
            } else if day + KEEP_DUMP_DAYS < today {
                for r in report_dirs(&path) {
                    let dump = r.join(DUMP_FILE);
                    if dump.exists() {
                        fs::remove_file(dump)?;
                        dumps += 1;
                    }
                }
            }
        }
        *used = size_of(&self.dir);
        Ok((reports, dumps))
    }

    /// Removes every report sent with this installation ID; the number removed.
    pub fn delete(&self, installation: &str) -> io::Result<usize> {
        if !report::installation(installation) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not an installation ID"));
        }
        let mut used = lock(&self.used);
        let mut removed = 0;
        for (_, day) in self.days()? {
            for r in report_dirs(&day) {
                let Ok(bytes) = fs::read(r.join(REPORT_FILE)) else {
                    continue;
                };
                let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                    continue;
                };
                if v["installation"] == installation {
                    fs::remove_dir_all(&r)?;
                    removed += 1;
                }
            }
        }
        *used = size_of(&self.dir);
        Ok(removed)
    }

    /// Day folders with the day they hold, days since 1970-01-01.
    fn days(&self) -> io::Result<Vec<(i64, PathBuf)>> {
        Ok(fs::read_dir(&self.dir)?
            .flatten()
            .filter_map(|e| Some((parse_date(e.file_name().to_str()?)?, e.path())))
            .collect())
    }
}

fn report_dirs(day: &Path) -> Vec<PathBuf> {
    fs::read_dir(day)
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default()
}

fn size_of(path: &Path) -> u64 {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::read_dir(path)
            .map(|d| d.flatten().map(|e| size_of(&e.path())).sum())
            .unwrap_or(0),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

fn random_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// (year, month, day) of a day counted from 1970-01-01, proleptic Gregorian.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from(if m > 2 { m - 3 } else { m + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn date_name(now: u64) -> String {
    let (y, m, d) = civil((now / 86_400) as i64);
    format!("{y:04}-{m:02}-{d:02}")
}

fn parse_date(name: &str) -> Option<i64> {
    let b = name.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = name[0..4].parse().ok()?;
    let m: u32 = name[5..7].parse().ok()?;
    let d: u32 = name[8..10].parse().ok()?;
    let days = days_from_civil(y, m, d);
    // Only a real date round-trips: 2026-02-30 doesn't.
    (civil(days) == (y, m, d)).then_some(days)
}

fn iso_time(now: u64) -> String {
    let s = now % 86_400;
    format!("{}T{:02}:{:02}:{:02}Z", date_name(now), s / 3600, s / 60 % 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-08 12:00:00 UTC.
    const NOW: u64 = 1_794_096_000 + 12 * 3600;
    const DAY: u64 = 86_400;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("darqlinemp-reports-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn report(installation: &str) -> Report {
        let mut v = crate::report::tests::sample();
        v["installation"] = installation.into();
        serde_json::from_value(v).expect("report")
    }

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn dates() {
        assert_eq!(date_name(NOW), "2026-11-08");
        assert_eq!(iso_time(NOW + 3 * 60 + 4), "2026-11-08T12:03:04Z");
        assert_eq!(date_name(0), "1970-01-01");
        assert_eq!(parse_date("2026-11-08"), Some((NOW / DAY) as i64));
        assert_eq!(parse_date("2028-02-29").map(civil), Some((2028, 2, 29)));
        assert_eq!(parse_date("2026-02-30"), None);
        assert_eq!(parse_date(".incoming"), None);
    }

    #[test]
    fn saves_under_the_day_and_keeps_to_the_quota() {
        let dir = temp("save");
        let store = Store::open(dir.clone(), 4096).expect("open");
        let id = store.save(&report(A), Some(b"MDMP...."), NOW).expect("save");
        let folder = dir.join("2026-11-08").join(&id);
        let stored: serde_json::Value =
            serde_json::from_slice(&fs::read(folder.join(REPORT_FILE)).expect("read")).expect("json");
        assert_eq!(stored["received"], "2026-11-08T12:00:00Z");
        assert_eq!(
            (stored["dump"].clone(), stored["installation"].clone()),
            (true.into(), A.into())
        );
        assert_eq!(fs::read(folder.join(DUMP_FILE)).expect("dump"), b"MDMP....");
        assert!(!dir.join(INCOMING).join(&id).exists());
        assert_eq!(store.used(), size_of(&dir));
        assert_eq!(store.save(&report(A), Some(&[0; 4096]), NOW), Err(SaveError::Full));
        // A reopened store counts what is there.
        assert_eq!(Store::open(dir.clone(), 4096).expect("reopen").used(), store.used());
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn sweep_drops_old_dumps_then_old_reports() {
        let dir = temp("sweep");
        let store = Store::open(dir.clone(), 1 << 20).expect("open");
        let old = store.save(&report(A), Some(b"MDMP"), NOW - 91 * DAY).expect("old");
        let month = store.save(&report(A), Some(b"MDMP"), NOW - 31 * DAY).expect("month");
        let fresh = store.save(&report(A), Some(b"MDMP"), NOW - 30 * DAY).expect("fresh");
        assert_eq!(store.sweep(NOW).expect("sweep"), (1, 1));
        let at = |days: u64, id: &str| dir.join(date_name(NOW - days * DAY)).join(id);
        assert!(!at(91, &old).exists());
        assert!(at(31, &month).join(REPORT_FILE).exists() && !at(31, &month).join(DUMP_FILE).exists());
        assert!(at(30, &fresh).join(DUMP_FILE).exists());
        assert_eq!(store.sweep(NOW).expect("again"), (0, 0));
        assert_eq!(store.used(), size_of(&dir));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn deletes_by_installation_only() {
        let dir = temp("delete");
        let store = Store::open(dir.clone(), 1 << 20).expect("open");
        store.save(&report(A), None, NOW).expect("a1");
        store.save(&report(A), None, NOW - 5 * DAY).expect("a2");
        let b = store.save(&report(B), None, NOW).expect("b");
        assert_eq!(store.delete(A).expect("delete"), 2);
        assert!(dir.join("2026-11-08").join(b).exists());
        assert!(store.delete("../x").is_err());
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn leftovers_of_an_interrupted_write_are_dropped() {
        let dir = temp("incoming");
        fs::create_dir_all(dir.join(INCOMING).join("x")).expect("dir");
        fs::write(dir.join(INCOMING).join("x").join(REPORT_FILE), b"{").expect("w");
        let store = Store::open(dir.clone(), 1 << 20).expect("open");
        store.drop_incoming().expect("drop");
        assert!(!dir.join(INCOMING).exists());
        assert_eq!(store.used(), 0);
        fs::remove_dir_all(&dir).expect("cleanup");
    }
}
