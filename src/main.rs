use night_watch::app::{router, spawn_background};
use night_watch::session::manager::{CleanupOptions, Manager};
use std::time::Duration;

fn env_or(name: &str, fallback: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| fallback.to_string())
}

fn minutes(name: &str, fallback: f64) -> i64 {
    let v = std::env::var(name).ok().and_then(|s| s.parse::<f64>().ok()).filter(|v| v.is_finite() && *v >= 0.0);
    (v.unwrap_or(fallback) * 60_000.0) as i64
}

#[tokio::main]
async fn main() {
    let port = env_or("PORT", "3000");
    let host = env_or("HOST", "0.0.0.0");
    let db_path = env_or("DB_PATH", "data/night-watch.db");
    let flush_ms: u64 = env_or("FLUSH_INTERVAL_MS", "50").parse().unwrap_or(50).max(5);
    let cleanup = CleanupOptions {
        ended_ttl_ms: minutes("SESSION_ENDED_TTL_MIN", 30.0),
        idle_ttl_ms: minutes("SESSION_IDLE_TTL_MIN", 180.0),
        sweep_interval_ms: minutes("SESSION_SWEEP_INTERVAL_MIN", 5.0) as u64,
    };

    let manager = Manager::open(&db_path, cleanup).unwrap_or_else(|e| {
        eprintln!("cannot open database {db_path}: {e}");
        std::process::exit(1);
    });
    eprintln!("[night-watch] loaded {} night(s) from {db_path}", manager.session_count());
    spawn_background(manager.clone(), Duration::from_millis(flush_ms));

    let listener = tokio::net::TcpListener::bind(format!("{host}:{port}")).await.unwrap_or_else(|e| {
        eprintln!("cannot listen on {host}:{port}: {e}");
        std::process::exit(1);
    });
    eprintln!("[night-watch] listening on {host}:{port}");

    let shutdown = async {
        let ctrl_c = tokio::signal::ctrl_c();
        #[cfg(unix)]
        {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal handler");
            tokio::select! { _ = ctrl_c => {}, _ = term.recv() => {} }
        }
        #[cfg(not(unix))]
        {
            let _ = ctrl_c.await;
        }
    };
    axum::serve(listener, router(manager.clone())).with_graceful_shutdown(shutdown).await.ok();

    let n = manager.flush();
    eprintln!("[night-watch] shutdown: flushed {n} night(s)");
}
