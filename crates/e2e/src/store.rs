//! Scenarios for `ripcord_client::Client`: the state store, permission
//! helpers, token refresh, terminal closes, and reconnecting.

use std::time::Duration;

use anyhow::{Result, bail};
use ripcord_client::{
    Auth, Client, Error, Status,
    protocol::{
        Empty, Permission, PresenceStatus, Tokens, close,
        methods::{
            KickUser, ModerateUserParams, TotpStatus, UpdateServerSettings,
            UpdateServerSettingsParams,
        },
    },
};

use crate::{
    Env,
    scenarios::{OWNER, OWNER_PASSWORD},
    support::{connect, ensure, login, start_server, stop_server, wait_until},
};

/// A token the server refuses, as an expired one would be.
fn with_expired_access(tokens: Tokens) -> Tokens {
    Tokens {
        token: "expired".into(),
        ..tokens
    }
}

/// Runs after the owner claim, so `OWNER` is an Owner.
pub async fn two_clients(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let owner = Client::connect(
        auth.clone(),
        &mut login(&auth, OWNER, OWNER_PASSWORD).await?,
    )
    .await?;

    // An expired access token is refreshed over HTTP.
    let tokens = login(&auth, "stu", "stu-password").await?;
    let mut stu_tokens = with_expired_access(tokens.clone());
    let stu = Client::connect(auth.clone(), &mut stu_tokens).await?;
    ensure(
        stu_tokens.refresh_token != tokens.refresh_token && stu.tokens() == stu_tokens,
        "connecting refreshed stu's tokens",
    )?;
    let stu_id = stu.state().me.id;

    {
        let state = stu.state();
        let general = state.visible_channels()[0].id;
        ensure(
            state.visible_channels().len() == 4
                && !state.is_owner()
                && state.has_channel_permission(general, Permission::SendMessages)
                && !state.has_channel_permission(general, Permission::ManageMessages)
                && !state.has_permission(Permission::ManageSettings),
            "stu is a Member of four channels",
        )?;
        let owner_state = owner.state();
        ensure(
            owner_state.is_owner()
                && owner_state.has_channel_permission(general, Permission::ManageMessages),
            "the owner holds every permission",
        )?;
    }
    wait_until(&owner, "the owner sees stu online", |state, _| {
        state
            .members
            .get(&stu_id)
            .is_some_and(|m| m.status == PresenceStatus::Online)
    })
    .await?;

    owner
        .request::<UpdateServerSettings>(UpdateServerSettingsParams {
            name: Some("Store e2e".into()),
            ..Default::default()
        })
        .await?;
    wait_until(&stu, "stu sees the new server name", |state, _| {
        state.server.name == "Store e2e"
    })
    .await?;

    // A kick stops the client instead of reconnecting.
    owner
        .request::<KickUser>(ModerateUserParams {
            user_id: stu_id,
            reason: Some("store e2e".into()),
        })
        .await?;
    wait_until(&stu, "stu's client stops", |_, status| {
        matches!(status, Status::Stopped(info) if info.code == close::KICKED && info.reason == "store e2e")
    })
    .await?;
    wait_until(&owner, "the owner sees stu offline", |state, _| {
        state.members[&stu_id].status == PresenceStatus::Offline
    })
    .await?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    ensure(
        matches!(stu.status(), Status::Stopped(_))
            && matches!(
                stu.request::<TotpStatus>(Empty {}).await,
                Err(Error::Closed(None))
            ),
        "stu's client stays stopped",
    )?;

    // A refused refresh token stops with UNAUTHORIZED.
    let revoked = login(&auth, "stu", "stu-password").await?;
    auth.logout(&revoked.refresh_token).await?;
    match Client::connect(auth.clone(), &mut with_expired_access(revoked)).await {
        Err(Error::Closed(Some(info))) if info.code == close::UNAUTHORIZED => Ok(()),
        Err(error) => bail!("expected UNAUTHORIZED, got {error:?}"),
        Ok(_) => bail!("connected with a revoked refresh token"),
    }
}

/// Starts its own server so it can kill and restart it.
pub async fn reconnect(env: &Env) -> Result<()> {
    let data_dir = env.work_dir.join("reconnect");
    let log = env.work_dir.join("reconnect.log");
    std::fs::create_dir_all(&data_dir)?;
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let mut server = start_server(&env.server_bin, &data_dir, port, &log, &[]).await?;
    let auth = Auth::new(&format!("http://127.0.0.1:{port}"));

    let ray = Client::connect(
        auth.clone(),
        &mut login(&auth, "ray", "ray-password").await?,
    )
    .await?;
    let (_, _bo, bo_ready, _bo_events) = connect(&auth, "bo", "bo-password").await?;
    let bo_id = bo_ready.me.id;
    wait_until(&ray, "ray sees bo online", |state, _| {
        state
            .members
            .get(&bo_id)
            .is_some_and(|m| m.status == PresenceStatus::Online)
    })
    .await?;

    // A dropped socket: the killed server sends no close frame and no
    // presence event, so only a fresh ready can show bo offline.
    let generation = ray.generation();
    server.kill().await?;
    wait_until(&ray, "ray notices the drop", |_, status| {
        *status == Status::Reconnecting
    })
    .await?;
    server = start_server(&env.server_bin, &data_dir, port, &log, &[]).await?;
    wait_until(&ray, "ray reconnects to a fresh ready", |state, status| {
        *status == Status::Connected
            && state
                .members
                .get(&bo_id)
                .is_some_and(|m| m.status == PresenceStatus::Offline)
    })
    .await?;
    ensure(
        ray.generation() == generation + 1,
        "a reconnect bumps the generation once",
    )?;
    ray.request::<TotpStatus>(Empty {}).await?;

    // A restart: the server closes with SERVER_SHUTDOWN, which reconnects,
    // refreshing the access token the server now refuses.
    let before = ray.tokens();
    ray.set_tokens(with_expired_access(before.clone()));
    stop_server(server).await?;
    wait_until(&ray, "ray notices the shutdown", |_, status| {
        *status == Status::Reconnecting
    })
    .await?;
    let _server = start_server(&env.server_bin, &data_dir, port, &log, &[]).await?;
    wait_until(&ray, "ray reconnects after the restart", |_, status| {
        *status == Status::Connected
    })
    .await?;
    ensure(
        ray.generation() == generation + 2,
        "the restart bumps the generation again",
    )?;
    ensure(
        ray.tokens().refresh_token != before.refresh_token,
        "reconnecting refreshed ray's tokens",
    )?;
    ray.request::<TotpStatus>(Empty {}).await?;
    Ok(())
}
