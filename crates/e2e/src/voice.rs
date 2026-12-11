//! Voice scenarios. They run synthetic LiveKit participants
//! (`ripcord_e2e::peer`) against the real `livekit-server` that each server
//! supervises, and check media by decoding it.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use livekit::prelude::TrackSource;
use ripcord_client::{
    Auth, Connection, Events,
    protocol::{
        Channel, ChannelKind, ChannelPermission, Empty, ErrorCode, Event, Ready, VoiceMember,
        methods::{
            ChannelOverrideSubject, CreateChannel, CreateChannelParams, DeleteChannelOverride,
            KickUser, ModerateUserParams, SetChannelOverride, SetChannelOverrideParams,
            UpdateChannel, UpdateChannelParams,
        },
        voice::{
            VoiceJoin, VoiceJoinParams, VoiceLeave, VoiceRestoreOrJoin, VoiceSource,
            VoiceUpdateState, VoiceUpdateStateParams,
        },
    },
};
use ripcord_e2e::peer::{Media, Peer};

use crate::{
    Env,
    support::{connect, ensure, expect_err, login, start_server, stop_server, wait_for},
};

use ChannelPermission::{Join, ShareScreen, Speak, ViewChannel};

const MEDIA_WAIT: Duration = Duration::from_secs(20);
const TONE: Media = Media {
    mic: Some(440.0),
    screen: None,
};

/// The voice scenarios' own Owner. Logins are limited per account, so it
/// signs in once and later connections reuse its access token.
async fn owner(env: &Env) -> Result<(ripcord_client::protocol::Tokens, Connection, Ready, Events)> {
    use ripcord_client::protocol::methods::{ClaimOwnership, ClaimOwnershipParams};
    static TOKENS: tokio::sync::OnceCell<ripcord_client::protocol::Tokens> =
        tokio::sync::OnceCell::const_new();
    let auth = Auth::new(&env.url);
    let tokens = TOKENS
        .get_or_try_init(|| async {
            let tokens = login(&auth, "voice-owner", &password("voice-owner")).await?;
            let (conn, _, _) = auth.connect(&tokens.token).await?;
            conn.request::<ClaimOwnership>(ClaimOwnershipParams {
                token: env.secret_token.clone(),
            })
            .await?;
            anyhow::Ok(tokens)
        })
        .await?;
    let (conn, ready, events) = auth.connect(&tokens.token).await?;
    Ok((tokens.clone(), conn, ready, events))
}

fn password(identity: &str) -> String {
    format!("{identity}-password")
}

async fn user(auth: &Auth, identity: &str) -> Result<(Connection, Ready, Events)> {
    let (_, conn, ready, events) = connect(auth, identity, &password(identity)).await?;
    Ok((conn, ready, events))
}

/// Creates a voice channel as the owner, private with `overrides` when given.
async fn voice_channel(
    owner: &Connection,
    ready: &Ready,
    name: &str,
    overrides: Option<&[(i64, &[ChannelPermission])]>,
) -> Result<Channel> {
    let category_id = ready.categories.first().context("no category")?.id;
    let channel = owner
        .request::<CreateChannel>(CreateChannelParams {
            kind: ChannelKind::Voice,
            name: name.into(),
            category_id,
        })
        .await?;
    if let Some(overrides) = overrides {
        for (user_id, permissions) in overrides {
            set_override(owner, channel.id, *user_id, permissions).await?;
        }
        owner
            .request::<UpdateChannel>(UpdateChannelParams {
                channel_id: channel.id,
                private: Some(true),
                ..Default::default()
            })
            .await?;
    }
    Ok(channel)
}

async fn set_override(
    owner: &Connection,
    channel_id: i64,
    user_id: i64,
    permissions: &[ChannelPermission],
) -> Result<()> {
    owner
        .request::<SetChannelOverride>(SetChannelOverrideParams {
            subject: ChannelOverrideSubject {
                channel_id,
                user_id: Some(user_id),
                role_id: None,
            },
            permissions: permissions.to_vec(),
        })
        .await?;
    Ok(())
}

async fn join(conn: &Connection, channel_id: i64) -> Result<VoiceMember> {
    let joined = conn
        .request::<VoiceJoin>(VoiceJoinParams {
            channel_id,
            ..Default::default()
        })
        .await?;
    joined
        .members
        .into_iter()
        .find(|m| {
            Some(m.user_id)
                == joined
                    .identity
                    .strip_prefix("user-")
                    .and_then(|s| s.parse().ok())
        })
        .context("the join result lists the caller")
}

