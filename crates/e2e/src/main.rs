//! The end-to-end suite. `scripts/e2e.sh` starts fresh, v2.8 fixture and
//! idle-timeout servers and runs this binary with these variables:
//!
//! - `RIPCORD_E2E_URL`: the fresh server.
//! - `RIPCORD_E2E_CONTAINER_{FRESH,FIXTURE,IDLE}`: optional Docker names for owner-code.
//! - `RIPCORD_E2E_FIXTURE_URL`: the server on the v2.8 fixture.
//! - `RIPCORD_E2E_FIXTURE`: the fixture's `fixture.json`.
//! - `RIPCORD_E2E_IDLE_URL`: a third server on a fresh data dir whose
//!   WebSocket idle timeout is `RIPCORD_E2E_IDLE_TIMEOUT_SECS`, so the idle
//!   check does not wait the default 60 s.
//! - `RIPCORD_E2E_SERVER_BIN`: the server binary, for the reconnect scenario,
//!   which starts, kills, and restarts its own server.
//! - `RIPCORD_E2E_WORK`: a scratch directory for that server's data and log.
//! - `RIPCORD_E2E_VOICE_PEER_BIN`: the `ripcord-voice-peer` binary.
//! - `RIPCORD_E2E_LIVEKIT_DEBUG_URL`: the fresh server's livekit-server pprof
//!   handler on loopback, for the video memory check.
//!
//! Every server supervises its own `livekit-server`; the voice scenarios
//! join it with synthetic participants from `ripcord_e2e::peer`.
//!
//! `RIPCORD_E2E_ONLY` runs only the scenarios whose names contain it, and
//! `RIPCORD_E2E_SKIP` skips those whose names contain any of its
//! `|`-separated parts. `scripts/docker-e2e.sh` uses it to skip the scenarios
//! that start a native server or read LiveKit's loopback pprof port.
//!
//! Each scenario uses its own accounts. Exits non-zero if any scenario fails.

mod admin;
mod messaging;
mod scenarios;
mod store;
mod support;
mod voice;

use std::{future::Future, time::Instant};

use anyhow::{Context, Result};

pub struct Env {
    pub url: String,
    pub owner: ripcord_client::protocol::Tokens,
    pub fixture_url: String,
    pub fixture: serde_json::Value,
    pub idle_url: String,
    pub idle_timeout: std::time::Duration,
    pub server_bin: String,
    pub work_dir: std::path::PathBuf,
    pub voice_peer_bin: String,
    pub livekit_debug_url: String,
}

fn var(name: &str) -> Result<String> {
    std::env::var(name).with_context(|| format!("{name} is not set; run scripts/e2e.sh"))
}

fn owner_code(name: &str) -> Result<String> {
    if let Ok(container) = std::env::var(format!("RIPCORD_E2E_CONTAINER_{}", name.to_uppercase())) {
        let output = std::process::Command::new("docker")
            .args(["exec", &container, "ripcord-server", "owner-code"])
            .output()?;
        anyhow::ensure!(output.status.success(), "docker exec owner-code failed");
        anyhow::ensure!(
            !String::from_utf8_lossy(&output.stderr).contains("rc-owner-"),
            "Owner code on stderr"
        );
        return Ok(String::from_utf8(output.stdout)?.trim().to_owned());
    }
    ripcord_e2e::setup::code(&std::path::Path::new(&var("RIPCORD_E2E_WORK")?).join(name))
}

