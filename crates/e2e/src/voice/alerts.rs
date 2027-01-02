//! Real RPCs and posts to loopback-only APNs and FCM stand-ins. No credentials.

use super::*;
use crate::messaging::send;
use axum::{
    Json, Router,
    extract::Path,
    http::{HeaderMap, StatusCode, Version},
    routing::post,
};
use ripcord_client::protocol::{
    Message,
    methods::{
        CreateGroup, CreateGroupParams, EditMessage, EditMessageParams, GetPushSettings,
        GetVoiceAlerts, LeaveGroup, LeaveGroupParams, PushPreferences, PushRegistration,
        SendDirect, SendDirectParams, SetDirectBlock, SetDirectBlockParams, SetPushSettings,
        SetPushSettingsParams, SetVoiceAlerts, SetVoiceAlertsParams, TextAlertMode,
        TextAlertOverride, VoiceAlertDevice, VoiceAlertRegistration,
    },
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

fn push(
    id: u8,
    token: &str,
    session: &Tokens,
    preferences: &PushPreferences,
) -> SetPushSettingsParams {
    SetPushSettingsParams {
        device_id: device(id).device_id,
        registration: Some(PushRegistration {
            device_token: token.into(),
            refresh_token: session.refresh_token.clone(),
            preferences: preferences.clone(),
        }),
    }
}

async fn expect_push(
    rx: &mut tokio::sync::mpsc::Receiver<(String, Value, bool)>,
    recipient: &Ready,
    message: &Message,
    kind: &str,
    phones: &[&str],
) -> Result<()> {
    let text = match kind {
        "direct-message" => "You have a new direct message.",
        "channel-message" => "You have a new channel message.",
        "mention" => "Someone mentioned you.",
        _ => bail!("unexpected kind"),
    };
    let mut received = vec![];
    for _ in phones {
        let (token, body, valid) = timeout(Duration::from_secs(5), rx.recv())
            .await
            .with_context(|| format!("missing {kind} push"))?
            .context("mock closed")?;
        ensure(
            valid
                && body
                    == json!({
                        "kind": kind, "serverId": recipient.server.id, "userId": recipient.me.id,
                        "channelId": message.channel_id, "messageId": message.id,
                        "aps": {"sound": "default", "alert": {"title": "Ripcord", "body": text}},
                    }),
            "unexpected, duplicate or non-private message push",
        )?;
        received.push(token);
    }
    received.sort();
    ensure(received == phones, "wrong phones received a message")
}

pub async fn run(env: &Env) -> Result<()> {
    let (_, normal, _, _) = owner(env).await?;
    let defaults = normal.request::<GetVoiceAlerts>(device(1)).await?;
    ensure(
        !defaults.enabled && defaults.eligible_channel_ids.is_empty(),
        "APNs disabled by default",
    )?;
    let android = VoiceAlertDevice {
        device_id: format!("fcm:{}", device(1).device_id),
    };
    ensure(
        !normal
            .request::<GetPushSettings>(android.clone())
            .await?
            .enabled,
        "FCM disabled by default",
    )?;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mock_port = listener.local_addr()?.port().to_string();
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let release = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let gate = release.clone();
    let router = Router::new().route(
        "/3/device/{token}",
        post(
            move |Path(token): Path<String>,
                  version: Version,
                  headers: HeaderMap,
                  Json(body): Json<Value>| {
                let tx = tx.clone();
                let gate = gate.clone();
                async move {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_secs();
                    let lifetime = if body["kind"] == "voice-activity" {
                        60
                    } else {
                        86_400
                    };
                    let expiration = headers["apns-expiration"]
                        .to_str()
                        .unwrap()
                        .parse::<u64>()
                        .unwrap();
                    let valid = version == Version::HTTP_2
                        && headers["apns-topic"] == "test.ripcord"
                        && headers["apns-push-type"] == "alert"
                        && expiration.abs_diff(now + lifetime) <= 10
                        && headers["authorization"] == "Bearer synthetic";
                    let status = if token == "beef" {
                        StatusCode::GONE
                    } else {
                        StatusCode::OK
                    };
                    let hold = token == "fac0" || token == "fac1";
                    let _ = tx.send((token, body, valid)).await;
                    if hold {
                        let _ = gate.acquire().await;
                    }
                    status
                }
            },
        ),
    );
    let (fcm_tx, mut fcm_rx) = tokio::sync::mpsc::channel(8);
    let fcm_release = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let fcm_gate = fcm_release.clone();
    let router = router.route(
        "/v1/projects/test/messages:send",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let tx = fcm_tx.clone();
            let gate = fcm_gate.clone();
            async move {
                let message = &body["message"];
                let ttl = message["android"]["ttl"]
                    .as_str()
                    .and_then(|v| v.strip_suffix('s'))
                    .and_then(|s| s.parse::<u64>().ok());
                let lifetime = if message["data"]["kind"] == "voice-activity" {
                    60
                } else {
                    86_400
                };
                let valid = headers["authorization"] == "Bearer synthetic"
                    && ttl.is_some_and(|s| s.abs_diff(lifetime) <= 10)
                    && message["android"]["priority"] == "HIGH"
                    && message["notification"].is_null()
                    && message["token"] == "Token:Android_Case-1";
                let _ = tx.send((valid, message["data"].clone())).await;
                if message["data"]["kind"] == "direct-message" {
                    let _ = gate.acquire().await;
                }
                StatusCode::OK
            }
        }),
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
        &[
            ("RIPCORD_E2E_APNS_PORT", &mock_port),
            ("RIPCORD_E2E_FCM_PORT", &mock_port),
        ],
    )
    .await?;
    let auth = Auth::new(&format!("http://127.0.0.1:{port}"));
    let actor = ripcord_e2e::setup::local(&auth, &data, "actor", &test_password()).await?;
    let (a, ready, _) = auth.connect(&actor.token).await?;
    let listener_password = test_password();
    let (session, b, member, _) = connect(&auth, "listener", &listener_password).await?;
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
    let removed = login(&auth, "listener", &listener_password).await?;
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
    let android_prefs = PushPreferences {
        direct_messages: true,
        default_text: TextAlertMode::Off,
        voice_channel_ids: vec![public],
        text_overrides: vec![],
    };
    let mut registration = push(1, "Token:Android_Case-1", &renewed, &android_prefs);
    registration.device_id.clone_from(&android.device_id);
    b.request::<SetPushSettings>(registration).await?;
    let settings = b.request::<GetPushSettings>(android.clone()).await?;
    ensure(
        settings.enabled && settings.preferences == Some(android_prefs),
        "Android preferences",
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
    let (valid, data) = timeout(Duration::from_secs(5), fcm_rx.recv())
        .await?
        .context("Android voice alert")?;
    ensure(
        valid
            && data
                == json!({"kind":"voice-activity", "serverId":ready.server.id,
        "userId": member.me.id.to_string(), "channelId":public.to_string()}),
        "private FCM voice payload",
    )?;
    let dm = a
        .request::<SendDirect>(SendDirectParams {
            peer_id: member.me.id,
            content: "private-body-canary".into(),
            files: vec![],
        })
        .await?;
    let (valid, data) = timeout(Duration::from_secs(5), fcm_rx.recv())
        .await?
        .context("Android DM alert")?;
    ensure(
        valid
            && data
                == json!({"kind":"direct-message", "serverId":ready.server.id,
        "userId": member.me.id.to_string(), "channelId":dm.channel_id.to_string(), "messageId":dm.id.to_string()}),
        "private FCM DM payload",
    )?;
    b.request::<SetPushSettings>(SetPushSettingsParams {
        device_id: android.device_id,
        registration: None,
    })
    .await?;
    send(&a, dm.channel_id, "after opting out").await?;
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
    let (token, body, _) = timeout(Duration::from_secs(2), rx.recv())
        .await
        .context("a held FCM response stalled APNs")?
        .context("private push")?;
    fcm_release.close();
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
    ensure(
        fcm_rx.try_recv().is_err(),
        "opted out Android device alerted",
    )?;
    let legacy = b.request::<GetPushSettings>(device(1)).await?;
    ensure(
        legacy.preferences
            == Some(PushPreferences {
                direct_messages: false,
                default_text: TextAlertMode::Off,
                text_overrides: vec![],
                voice_channel_ids: both.to_vec(),
            }),
        "legacy voice selection must not opt into messages",
    )?;
    let reader_password = test_password();
    let (reader_session, reader, profile, _) = connect(&auth, "reader", &reader_password).await?;
    let id = profile.me.id;
    let initial = reader.request::<GetPushSettings>(device(7)).await?;
    let general = *initial
        .eligible_text_channel_ids
        .first()
        .context("public text channel")?;
    ensure(
        initial.enabled
            && initial.preferences.is_none()
            && !initial.eligible_text_channel_ids.contains(&public),
        "push requires opt-in",
    )?;
    let extra = a
        .request::<CreateChannel>(CreateChannelParams {
            kind: ChannelKind::Text,
            name: "extras".into(),
            category_id: ready.categories[0].id,
        })
        .await?
        .id;
    let secret = a
        .request::<CreateChannel>(CreateChannelParams {
            kind: ChannelKind::Text,
            name: "confidential".into(),
            category_id: ready.categories[0].id,
        })
        .await?
        .id;
    set_override(&a, secret, id, &[ViewChannel]).await?;
    a.request::<UpdateChannel>(UpdateChannelParams {
        channel_id: secret,
        private: Some(true),
        ..Default::default()
    })
    .await?;

    use TextAlertMode::{All, Mentions, Off};
    let defaults = PushPreferences {
        direct_messages: true,
        default_text: Mentions,
        text_overrides: vec![],
        voice_channel_ids: vec![],
    };
    let phone = PushPreferences {
        text_overrides: vec![TextAlertOverride {
            channel_id: extra,
            mode: All,
        }],
        voice_channel_ids: vec![public],
        ..defaults.clone()
    };
    let tablet = PushPreferences {
        direct_messages: false,
        default_text: All,
        text_overrides: vec![
            TextAlertOverride {
                channel_id: general,
                mode: Off,
            },
            TextAlertOverride {
                channel_id: extra,
                mode: Mentions,
            },
        ],
        voice_channel_ids: vec![],
    };
    reader
        .request::<SetPushSettings>(push(7, "f001", &reader_session, &phone))
        .await?;
    reader
        .request::<SetPushSettings>(push(8, "f002", &reader_session, &tablet))
        .await?;
    a.request::<SetPushSettings>(push(
        9,
        "f003",
        &actor,
        &PushPreferences {
            default_text: All,
            ..defaults.clone()
        },
    ))
    .await?;
    ensure(
        reader
            .request::<GetPushSettings>(device(8))
            .await?
            .preferences
            == Some(tablet.clone())
            && reader
                .request::<GetVoiceAlerts>(device(7))
                .await?
                .channel_ids
                == [public],
        "per-device choices and legacy readback",
    )?;
    let mention = format!("🎉 <@{id}> <@{id}> <@{}>", ready.me.id);
    send(&a, general, &format!("\\<@{id}> and **\\<@{id}>**")).await?;
    let ordinary = send(
        &a,
        general,
        &format!("@reader `<@{id}>` \\<@{id}> <@{id}0>\n```\n<@{id}>\n```"),
    )
    .await?;
    a.request::<EditMessage>(EditMessageParams {
        message_id: ordinary.id,
        content: mention.clone(),
    })
    .await?;
    let tagged = send(&a, general, &mention).await?;
    expect_push(&mut rx, &profile, &tagged, "mention", &["f001"]).await?;
    let plain = send(&a, extra, "one override").await?;
    expect_push(&mut rx, &profile, &plain, "channel-message", &["f001"]).await?;
    let tagged = send(&a, extra, &mention).await?;
    expect_push(&mut rx, &profile, &tagged, "mention", &["f001", "f002"]).await?;
    let hidden = send(&a, secret, "private-body-canary").await?;
    expect_push(&mut rx, &profile, &hidden, "channel-message", &["f002"]).await?;

    let pair = a
        .request::<SendDirect>(SendDirectParams {
            peer_id: id,
            content: "DM-canary".into(),
            files: vec![],
        })
        .await?;
    expect_push(&mut rx, &profile, &pair, "direct-message", &["f001"]).await?;
    let group = a
        .request::<CreateGroup>(CreateGroupParams {
            user_ids: vec![id, member.me.id],
            name: Some("group-name-canary".into()),
        })
        .await?;
    let group_message = send(&a, group.id, &mention).await?;
    expect_push(
        &mut rx,
        &profile,
        &group_message,
        "direct-message",
        &["f001"],
    )
    .await?;
    reader
        .request::<SetDirectBlock>(SetDirectBlockParams {
            user_id: ready.me.id,
            blocked: true,
        })
        .await?;
    send(&a, group.id, &mention).await?;
    send(&a, general, &mention).await?;
    ensure(
        timeout(Duration::from_millis(300), rx.recv())
            .await
            .is_err(),
        "blocked sender alerted",
    )?;
    reader
        .request::<SetDirectBlock>(SetDirectBlockParams {
            user_id: ready.me.id,
            blocked: false,
        })
        .await?;

    // A legacy renewal can update voice channels but not message preferences.
    reader
        .request::<SetVoiceAlerts>(register(7, "f001", &reader_session, &[public]))
        .await?;
    ensure(
        reader
            .request::<GetPushSettings>(device(7))
            .await?
            .preferences
            == Some(phone),
        "legacy renewal reset message preferences",
    )?;

    // Hold *both* HTTP/2 responses: whichever arrives first must not prevent
    // the other request. Later jobs must still respect changes while queued.
    let other = login(&auth, "reader", &reader_password).await?;
    reader
        .request::<SetPushSettings>(push(7, "fac0", &reader_session, &defaults))
        .await?;
    reader
        .request::<SetPushSettings>(push(10, "fac1", &other, &defaults))
        .await?;
    let held = send(&a, pair.channel_id, "hold").await?;
    timeout(
        Duration::from_secs(2),
        expect_push(
            &mut rx,
            &profile,
            &held,
            "direct-message",
            &["fac0", "fac1"],
        ),
    )
    .await
    .context("a held APNs response stalled another phone")??;
    send(&a, secret, &mention).await?;
    send(&a, group.id, &mention).await?;
    let remaining = send(&a, extra, &mention).await?;
    set_override(&a, secret, id, &[]).await?;
    reader
        .request::<LeaveGroup>(LeaveGroupParams {
            channel_id: group.id,
        })
        .await?;
    auth.logout(&other.refresh_token).await?;
    reader
        .request::<SetPushSettings>(SetPushSettingsParams {
            device_id: device(8).device_id,
            registration: None,
        })
        .await?;
    release.close();
    // The phone is still subscribed to mentions in extra. Its next push
    // proves the queue drained without the private channel or group alerts.
    expect_push(&mut rx, &profile, &remaining, "mention", &["fac0"]).await?;
    ensure(
        timeout(Duration::from_millis(300), rx.recv())
            .await
            .is_err(),
        "revoked or opted-out device alerted",
    )?;
    let saved = reader.request::<GetPushSettings>(device(8)).await?;
    ensure(
        saved.preferences.is_none() && !saved.eligible_text_channel_ids.contains(&secret),
        "opt-out and access readback",
    )?;
    let invalid = PushPreferences {
        text_overrides: vec![TextAlertOverride {
            channel_id: secret,
            mode: All,
        }],
        ..defaults
    };
    expect_err(
        reader
            .request::<SetPushSettings>(push(7, "f001", &reader_session, &invalid))
            .await,
        ErrorCode::Forbidden,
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
            && !logs.contains(&reader_session.refresh_token)
            && !logs.contains("-canary")
            && !logs.contains("/3/device/"),
        "private data in notification logs",
    )
}