/// Waits for a `voice.state` about `user_id` that `check` accepts.
async fn voice_state(
    events: &mut Events,
    user_id: i64,
    mut check: impl FnMut(&VoiceMember) -> bool,
) -> Result<VoiceMember> {
    wait_for(events, |e| match e {
        Event::VoiceStateUpdated(m) if m.user_id == user_id && check(m) => Some(*m),
        _ => None,
    })
    .await
}

async fn left(events: &mut Events, channel_id: i64, user_id: i64) -> Result<()> {
    wait_for(events, |e| match e {
        Event::VoiceLeft(l) if l.channel_id == channel_id && l.user_id == user_id => Some(()),
        _ => None,
    })
    .await
}

/// Fails if an event `bad` accepts arrives within `window`.
async fn quiet(
    events: &mut Events,
    window: Duration,
    mut bad: impl FnMut(&Event) -> bool,
) -> Result<()> {
    let deadline = tokio::time::Instant::now() + window;
    loop {
        match tokio::time::timeout_at(deadline, events.next()).await {
            Err(_) => return Ok(()),
            Ok(None) => bail!("connection ended: {:?}", events.ended()),
            Ok(Some(frame)) if bad(&frame.event) => bail!("unexpected {:?}", frame.event),
            Ok(Some(_)) => {}
        }
    }
}

/// Two members join a voice channel; audio and a 1080p screen share reach
/// each other decoded, an observer sees the seats and the share, and a fresh
/// connection's `ready` lists them.
pub async fn media_flows(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (_, owner, owner_ready, _) = owner(env).await?;
    let channel = voice_channel(&owner, &owner_ready, "e2e-voice-media", None).await?;
    let (alice, _, _) = user(&auth, "vm-alice").await?;
    let (bob, _, _) = user(&auth, "vm-bob").await?;
    let (_carol, _, mut carol_events) = user(&auth, "vm-carol").await?;

    let (alice_peer, joined) = Peer::join(
        &alice,
        &env.url,
        channel.id,
        Media {
            mic: Some(330.0),
            screen: Some((1920, 1080)),
        },
    )
    .await?;
    ensure(
        joined.sources
            == [
                VoiceSource::Microphone,
                VoiceSource::Camera,
                VoiceSource::ScreenShare,
                VoiceSource::ScreenShareAudio,
            ],
        format!("a Member may publish every source: {:?}", joined.sources),
    )?;
    let alice_id = alice_peer.user_id;
    wait_for(&mut carol_events, |e| match e {
        Event::VoiceJoined(m) if m.user_id == alice_id && m.channel_id == channel.id => Some(()),
        _ => None,
    })
    .await?;
    let (bob_peer, _) = Peer::join(&bob, &env.url, channel.id, TONE).await?;
    let bob_id = bob_peer.user_id;

    let screen = bob_peer
        .wait_received(
            alice_id,
            TrackSource::Screenshare,
            MEDIA_WAIT,
            "1080p frames",
            |r| r.frames >= 30 && (r.width, r.height) == (1920, 1080),
        )
        .await?;
    let tone = bob_peer
        .wait_received(
            alice_id,
            TrackSource::Microphone,
            MEDIA_WAIT,
            "audio",
            |r| r.frames >= 100 && r.peak > 3000,
        )
        .await?;
    let back = alice_peer
        .wait_received(bob_id, TrackSource::Microphone, MEDIA_WAIT, "audio", |r| {
            r.frames >= 100 && r.peak > 3000
        })
        .await?;
    println!(
        "      bob decoded alice's share {}x{} ({} frames) and tone (peak {}); alice decoded bob's tone (peak {})",
        screen.width, screen.height, screen.frames, tone.peak, back.peak
    );
    voice_state(&mut carol_events, alice_id, |m| m.state.sharing_screen).await?;

    let (_, dave_ready, _) = user(&auth, "vm-dave").await?;
    let seated: Vec<i64> = dave_ready
        .voice
        .iter()
        .filter(|m| m.channel_id == channel.id)
        .map(|m| m.user_id)
        .collect();
    ensure(
        seated.contains(&alice_id) && seated.contains(&bob_id),
        format!("ready lists both seats: {:?}", dave_ready.voice),
    )?;

    bob.request::<VoiceLeave>(Empty {}).await?;
    left(&mut carol_events, channel.id, bob_id).await?;
    bob_peer.wait_disconnected(Duration::from_secs(5)).await?;
    alice.request::<VoiceLeave>(Empty {}).await?;
    alice_peer.close().await;
    Ok(())
}