async fn run(name: &str, failures: &mut Vec<String>, scenario: impl Future<Output = Result<()>>) {
    if std::env::var("RIPCORD_E2E_ONLY").is_ok_and(|only| !name.contains(&only))
        || std::env::var("RIPCORD_E2E_SKIP")
            .is_ok_and(|skip| skip.split('|').any(|part| name.contains(part)))
    {
        return;
    }
    let start = Instant::now();
    let result = tokio::time::timeout(std::time::Duration::from_secs(90), scenario)
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("timed out")));
    let secs = start.elapsed().as_secs_f32();
    match result {
        Ok(()) => println!("PASS  {name} ({secs:.1}s)"),
        Err(error) => {
            println!("FAIL  {name} ({secs:.1}s): {error:#}");
            failures.push(name.to_string());
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let work_dir = std::path::PathBuf::from(var("RIPCORD_E2E_WORK")?);
    tracing_subscriber::fmt()
        .with_env_filter("ripcord_client=trace")
        .with_writer(std::fs::File::create(work_dir.join("client.log"))?)
        .init();
    let fixture_path = var("RIPCORD_E2E_FIXTURE")?;
    let url = var("RIPCORD_E2E_URL")?;
    let owner = scenarios::owner_setup(&url).await.context("Owner setup")?;
    println!("PASS  single-use Owner setup and recovery with registration closed");
    let env = Env {
        url,
        owner,
        fixture_url: var("RIPCORD_E2E_FIXTURE_URL")?,
        fixture: serde_json::from_str(&std::fs::read_to_string(&fixture_path)?)
            .with_context(|| format!("reading {fixture_path}"))?,
        idle_url: var("RIPCORD_E2E_IDLE_URL")?,
        idle_timeout: std::time::Duration::from_secs(
            var("RIPCORD_E2E_IDLE_TIMEOUT_SECS")?
                .parse()
                .context("RIPCORD_E2E_IDLE_TIMEOUT_SECS")?,
        ),
        server_bin: var("RIPCORD_E2E_SERVER_BIN")?,
        work_dir,
        voice_peer_bin: var("RIPCORD_E2E_VOICE_PEER_BIN")?,
        livekit_debug_url: var("RIPCORD_E2E_LIVEKIT_DEBUG_URL")?,
    };

    let mut failures = Vec::new();
    let f = &mut failures;
    // PRs exercise the image's entry point, logs, mounted data, HTTP and
    // media ports. Keep application-only scenarios in the native job.
    let image_only = std::env::var("RIPCORD_DOCKER_SMOKE").as_deref() == Ok("1")
        && std::env::var_os("RIPCORD_E2E_CONTAINER_FRESH").is_some();
    run(
        "private diagnostics",
        f,
        scenarios::private_diagnostics(&env),
    )
    .await;
    run(
        "register and log in, retry refresh and log out",
        f,
        scenarios::register_and_login(&env),
    )
    .await;
    run(
        "websocket auth and ready",
        f,
        scenarios::websocket_ready(&env),
    )
    .await;
    if !image_only {
        run(
            "never follow credential or file redirects",
            f,
            scenarios::reject_redirects(),
        )
        .await;
        run(
            "join password and invites",
            f,
            scenarios::join_password_and_invites(&env),
        )
        .await;
        run(
            "separate sign in and registration",
            f,
            scenarios::separate_sign_in_and_registration(&env),
        )
        .await;
        run(
            "login rate limits follow X-Forwarded-For only from trusted proxies",
            f,
            scenarios::trusted_proxy_rate_limits(&env),
        )
        .await;
        run(
            "2FA enrolment, code and recovery code login",
            f,
            scenarios::two_factor(&env),
        )
        .await;
        run("kick and ban close codes", f, scenarios::kick_and_ban(&env)).await;
        run(
            "channel and role administration",
            f,
            admin::channel_and_role_admin(&env),
        )
        .await;
        run(
            "private channel visibility across clients",
            f,
            admin::private_channel_visibility(&env),
        )
        .await;
        run(
            "profile, status and presence",
            f,
            admin::profile_and_presence(&env),
        )
        .await;
        run("owner bypass", f, admin::owner_bypass(&env)).await;
        run(
            "moderation: unban, reset password, reset 2FA, delete",
            f,
            admin::moderation(&env),
        )
        .await;
        run(
            "client stores follow each other's changes",
            f,
            store::two_clients(&env),
        )
        .await;
        run(
            "client reconnects to a fresh ready after a drop and a restart",
            f,
            store::reconnect(&env),
        )
        .await;
        run(
            "messages: send, edit and delete seen live by others",
            f,
            messaging::live_messages(&env),
        )
        .await;
        run(
            "link previews and image proxy",
            f,
            messaging::link_previews(&env),
        )
        .await;
        run(
            "direct messages: first send, privacy, reads and blocking",
            f,
            messaging::direct_messages(&env),
        )
        .await;
        run(
            "direct messages: chat interactions and author controls",
            f,
            messaging::direct_chat(&env),
        )
        .await;
        run(
            "direct messages: fresh groups, membership and leave",
            f,
            messaging::direct_groups(&env),
        )
        .await;
        run("message history paging", f, messaging::history_paging(&env)).await;
        run(
            "reactions with a custom emoji",
            f,
            messaging::reactions_with_custom_emoji(&env),
        )
        .await;
        run(
            "read state and unread counts",
            f,
            messaging::read_state(&env),
        )
        .await;
    }
    run(
        "upload, attach and download with Range",
        f,
        messaging::uploads_and_range(&env),
    )
    .await;
    run(
        "attachment access: copied links, playback, revocation and reconnect",
        f,
        messaging::attachment_access(&env),
    )
    .await;
    run(
        "members who cannot see a private channel get none of its message events",
        f,
        messaging::private_channel_isolation(&env),
    )
    .await;
    run(
        "avatars, banners and the server logo",
        f,
        messaging::stored_images(&env),
    )
    .await;
    run(
        "voice: join with audio and a 1080p share decoded by others",
        f,
        voice::media_flows(&env),
    )
    .await;
    run(
        "voice: mute and deafen reach others",
        f,
        voice::mute_and_deafen(&env),
    )
    .await;
    run(
        "voice: listen-only members cannot publish",
        f,
        voice::listen_only(&env),
    )
    .await;
    if !image_only {
        run(
            "message and voice alerts: routing and device privacy",
            f,
            voice::alerts::run(&env),
        )
        .await;
        run(
            "voice: revoking SHARE_SCREEN stops a live share",
            f,
            voice::revoke_share(&env),
        )
        .await;
        run(
            "voice: admin failures during live media",
            f,
            voice::enforcement::run(&env),
        )
        .await;
        run(
            "voice: video churn keeps livekit-server's heap flat",
            f,
            voice::video_churn_stays_flat(&env),
        )
        .await;
        run(
            "voice: the seat survives a short disconnect",
            f,
            voice::seat_survives_disconnect(&env),
        )
        .await;
        run(
            "voice: kick and lost visibility remove the user",
            f,
            voice::kick_and_visibility(&env),
        )
        .await;
        run(
            "voice: the ripcord-voice-peer binary joins and publishes",
            f,
            voice::voice_peer_binary(&env),
        )
        .await;
        run(
            "voice: calls recover after livekit-server restarts",
            f,
            voice::livekit_restart(&env),
        )
        .await;
    }
    run("v2.8 database adoption", f, scenarios::v28_fixture(&env)).await;
    run(
        "v2.8 HTML messages served as Markdown",
        f,
        messaging::v28_messages_as_markdown(&env),
    )
    .await;
    run(
        "silent socket closes at the idle timeout while receiving events",
        f,
        scenarios::idle_timeout(&env),
    )
    .await;

    if failures.is_empty() {
        println!("all scenarios passed");
        Ok(())
    } else {
        anyhow::bail!(
            "{} scenario(s) failed: {}",
            failures.len(),
            failures.join(", ")
        )
    }
}
