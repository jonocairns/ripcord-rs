//! The Ripcord server. Only the separate `owner-code` command prints a secret.

mod access;
mod auth;
mod chat;
mod client_ip;
mod config;
mod db;
mod diagnostics;
mod error;
mod file_routes;
mod files;
mod gateway;
mod http;
mod markdown;
mod preview;
mod rate_limit;
mod rpc;
mod seed;
mod state;
mod store;
mod voice;

use std::{net::SocketAddr, time::Duration};

use ripcord_protocol::close;
use tracing_subscriber::{EnvFilter, filter::Targets, prelude::*};

fn main() -> Result<(), &'static str> {
    // Each password hash or check allocates argon2's 19 MiB on a blocking
    // thread. glibc raises its mmap threshold after the first such free, so
    // later ones come from that thread's arena and stay resident: eight
    // logins at once kept 8 x 19 MiB resident. A fixed threshold, set before any thread
    // starts, returns every block over 128 KiB on free and turns off the
    // dynamic one. See docs/memory.md.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: mallopt only changes allocator settings, and no other thread
    // exists yet.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
    }
    std::panic::set_hook(Box::new(|info| {
        if let Some(at) = info.location() {
            let file = at.file().rsplit(['/', '\\']).next().unwrap_or_default();
            eprintln!("server: panic at {file}:{}", at.line());
        } else {
            eprintln!("server: panic");
        }
    }));
    tokio::runtime::Runtime::new()
        .map_err(|_| "startup: runtime_failed")?
        .block_on(run())
}

async fn run() -> Result<(), &'static str> {
    // Dependency traces can contain headers, URLs and peer addresses, even
    // when the app logs only codes. RUST_LOG may narrow this set, never widen it.
    tracing_subscriber::registry()
        .with(
            diagnostics::SlowDatabase.with_filter(
                Targets::new()
                    .with_target("sqlx::query", tracing::Level::WARN)
                    .with_target("sqlx::pool::acquire", tracing::Level::WARN),
            ),
        )
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_writer(std::io::stderr)
                .with_filter(Targets::new().with_target("ripcord_server", tracing::Level::TRACE))
                .with_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())),
        )
        .init();

    let config = config::Config::from_env()
        .map_err(|e| error::report("startup: loading configuration", e))?;
    let mut args = std::env::args_os().skip(1);
    if let Some(command) = args.next() {
        if command != "owner-code" || args.next().is_some() {
            return Err("usage: ripcord-server [owner-code]");
        }
        let code = seed::issue_owner_code(&config.db_path())
            .await
            .map_err(|e| {
                error::report(
                    "owner-code: start the server first and check RIPCORD_DATA_DIR",
                    e,
                )
            })?;
        println!("{code}");
        return Ok(());
    }
    let db = db::Db::open(&config.db_path())
        .await
        .map_err(|e| error::report("startup: opening database in RIPCORD_DATA_DIR", e))?;
    seed::seed_if_empty(&db)
        .await
        .map_err(|e| error::report("startup: seeding database", e))?;
    seed::rotate_default_owner_password(&db)
        .await
        .map_err(|e| error::report("startup: rotating seed password", e))?;

    // Claim our port before LiveKit picks its ephemeral ports.
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .map_err(|e| error::report("startup: binding RIPCORD_HOST and RIPCORD_PORT", e))?;
    let state = state::AppState::new(&config, db.clone())
        .await
        .map_err(|e| error::report("startup: initialising storage and voice", e))?;
    tokio::spawn(files::cleanup_loop(state.clone()));
    db::expire_logs(&db.write, db::now_ms())
        .await
        .map_err(|e| error::report("startup: expiring logs", e))?;
    let pool = db.write.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            if let Err(e) = db::expire_logs(&pool, db::now_ms()).await {
                error::report("expiring logs", e);
            }
        }
    });
    db::activity(
        &mut *db
            .write
            .acquire()
            .await
            .map_err(|e| error::report("startup: acquiring database connection", e))?,
        "SERVER_STARTED",
        None,
        None,
    )
    .await
    .map_err(|e| error::report("startup: writing activity", e))?;

    let addr = listener
        .local_addr()
        .map_err(|e| error::report("startup: reading listener port", e))?;
    tracing::info!(port = addr.port(), "listening");

    let (stop_voice, voice_stopped) = tokio::sync::watch::channel(false);
    let supervisor = tokio::spawn(voice::livekit::supervise(
        state.clone(),
        addr,
        voice_stopped.clone(),
    ));
    tokio::spawn(voice::livekit::idle_restarts(
        state.clone(),
        voice_stopped.clone(),
    ));
    tokio::spawn(voice::poll_video(state.clone(), voice_stopped));

    let app = http::router(state.clone());
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        tracing::info!("shutting down");
        state
            .hub
            .close_all(close::SERVER_SHUTDOWN, "Server shutting down");
    })
    .await
    .map_err(|e| error::report("serving HTTP", e))?;
    // Take the LiveKit child down with us instead of orphaning it.
    stop_voice.send(true).ok();
    supervisor.await.ok();
    db.close().await;
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("installing the SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