/// Mute and deafen reach the others in the channel.
pub async fn mute_and_deafen(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (_, owner, owner_ready, _) = owner(env).await?;
    let channel = voice_channel(&owner, &owner_ready, "e2e-voice-mute", None).await?;
    let (alice, alice_ready, _) = user(&auth, "vmute-alice").await?;
    let (bob, _, mut bob_events) = user(&auth, "vmute-bob").await?;
    let alice_id = alice_ready.me.id;
    expect_err(
        alice
            .request::<VoiceUpdateState>(VoiceUpdateStateParams::default())
            .await,
        ErrorCode::BadRequest,
    )?;
    join(&alice, channel.id).await?;
    join(&bob, channel.id).await?;

    let muted = alice
        .request::<VoiceUpdateState>(VoiceUpdateStateParams {
            mic_muted: Some(true),
            sound_muted: None,
        })
        .await?;
    ensure(muted.mic_muted && !muted.sound_muted, "muted, not deafened")?;
    voice_state(&mut bob_events, alice_id, |m| {
        m.state.mic_muted && !m.state.sound_muted
    })
    .await?;
    alice
        .request::<VoiceUpdateState>(VoiceUpdateStateParams {
            mic_muted: None,
            sound_muted: Some(true),
        })
        .await?;
    voice_state(&mut bob_events, alice_id, |m| {
        m.state.mic_muted && m.state.sound_muted
    })
    .await?;
    alice
        .request::<VoiceUpdateState>(VoiceUpdateStateParams {
            mic_muted: Some(false),
            sound_muted: Some(false),
        })
        .await?;
    voice_state(&mut bob_events, alice_id, |m| {
        !m.state.mic_muted && !m.state.sound_muted
    })
    .await?;
    alice.request::<VoiceLeave>(Empty {}).await?;
    bob.request::<VoiceLeave>(Empty {}).await?;
    Ok(())
}

/// A member with JOIN but not SPEAK listens only: their token allows no
/// source, LiveKit refuses their microphone, they stay muted, and they still
/// hear the others. A member without JOIN cannot take a seat.
pub async fn listen_only(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (_, owner, owner_ready, _) = owner(env).await?;
    let (listener, listener_ready, _) = user(&auth, "vlisten-lou").await?;
    let (speaker, speaker_ready, _) = user(&auth, "vlisten-sam").await?;
    let (outsider, outsider_ready, _) = user(&auth, "vlisten-oz").await?;
    let (lou, sam, oz) = (
        listener_ready.me.id,
        speaker_ready.me.id,
        outsider_ready.me.id,
    );
    let channel = voice_channel(
        &owner,
        &owner_ready,
        "e2e-voice-stage",
        Some(&[
            (lou, &[ViewChannel, Join]),
            (sam, &[ViewChannel, Join, Speak]),
            (oz, &[ViewChannel]),
        ]),
    )
    .await?;

    let refused = outsider
        .request::<VoiceJoin>(VoiceJoinParams {
            channel_id: channel.id,
            ..Default::default()
        })
        .await;
    expect_err(refused, ErrorCode::Forbidden)?;

    let joined = listener
        .request::<VoiceJoin>(VoiceJoinParams {
            channel_id: channel.id,
            ..Default::default()
        })
        .await?;
    ensure(
        joined.sources.is_empty(),
        format!("listen-only: {:?}", joined.sources),
    )?;
    let seat = joined
        .members
        .iter()
        .find(|m| m.user_id == lou)
        .context("seat")?;
    ensure(seat.state.mic_muted, "a listener's seat starts muted")?;
    let state = listener
        .request::<VoiceUpdateState>(VoiceUpdateStateParams {
            mic_muted: Some(false),
            sound_muted: None,
        })
        .await?;
    ensure(state.mic_muted, "a listener cannot unmute")?;
    let listener_peer = Peer::connect(
        &env.url,
        &joined,
        Media {
            mic: Some(660.0),
            screen: None,
        },
    )
    .await;
    // Connecting publishes the microphone, which LiveKit must refuse.
    let Err(error) = listener_peer else {
        bail!("LiveKit let a listen-only member publish a microphone");
    };
    println!("      the listener's microphone was refused: {error:#}");
    let listener_peer = Peer::connect(
        &env.url,
        &joined,
        Media {
            mic: None,
            screen: None,
        },
    )
    .await?;

    let (speaker_peer, _) = Peer::join(&speaker, &env.url, channel.id, TONE).await?;
    listener_peer
        .wait_received(sam, TrackSource::Microphone, MEDIA_WAIT, "audio", |r| {
            r.frames >= 50 && r.peak > 3000
        })
        .await?;
    ensure(
        speaker_peer.received(lou, TrackSource::Microphone).frames == 0,
        "the speaker heard nothing from the listener",
    )?;
    listener.request::<VoiceLeave>(Empty {}).await?;
    speaker.request::<VoiceLeave>(Empty {}).await?;
    listener_peer.close().await;
    speaker_peer.close().await;
    Ok(())
}

