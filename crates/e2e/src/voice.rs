//! Voice scenarios. They run synthetic LiveKit participants
//! (`ripcord_e2e::peer`) against the real `livekit-server` that each server
//! supervises, and check media by decoding it.

pub mod alerts;
pub mod enforcement;

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use livekit::{options::VideoCodec, prelude::TrackSource};
use ripcord_client::{
    Auth, Connection, Events,
    protocol::{
        Channel, ChannelKind, ChannelPermission, Empty, ErrorCode, Event, Permission, Ready,
        Tokens, VoiceMember, close,
        methods::{
            ChangePassword, ChangePasswordParams, ChannelOverrideSubject, CreateChannel,
            CreateChannelParams, DeleteChannelOverride, KickUser, ModerateUserParams,
            OwnerResetParams, ResetPasswordParams, ResetUserPassword, SetChannelOverride,
            SetChannelOverrideParams, SignOutEverywhere, TotpStatus, UpdateChannel,
            UpdateChannelParams, UpdateRole, UpdateRoleParams,
        },
        voice::{
            VoiceJoin, VoiceJoinOutput, VoiceJoinParams, VoiceLeave, VoiceRestoreOrJoin,
            VoiceSource, VoiceUpdateState, VoiceUpdateStateParams,
        },
    },
};
use ripcord_e2e::peer::{Media, Peer};

use crate::{
    Env,
    support::{
        connect, ensure, expect_err, login, start_server, stop_server, test_password, wait_closed,
        wait_for,
    },
};

use ChannelPermission::{Join, ShareScreen, Speak, ViewChannel, Webcam};

const MEDIA_WAIT: Duration = Duration::from_secs(20);
const TONE: Media = Media {
    mic: Some(440.0),
    screen: None,
    camera: None,
    codec: VideoCodec::H264,
    simulcast: false,
};

async fn owner(env: &Env) -> Result<(ripcord_client::protocol::Tokens, Connection, Ready, Events)> {
    let auth = Auth::new(&env.url);
    let (conn, ready, events) = auth.connect(&env.owner.token).await?;
    Ok((env.owner.clone(), conn, ready, events))
}

fn password(identity: &str) -> String {
    format!("{identity}-password")
}

async fn user(auth: &Auth, identity: &str) -> Result<(Connection, Ready, Events)> {
    let (_, conn, ready, events) = connect(auth, identity, &password(identity)).await?;
    Ok((conn, ready, events))
}

