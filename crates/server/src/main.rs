//! The Ripcord server. Configuration is in [`config::Config`]; logs are JSON
//! lines on stderr, and one-time operator notices (the ownership secret
//! token, rotated seed credentials) go to stdout only, never to the logs.

mod access;
mod auth;
mod chat;
mod client_ip;
mod config;
mod db;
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

use std::net::SocketAddr;

use anyhow::{Context, Result};
use ripcord_protocol::close;
use tracing_subscriber::EnvFilter;

fn main() -> Result<()> {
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
    tokio::runtime::Runtime::new()?.block_on(run())
}

async fn run() -> Result<()> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();

    let config = config::Config::from_env()?;
    let db = db::Db::open(&config.db_path()).await?;
    if let Some(secret_token) = seed::seed_if_empty(&db).await? {
        print_notice(&[
            "This server has been started for the first time.",
            "Save the secret token below. It is shown once and cannot be recovered.",
            "Anyone with it can claim the Owner role: sign in with your own account and",
            "send the server.claimOwnership request with this token.",
            &format!("Secret token: {secret_token}"),
        ]);
    }
    if let Some(owner) = seed::rotate_default_owner_password(&db).await? {
        print_notice(&[
            "The seed owner account (user 1) had the default password and has sign-in history.",
            "Review this account and its activity. You must change this password after signing in.",
            &format!("Identity: {}", owner.identity),
            &format!("New password: {}", owner.password),
        ]);
    }

    let state = state::AppState::new(&config, db.clone()).await?;
    tokio::spawn(files::cleanup_loop(state.clone()));
    db::activity(
        &mut *db.write.acquire().await?,
        "SERVER_STARTED",
        None,
        None,
        None,
    )
    .await?;

    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("binding {}", config.listen))?;
    let addr = listener.local_addr()?;
    tracing::info!(
        %addr,
        data_dir = %config.data_dir.display(),
        trusted_proxies = ?config.trusted_proxies,
        "listening"
    );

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
    .await?;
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

fn print_notice(lines: &[&str]) {
    let rule = "-".repeat(72);
    println!("\n{rule}");
    for line in lines {
        println!("{line}");
    }
    println!("{rule}\n");
}
