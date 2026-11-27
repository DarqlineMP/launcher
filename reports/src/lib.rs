//! The crash report receiver behind `api.darqline.com`: one upload endpoint with size, rate and storage limits. Contract:
//! docs/crash-reports.md §Sending.

pub mod limit;
pub mod report;
pub mod store;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Multipart, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use tokio::sync::Semaphore;

use limit::Limiter;
use report::{DUMP_MAX, REPORT_MAX};
use store::{SaveError, Store};

pub const PATH: &str = "/v1/crash-reports";
/// Uploads read at once: each holds up to a minidump in memory.
const UPLOADS: usize = 4;
const READ_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_KEYS: usize = 65_536;

struct Limits {
    /// By the sender's address, which Cloudflare puts in `CF-Connecting-IP`.
    ip: Limiter,
    installation: Limiter,
    all: Limiter,
}

struct App {
    store: Arc<Store>,
    limits: Mutex<Limits>,
    uploads: Semaphore,
}

fn refuse(status: StatusCode, why: &'static str) -> Response {
    let retry = match status {
        StatusCode::TOO_MANY_REQUESTS => Some("900"),
        StatusCode::SERVICE_UNAVAILABLE => Some("60"),
        _ => None,
    };
    println!("refused: {why}");
    let mut r = (status, why).into_response();
    if let Some(s) = retry {
        r.headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static(s));
    }
    r
}

pub fn router(store: Arc<Store>) -> Router {
    let app = Arc::new(App {
        store,
        limits: Mutex::new(Limits {
            ip: Limiter::new(4, Duration::from_secs(15 * 60), MAX_KEYS),
            installation: Limiter::new(4, Duration::from_secs(15 * 60), MAX_KEYS),
            all: Limiter::new(60, Duration::from_secs(30), 1),
        }),
        uploads: Semaphore::new(UPLOADS),
    });
    Router::new()
        .route(PATH, post(upload))
        .layer(DefaultBodyLimit::max(REPORT_MAX + DUMP_MAX + (64 << 10)))
        .with_state(app)
}

