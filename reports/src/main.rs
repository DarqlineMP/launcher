//! `darqlinemp-reports [serve]` runs the receiver; `darqlinemp-reports delete <installation ID>` removes the reports
//! sent with that ID. Settings come from the environment: DARQLINEMP_REPORTS_DIR, DARQLINEMP_REPORTS_LISTEN and
//! DARQLINEMP_REPORTS_QUOTA_MB.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use darqlinemp_reports::store::Store;

const SWEEP_EVERY: Duration = Duration::from_secs(3600);

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

/// `create`: make the reports folder if it is missing; `delete` must not, or a wrong folder would read as no reports.
fn open(create: bool) -> Result<Store, String> {
    let dir = PathBuf::from(env("DARQLINEMP_REPORTS_DIR", "/srv/reports"));
    if !create && !dir.is_dir() {
        return Err(format!("{}: no reports folder", dir.display()));
    }
    let quota_mb: u64 = env("DARQLINEMP_REPORTS_QUOTA_MB", "4096")
        .parse()
        .map_err(|_| "DARQLINEMP_REPORTS_QUOTA_MB is not a number".to_string())?;
    Store::open(dir.clone(), quota_mb << 20).map_err(|e| format!("{}: {e}", dir.display()))
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) else {
            return std::future::pending().await;
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

async fn serve() -> Result<(), String> {
    let store = Arc::new(open(true)?);
    store.drop_incoming().map_err(|e| e.to_string())?;
    let listen = env("DARQLINEMP_REPORTS_LISTEN", "0.0.0.0:8080");
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .map_err(|e| format!("{listen}: {e}"))?;
    let sweeper = store.clone();
    tokio::spawn(async move {
        loop {
            let s = sweeper.clone();
            match tokio::task::spawn_blocking(move || s.sweep(unix_now())).await {
                Ok(Ok((0, 0))) => {}
                Ok(Ok((reports, dumps))) => println!("expired: {reports} reports, {dumps} dumps"),
                Ok(Err(e)) => eprintln!("sweep failed: {e}"),
                Err(e) => eprintln!("sweep failed: {e}"),
            }
            tokio::time::sleep(SWEEP_EVERY).await;
        }
    });
    println!("listening on {listen}, {} MiB stored", store.used() >> 20);
    darqlinemp_reports::serve(listener, store, shutdown())
        .await
        .map_err(|e| e.to_string())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] | ["serve"] => serve().await,
        ["delete", id] => open(false)
            .and_then(|s| s.delete(id).map_err(|e| e.to_string()))
            .map(|n| println!("deleted {n} reports")),
        _ => Err("usage: darqlinemp-reports [serve] | delete <installation ID>".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
