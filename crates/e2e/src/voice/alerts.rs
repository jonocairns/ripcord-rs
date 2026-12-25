//! Real RPCs and HTTP/2 posts to a loopback-only stand-in. No Apple credentials.

use super::*;
use axum::{
    Json, Router,
    extract::Path,
    http::{HeaderMap, StatusCode, Version},
    routing::post,
};
use ripcord_client::protocol::methods::{
    GetVoiceAlerts, SetVoiceAlerts, SetVoiceAlertsParams, VoiceAlertDevice, VoiceAlertRegistration,
};
use serde_json::{Value, json};
use tokio::time::timeout;

fn device(id: u8) -> VoiceAlertDevice {
    VoiceAlertDevice {
        device_id: format!("b55d4ce0-0186-4ed0-890f-{id:012}"),
    }
}

fn register(id: u8, token: &str, session: &Tokens, channels: &[i64]) -> SetVoiceAlertsParams {
    SetVoiceAlertsParams {
        device_id: device(id).device_id,
        registration: Some(VoiceAlertRegistration {
            device_token: token.into(),
            refresh_token: session.refresh_token.clone(),
            channel_ids: channels.to_vec(),
        }),
    }
}

pub async fn run(env: &Env) -> Result<()> {
    let (_, normal, _, _) = owner(env).await?;
    let defaults = normal.request::<GetVoiceAlerts>(device(1)).await?;
    ensure(
        !defaults.enabled && defaults.eligible_channel_ids.is_empty(),
        "APNs disabled by default",
    )?;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mock_port = listener.local_addr()?.port().to_string();
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let router = Router::new().route(
        "/3/device/{token}",
        post(
            move |Path(token): Path<String>,
                  version: Version,
                  headers: HeaderMap,
                  Json(body): Json<Value>| {
                let tx = tx.clone();
                async move {
                    let valid = version == Version::HTTP_2
                        && headers["apns-topic"] == "test.ripcord"
                        && headers["apns-push-type"] == "alert"
                        && headers.contains_key("apns-expiration")
                        && headers["authorization"] == "Bearer synthetic";
                    let status = if token == "beef" {
                        StatusCode::GONE
                    } else {
                        StatusCode::OK
                    };
                    let _ = tx.send((token, body, valid)).await;
                    status
                }
            },
        ),
    );
    let mut mock = tokio::task::JoinSet::new();
    mock.spawn(async move { axum::serve(listener, router).await });
    let data = env.work_dir.join("alerts");
    let log = env.work_dir.join("alerts.log");
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let server = start_server(
        &env.server_bin,
        &data,
        port,
        &log,
        &[("RIPCORD_E2E_APNS_PORT", &mock_port)],
    )
    .await?;
    let auth = Auth::new(&format!("http://127.0.0.1:{port}"));
    let actor = ripcord_e2e::setup::local(&auth, &data, "actor", "actor-password").await?;
    let (a, ready, _) = auth.connect(&actor.token).await?;
    let (session, b, member, _) = connect(&auth, "listener", "listener-password").await?;
    let (third, _, _) = user(&auth, "third").await?;
    let public = voice_channel(&a, &ready, "Hangout", None).await?.id;
    let private = voice_channel(&a, &ready, "Surprise", None).await?.id;
    let both = [public, private];
    let initial = b.request::<GetVoiceAlerts>(device(1)).await?;
    ensure(
        initial.enabled
            && initial.channel_ids.is_empty()
            && both
                .iter()
                .all(|c| initial.eligible_channel_ids.contains(c)),
        "opt-in only",
    )?;
    expect_err(
        a.request::<SetVoiceAlerts>(register(1, "abcd", &session, &both))
            .await,
        ErrorCode::Unauthorized,
    )?;
    expect_err(
        b.request::<SetVoiceAlerts>(register(1, "abcd", &session, &[1]))
            .await,
        ErrorCode::Forbidden,
    )?;
    b.request::<SetVoiceAlerts>(register(1, "aaaa", &session, &both))
        .await?;
    b.request::<SetVoiceAlerts>(register(2, "BEEF", &session, &both))
        .await?;
    let removed = login(&auth, "listener", "listener-password").await?;
    b.request::<SetVoiceAlerts>(register(3, "cafe", &removed, &both))
        .await?;
    auth.logout(&removed.refresh_token).await?;
    ensure(
        a.request::<GetVoiceAlerts>(device(1))
            .await?
            .channel_ids
            .is_empty(),
        "another account cannot read choices",
    )?;
    b.request::<SetVoiceAlerts>(register(6, "aa55", &session, &both))
        .await?;
    let renewed = auth.refresh(&session.refresh_token).await?;
    expect_err(
        b.request::<SetVoiceAlerts>(register(1, "abcd", &session, &both))
            .await,
        ErrorCode::Unauthorized,
    )?;
    b.request::<SetVoiceAlerts>(register(1, "abcd", &renewed, &both))
        .await?;
    b.request::<SetVoiceAlerts>(register(2, "beef", &renewed, &both))
        .await?;
    // The old account still has a live session when the token changes hands.
    b.request::<SetVoiceAlerts>(register(4, "dead", &renewed, &both))
        .await?;
    a.request::<SetVoiceAlerts>(register(5, "dead", &actor, &both))
        .await?;
    ensure(
        b.request::<GetVoiceAlerts>(device(4)).await?.channel_ids == both,
        "switching accounts must preserve the previous choices",
    )?;

    a.request::<VoiceRestoreOrJoin>(VoiceJoinParams {
        channel_id: public,
        ..Default::default()
    })
    .await?;
    join(&a, public).await?;
    join(&third, public).await?;
    ensure(
        timeout(Duration::from_millis(300), rx.recv())
            .await
            .is_err(),
        "restore, rejoin or occupied room alerted",
    )?;
    third.request::<VoiceLeave>(Empty {}).await?;
    a.request::<VoiceLeave>(Empty {}).await?;
    join(&a, public).await?;
    let name = &ready
        .members
        .iter()
        .find(|m| m.id == ready.me.id)
        .context("actor")?
        .name;
    let mut phones = vec![];
    for _ in 0..2 {
        let (token, body, valid) = timeout(Duration::from_secs(5), rx.recv())
            .await?
            .context("public push")?;
        ensure(
            valid
                && body["aps"]["alert"]["body"] == format!("{name} joined Hangout.")
                && body["userId"] == member.me.id,
            "public content or APNs headers",
        )?;
        phones.push(token);
    }
    phones.sort();
    ensure(phones == ["abcd", "beef"], "only the two live phones")?;
    a.request::<VoiceLeave>(Empty {}).await?;
    join(&a, public).await?; // Cooldown, even after the room empties.
    set_override(&a, private, member.me.id, &[ViewChannel]).await?;
    a.request::<UpdateChannel>(UpdateChannelParams {
        channel_id: private,
        private: Some(true),
        ..Default::default()
    })
    .await?;
    join(&a, private).await?;
    ensure(
        timeout(Duration::from_millis(300), rx.recv())
            .await
            .is_err(),
        "cooldown, stale device or revoked JOIN alerted",
    )?;
    a.request::<VoiceLeave>(Empty {}).await?;
    set_override(&a, private, member.me.id, &[ViewChannel, Join]).await?;
    join(&a, private).await?;
    let (token, body, _) = timeout(Duration::from_secs(5), rx.recv())
        .await?
        .context("private push")?;
    ensure(
        token == "abcd"
            && body
                == json!({
                    "kind": "voice-activity", "serverId": ready.server.id, "userId": member.me.id, "channelId": private,
                    "aps": {"sound": "default", "alert": {"title": "Ripcord", "body": "Someone started a voice chat."}},
                }),
        "private names must not escape",
    )?;
    ensure(
        timeout(Duration::from_millis(300), rx.recv())
            .await
            .is_err(),
        "410 device still active",
    )?;
    b.request::<SetVoiceAlerts>(SetVoiceAlertsParams {
        device_id: device(1).device_id,
        registration: None,
    })
    .await?;
    ensure(
        b.request::<GetVoiceAlerts>(device(1))
            .await?
            .channel_ids
            .is_empty(),
        "opt-out persisted",
    )?;
    stop_server(server).await?;
    let logs = std::fs::read_to_string(log)?;
    ensure(
        !logs.contains(&renewed.refresh_token)
            && !logs.contains(&device(1).device_id)
            && !logs.contains("/3/device/"),
        "private data in voice alert logs",
    )
}