/// Serves until `shutdown` resolves.
pub async fn serve(
    listener: tokio::net::TcpListener,
    store: Arc<Store>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(
        listener,
        router(store).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Only Cloudflare reaches the API (Authenticated Origin Pulls), so its header names the sender; without it, the peer.
fn sender(headers: &HeaderMap, peer: SocketAddr) -> String {
    headers
        .get("cf-connecting-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.len() <= 64)
        .map_or_else(|| peer.ip().to_string(), str::to_string)
}

async fn upload(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Response {
    let Ok(_permit) = app.uploads.try_acquire() else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "busy");
    };
    {
        let mut limits = lock(&app.limits);
        let now = Instant::now();
        if !limits.all.take("", now) {
            return refuse(StatusCode::SERVICE_UNAVAILABLE, "too many reports");
        }
        if !limits.ip.take(&sender(&headers, peer), now) {
            return refuse(StatusCode::TOO_MANY_REQUESTS, "too many reports from this address");
        }
    }
    let (report, dump) = match tokio::time::timeout(READ_TIMEOUT, read_parts(multipart)).await {
        Ok(Ok(parts)) => parts,
        Ok(Err(r)) => return *r,
        Err(_) => return refuse(StatusCode::REQUEST_TIMEOUT, "too slow"),
    };
    let report = match report::parse(&report) {
        Ok(r) => r,
        Err(why) => return refuse(StatusCode::BAD_REQUEST, why),
    };
    if dump.as_ref().is_some_and(|d| !d.starts_with(b"MDMP")) {
        return refuse(StatusCode::BAD_REQUEST, "not a minidump");
    }
    // Without a client report there is no dump: the client writes both or neither.
    if dump.is_some() && report.kind == "none" {
        return refuse(StatusCode::BAD_REQUEST, "a dump without a crash report");
    }
    if !lock(&app.limits)
        .installation
        .take(&report.installation, Instant::now())
    {
        return refuse(StatusCode::TOO_MANY_REQUESTS, "too many reports from this installation");
    }
    let store = app.store.clone();
    let kind = report.kind.clone();
    let has_dump = dump.is_some();
    let saved = tokio::task::spawn_blocking(move || store.save(&report, dump.as_deref(), unix_now())).await;
    match saved {
        Ok(Ok(id)) => {
            println!("stored {id}: {kind}, dump {has_dump}");
            StatusCode::NO_CONTENT.into_response()
        }
        Ok(Err(SaveError::Full)) => refuse(StatusCode::SERVICE_UNAVAILABLE, "storage full"),
        Ok(Err(SaveError::Io(e))) => {
            eprintln!("couldn't store a report: {e}");
            refuse(StatusCode::INTERNAL_SERVER_ERROR, "couldn't store the report")
        }
        Err(_) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "couldn't store the report"),
    }
}

/// `report`, then an optional `dump`; nothing else.
async fn read_parts(mut multipart: Multipart) -> Result<(Vec<u8>, Option<Vec<u8>>), Box<Response>> {
    let mut report: Option<Vec<u8>> = None;
    let mut dump: Option<Vec<u8>> = None;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(f)) => f,
            Ok(None) => break,
            Err(e) => return Err(Box::new(refuse(e.status(), "not a report upload"))),
        };
        let max = match (field.name(), &report, &dump) {
            (Some("report"), None, _) => REPORT_MAX,
            (Some("dump"), Some(_), None) => DUMP_MAX,
            _ => return Err(Box::new(refuse(StatusCode::BAD_REQUEST, "unexpected part"))),
        };
        let is_report = report.is_none();
        let mut field = field;
        let mut bytes = Vec::new();
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => {
                    if bytes.len() + chunk.len() > max {
                        return Err(Box::new(refuse(StatusCode::PAYLOAD_TOO_LARGE, "part too large")));
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(e) => return Err(Box::new(refuse(e.status(), "not a report upload"))),
            }
        }
        if is_report {
            report = Some(bytes);
        } else {
            dump = Some(bytes);
        }
    }
    let report = report.ok_or_else(|| Box::new(refuse(StatusCode::BAD_REQUEST, "no report")))?;
    Ok((report, dump))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::multipart::{Form, Part};

    struct Server {
        url: String,
        dir: std::path::PathBuf,
        store: Arc<Store>,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    async fn start(tag: &str, quota: u64) -> Server {
        let dir = std::env::temp_dir().join(format!("darqlinemp-reports-http-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Arc::new(Store::open(dir.clone(), quota).expect("store"));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("http://{}{PATH}", listener.local_addr().expect("addr"));
        tokio::spawn(serve(listener, store.clone(), std::future::pending()));
        Server { url, dir, store }
    }

    fn report_json(installation: &str) -> Vec<u8> {
        let mut v = report::tests::sample();
        v["installation"] = installation.into();
        serde_json::to_vec(&v).expect("json")
    }

    async fn send(url: &str, form: Form, ip: &str) -> (u16, Option<String>) {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let r = reqwest::Client::new()
            .post(url)
            .header("CF-Connecting-IP", ip)
            .multipart(form)
            .send()
            .await
            .expect("send");
        let retry = r
            .headers()
            .get("retry-after")
            .map(|v| v.to_str().expect("text").to_string());
        (r.status().as_u16(), retry)
    }

    fn form(report: Vec<u8>, dump: Option<Vec<u8>>) -> Form {
        let f = Form::new().part("report", Part::bytes(report));
        match dump {
            Some(d) => f.part("dump", Part::bytes(d)),
            None => f,
        }
    }

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[tokio::test]
    async fn stores_a_report_with_its_dump() {
        let s = start("ok", 1 << 20).await;
        let (status, _) = send(
            &s.url,
            form(report_json(A), Some(b"MDMP\x93\xa7".to_vec())),
            "192.0.2.1",
        )
        .await;
        assert_eq!(status, 204);
        assert!(s.store.used() > 0);
        let text = walk(&s.dir).join("\n");
        assert!(!text.contains("192.0.2.1"), "the sender's address is not stored");
    }

    fn walk(dir: &std::path::Path) -> Vec<String> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).expect("dir").flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(String::from_utf8_lossy(&std::fs::read(&p).expect("read")).into_owned());
            }
        }
        out
    }

    #[tokio::test]
    async fn bad_uploads_are_refused() {
        let s = start("bad", 1 << 20).await;
        let mut ip = 0;
        let mut go = |f: Form| {
            ip += 1;
            let url = s.url.clone();
            async move { send(&url, f, &format!("198.51.100.{ip}")).await.0 }
        };
        assert_eq!(go(form(b"{}".to_vec(), None)).await, 400);
        let mut none = report::tests::sample();
        for k in [
            "exception",
            "module",
            "offset",
            "game_thread",
            "session_seconds",
            "protocol",
            "windows",
        ] {
            none[k] = serde_json::Value::Null;
        }
        none["kind"] = "none".into();
        let none = serde_json::to_vec(&none).expect("json");
        assert_eq!(
            go(form(none, Some(b"MDMP".to_vec()))).await,
            400,
            "a dump without a crash report"
        );
        assert_eq!(
            go(form(report_json(A), Some(b"PK\x03\x04".to_vec()))).await,
            400,
            "not a minidump"
        );
        assert_eq!(
            go(Form::new().part("dump", Part::bytes(b"MDMP".to_vec()))).await,
            400,
            "dump first"
        );
        assert_eq!(go(form(report_json(A), None).part("nick", Part::text("x"))).await, 400);
        assert_eq!(go(Form::new()).await, 400, "nothing");
        assert_eq!(go(form(vec![b' '; REPORT_MAX + 1], None)).await, 413);
        assert_eq!(go(form(report_json(A), Some(vec![b'M'; DUMP_MAX + 1]))).await, 413);
        assert_eq!(s.store.used(), 0);
    }

    #[tokio::test]
    async fn limits_by_address_installation_and_storage() {
        let s = start("limits", 1 << 20).await;
        for _ in 0..4 {
            assert_eq!(send(&s.url, form(report_json(A), None), "203.0.113.1").await.0, 204);
        }
        assert_eq!(
            send(&s.url, form(report_json(A), None), "203.0.113.1").await,
            (429, Some("900".into()))
        );
        // Another address, the same installation.
        assert_eq!(send(&s.url, form(report_json(A), None), "203.0.113.2").await.0, 429);
        let b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        assert_eq!(send(&s.url, form(report_json(b), None), "203.0.113.2").await.0, 204);

        let full = start("full", 64).await;
        assert_eq!(
            send(&full.url, form(report_json(A), None), "203.0.113.3").await,
            (503, Some("60".into()))
        );
    }
}