/// Revoking SHARE_SCREEN stops a live share for every subscriber, the sharer
/// cannot publish it again, and granting it back lets them.
pub async fn revoke_share(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (_, owner, owner_ready, _) = owner(env).await?;
    let (sharer, sharer_ready, _) = user(&auth, "vshare-sue").await?;
    let (watcher, watcher_ready, mut watcher_events) = user(&auth, "vshare-wes").await?;
    let (sue, wes) = (sharer_ready.me.id, watcher_ready.me.id);
    let all = [ViewChannel, Join, Speak, ShareScreen];
    let channel = voice_channel(
        &owner,
        &owner_ready,
        "e2e-voice-share",
        Some(&[(sue, &all), (wes, &[ViewChannel, Join])]),
    )
    .await?;
    let media = Media {
        mic: Some(440.0),
        screen: Some((640, 360)),
    };
    let (sharer_peer, joined) = Peer::join(&sharer, &env.url, channel.id, media).await?;
    ensure(
        joined.sources.contains(&VoiceSource::ScreenShare),
        "the sharer may share",
    )?;
    let (watcher_peer, _) = Peer::join(
        &watcher,
        &env.url,
        channel.id,
        Media {
            mic: None,
            screen: None,
        },
    )
    .await?;
    watcher_peer
        .wait_received(sue, TrackSource::Screenshare, MEDIA_WAIT, "frames", |r| {
            r.frames >= 15
        })
        .await?;
    voice_state(&mut watcher_events, sue, |m| m.state.sharing_screen).await?;

    let revoked = Instant::now();
    set_override(&owner, channel.id, sue, &[ViewChannel, Join, Speak]).await?;
    watcher_peer
        .wait_received(
            sue,
            TrackSource::Screenshare,
            Duration::from_secs(2),
            "the share to stop",
            |r| !r.live,
        )
        .await?;
    println!(
        "      the watcher lost the share {} ms after the override request",
        revoked.elapsed().as_millis()
    );
    voice_state(&mut watcher_events, sue, |m| !m.state.sharing_screen).await?;
    ensure(
        sharer_peer.publish_screen().await.is_err(),
        "LiveKit refused the revoked share",
    )?;
    // The microphone keeps flowing.
    watcher_peer
        .wait_more_frames(sue, TrackSource::Microphone, 50, Duration::from_secs(5))
        .await?;

    set_override(&owner, channel.id, sue, &all).await?;
    // The grant arrives through LiveKit's signalling; retry the publish
    // until it has.
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Err(error) = sharer_peer.publish_screen().await {
        if Instant::now() > deadline {
            bail!("the regranted share could not publish: {error:#}");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    watcher_peer
        .wait_received(
            sue,
            TrackSource::Screenshare,
            MEDIA_WAIT,
            "frames after the regrant",
            |r| r.live && r.frames > 0,
        )
        .await?;
    watcher_peer
        .wait_more_frames(sue, TrackSource::Screenshare, 15, MEDIA_WAIT)
        .await?;
    sharer.request::<VoiceLeave>(Empty {}).await?;
    watcher.request::<VoiceLeave>(Empty {}).await?;
    sharer_peer.close().await;
    watcher_peer.close().await;
    Ok(())
}

/// A dropped WebSocket keeps the seat and the media; another open connection
/// cannot take it, and a reconnect restores it.
pub async fn seat_survives_disconnect(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (_, owner, owner_ready, _) = owner(env).await?;
    let channel = voice_channel(&owner, &owner_ready, "e2e-voice-grace", None).await?;
    let (alice, alice_ready, alice_events) = user(&auth, "vgrace-alice").await?;
    let (bob, _, mut bob_events) = user(&auth, "vgrace-bob").await?;
    let alice_id = alice_ready.me.id;
    let (alice_peer, _) = Peer::join(&alice, &env.url, channel.id, TONE).await?;
    let (bob_peer, _) = Peer::join(
        &bob,
        &env.url,
        channel.id,
        Media {
            mic: None,
            screen: None,
        },
    )
    .await?;
    bob_peer
        .wait_received(
            alice_id,
            TrackSource::Microphone,
            MEDIA_WAIT,
            "audio",
            |r| r.frames >= 50,
        )
        .await?;

    // A second open connection cannot take the seat.
    let (second, _, _) = user(&auth, "vgrace-alice").await?;
    let restore = |conn: Connection| async move {
        conn.request::<VoiceRestoreOrJoin>(VoiceJoinParams {
            channel_id: channel.id,
            ..Default::default()
        })
        .await
    };
    expect_err(restore(second.clone()).await, ErrorCode::Conflict)?;

    drop((alice, alice_events));
    quiet(
        &mut bob_events,
        Duration::from_secs(3),
        |e| matches!(e, Event::VoiceLeft(l) if l.user_id == alice_id),
    )
    .await?;
    bob_peer
        .wait_more_frames(
            alice_id,
            TrackSource::Microphone,
            100,
            Duration::from_secs(5),
        )
        .await?;
    let (_, during, _) = user(&auth, "vgrace-carl").await?;
    ensure(
        during.voice.iter().any(|m| m.user_id == alice_id),
        "the seat shows in ready during its grace period",
    )?;

    let restored = restore(second.clone()).await?;
    ensure(restored.restored, "restoreOrJoin took back the seat")?;
    expect_err(
        second
            .request::<VoiceRestoreOrJoin>(VoiceJoinParams {
                channel_id: owner_ready
                    .channels
                    .iter()
                    .find(|c| c.kind == ChannelKind::Voice && c.id != channel.id)
                    .context("another voice channel")?
                    .id,
                ..Default::default()
            })
            .await,
        ErrorCode::Conflict,
    )?;
    bob_peer
        .wait_more_frames(
            alice_id,
            TrackSource::Microphone,
            100,
            Duration::from_secs(5),
        )
        .await?;
    ensure(alice_peer.disconnected().is_none(), "LiveKit kept alice")?;
    second.request::<VoiceLeave>(Empty {}).await?;
    left(&mut bob_events, channel.id, alice_id).await?;
    bob.request::<VoiceLeave>(Empty {}).await?;
    alice_peer.close().await;
    bob_peer.close().await;
    Ok(())
}

/// A kick and losing sight of a private voice channel both end the seat and
/// remove the user from the LiveKit room. After a kick, restoring is refused
/// and a manual join works.
pub async fn kick_and_visibility(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (_, owner, owner_ready, mut owner_events) = owner(env).await?;
    let channel = voice_channel(&owner, &owner_ready, "e2e-voice-kick", None).await?;
    let (kim, kim_ready, _) = user(&auth, "vkick-kim").await?;
    let kim_id = kim_ready.me.id;
    let (kim_peer, kim_joined) = Peer::join(&kim, &env.url, channel.id, TONE).await?;
    owner
        .request::<KickUser>(ModerateUserParams {
            user_id: kim_id,
            reason: Some("e2e".into()),
        })
        .await?;
    left(&mut owner_events, channel.id, kim_id).await?;
    kim_peer.wait_disconnected(Duration::from_secs(5)).await?;
    // The kick revoked the old LiveKit token, and LiveKit participants
    // without a seat are removed anyway.
    let no_media = Media {
        mic: None,
        screen: None,
    };
    if let Ok(again) = Peer::connect(&env.url, &kim_joined, no_media).await {
        again.wait_disconnected(Duration::from_secs(5)).await?;
        println!("      a rejoin with the kicked token was removed");
    } else {
        println!("      LiveKit refused the kicked token");
    }
    let (kim, _, _) = user(&auth, "vkick-kim").await?;
    let params = VoiceJoinParams {
        channel_id: channel.id,
        ..Default::default()
    };
    expect_err(
        kim.request::<VoiceRestoreOrJoin>(params).await,
        ErrorCode::Forbidden,
    )?;
    kim.request::<VoiceJoin>(params).await?;
    kim.request::<VoiceLeave>(Empty {}).await?;

    let (pat, pat_ready, mut pat_events) = user(&auth, "vkick-pat").await?;
    let pat_id = pat_ready.me.id;
    let private = voice_channel(
        &owner,
        &owner_ready,
        "e2e-voice-private",
        Some(&[(pat_id, &[ViewChannel, Join, Speak])]),
    )
    .await?;
    let (pat_peer, _) = Peer::join(&pat, &env.url, private.id, TONE).await?;
    owner
        .request::<DeleteChannelOverride>(ChannelOverrideSubject {
            channel_id: private.id,
            user_id: Some(pat_id),
            role_id: None,
        })
        .await?;
    // Pat loses the channel, then hears that the seat ended.
    let mut lost_channel = false;
    wait_for(&mut pat_events, |e| match e {
        Event::ChannelDeleted(d) if d.id == private.id => {
            lost_channel = true;
            None
        }
        Event::VoiceLeft(l) if l.user_id == pat_id => Some(()),
        _ => None,
    })
    .await?;
    ensure(lost_channel, "channel.deleted arrives before voice.left")?;
    left(&mut owner_events, private.id, pat_id).await?;
    pat_peer.wait_disconnected(Duration::from_secs(5)).await?;
    let refused = pat.request::<VoiceJoin>(VoiceJoinParams {
        channel_id: private.id,
        ..Default::default()
    });
    expect_err(refused.await, ErrorCode::Forbidden)?;
    Ok(())
}

/// Runs the `ripcord-voice-peer` binary the iOS UI tests use: it signs in,
/// joins, and publishes a tone and a screen share that a test peer decodes,
/// then leaves on SIGTERM.
pub async fn voice_peer_binary(env: &Env) -> Result<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let auth = Auth::new(&env.url);
    let (_, owner, owner_ready, _) = owner(env).await?;
    let channel = voice_channel(&owner, &owner_ready, "e2e-voice-bot", None).await?;
    let mut bot = tokio::process::Command::new(&env.voice_peer_bin)
        .args([
            "--url",
            &env.url,
            "--identity",
            "vbot",
            "--password",
            "vbot-password",
        ])
        .args(["--channel", "e2e-voice-bot", "--size", "640x360"])
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("starting ripcord-voice-peer")?;
    let mut lines = BufReader::new(bot.stdout.take().context("stdout")?).lines();
    let joined: serde_json::Value =
        tokio::time::timeout(Duration::from_secs(15), lines.next_line())
            .await
            .context("the bot did not join within 15 s")??
            .context("the bot exited")
            .and_then(|line| Ok(serde_json::from_str(&line)?))?;
    ensure(
        joined["event"] == "joined" && joined["channelId"] == channel.id,
        format!("the bot reported its join: {joined}"),
    )?;
    let bot_id = joined["userId"].as_i64().context("userId")?;
    let (watcher, _, _) = user(&auth, "vbot-watcher").await?;
    let (peer, _) = Peer::join(&watcher, &env.url, channel.id, TONE).await?;
    peer.wait_received(
        bot_id,
        TrackSource::Screenshare,
        MEDIA_WAIT,
        "frames",
        |r| r.frames >= 15,
    )
    .await?;
    peer.wait_received(bot_id, TrackSource::Microphone, MEDIA_WAIT, "audio", |r| {
        r.frames >= 50 && r.peak > 3000
    })
    .await?;
    let pid = bot.id().context("bot pid")?;
    std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()?;
    let status = tokio::time::timeout(Duration::from_secs(10), bot.wait()).await??;
    ensure(status.success(), format!("the bot exited with {status}"))?;
    peer.wait_received(
        bot_id,
        TrackSource::Microphone,
        Duration::from_secs(5),
        "the bot to leave",
        |r| !r.live,
    )
    .await?;
    watcher.request::<VoiceLeave>(Empty {}).await?;
    peer.close().await;
    Ok(())
}

/// The pid of the latest `livekit-server ready` line in a server log.
fn livekit_pid(log: &std::path::Path) -> Option<u32> {
    std::fs::read_to_string(log)
        .ok()?
        .lines()
        .rev()
        .filter(|l| l.contains("livekit-server ready"))
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find_map(|v| v["fields"]["pid"].as_u64())
        .map(|pid| pid as u32)
}

/// Starts its own server, kills its `livekit-server` mid-call, and checks the
/// supervisor restarts it and every participant's media comes back with the
/// seats intact.
pub async fn livekit_restart(env: &Env) -> Result<()> {
    let data_dir = env.work_dir.join("voice-restart");
    let log = env.work_dir.join("voice-restart.log");
    std::fs::create_dir_all(&data_dir)?;
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let server = start_server(&env.server_bin, &data_dir, port, &log).await?;
    let url = format!("http://127.0.0.1:{port}");
    let auth = Auth::new(&url);
    let started = Instant::now();
    let old_pid = loop {
        if let Some(pid) = livekit_pid(&log) {
            break pid;
        }
        ensure(
            started.elapsed() < Duration::from_secs(30),
            "livekit-server never became ready",
        )?;
        tokio::time::sleep(Duration::from_millis(100)).await;
    };

    let (ann, ann_ready, _) = user(&auth, "vrestart-ann").await?;
    let (ben, ben_ready, mut ben_events) = user(&auth, "vrestart-ben").await?;
    let voice = ann_ready
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .context("a seeded voice channel")?
        .id;
    let (ann_id, ben_id) = (ann_ready.me.id, ben_ready.me.id);
    let (ann_peer, _) = Peer::join(
        &ann,
        &url,
        voice,
        Media {
            mic: Some(330.0),
            screen: Some((640, 360)),
        },
    )
    .await?;
    let (ben_peer, _) = Peer::join(&ben, &url, voice, TONE).await?;
    ben_peer
        .wait_received(
            ann_id,
            TrackSource::Screenshare,
            MEDIA_WAIT,
            "frames",
            |r| r.frames >= 15,
        )
        .await?;
    ann_peer
        .wait_received(ben_id, TrackSource::Microphone, MEDIA_WAIT, "audio", |r| {
            r.frames >= 50
        })
        .await?;

    let killed = Instant::now();
    let status = std::process::Command::new("kill")
        .args(["-KILL", &old_pid.to_string()])
        .status()?;
    ensure(status.success(), "kill -KILL livekit-server")?;
    let new_pid = loop {
        if let Some(pid) = livekit_pid(&log).filter(|p| *p != old_pid) {
            break pid;
        }
        ensure(
            killed.elapsed() < Duration::from_secs(10),
            "the supervisor did not restart livekit-server",
        )?;
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let respawned = killed.elapsed();
    ben_peer
        .wait_more_frames(ann_id, TrackSource::Screenshare, 15, MEDIA_WAIT)
        .await?;
    ben_peer
        .wait_more_frames(ann_id, TrackSource::Microphone, 50, MEDIA_WAIT)
        .await?;
    ann_peer
        .wait_more_frames(ben_id, TrackSource::Microphone, 50, MEDIA_WAIT)
        .await?;
    println!(
        "      livekit-server {old_pid} killed; {new_pid} ready after {} ms, all media back after {} ms",
        respawned.as_millis(),
        killed.elapsed().as_millis()
    );
    ensure(
        ann_peer.disconnected().is_none() && ben_peer.disconnected().is_none(),
        "both participants recovered in the same LiveKit session",
    )?;
    quiet(&mut ben_events, Duration::from_millis(500), |e| {
        matches!(e, Event::VoiceLeft(_))
    })
    .await?;
    let (_, after, _) = user(&auth, "vrestart-cy").await?;
    ensure(
        after.voice.iter().filter(|m| m.channel_id == voice).count() == 2,
        format!("both seats survive the restart: {:?}", after.voice),
    )?;
    ann_peer.close().await;
    ben_peer.close().await;
    // SIGTERM, so the server takes its livekit-server down with it.
    stop_server(server).await
}