/// [`user`] as the client instance `instance`.
async fn user_as(
    auth: &Auth,
    identity: &str,
    instance: &str,
) -> Result<(Connection, Ready, Events)> {
    let tokens = login(auth, identity, &password(identity)).await?;
    Ok(auth.connect_as(&tokens.token, instance).await?)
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
            ..Default::default()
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
    let alice_password = test_password();
    let (_, desktop, _, _) = connect(&auth, "vmute-alice", &alice_password).await?;
    expect_err(
        desktop
            .request::<VoiceUpdateState>(VoiceUpdateStateParams::default())
            .await,
        ErrorCode::BadRequest,
    )?;
    join(&desktop, channel.id).await?;

    // The old desktop can still send Deafen while its media reconnects.
    let (_, alice, _, _) = connect(&auth, "vmute-alice", &alice_password).await?;
    let alice_id = join(&alice, channel.id).await?.user_id;
    expect_err(
        desktop
            .request::<VoiceUpdateState>(VoiceUpdateStateParams {
                mic_muted: Some(true),
                sound_muted: Some(true),
            })
            .await,
        ErrorCode::BadRequest,
    )?;

    let (_, bob, ready, mut bob_events) = connect(&auth, "vmute-bob", &test_password()).await?;
    ensure(
        ready
            .voice
            .iter()
            .any(|m| m.user_id == alice_id && !m.state.mic_muted && !m.state.sound_muted),
        "the old connection cannot change the new device's mute state",
    )?;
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
            ..Default::default()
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
            ..Default::default()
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
        ..Default::default()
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
            ..Default::default()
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
    sharer_peer
        .wait_publish_permission(TrackSource::Screenshare, true, Duration::from_secs(3))
        .await?;
    sharer_peer
        .publish_screen()
        .await
        .context("republishing the regranted share")?;
    let (sid, _) = sharer_peer.video_ids(TrackSource::Screenshare)?;
    watcher_peer
        .wait_received(
            sue,
            TrackSource::Screenshare,
            MEDIA_WAIT,
            &format!("frames after the regrant of {sid}"),
            |r| r.live && r.sid.as_ref() == Some(&sid) && r.frames > 0,
        )
        .await?;
    watcher_peer
        .wait_more_frames(sue, TrackSource::Screenshare, 15, MEDIA_WAIT)
        .await?;
    voice_state(&mut watcher_events, sue, |m| m.state.sharing_screen).await?;

    // A share kept published and muted between shares counts as not
    // sharing, and unmuting it shares again.
    sharer_peer.set_muted(TrackSource::Screenshare, true);
    voice_state(&mut watcher_events, sue, |m| !m.state.sharing_screen).await?;
    let muted = frames_during(&watcher_peer, sue, Duration::from_secs(2)).await?;
    ensure(muted <= 3, format!("a muted share sent {muted} frames"))?;
    sharer_peer.set_muted(TrackSource::Screenshare, false);
    voice_state(&mut watcher_events, sue, |m| m.state.sharing_screen).await?;
    watcher_peer
        .wait_more_frames(sue, TrackSource::Screenshare, 15, MEDIA_WAIT)
        .await?;

    // Revoking SHARE_SCREEN from a muted share stops it for good, even when
    // the client keeps the publication and unmutes it.
    sharer_peer.set_muted(TrackSource::Screenshare, true);
    voice_state(&mut watcher_events, sue, |m| !m.state.sharing_screen).await?;
    sharer_peer.keep_revoked_tracks();
    set_override(&owner, channel.id, sue, &[ViewChannel, Join, Speak]).await?;
    watcher_peer
        .wait_received(
            sue,
            TrackSource::Screenshare,
            Duration::from_secs(2),
            "the muted share to end",
            |r| !r.live,
        )
        .await?;
    sharer_peer.set_muted(TrackSource::Screenshare, false);
    let after = frames_during(&watcher_peer, sue, Duration::from_secs(3)).await?;
    ensure(
        after == 0 && !watcher_peer.received(sue, TrackSource::Screenshare).live,
        format!("an unmute after the revoke delivered {after} frames"),
    )?;
    let (_, _, ready, _) = self::owner(env).await?;
    ensure(
        ready
            .voice
            .iter()
            .any(|m| m.user_id == sue && !m.state.sharing_screen),
        "the revoked share does not count as sharing",
    )?;

    sharer.request::<VoiceLeave>(Empty {}).await?;
    watcher.request::<VoiceLeave>(Empty {}).await?;
    sharer_peer.close().await;
    watcher_peer.close().await;
    Ok(())
}

/// livekit-server's live Go heap in MB, after a forced GC, read twice and
/// the smaller kept, so a burst of in-flight packets does not count.
async fn livekit_heap_mb(debug_url: &str) -> Result<f64> {
    let mut least = f64::MAX;
    for _ in 0..2 {
        let text = reqwest::Client::new()
            .get(format!("{debug_url}/debug/pprof/heap?gc=1&debug=1"))
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        let bytes: f64 = text
            .lines()
            .find_map(|l| l.strip_prefix("# HeapAlloc = "))
            .context("no HeapAlloc in the heap profile")?
            .trim()
            .parse()?;
        least = least.min(bytes / 1_048_576.0);
    }
    Ok(least)
}

const VIDEO: [TrackSource; 2] = [TrackSource::Screenshare, TrackSource::Camera];

/// Waits for `count` more frames from each current publication.
async fn both_flowing(
    watcher: &Peer,
    publisher: &Peer,
    count: u64,
    within: Duration,
) -> Result<()> {
    for source in VIDEO {
        let (sid, cid) = publisher.video_ids(source)?;
        let received = watcher
            .wait_more_frames(publisher.user_id, source, count, within)
            .await
            .with_context(|| format!("expected {source:?} {sid} (WebRTC {cid})"))?;
        ensure(
            received.sid.as_ref() == Some(&sid),
            format!("expected {source:?} {sid}, decoded {received:?}"),
        )?;
    }
    Ok(())
}

/// Video published once and muted between uses, as the clients do, keeps
/// livekit-server's heap flat: mute/unmute cycles of a screen and a camera,
/// then revoke, regrant and republish cycles, all without simulcast, in one
/// room that stays busy. Simulcast republishes cost about 1.4 MB a cycle in
/// livekit-server 1.14.0; this allows 0.2.
pub async fn video_churn_stays_flat(env: &Env) -> Result<()> {
    const MUTES: usize = 30;
    const REVOKES: usize = 3;
    const MAX_MB_PER_CYCLE: f64 = 0.2;
    let auth = Auth::new(&env.url);
    let (_, owner, owner_ready, _) = owner(env).await?;
    let (vic, vic_ready, _) = user(&auth, "vchurn-vic").await?;
    let (wil, wil_ready, mut wil_events) = user(&auth, "vchurn-wil").await?;
    let (vic_id, wil_id) = (vic_ready.me.id, wil_ready.me.id);
    let all = [ViewChannel, Join, Speak, ShareScreen, Webcam];
    let channel = voice_channel(
        &owner,
        &owner_ready,
        "e2e-voice-churn",
        Some(&[(vic_id, &all), (wil_id, &[ViewChannel, Join, Speak])]),
    )
    .await?;
    let media = Media {
        mic: Some(440.0),
        screen: Some((640, 360)),
        camera: Some((320, 240)),
        ..Default::default()
    };
    let (vic_peer, _) = Peer::join(&vic, &env.url, channel.id, media).await?;
    let (wil_peer, _) = Peer::join(&wil, &env.url, channel.id, TONE).await?;
    // Both encoders can take longer to ramp up on a new connection than
    // to resume on an established one. Use the normal media startup budget.
    both_flowing(&wil_peer, &vic_peer, 15, MEDIA_WAIT).await?;
    vic_peer
        .wait_received(wil_id, TrackSource::Microphone, MEDIA_WAIT, "audio", |r| {
            r.frames >= 50
        })
        .await?;
    voice_state(&mut wil_events, vic_id, |m| {
        m.state.sharing_screen && m.state.webcam_enabled
    })
    .await?;
    // Joining the same channel again keeps the live tracks, so they still
    // count as on.
    vic.request::<VoiceJoin>(VoiceJoinParams {
        channel_id: channel.id,
        ..Default::default()
    })
    .await?;
    let rejoined = wait_for(&mut wil_events, |e| match e {
        Event::VoiceJoined(m) if m.user_id == vic_id => Some(*m),
        _ => None,
    })
    .await?;
    ensure(
        rejoined.state.sharing_screen && rejoined.state.webcam_enabled,
        format!("a same-channel rejoin kept the video flags: {rejoined:?}"),
    )?;

    let mute_cycle = async || -> Result<()> {
        for muted in [true, false] {
            vic_peer.set_muted(TrackSource::Screenshare, muted);
            vic_peer.set_muted(TrackSource::Camera, muted);
            if muted {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
        both_flowing(&wil_peer, &vic_peer, 5, Duration::from_secs(5)).await
    };
    // Muted video reads as off; unmuted as on again.
    vic_peer.set_muted(TrackSource::Screenshare, true);
    vic_peer.set_muted(TrackSource::Camera, true);
    voice_state(&mut wil_events, vic_id, |m| {
        !m.state.sharing_screen && !m.state.webcam_enabled
    })
    .await?;
    vic_peer.set_muted(TrackSource::Screenshare, false);
    vic_peer.set_muted(TrackSource::Camera, false);
    voice_state(&mut wil_events, vic_id, |m| {
        m.state.sharing_screen && m.state.webcam_enabled
    })
    .await?;
    // Warm up before the baseline, so first-use allocations do not count.
    for _ in 0..3 {
        mute_cycle().await?;
    }
    let before = livekit_heap_mb(&env.livekit_debug_url).await?;

    for _ in 0..MUTES {
        mute_cycle().await?;
    }
    for round in 1..=REVOKES {
        let previous = VIDEO.map(|source| vic_peer.video_ids(source));
        // Revoking SHARE_SCREEN and WEBCAM stops both; the peer unpublishes
        // them, as the clients do.
        set_override(&owner, channel.id, vic_id, &[ViewChannel, Join, Speak]).await?;
        for source in VIDEO {
            wil_peer
                .wait_received(vic_id, source, Duration::from_secs(3), "the revoke", |r| {
                    !r.live
                })
                .await
                .with_context(|| format!("revoke {round}"))?;
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while vic_peer
            .publishing()
            .iter()
            .any(|s| matches!(s, TrackSource::Screenshare | TrackSource::Camera))
        {
            ensure(
                Instant::now() < deadline,
                format!(
                    "revoke {round}: still publishing {:?}",
                    vic_peer.publishing()
                ),
            )?;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        set_override(&owner, channel.id, vic_id, &all).await?;
        vic_peer
            .wait_publish_permission(TrackSource::Screenshare, true, Duration::from_secs(3))
            .await?;
        vic_peer
            .publish_screen()
            .await
            .with_context(|| format!("regrant {round}: publishing screen"))?;
        vic_peer
            .publish_camera()
            .await
            .with_context(|| format!("regrant {round}: publishing camera"))?;
        for (source, old) in VIDEO.into_iter().zip(previous) {
            let (old_sid, old_cid) = old?;
            let (sid, cid) = vic_peer.video_ids(source)?;
            ensure(
                sid != old_sid && cid != old_cid,
                format!(
                    "regrant {round}: {source:?} reused an ID: {old_sid}/{old_cid} -> {sid}/{cid}"
                ),
            )?;
            wil_peer
                .wait_received(
                    vic_id,
                    source,
                    MEDIA_WAIT,
                    &format!("regrant {round}: {sid} (WebRTC {cid})"),
                    |r| r.live && r.sid.as_ref() == Some(&sid),
                )
                .await?;
        }
        both_flowing(&wil_peer, &vic_peer, 10, Duration::from_secs(5))
            .await
            .with_context(|| format!("regrant {round}"))?;
    }

    let after = livekit_heap_mb(&env.livekit_debug_url).await?;
    let per_cycle = (after - before) / (MUTES + REVOKES) as f64;
    println!(
        "      livekit-server heap {before:.1} MB -> {after:.1} MB over {} cycles: {per_cycle:+.3} MB a cycle",
        MUTES + REVOKES
    );
    ensure(
        per_cycle < MAX_MB_PER_CYCLE,
        format!("livekit-server's heap grew {per_cycle:.3} MB a cycle"),
    )?;
    vic.request::<VoiceLeave>(Empty {}).await?;
    wil.request::<VoiceLeave>(Empty {}).await?;
    vic_peer.close().await;
    wil_peer.close().await;
    Ok(())
}

/// The screen-share frames `peer` decodes from `publisher` over `span`.
async fn frames_during(peer: &Peer, publisher: i64, span: Duration) -> Result<u64> {
    // Let frames already in flight land first.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let start = peer.received(publisher, TrackSource::Screenshare);
    tokio::time::sleep(span).await;
    let end = peer.received(publisher, TrackSource::Screenshare);
    ensure(
        start.subscription == end.subscription,
        format!("share changed: {start:?} -> {end:?}"),
    )?;
    Ok(end.frames - start.frames)
}

/// A dropped WebSocket keeps the seat and the media; another open connection
/// cannot take it, and a reconnect restores it.
pub async fn seat_survives_disconnect(env: &Env) -> Result<()> {
    let auth = Auth::new(&env.url);
    let (_, owner, owner_ready, _) = owner(env).await?;
    let channel = voice_channel(&owner, &owner_ready, "e2e-voice-grace", None).await?;
    let (alice, alice_ready, alice_events) = user_as(&auth, "vgrace-alice", "alice-laptop").await?;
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
            ..Default::default()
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

    // Another client instance's open connection cannot take the seat, nor
    // can one that names no instance.
    let (second, _, _) = user_as(&auth, "vgrace-alice", "alice-phone").await?;
    let restore = |conn: Connection| async move {
        conn.request::<VoiceRestoreOrJoin>(VoiceJoinParams {
            channel_id: channel.id,
            ..Default::default()
        })
        .await
    };
    expect_err(restore(second.clone()).await, ErrorCode::Conflict)?;
    let (anonymous, _, _) = user(&auth, "vgrace-alice").await?;
    expect_err(restore(anonymous).await, ErrorCode::Conflict)?;

    // The same instance takes it back while its old socket is still open,
    // as after a network drop the server has not noticed yet, and that old
    // socket closing later no longer touches the seat.
    let (again, _, again_events) = user_as(&auth, "vgrace-alice", "alice-laptop").await?;
    let taken = restore(again.clone()).await?;
    ensure(taken.restored, "the same instance restored the open seat")?;
    drop((alice, alice_events));
    quiet(
        &mut bob_events,
        Duration::from_secs(2),
        |e| matches!(e, Event::VoiceLeft(l) if l.user_id == alice_id),
    )
    .await?;
    ensure(
        alice_peer.disconnected().is_none(),
        "LiveKit kept alice across the takeover",
    )?;

    // Losing the connection that holds it starts the grace period.
    drop((again, again_events));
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
        ..Default::default()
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
    let rejoined = kim.request::<VoiceJoin>(params).await?;

    // A role update that takes JOIN_VOICE_CHANNELS away evicts its members.
    let kim_peer = Peer::connect(&env.url, &rejoined, TONE).await?;
    let member = owner_ready
        .roles
        .iter()
        .find(|r| r.is_default)
        .context("the default role")?
        .clone();
    let update_member = |permissions: Vec<Permission>| {
        owner.request::<UpdateRole>(UpdateRoleParams {
            role_id: member.id,
            name: member.name.clone(),
            color: member.color.clone(),
            permissions,
        })
    };
    let without: Vec<Permission> = member
        .permissions
        .iter()
        .copied()
        .filter(|p| *p != Permission::JoinVoiceChannels)
        .collect();
    update_member(without).await?;
    let evicted = async {
        left(&mut owner_events, channel.id, kim_id).await?;
        kim_peer.wait_disconnected(Duration::from_secs(5)).await
    }
    .await;
    // Put the default role back before checking, so later scenarios join.
    update_member(member.permissions.clone()).await?;
    evicted.context("losing JOIN_VOICE_CHANNELS through a role")?;
    println!("      a role update without JOIN_VOICE_CHANNELS removed the user");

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

async fn wait_livekit_ready(log: &std::path::Path) -> Result<u32> {
    let started = Instant::now();
    loop {
        if let Some(pid) = livekit_pid(log) {
            return Ok(pid);
        }
        ensure(
            started.elapsed() < Duration::from_secs(30),
            "livekit-server never became ready",
        )?;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Check the sender's counters when media doesn't return after a restart.
async fn restart_sender(peer: &Peer, source: TrackSource) -> String {
    let track = match peer.published_track(source) {
        Ok(track) => track,
        Err(error) => return error.to_string(),
    };
    let sid = track.sid();
    let sent = match tokio::time::timeout(Duration::from_secs(1), track.get_stats()).await {
        Ok(Ok(stats)) => stats
            .into_iter()
            .filter_map(|s| match s {
                livekit::webrtc::stats::RtcStats::OutboundRtp(rtp) => {
                    Some((rtp.stream.ssrc, rtp.sent.packets_sent))
                }
                _ => None,
            })
            .collect::<Vec<_>>(),
        Ok(Err(_)) => return format!("{sid}: stats failed"),
        Err(_) => return format!("{sid}: stats timed out"),
    };
    format!(
        "user {} {source:?} {sid} muted={} (SSRC, packets sent) {sent:?}",
        peer.user_id,
        track.is_muted()
    )
}

async fn refused(auth: &Auth, url: &str, tokens: &Tokens, call: &VoiceJoinOutput) -> Result<()> {
    ensure(
        matches!(auth.connect(&tokens.token).await, Err(ripcord_client::Error::Closed(Some(c))) if c.code == close::UNAUTHORIZED),
        "old chat access refused",
    )?;
    expect_err(
        auth.refresh(&tokens.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;
    let response = reqwest::Client::new()
        .get(format!("{url}/rtc/validate"))
        .bearer_auth(&call.token)
        .send()
        .await?;
    ensure(
        response.status() == 401,
        "old call token rejected before forwarding",
    )?;
    ensure(
        Peer::connect(url, call, Media::default()).await.is_err(),
        "old device reconnected to LiveKit",
    )
}

/// Both chat devices have received a real call grant. Ripcord allows only
/// one active seat per account, so the second device holds it at revocation.
async fn revoke_devices(
    auth: &Auth,
    url: &str,
    voice: i64,
    control: &Connection,
    events: &mut Events,
) -> Result<[(Tokens, VoiceJoinOutput); 2]> {
    let (first, desktop, ready, mut desktop_events) =
        connect(auth, "lost", "lost-password").await?;
    let (other, phone, _, mut phone_events) = connect(auth, "lost", "lost-password").await?;
    let ordinary = login(auth, "lost", "lost-password").await?;
    let raced = auth.refresh(&ordinary.refresh_token).await?;
    auth.logout(&ordinary.refresh_token).await?;
    expect_err(
        auth.refresh(&raced.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;
    expect_err(
        auth.refresh(&ordinary.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;
    let second = auth.refresh(&other.refresh_token).await?;
    let params = VoiceJoinParams {
        channel_id: voice,
        ..Default::default()
    };
    let grant = desktop.request::<VoiceJoin>(params).await?;
    let (peer, active) = Peer::join(&phone, url, voice, TONE).await?;
    desktop.request::<SignOutEverywhere>(Empty {}).await?;
    for events in [&mut desktop_events, &mut phone_events] {
        ensure(
            wait_closed(events).await?.code == close::KICKED,
            "both chat connections must stop",
        )?;
    }
    left(events, voice, ready.me.id).await?;
    peer.wait_disconnected(Duration::from_secs(5)).await?;
    control.request::<TotpStatus>(Empty {}).await?;
    expect_err(
        auth.refresh(&other.refresh_token).await,
        ErrorCode::Unauthorized,
    )?;
    let revoked = [(first, grant), (second, active)];
    for (tokens, call) in &revoked {
        refused(auth, url, tokens, call).await?;
    }

    // A new sign-in and a new seat in the same room must not revive old grants.
    let (current, member, _, _) = connect(auth, "lost", "lost-password").await?;
    let (stale, _sibling, _, mut sibling_events) = connect(auth, "lost", "lost-password").await?;
    let (peer, fresh) = Peer::join(&member, url, voice, TONE).await?;
    for (tokens, call) in &revoked {
        refused(auth, url, tokens, call).await?;
    }
    let renewed = member
        .request::<ChangePassword>(ChangePasswordParams {
            current_password: "lost-password".into(),
            new_password: "found-password".into(),
        })
        .await?;
    ensure(
        wait_closed(&mut sibling_events).await?.code == close::KICKED,
        "password change closes other devices",
    )?;
    peer.wait_disconnected(Duration::from_secs(5)).await?;
    left(events, voice, ready.me.id).await?;
    for tokens in [&current, &stale] {
        refused(auth, url, tokens, &fresh).await?;
    }
    let (member, _, mut events_member) = auth.connect(&renewed.token).await?;
    expect_err(
        member.request::<VoiceRestoreOrJoin>(params).await,
        ErrorCode::Forbidden,
    )?;
    let (peer, call) = Peer::join(&member, url, voice, TONE).await?;
    let (owner, owner_ready, _) = user_as(auth, "owner", "operator").await?;
    owner
        .request::<ResetUserPassword>(ResetPasswordParams {
            target: OwnerResetParams {
                user_id: ready.me.id,
                owner_password: "owner-password".into(),
                owner_code: String::new(),
            },
            new_password: "temporary-password".into(),
        })
        .await?;
    ensure(
        wait_closed(&mut events_member)
            .await?
            .reason
            .contains(&format!("(#{}) reset your password at ", owner_ready.me.id)),
        "Owner reset notice",
    )?;
    peer.wait_disconnected(Duration::from_secs(5)).await?;
    left(events, voice, ready.me.id).await?;
    refused(auth, url, &renewed, &call).await?;
    println!(
        "      ordinary logout spared other devices; global logout, password change and Owner reset stopped chat, refresh and media"
    );
    Ok(revoked)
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
    let server = start_server(&env.server_bin, &data_dir, port, &log, &[]).await?;
    let url = format!("http://127.0.0.1:{port}");
    let auth = Auth::new(&url);
    ripcord_e2e::setup::local(&auth, &data_dir, "owner", "owner-password").await?;
    let old_pid = wait_livekit_ready(&log).await?;

    let (ann, ann_ready, _) = user(&auth, "vrestart-ann").await?;
    let (ben, _, mut ben_events) = user(&auth, "vrestart-ben").await?;
    let voice = ann_ready
        .channels
        .iter()
        .find(|c| c.kind == ChannelKind::Voice)
        .context("a seeded voice channel")?
        .id;
    let (ann_peer, _) = Peer::join(
        &ann,
        &url,
        voice,
        Media {
            mic: Some(330.0),
            screen: Some((640, 360)),
            ..Default::default()
        },
    )
    .await?;
    let (ben_peer, _) = Peer::join(&ben, &url, voice, TONE).await?;
    let mut flows = Vec::new();
    for (publisher, watcher, source) in [
        (&ann_peer, &ben_peer, TrackSource::Screenshare),
        (&ann_peer, &ben_peer, TrackSource::Microphone),
        (&ben_peer, &ann_peer, TrackSource::Microphone),
    ] {
        let sid = publisher.published_track(source)?.sid();
        watcher
            .wait_received(
                publisher.user_id,
                source,
                MEDIA_WAIT,
                "media before restart",
                |r| {
                    r.live
                        && r.sid.as_ref() == Some(&sid)
                        && match source {
                            TrackSource::Microphone => r.loud >= 50,
                            _ => r.frames >= 15 && (r.width, r.height) == (640, 360),
                        }
                },
            )
            .await?;
        flows.push((publisher, watcher, source, sid));
    }

    let revoked = revoke_devices(&auth, &url, voice, &ben, &mut ben_events).await?;
    ensure(
        ann_peer.disconnected().is_none() && ben_peer.disconnected().is_none(),
        "other calls stay connected",
    )?;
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
    for (publisher, watcher, source, old) in flows {
        let id = publisher.user_id;
        let start = watcher.received(id, source);
        let result = watcher
            .wait_received(
                id,
                source,
                MEDIA_WAIT,
                &format!("fresh media replacing {old}"),
                |r| {
                    r.live
                        && r.sid.as_ref() != Some(&old)
                        && match source {
                            TrackSource::Microphone => r.loud_since(&start) >= 50,
                            _ => r.frames_since(&start) >= 15,
                        }
                },
            )
            .await;
        let received = match result {
            Ok(r) => r,
            Err(error) => {
                let detail = restart_sender(publisher, source).await;
                return Err(error).context(format!(
                    "restart: {detail}; publisher events {:?}",
                    publisher.log()
                ));
            }
        };
        let sid = publisher.published_track(source)?.sid();
        ensure(
            received.sid.as_ref() == Some(&sid),
            format!(
                "restart: expected new {source:?} {sid} from {id}, got {received:?} after {old}"
            ),
        )?;
    }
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
    for (tokens, call) in &revoked {
        refused(&auth, &url, tokens, call).await?;
    }
    ben.request::<TotpStatus>(Empty {}).await?;
    println!(
        "      both lost devices still refused after LiveKit restart; controls retained chat and media"
    );
    ensure(
        after.voice.iter().filter(|m| m.channel_id == voice).count() == 2,
        format!("both seats survive the restart: {:?}", after.voice),
    )?;
    ann_peer.close().await;
    ben_peer.close().await;
    // SIGTERM, so the server takes its livekit-server down with it.
    stop_server(server).await
}
